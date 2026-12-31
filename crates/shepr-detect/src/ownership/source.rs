use super::*;

mod detection;
mod report;
mod start;

pub(super) enum HookEvent {
    RestoreSession(shepr_agent::resume::PersistedAgentSession),
    Report {
        origin: ReportOrigin,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        sample: HookClockSample,
    },
    Start {
        origin: ReportOrigin,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        session_start_source: ReportedSessionStart,
        sample: HookClockSample,
    },
    Detection {
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        process_exited: bool,
        now: Instant,
    },
    PaneExited {
        needs_checkpoint: bool,
        now: Instant,
    },
}

impl AgentOwnership {
    fn apply_source_effect(
        &mut self,
        authority: AuthorityEffect,
        persisted: Option<shepr_agent::resume::PersistedAgentSession>,
    ) {
        let was_active = self.full_lifecycle_hook_authority_active();
        match authority {
            AuthorityEffect::Keep => {}
            AuthorityEffect::Clear => self.hook_authority = None,
            AuthorityEffect::Set(authority) => self.hook_authority = Some(authority),
        }
        if persisted.is_some()
            || self
                .hook_authority
                .as_ref()
                .is_some_and(|h| h.session_ref.is_some())
        {
            self.restore_seed = None;
        }
        self.persisted_agent_session = persisted;
        if !was_active && self.full_lifecycle_hook_authority_active() {
            // Screen detection pauses for this authority interval. Withdraw
            // its old verdict once, so releasing authority cannot resurrect
            // evidence from before activation. Repeated reports keep this
            // watermark, rather than pretending the detector observed again.
            self.fallback_state = AgentState::Unknown;
            self.fallback_visible_blocker = false;
            self.fallback_observed_at = self
                .fallback_observed_at
                .into_iter()
                .chain(self.hook_authority.as_ref().map(|hook| hook.reported_at))
                .max();
        }
    }

    #[cfg(not(test))]
    pub(super) fn check_hook_invariants(&self) {}

    pub(super) fn transition_hook_event(
        &mut self,
        event: HookEvent,
    ) -> Option<AgentOwnershipMutation> {
        let mutation = match event {
            HookEvent::RestoreSession(session) => {
                self.checkpoint_candidate = None;
                self.apply_source_effect(AuthorityEffect::Keep, Some(session));
                None
            }
            HookEvent::Report {
                origin,
                state,
                session_ref,
                seq,
                sample,
            } => self
                .admit_state_report(origin, state, session_ref, seq, sample)
                .into_mutation(),
            HookEvent::Start {
                origin,
                session_ref,
                seq,
                session_start_source,
                sample,
            } => self
                .admit_session_start(&origin, session_ref, seq, session_start_source, sample)
                .into_mutation(),
            HookEvent::Detection {
                agent,
                fallback_state,
                visible_blocker,
                process_exited,
                now,
            } => Some(self.transition_detector_observation(
                agent,
                fallback_state,
                visible_blocker,
                process_exited,
                now,
            )),
            HookEvent::PaneExited {
                needs_checkpoint,
                now,
            } => Some(self.transition_pane_exit(needs_checkpoint, now)),
        };
        // Keep this check at the complete event boundary as well as individual
        // source transitions. Production bookkeeping must never panic a server.
        self.check_hook_invariants();
        mutation
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HookSequence {
    pub(super) value: u64,
    accepted_at: Instant,
    accepted_wall_clock: SystemTime,
}

/// Process evidence is independent of the screen and hook clocks.
#[derive(Debug, Clone, Copy, Default)]
pub(super) enum AgentProcessEvidence {
    #[default]
    Available,
    Exited(RecentAgentProcessExit),
}

impl AgentProcessEvidence {
    pub(super) fn exit(self) -> Option<RecentAgentProcessExit> {
        match self {
            Self::Available => None,
            Self::Exited(exit) => Some(exit),
        }
    }
}

// Nothing here crosses a tenure boundary. Only state can wait for a start.
// A full-lifecycle start requires a present process and settles at admission,
// so later process evidence cannot promote it. Diagnostics record the outcome
// without having to predict which session a future start will select.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct HookHistory {
    pub(super) sequence: Option<HookSequence>,
    pub(super) retired: Vec<shepr_agent::resume::AgentSessionRef>,
    pending: Option<PendingState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingState {
    authority: HookAuthority,
    sequence: HookSequence,
}

enum AuthorityEffect {
    Keep,
    Clear,
    Set(HookAuthority),
}

impl HookHistory {
    pub(super) fn retire(&mut self, session: shepr_agent::resume::AgentSessionRef) {
        if self.retired.contains(&session) {
            return;
        }
        if self.retired.len() >= MAX_STALE_FULL_LIFECYCLE_HOOK_SESSIONS_PER_SOURCE {
            self.retired.remove(0);
        }
        self.retired.push(session);
    }

    fn order_allows(&self, seq: Option<u64>, sample: HookClockSample) -> bool {
        self.sequence.is_none_or(|previous| {
            seq.is_some_and(|value| !previous.supersedes(value, sample.monotonic, sample.wall))
        })
    }
}

impl HookSequence {
    fn new(value: u64, sample: HookClockSample) -> Self {
        Self {
            value,
            accepted_at: sample.monotonic,
            accepted_wall_clock: sample.wall,
        }
    }

    fn supersedes(self, seq: u64, now: Instant, wall_clock: SystemTime) -> bool {
        if seq > self.value {
            return false;
        }
        // An actual reversal of the sampled wall clock corroborates even a
        // small step. Do not lose a final idle report while it catches up.
        if wall_clock < self.accepted_wall_clock {
            return false;
        }
        let monotonic_elapsed = now.saturating_duration_since(self.accepted_at);
        let wall_elapsed = wall_clock
            .duration_since(self.accepted_wall_clock)
            .unwrap_or_default();
        // Silence is not evidence of a clock step. Re-anchor only when the
        // server's wall clock has fallen behind its monotonic clock by the
        // threshold. Smaller elapsed-time discrepancies without an actual
        // wall-clock reversal can also be clock slew or sampling skew; they
        // do not prove a step and must not admit a racing older report.
        // Reporter stamps have differing units, so they are never
        // subtracted from a server clock or an observation Instant.
        monotonic_elapsed.saturating_sub(wall_elapsed) < crate::limits::HOOK_SEQUENCE_REANCHOR_AFTER
    }
}

impl AgentOwnership {
    // Both samples use the process monotonic clock. The detector stamps the
    // start of its probe, so delayed probe results cannot retire a hook that
    // was admitted after that probe began. Sharing a sampling function would
    // not make these asynchronous observations simultaneous; stamping at
    // completion would instead let old process evidence defeat newer hooks.
    fn hook_authority_not_newer_than(&self, observed_at: Instant) -> bool {
        self.hook_authority
            .as_ref()
            .is_none_or(|authority| authority.reported_at <= observed_at)
    }

    fn hook_authority_conflicts_with_detected_agent(&self, detected_agent: Option<Agent>) -> bool {
        let Some(detected_agent) = detected_agent else {
            return false;
        };
        self.hook_authority
            .as_ref()
            .is_some_and(|authority| authority.origin.agent() != detected_agent)
    }

    fn should_ignore_detected_state_under_full_lifecycle_hook(
        &self,
        detected_agent: Option<Agent>,
        process_exited: bool,
    ) -> bool {
        self.full_lifecycle_hook_authority_active()
            && !process_exited
            && !self.hook_authority_conflicts_with_detected_agent(detected_agent)
    }

    fn is_unsequenced_selection(
        origin: &ReportOrigin,
        session_start_source: ReportedSessionStart,
        seq: Option<u64>,
    ) -> bool {
        seq.is_none()
            && session_start_source == ReportedSessionStart::Known(AgentSessionStartSource::Select)
            && origin
                .agent()
                .descriptor()
                .hook_session_policy()
                .unsequenced_selection
    }
}

impl AgentOwnership {
    fn check_origin(&self, origin: &ReportOrigin) -> Result<(), HookRejection> {
        if self.pane_ended
            || self
                .process_evidence
                .exit()
                .is_some_and(|exit| exit.agent == origin.agent())
        {
            return Err(HookRejection::ProcessExited);
        }
        if self
            .detected_agent
            .is_some_and(|agent| agent != origin.agent())
        {
            return Err(HookRejection::DetectedAgentConflict);
        }
        if self
            .current_session_identity_for_persistence()
            .is_some_and(|session| !origin.owns(&session))
        {
            return Err(HookRejection::OwnerConflict);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn check_hook_invariants(&self) {
        assert!(self.history.retired.len() <= MAX_STALE_FULL_LIFECYCLE_HOOK_SESSIONS_PER_SOURCE);
        if let Some(pending) = &self.history.pending {
            assert!(pending.authority.session_ref.is_some());
            assert!(pending.authority.origin.is_full_lifecycle());
        }
    }
}

#[cfg(test)]
mod transition_tests {
    use super::*;
    use shepr_agent::resume::AgentSessionRef;
    use std::time::Duration;

    fn sample() -> HookClockSample {
        // clock-io-ok: synthetic observation clock for the transition table.
        HookClockSample {
            monotonic: Instant::now(),
            wall: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000),
        }
    }

    #[test]
    fn unchanged_state_is_applied_and_duplicate_sequence_is_rejected() {
        let clock = sample();
        let origin = ReportOrigin::official(Agent::Codex).expect("Codex integration");
        let mut ownership = AgentOwnership::new();
        assert!(matches!(
            ownership.report_hook_outcome_at(
                origin,
                AgentState::Idle,
                Some(identity("codex")),
                Some(20),
                clock,
            ),
            HookOutcome::Applied(_)
        ));
        assert_eq!(
            ownership.report_hook_outcome_at(
                origin,
                AgentState::Idle,
                Some(identity("codex")),
                Some(21),
                clock,
            ),
            HookOutcome::Applied(AgentOwnershipMutation::default())
        );
        assert_eq!(
            ownership.report_hook_outcome_at(
                origin,
                AgentState::Idle,
                Some(identity("codex")),
                Some(21),
                clock,
            ),
            HookOutcome::Rejected(HookRejection::OutOfOrder)
        );
    }

    #[test]
    fn hook_clock_reanchor_requires_a_corroborated_wall_clock_step() {
        let accepted_at = Instant::now();
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let sequence = HookSequence {
            value: 1_000,
            accepted_at,
            accepted_wall_clock: wall,
        };
        let later = accepted_at + Duration::from_secs(10);
        // A request arriving within the hook timeout is still a straggler.
        assert!(sequence.supersedes(999, later, wall + Duration::from_secs(10)));
        assert!(sequence.supersedes(1_000, later, wall + Duration::from_secs(10)));
        // A monotonic/wall-clock discrepancy corroborates a backward clock step.
        assert!(!sequence.supersedes(10, later, wall - Duration::from_secs(1)));
        assert!(sequence.supersedes(10, accepted_at + Duration::from_secs(4), wall));
    }

    fn identity(id: &str) -> AgentSessionRef {
        AgentSessionRef::id(id).expect("test session")
    }
}

#[cfg(test)]
impl AgentOwnership {
    pub fn set_hook_authority_with_session_ref(
        &mut self,
        source: &str,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        now: Instant,
    ) -> Option<AgentOwnershipMutation> {
        self.set_hook_authority_at(source, state, session_ref, seq, now)
    }
}

#[cfg(test)]
impl AgentOwnership {
    pub fn set_agent_session_ref(
        &mut self,
        source: &str,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        now: Instant,
    ) -> Option<AgentOwnershipMutation> {
        self.set_agent_session_ref_at(ReportOrigin::parse(source).ok()?, session_ref, seq, now)
    }

    pub fn set_agent_session_ref_for_session_start(
        &mut self,
        source: &str,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        session_start_source: Option<&str>,
        now: Instant,
    ) -> Option<AgentOwnershipMutation> {
        self.set_agent_session_ref_for_typed_start_source_at(
            ReportOrigin::parse(source).ok()?,
            session_ref,
            seq,
            ReportedSessionStart::from_wire(session_start_source),
            now,
        )
    }
}

#[cfg(test)]
impl AgentOwnership {
    pub fn set_detected_state_at(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        now: Instant,
    ) -> Option<EffectiveStateChange> {
        self.confirmed_detection_for_test(agent, fallback_state, false, false, now)
            .effective_state_change
    }

    pub fn set_detected_state_with_mutation(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        now: Instant,
    ) -> AgentOwnershipMutation {
        self.set_detected_state_with_screen_signals_at(agent, fallback_state, false, false, now)
    }

    /// Idle visibility is not a separate ownership signal; this seam supplies
    /// only the screen state, visible blocker, and process-exit inputs used by
    /// the production transition.
    pub fn set_detected_state_with_visible_blocker(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        process_exited: bool,
        now: Instant,
    ) -> Option<EffectiveStateChange> {
        self.confirmed_detection_for_test(
            agent,
            fallback_state,
            visible_blocker,
            process_exited,
            now,
        )
        .effective_state_change
    }

    /// One detector observation, as the detector reports it: an exit once.
    fn confirmed_detection_for_test(
        &mut self,
        agent: Option<Agent>,
        state: AgentState,
        visible_blocker: bool,
        process_exited: bool,
        now: Instant,
    ) -> AgentOwnershipMutation {
        self.set_detected_state_with_screen_signals_at(
            agent,
            state,
            visible_blocker,
            process_exited,
            now,
        )
    }
}

#[cfg(test)]
mod pane_exit_tests {
    use super::*;
    use shepr_agent::resume::{AgentSessionRef, PersistedAgentSession};
    use std::time::Duration;

    fn running_terminal() -> AgentOwnership {
        let mut terminal = AgentOwnership::new();
        let session = PersistedAgentSession::new(
            shepr_agent::AgentSource::parse("shepr:pi").expect("bundled test source"),
            AgentSessionRef::id("interrupted-session").expect("session id"),
        )
        .expect("official session");
        // clock-io-ok: synthetic observation time for this test terminal.
        let now = Instant::now();
        terminal.set_detected_agent_process_at(Agent::Pi, now);
        terminal.seed_hook_authority_for_test(Some(HookAuthority {
            origin: ReportOrigin::parse("shepr:pi").expect("fixture origin"),
            state: AgentState::Working,
            reported_at: now,
            session_ref: Some(session.session_ref().clone()),
        }));
        terminal.set_persisted_agent_session(session);
        terminal
    }

    #[test]
    fn checkpointed_pane_exit_keeps_resume_identity_without_new_session_dirtiness() {
        let mut terminal = running_terminal();
        let session = terminal.current_session_identity_for_persistence();
        // clock-io-ok: synthetic exit time for the transition under test.
        let now = Instant::now();
        let mutation = terminal.set_pane_process_exit_at(true, now);
        assert_eq!(terminal.current_session_identity_for_persistence(), session);
        assert!(!mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
        // Replaying publication must not drop the preserved session.
        terminal.set_pane_process_exit_at(true, now);
        assert_eq!(terminal.current_session_identity_for_persistence(), session);
    }

    const GRACE: std::time::Duration = crate::limits::AGENT_PROCESS_EXIT_RELEASE_GRACE;

    /// The detector's exit report for Pi at `at`, then its withdrawal.
    fn pi_exits(terminal: &mut AgentOwnership, at: Instant) -> AgentOwnershipMutation {
        let release = terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            true,
            at,
        );
        terminal.set_detected_state_with_screen_signals_at(
            None,
            AgentState::Unknown,
            false,
            false,
            at + std::time::Duration::from_millis(1),
        );
        release
    }

    #[test]
    fn an_agent_exit_under_a_live_shell_releases_at_once() {
        let mut terminal = running_terminal();
        // clock-io-ok: synthetic detector tick times.
        let now = Instant::now();
        let mutation = pi_exits(&mut terminal, now);
        assert!(mutation.agent_released);
        assert!(mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
        assert!(
            terminal
                .current_session_identity_for_persistence()
                .is_none()
        );
        assert!(terminal.effective_agent().is_none());
        assert_eq!(terminal.detected_agent, None);
        // A shell death after the grace finds nothing to bring back.
        terminal.set_pane_process_exit_at(true, now + GRACE * 2);
        assert!(
            terminal
                .current_session_identity_for_persistence()
                .is_none()
        );
    }

    #[test]
    fn an_agent_killed_just_before_its_shell_keeps_the_checkpoint_identity() {
        let mut terminal = running_terminal();
        let session = terminal.current_session_identity_for_persistence();
        // clock-io-ok: synthetic observation times for kill ordering.
        let now = Instant::now();
        pi_exits(&mut terminal, now);
        let mutation = terminal.set_pane_process_exit_at(true, now + GRACE / 2);
        assert_eq!(terminal.current_session_identity_for_persistence(), session);
        // The saved identity changed back, so the session is dirty and no
        // older checkpoint can settle this exit.
        assert!(mutation.session_ref_changed);
        assert!(terminal.hook_authority.is_none());
    }

    #[test]
    fn a_detector_exit_after_the_pane_ended_keeps_the_held_identity() {
        let mut terminal = running_terminal();
        let session = terminal.current_session_identity_for_persistence();
        // clock-io-ok: synthetic reader failure and detector times.
        let now = Instant::now();
        // The reader failed while the child still ran: the pane's ending is
        // applied first, holding its identity for the checkpoint.
        terminal.set_pane_process_exit_at(true, now);
        assert_eq!(terminal.current_session_identity_for_persistence(), session);
        // A detector exit still queued for it changes nothing.
        let mutation = pi_exits(&mut terminal, now + std::time::Duration::from_millis(5));
        assert!(!mutation.session_ref_changed);
        assert_eq!(terminal.current_session_identity_for_persistence(), session);
    }

    #[test]
    fn a_normal_shell_exit_after_the_agent_brings_nothing_back() {
        let mut terminal = running_terminal();
        // clock-io-ok: synthetic exit times.
        let now = Instant::now();
        pi_exits(&mut terminal, now);
        terminal.set_pane_process_exit_at(false, now + GRACE / 2);
        assert!(
            terminal
                .current_session_identity_for_persistence()
                .is_none()
        );
    }

    #[test]
    fn a_new_agent_process_discards_the_candidate() {
        let mut terminal = running_terminal();
        // clock-io-ok: synthetic detector tick times.
        let now = Instant::now();
        pi_exits(&mut terminal, now);
        terminal
            .set_detected_agent_process_at(Agent::Pi, now + std::time::Duration::from_millis(5));
        terminal.set_pane_process_exit_at(true, now + GRACE / 2);
        assert!(
            terminal
                .current_session_identity_for_persistence()
                .is_none(),
            "the new process is not the one that exited"
        );
    }

    #[test]
    fn an_older_agent_observation_does_not_discard_the_candidate() {
        let mut terminal = running_terminal();
        let session = terminal.current_session_identity_for_persistence();
        // clock-io-ok: synthetic detector tick times.
        let now = Instant::now() + std::time::Duration::from_secs(1);
        pi_exits(&mut terminal, now);
        terminal
            .set_detected_agent_process_at(Agent::Pi, now - std::time::Duration::from_millis(5));
        terminal.set_pane_process_exit_at(true, now + GRACE / 2);
        assert_eq!(terminal.current_session_identity_for_persistence(), session);
    }

    #[test]
    fn a_selection_after_the_release_discards_the_candidate() {
        let mut terminal = running_terminal();
        // clock-io-ok: synthetic detector tick times.
        let now = Instant::now();
        pi_exits(&mut terminal, now);
        let replacement = PersistedAgentSession::new(
            shepr_agent::AgentSource::parse("shepr:pi").expect("bundled test source"),
            AgentSessionRef::id("replacement").expect("replacement identity"),
        )
        .expect("official identity");
        terminal.set_persisted_agent_session(replacement.clone());
        // The selection is cleared again; the released identity must not
        // come back in its place.
        terminal.apply_source_effect(AuthorityEffect::Keep, None);
        terminal.set_pane_process_exit_at(true, now + GRACE / 2);
        assert!(
            terminal
                .current_session_identity_for_persistence()
                .is_none()
        );
    }

    #[test]
    fn a_dying_agents_late_session_start_leaves_no_ghost_authority() {
        let mut terminal = running_terminal();
        // clock-io-ok: synthetic detector tick times.
        let now = Instant::now();
        pi_exits(&mut terminal, now);
        // Pi's own `New` reaches the server after its exit was applied.
        terminal.set_agent_session_ref_for_session_start(
            "shepr:pi",
            Some(AgentSessionRef::id("late-new").expect("session id")),
            Some(99),
            Some("new"),
            now + Duration::from_millis(1),
        );
        assert!(terminal.hook_authority.is_none());
        assert!(terminal.effective_agent().is_none());
        assert_eq!(terminal.state, AgentState::Unknown);
    }

    #[test]
    fn a_signal_shutdown_adopts_a_candidate_on_either_side_of_the_signal() {
        // (signal before the release, distance from it, adopted)
        for (before, distance, adopted) in [
            (true, GRACE / 2, true),
            (false, GRACE / 2, true),
            (false, GRACE * 2, false),
            (true, GRACE * 2, false),
        ] {
            let mut terminal = running_terminal();
            let session = terminal.current_session_identity_for_persistence();
            // clock-io-ok: synthetic detector and signal times.
            let now = Instant::now() + std::time::Duration::from_secs(10);
            pi_exits(&mut terminal, now);
            let signaled_at = if before {
                now - distance
            } else {
                now + distance
            };
            let case = format!("before={before} distance={distance:?}");
            assert_eq!(
                terminal.adopt_checkpoint_candidate_for_shutdown(signaled_at),
                adopted,
                "{case}"
            );
            let expected = if adopted { session } else { None };
            assert_eq!(
                terminal.current_session_identity_for_persistence(),
                expected,
                "{case}"
            );
        }
    }

    fn official_session(agent: &str, id: &str) -> PersistedAgentSession {
        PersistedAgentSession::new(
            shepr_agent::AgentSource::parse(&format!("shepr:{agent}"))
                .expect("bundled test source"),
            AgentSessionRef::id(id).expect("session id"),
        )
        .expect("official session")
    }

    #[test]
    fn a_sessionless_authority_clear_keeps_the_persisted_identity() {
        let mut terminal = AgentOwnership::new();
        // clock-io-ok: synthetic observation and report times.
        let now = Instant::now();
        terminal.set_detected_agent_process_at(Agent::Claude, now);
        let persisted = official_session("pi", "kept");
        terminal.set_persisted_agent_session(persisted.clone());
        terminal.seed_hook_authority_for_test(Some(HookAuthority {
            origin: ReportOrigin::parse("shepr:claude").expect("fixture origin"),
            state: AgentState::Working,
            reported_at: now,
            session_ref: None,
        }));
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Idle,
            false,
            false,
            now + std::time::Duration::from_millis(1),
        );
        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.persisted_agent_session(), Some(&persisted));
    }

    #[test]
    fn an_authority_clear_keeps_the_detected_agents_own_identity() {
        let mut terminal = AgentOwnership::new();
        // clock-io-ok: synthetic observation and report times.
        let now = Instant::now();
        terminal.set_detected_agent_process_at(Agent::Claude, now);
        let pi = official_session("pi", "pi-session");
        terminal.set_persisted_agent_session(pi.clone());
        terminal.seed_hook_authority_for_test(Some(HookAuthority {
            origin: ReportOrigin::parse("shepr:claude").expect("fixture origin"),
            state: AgentState::Working,
            reported_at: now,
            session_ref: Some(AgentSessionRef::id("claude-session").expect("session id")),
        }));
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Pi),
            AgentState::Idle,
            false,
            false,
            now + std::time::Duration::from_millis(1),
        );
        assert!(terminal.hook_authority.is_none());
        assert_eq!(terminal.persisted_agent_session(), Some(&pi));
    }

    #[test]
    fn an_authority_clear_away_from_its_agent_keeps_its_session() {
        let mut terminal = AgentOwnership::new();
        // clock-io-ok: synthetic observation and report times.
        let now = Instant::now();
        terminal.set_detected_agent_process_at(Agent::Claude, now);
        terminal.set_persisted_agent_session(official_session("claude", "older"));
        terminal.seed_hook_authority_for_test(Some(HookAuthority {
            origin: ReportOrigin::parse("shepr:claude").expect("fixture origin"),
            state: AgentState::Working,
            reported_at: now,
            session_ref: Some(AgentSessionRef::id("current").expect("session id")),
        }));
        terminal.set_detected_state_with_screen_signals_at(
            Some(Agent::Codex),
            AgentState::Idle,
            false,
            false,
            now + std::time::Duration::from_millis(1),
        );
        assert!(terminal.hook_authority.is_none());
        assert_eq!(
            terminal.persisted_agent_session(),
            Some(&official_session("claude", "current"))
        );
    }

    #[test]
    fn ordinary_pane_exit_clears_resume_identity() {
        let mut terminal = running_terminal();
        // clock-io-ok: synthetic exit time for the transition under test.
        let now = Instant::now();
        let mutation = terminal.set_pane_process_exit_at(false, now);
        assert!(mutation.session_ref_changed);
        assert!(
            terminal
                .current_session_identity_for_persistence()
                .is_none()
        );
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod behaviour_tests;
