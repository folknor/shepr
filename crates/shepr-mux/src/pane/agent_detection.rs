use super::DetectionSeq;
use shepr_agent::{Agent, AgentState, PresentedAgentState};
use shepr_detect::Detection;
use shepr_detect::manifest::screen_unknown_is_stable;

use crate::limits::{
    AGENT_PENDING_IDLE_CAP, AGENT_PENDING_IDLE_CONFIRMATIONS, STABLE_VISIBLE_SIGNAL_REFRESH,
};

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct PendingIdleConfirmation {
    started_at: Option<std::time::Instant>,
    matching_observations: u8,
}

impl PendingIdleConfirmation {
    /// Keep scheduling rechecks until a verdict consumes the pending
    /// observation, even if the cap elapsed between ticks.
    pub(super) fn pending(&self) -> bool {
        self.started_at.is_some()
    }

    pub(super) fn active_at(&self, now: std::time::Instant) -> bool {
        self.started_at
            .is_some_and(|start| now.saturating_duration_since(start) < AGENT_PENDING_IDLE_CAP)
    }

    pub(super) fn clear(&mut self) {
        self.started_at = None;
        self.matching_observations = 0;
    }

    pub(super) fn should_hold_working_to_idle(
        &mut self,
        previous: Detection,
        next: Detection,
        agent_changed: bool,
        now: std::time::Instant,
    ) -> bool {
        let is_working_to_presented_idle = previous.state() == AgentState::Working
            && next.state().presentation_state() == PresentedAgentState::Idle
            && !next.visible_idle()
            && !next.visible_blocker()
            && !agent_changed;

        if !is_working_to_presented_idle {
            self.clear();
            return false;
        }

        if !self.pending() {
            self.started_at = Some(now);
        } else if !self.active_at(now) {
            self.clear();
            return false;
        }

        self.matching_observations = self.matching_observations.saturating_add(1);
        if self.matching_observations >= AGENT_PENDING_IDLE_CONFIRMATIONS {
            self.clear();
            return false;
        }

        true
    }
}

/// Whether an unchanged screen may be left unread this tick. Idle is stable
/// for every agent; Unknown is stable when the compiled screen detector can
/// report it (or has no usable manifest).
pub(super) fn should_skip_idle_screen_scan(input: DetectionScreenReadInput) -> bool {
    let stable_state = input.state == AgentState::Idle
        || (input.state == AgentState::Unknown
            && input.agent.is_some_and(screen_unknown_is_stable));
    if !stable_state || input.pending_idle_active || input.agent_changed {
        return false;
    }

    input.current_detection_content_seq.is_some()
        && input.last_screen_scan_detection_content_seq == input.current_detection_content_seq
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetectionScreenReadDecision {
    Read,
    Skip,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DetectionScreenReadInput {
    pub(super) state: AgentState,
    pub(super) agent: Option<Agent>,
    pub(super) pending_idle_active: bool,
    pub(super) agent_changed: bool,
    pub(super) current_detection_content_seq: Option<DetectionSeq>,
    pub(super) last_screen_scan_detection_content_seq: Option<DetectionSeq>,
}

pub(super) fn decide_detection_screen_read(
    input: DetectionScreenReadInput,
) -> DetectionScreenReadDecision {
    if should_skip_idle_screen_scan(input) {
        DetectionScreenReadDecision::Skip
    } else {
        DetectionScreenReadDecision::Read
    }
}

pub(super) fn should_publish_detection_update(
    previous: Detection,
    next: Detection,
    agent_changed: bool,
    stable_visible_signal_refresh_due: bool,
) -> bool {
    next != previous
        || agent_changed
        || (stable_visible_signal_refresh_due
            && next.visible_blocker()
            && previous.visible_blocker())
}

pub(super) fn stable_visible_signal_refresh_due(
    previous: Detection,
    next: Detection,
    last_refresh: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    let stable_visible_signal = next.visible_blocker() && previous.visible_blocker();

    stable_visible_signal
        && last_refresh.is_none_or(|last_refresh| {
            now.duration_since(last_refresh) >= STABLE_VISIBLE_SIGNAL_REFRESH
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetectionPublishDecision {
    NoPublish,
    Publish { detection: Detection },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScreenDetectionPublishInput {
    pub(super) previous: Option<Detection>,
    pub(super) last_visible_signal_refresh: Option<std::time::Instant>,
    pub(super) screen_detection: Detection,
    pub(super) agent_changed: bool,
    pub(super) now: std::time::Instant,
}

pub(super) fn decide_screen_detection_publish(
    input: ScreenDetectionPublishInput,
    pending_idle: &mut PendingIdleConfirmation,
) -> DetectionPublishDecision {
    let next_publish = input.screen_detection;
    let Some(previous_publish) = input.previous else {
        pending_idle.clear();
        return DetectionPublishDecision::Publish {
            detection: next_publish,
        };
    };
    if pending_idle.should_hold_working_to_idle(
        previous_publish,
        next_publish,
        input.agent_changed,
        input.now,
    ) {
        return DetectionPublishDecision::NoPublish;
    }

    let stable_refresh_due = stable_visible_signal_refresh_due(
        previous_publish,
        next_publish,
        input.last_visible_signal_refresh,
        input.now,
    );
    if should_publish_detection_update(
        previous_publish,
        next_publish,
        input.agent_changed,
        stable_refresh_due,
    ) {
        DetectionPublishDecision::Publish {
            detection: next_publish,
        }
    } else {
        DetectionPublishDecision::NoPublish
    }
}

pub(super) fn detection_update_for_publish_with_osc(
    agent: Option<Agent>,
    content: &str,
    osc_title: Option<&str>,
    osc_progress: Option<&str>,
) -> Option<Detection> {
    // Screen text has no indication of which rows came from the current
    // process. If restore seeds saved rows into the active screen, its caller
    // must preserve that provenance before state matching.
    let detection = shepr_detect::detect_agent_with_osc(agent, content, osc_title, osc_progress);
    detection.detection()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::AGENT_PENDING_IDLE_RECHECK;

    fn publish_state(state: AgentState) -> Detection {
        Detection::new(state, false)
    }

    fn screen_detection(state: AgentState) -> Detection {
        Detection::new(
            state,
            matches!(state, AgentState::Idle | AgentState::Working),
        )
    }

    fn screen_publish_input(
        current_state: AgentState,
        screen_detection: Detection,
        now: std::time::Instant,
    ) -> ScreenDetectionPublishInput {
        ScreenDetectionPublishInput {
            previous: Some(Detection::new(current_state, false)),
            last_visible_signal_refresh: None,
            screen_detection,
            agent_changed: false,
            now,
        }
    }

    fn screen_read_input(state: AgentState, current_seq: u64) -> DetectionScreenReadInput {
        DetectionScreenReadInput {
            state,
            agent: Some(Agent::Codex),
            pending_idle_active: false,
            agent_changed: false,
            current_detection_content_seq: Some(DetectionSeq::for_test(current_seq)),
            last_screen_scan_detection_content_seq: Some(DetectionSeq::for_test(10)),
        }
    }

    #[test]
    fn screen_read_skips_unchanged_idle_bottom_buffer() {
        assert_eq!(
            decide_detection_screen_read(screen_read_input(AgentState::Idle, 10)),
            DetectionScreenReadDecision::Skip
        );
    }

    #[test]
    fn screen_read_skips_unchanged_ambiguous_codex_but_not_new_content_or_replacement() {
        let mut input = screen_read_input(AgentState::Unknown, 10);
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Skip
        );
        input.current_detection_content_seq = Some(DetectionSeq::for_test(11));
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );
        input.current_detection_content_seq = Some(DetectionSeq::for_test(10));
        input.agent_changed = true;
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );
        input.agent_changed = false;
        input.agent = Some(Agent::Pi);
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );
    }

    #[test]
    fn screen_read_skips_unchanged_unknown_when_manifest_can_return_it() {
        for agent in [Agent::Omp, Agent::Mastracode] {
            let mut input = screen_read_input(AgentState::Unknown, 10);
            input.agent = Some(agent);
            assert_eq!(
                decide_detection_screen_read(input),
                DetectionScreenReadDecision::Skip
            );
            input.current_detection_content_seq = Some(DetectionSeq::for_test(11));
            assert_eq!(
                decide_detection_screen_read(input),
                DetectionScreenReadDecision::Read
            );
        }
        // Gemini cannot report a stable Unknown from its compiled manifest.
        let mut input = screen_read_input(AgentState::Unknown, 10);
        input.agent = Some(Agent::Gemini);
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );

        input.agent = Some(Agent::Letta);
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Skip
        );
    }

    #[test]
    fn screen_read_reads_when_idle_bottom_buffer_changes() {
        assert_eq!(
            decide_detection_screen_read(screen_read_input(AgentState::Idle, 11)),
            DetectionScreenReadDecision::Read
        );
    }

    #[test]
    fn screen_read_reads_for_transitions_and_changed_content_without_agent() {
        let mut input = screen_read_input(AgentState::Idle, 10);
        input.pending_idle_active = true;
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );

        let mut input = screen_read_input(AgentState::Idle, 10);
        input.agent_changed = true;
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );

        let mut input = screen_read_input(AgentState::Idle, 10);
        input.agent = None;
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Skip
        );
        input.current_detection_content_seq = Some(DetectionSeq::for_test(11));
        assert_eq!(
            decide_detection_screen_read(input),
            DetectionScreenReadDecision::Read
        );
    }

    #[test]
    fn agent_detection_holds_working_to_plain_idle_until_confirmed() {
        let now = std::time::Instant::now();
        let previous = publish_state(AgentState::Working);
        let next = publish_state(AgentState::Idle);
        let mut pending = PendingIdleConfirmation::default();

        assert!(pending.should_hold_working_to_idle(previous, next, false, now));
        assert!(pending.should_hold_working_to_idle(
            previous,
            next,
            false,
            now + AGENT_PENDING_IDLE_RECHECK
        ));
        assert!(!pending.should_hold_working_to_idle(
            previous,
            next,
            false,
            now + AGENT_PENDING_IDLE_RECHECK * 2
        ));
    }

    #[test]
    fn agent_detection_holds_working_to_unknown_until_confirmed() {
        let now = std::time::Instant::now();
        let previous = publish_state(AgentState::Working);
        let next = publish_state(AgentState::Unknown);
        let mut pending = PendingIdleConfirmation::default();

        assert!(pending.should_hold_working_to_idle(previous, next, false, now));
        assert!(pending.should_hold_working_to_idle(
            previous,
            next,
            false,
            now + AGENT_PENDING_IDLE_RECHECK
        ));
        assert!(!pending.should_hold_working_to_idle(
            previous,
            next,
            false,
            now + AGENT_PENDING_IDLE_RECHECK * 2
        ));
    }

    #[test]
    fn visible_idle_bypasses_plain_idle_hold() {
        let now = std::time::Instant::now();
        let previous = publish_state(AgentState::Working);
        let next = Detection::Idle { visible: true };
        let mut pending = PendingIdleConfirmation::default();

        assert!(!pending.should_hold_working_to_idle(previous, next, false, now));
    }

    #[test]
    fn first_unknown_report_establishes_a_baseline() {
        let now = std::time::Instant::now();
        let mut input = screen_publish_input(AgentState::Unknown, Detection::Unknown, now);
        input.previous = None;
        let mut pending_idle = PendingIdleConfirmation::default();
        assert_eq!(
            decide_screen_detection_publish(input, &mut pending_idle),
            DetectionPublishDecision::Publish {
                detection: Detection::Unknown,
            }
        );
        input.previous = Some(Detection::Unknown);
        assert_eq!(
            decide_screen_detection_publish(input, &mut pending_idle),
            DetectionPublishDecision::NoPublish
        );
    }

    #[test]
    fn screen_publish_publishes_visible_blocker() {
        let now = std::time::Instant::now();
        let mut pending_idle = PendingIdleConfirmation::default();
        let detection = Detection::Blocked { visible: true };

        assert_eq!(
            decide_screen_detection_publish(
                screen_publish_input(AgentState::Idle, detection, now),
                &mut pending_idle,
            ),
            DetectionPublishDecision::Publish {
                detection: Detection::Blocked { visible: true },
            }
        );
    }

    #[test]
    fn screen_publish_keeps_working_without_pty_activity() {
        let now = std::time::Instant::now();
        let mut pending_idle = PendingIdleConfirmation::default();

        assert_eq!(
            decide_screen_detection_publish(
                screen_publish_input(AgentState::Idle, screen_detection(AgentState::Working), now,),
                &mut pending_idle,
            ),
            DetectionPublishDecision::Publish {
                detection: Detection::Working,
            }
        );
    }

    #[test]
    fn screen_publish_can_publish_idle_without_input_taint_delay() {
        let now = std::time::Instant::now();
        let mut pending_idle = PendingIdleConfirmation::default();

        assert_eq!(
            decide_screen_detection_publish(
                screen_publish_input(AgentState::Blocked, screen_detection(AgentState::Idle), now,),
                &mut pending_idle,
            ),
            DetectionPublishDecision::Publish {
                detection: Detection::Idle { visible: true },
            }
        );
    }
}
