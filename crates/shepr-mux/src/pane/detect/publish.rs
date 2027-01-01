//! The screen half of a tick: whether the screen is read, the cache that spares
//! an unchanged screen a second match, and what reaches the server.

use super::state::{DetectorState, Hold, TickContext};
use crate::pane::DetectionSeq;
use crate::pane::agent_detection::{
    DetectionPublishDecision, DetectionScreenReadDecision, DetectionScreenReadInput,
    ScreenDetectionPublishInput, decide_detection_screen_read, decide_screen_detection_publish,
    detection_update_for_publish_with_osc,
};
use crate::pane::terminal::AgentDetectionInputs;
use shepr_agent::{Agent, AgentState};
use shepr_detect::Detection;

#[derive(Debug, Clone, Copy)]
pub(in crate::pane) struct StateChangedUpdate {
    pub(in crate::pane) agent: Option<Agent>,
    pub(in crate::pane) detection: Detection,
    pub(in crate::pane) tenure: u64,
    pub(in crate::pane) observed_at: std::time::Instant,
}

pub(in crate::pane) async fn publish_state_changed_event(
    state_events: crate::events::EventSender,
    update: StateChangedUpdate,
) {
    // This runs on the async detector task, not the PTY reader thread.
    // Waiting for queue space here preserves correctness-critical state transitions
    // without blocking pane I/O. Carry the complete screen verdict to arbitration.
    let pane_id = state_events.pane_id();
    if let Err(e) = state_events
        .send(crate::events::RuntimeEvent::StateChanged {
            agent: update.agent,
            detection: update.detection,
            tenure: update.tenure,
            observed_at: update.observed_at,
        })
        .await
    {
        shepr_platform::structured_log!(
            WARN, event = agent.state_notify, outcome = Error,
            pane = %pane_id,
            error = %e,
            "failed to deliver StateChanged event"
        );
    }
}

pub(in crate::pane) async fn publish_owner_event(
    state_events: crate::events::EventSender,
    observation: crate::pane::OwnerObservation,
) {
    let pane_id = state_events.pane_id();
    if let Err(e) = state_events
        .send(crate::events::RuntimeEvent::OwnerObserved(observation))
        .await
    {
        shepr_platform::structured_log!(
            WARN, event = agent.process_notify, outcome = Error,
            pane = %pane_id,
            error = %e,
            "failed to deliver OwnerObserved event"
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ScreenDetectionCacheEntry {
    agent: Option<Agent>,
    detection_content_seq: DetectionSeq,
    result: Option<Detection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenDetectionCacheLookup {
    Miss,
    Hit(Option<Detection>),
}

/// How a tick's screen half starts. Only an identified agent needs the screen
/// text; with no agent the matcher sees none and the tick finishes at once.
pub(super) enum ScreenStep {
    Finished(Option<StateChangedUpdate>),
    NeedsScreen,
}

impl DetectorState {
    /// Runs the gates and the cache. Resuming a `NeedsScreen` goes straight to
    /// `complete_screen`: nothing changes between the two, so the gates would
    /// answer as they did here.
    pub(super) fn begin_screen(&mut self, tick: &TickContext) -> ScreenStep {
        let agent = self.current_agent();
        if !self.may_scan_screen(tick) || !self.should_read_screen(tick, agent) {
            return ScreenStep::Finished(None);
        }
        match self.cached_screen_detection(agent, tick.content_seq) {
            ScreenDetectionCacheLookup::Hit(result) => {
                ScreenStep::Finished(self.publish_screen(tick, agent, result, false))
            }
            ScreenDetectionCacheLookup::Miss if agent.is_some() => ScreenStep::NeedsScreen,
            ScreenDetectionCacheLookup::Miss => {
                ScreenStep::Finished(self.complete_screen(tick, &AgentDetectionInputs::default()))
            }
        }
    }

    /// Matches `screen` against the detector's agent, remembers the result and
    /// publishes it if it differs from what was last published.
    pub(super) fn complete_screen(
        &mut self,
        tick: &TickContext,
        screen: &AgentDetectionInputs,
    ) -> Option<StateChangedUpdate> {
        let agent = self.current_agent();
        let changed = self.observe_screen_sequence(tick.content_seq) && agent.is_none();
        let detection = detection_update_for_publish_with_osc(
            agent,
            &screen.screen_text,
            screen.osc_title.as_deref(),
            screen.osc_progress.as_deref(),
        );
        self.last_screen_detection = tick.content_seq.map(|sequence| ScreenDetectionCacheEntry {
            agent,
            detection_content_seq: sequence,
            result: detection,
        });
        self.publish_screen(tick, agent, detection, changed)
    }

    fn publish_screen(
        &mut self,
        tick: &TickContext,
        agent: Option<Agent>,
        detection: Option<Detection>,
        content_changed: bool,
    ) -> Option<StateChangedUpdate> {
        // An expired hold is retired here, whether or not this tick has a
        // detection to publish: a resumed pane whose agent never appears may
        // have none, and its expiry must still be logged, once.
        let absence = self.holds.absence.advance(tick.now);
        if absence == Hold::Expired
            && let Some(identity) = &self.resume_identity
        {
            shepr_platform::structured_log!(
                INFO, event = agent.resume_hold, outcome = Expired,
                public_pane_id = %identity.public_pane_id,
                session_ref_kind = ?identity.session_ref_kind,
                "resumed agent was not detected before the pane absence hold expired"
            );
        }
        let Some(detection) = detection else {
            self.holds.pending_idle.clear();
            return None;
        };
        self.scheduler.content_changed(
            tick.now,
            self.current_agent(),
            tick.group_changed,
            content_changed,
        );
        // Expiry means no agent was identified before the deadline, not that
        // the agent rejected its session; an identified process cannot
        // confirm that it accepted one either.
        if absence == Hold::Active {
            self.holds.pending_idle.clear();
            return None;
        }
        let DetectionPublishDecision::Publish { detection } = decide_screen_detection_publish(
            ScreenDetectionPublishInput {
                screen_detection: detection,
                previous: self.last_published,
                last_visible_signal_refresh: self.last_visible_signal_refresh,
                agent_changed: tick.agent_changed,
                now: tick.now,
            },
            &mut self.holds.pending_idle,
        ) else {
            return None;
        };
        self.last_published = Some(detection);
        self.last_visible_signal_refresh = detection.visible_blocker().then_some(tick.now);
        Some(StateChangedUpdate {
            agent,
            detection,
            tenure: self.tenure,
            observed_at: tick.now,
        })
    }

    pub(super) fn may_scan_screen(&mut self, tick: &TickContext) -> bool {
        if tick.lifecycle_authority_active {
            self.holds.pending_idle.clear();
            return false;
        }
        let startup = self.holds.startup.advance(tick.now);
        if startup != Hold::Inactive {
            self.holds.pending_idle.clear();
        }
        startup != Hold::Active
    }

    pub(super) fn should_read_screen(&self, tick: &TickContext, agent: Option<Agent>) -> bool {
        // Without a published baseline the first report must read the screen,
        // including while a restored agent's absence hold is waiting to expire.
        if self.last_published.is_none() {
            return true;
        }
        matches!(
            decide_detection_screen_read(DetectionScreenReadInput {
                state: self
                    .last_published
                    .map_or(AgentState::Unknown, Detection::state),
                agent,
                pending_idle_active: self.holds.pending_idle.pending(),
                agent_changed: tick.agent_changed,
                current_detection_content_seq: tick.content_seq,
                last_screen_scan_detection_content_seq: self.last_screen_scan_detection_content_seq,
            }),
            DetectionScreenReadDecision::Read
        )
    }

    pub(super) fn observe_screen_sequence(&mut self, sequence: Option<DetectionSeq>) -> bool {
        // Missing metadata cannot certify reuse or prove content activity.
        let changed = sequence.is_some() && self.last_screen_scan_detection_content_seq != sequence;
        self.last_screen_scan_detection_content_seq = sequence;
        changed
    }

    fn cached_screen_detection(
        &self,
        agent: Option<Agent>,
        detection_content_seq: Option<DetectionSeq>,
    ) -> ScreenDetectionCacheLookup {
        match (self.last_screen_detection, detection_content_seq) {
            (Some(entry), Some(sequence))
                if entry.agent == agent && entry.detection_content_seq == sequence =>
            {
                ScreenDetectionCacheLookup::Hit(entry.result)
            }
            _ => ScreenDetectionCacheLookup::Miss,
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::events::AppEvent;
    use crate::limits::{AGENT_STARTUP_GRACE_WINDOW, PROCESS_RECHECK_NO_AGENT};
    use crate::pane::detect::DetectorGateDiagnostics;
    use crate::pane::launch::LaunchKind;
    use std::future::Future;
    use std::task::Poll;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;

    fn tick(now: Instant, content_seq: u64) -> TickContext {
        TickContext::new(
            now,
            None,
            Some(DetectionSeq::for_test(content_seq)),
            false,
            false,
        )
    }

    #[test]
    fn missing_sequence_neither_hits_nor_populates_the_initial_screen_cache() {
        let now = Instant::now();
        let mut detector = DetectorState::new(now, LaunchKind::Fresh);
        let initial = tick(now, 0);
        let mut missing = tick(now, 0);
        missing.content_seq = None;
        detector.complete_screen(&initial, &AgentDetectionInputs::default());
        detector.last_published = Some(Detection::Idle { visible: true });
        assert!(!detector.should_read_screen(&initial, None));
        assert!(detector.should_read_screen(&missing, None));
        assert!(matches!(
            detector.cached_screen_detection(None, missing.content_seq),
            ScreenDetectionCacheLookup::Miss
        ));
        detector.complete_screen(&missing, &AgentDetectionInputs::default());
        assert!(detector.last_screen_detection.is_none());
        assert!(detector.should_read_screen(&initial, None));
        assert!(detector.should_read_screen(&missing, None));
    }

    #[test]
    fn agent_detection_does_not_skip_before_first_published_report() {
        let now = Instant::now();
        let mut detector = DetectorState::new(now, LaunchKind::AgentResume);
        assert_eq!(detector.current_agent(), None);
        assert_eq!(detector.tick_interval(now, false), PROCESS_RECHECK_NO_AGENT);
        assert_eq!(detector.holds.absence.advance(now), Hold::Active);
        assert!(detector.should_read_screen(&tick(now, 1), None));
        assert!(detector.observe_screen_sequence(Some(DetectionSeq::for_test(1))));
        assert!(detector.should_read_screen(&tick(now, 1), None));
        detector.reset();
        assert!(detector.should_read_screen(&tick(now, 2), None));
    }

    #[test]
    fn absence_expires_once_even_without_a_verdict() {
        let now = Instant::now();
        let mut detector = DetectorState::new(now, LaunchKind::AgentResume);
        let deadline = now + crate::limits::AGENT_ABSENCE_STARTUP_HOLD;
        let mut hold = detector.holds.absence;
        assert_eq!(
            hold.advance(deadline - Duration::from_millis(1)),
            Hold::Active
        );
        assert_eq!(hold.advance(deadline), Hold::Expired);
        assert_eq!(hold.advance(deadline), Hold::Inactive);
        let update = detector.publish_screen(&tick(deadline, 1), None, None, false);
        assert!(update.is_none());
        assert_eq!(detector.holds.absence.advance(deadline), Hold::Inactive);
    }

    #[test]
    fn agent_detection_allows_scan_at_startup_grace_deadline() {
        let now = Instant::now();
        let mut detector = DetectorState::new(now, LaunchKind::Fresh);
        let deadline = now + AGENT_STARTUP_GRACE_WINDOW;
        detector.holds.process_changed(Some(Agent::Pi), now);

        assert!(!detector.may_scan_screen(&tick(deadline - Duration::from_millis(1), 0)));
        assert!(detector.may_scan_screen(&tick(deadline, 0)));
        assert_eq!(detector.holds.startup.advance(now), Hold::Inactive);
    }

    #[test]
    fn diagnostics_name_the_real_pending_idle_confirmation_hold() {
        let now = Instant::now();
        let mut detector = DetectorState::new(now, LaunchKind::Fresh);
        detector.agent = Some(Agent::Pi);
        detector.last_published = Some(Detection::Working);

        let update = detector.publish_screen(
            &tick(now, 1),
            Some(Agent::Pi),
            Some(Detection::Idle { visible: false }),
            true,
        );
        assert!(update.is_none(), "the first working-to-idle scan is held");

        let diagnostics = DetectorGateDiagnostics::default();
        diagnostics.update(&detector);
        assert_eq!(
            diagnostics.active_gate(now),
            Some(crate::pane::detect::DetectorGate::PendingIdleConfirmation)
        );
        let deadline = now + crate::limits::AGENT_PENDING_IDLE_CAP;
        assert_eq!(diagnostics.active_gate(deadline), None);
        assert_eq!(
            detector.tick_interval(deadline, false),
            crate::limits::AGENT_PENDING_IDLE_RECHECK
        );
        let update = detector.publish_screen(
            &tick(deadline, 1),
            Some(Agent::Pi),
            Some(Detection::Idle { visible: false }),
            false,
        );
        assert!(update.is_some());
    }

    #[tokio::test]
    async fn state_changed_event_waits_for_queue_space_instead_of_dropping() {
        let (tx, mut rx) = mpsc::channel(1);
        let pane_id = shepr_test_fixtures::fixed_pane_id(42);

        tx.try_send(AppEvent::GitStatusRefreshed {
            outcome: shepr_git::RefreshOutcome::empty(),
        })
        .expect("test precondition");

        let publish = publish_state_changed_event(
            crate::events::EventSender::runtime(
                tx.clone(),
                pane_id,
                crate::events::RuntimeGeneration::alloc(),
            ),
            StateChangedUpdate {
                agent: Some(Agent::Pi),
                detection: shepr_detect::Detection::Idle { visible: false },
                tenure: 1,
                observed_at: Instant::now(),
            },
        );
        tokio::pin!(publish);

        let pending =
            std::future::poll_fn(|cx| Poll::Ready(publish.as_mut().poll(cx).is_pending())).await;
        assert!(pending, "publisher should wait for queue space");

        let first = rx.recv().await.expect("sender still alive");
        assert!(matches!(first, AppEvent::GitStatusRefreshed { .. }));

        (&mut publish).await;

        let second = rx.recv().await.expect("sender still alive");
        let AppEvent::Runtime { event, .. } = second else {
            panic!("runtime envelope required");
        };
        assert!(matches!(
            *event,
            crate::events::RuntimeEvent::StateChanged {
                agent: Some(Agent::Pi),
                detection: shepr_detect::Detection::Idle { visible: false },
                tenure: 1,
                observed_at: _,
            }
        ));
    }
}
