use super::*;

impl AgentOwnership {
    pub(in crate::ownership) fn transition_report(
        &mut self,
        origin: ReportOrigin,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        sample: HookClockSample,
    ) -> HookOutcome {
        let now = sample.monotonic;
        // All official session-only integrations use the same admission path.
        // A state report may contribute its session, but never state authority.
        if !origin.authority_class().admits_state_report() {
            return self.transition_start(
                &origin,
                session_ref,
                seq,
                ReportedSessionStart::Omitted,
                sample,
            );
        }
        let policy = origin.agent().descriptor().hook_session_policy();
        // Preserve the stricter session contract enforced by bundled hook assets.
        if policy.state_requires_session_ref && session_ref.is_none() {
            return HookOutcome::Rejected(HookRejection::MissingSession);
        }
        if let Some(session_ref) = session_ref.as_ref()
            && origin.session(session_ref.clone()).is_none()
        {
            return HookOutcome::Rejected(HookRejection::InvalidSession);
        }

        if let Err(reason) = self.check_origin(&origin) {
            return HookOutcome::Rejected(reason);
        }
        let previous_session = self.current_session_identity_for_persistence();
        let current = previous_session
            .as_ref()
            .map(shepr_agent::resume::PersistedAgentSession::session_ref);
        let session_ref = session_ref.or_else(|| current.cloned());
        let differs = current.is_some() && current != session_ref.as_ref();
        if policy.state_requires_current_session && differs {
            return HookOutcome::Rejected(HookRejection::ReplacedSession);
        }
        let authority = HookAuthority {
            origin,
            state,
            reported_at: now,
            session_ref,
        };
        if origin.is_full_lifecycle() {
            let Some(incoming) = authority.session_ref.as_ref() else {
                return HookOutcome::Rejected(HookRejection::MissingSession);
            };
            if self.history.retired.contains(incoming) {
                return HookOutcome::Rejected(HookRejection::RetiredSession);
            }
            if differs && self.restore_seed.is_none() {
                return HookOutcome::Rejected(HookRejection::CrossTalk);
            }
            // The process is attributed. Its state still needs a session
            // start unless this identity is already anchored.
            if current.is_none() || differs {
                let Some(value) = seq else {
                    return HookOutcome::Rejected(HookRejection::MissingSequence);
                };
                if !self.history.order_allows(seq, sample)
                    || self
                        .history
                        .pending
                        .as_ref()
                        .is_some_and(|p| p.sequence.supersedes(value, now, sample.wall))
                {
                    return HookOutcome::Rejected(HookRejection::OutOfOrder);
                }
                self.history.pending = Some(PendingState {
                    authority,
                    sequence: HookSequence::new(value, sample),
                });
                return HookOutcome::Parked;
            }
        }
        if !self.history.order_allows(seq, sample) {
            return HookOutcome::Rejected(HookRejection::OutOfOrder);
        }
        let previous_agent = self.effective_agent();
        let previous_state = self.state;
        self.history.pending = None;
        self.history.sequence = seq.map(|value| HookSequence::new(value, sample));
        self.apply_source_effect(AuthorityEffect::Set(authority), None);
        // A committed report naming a session (its own or one inherited
        // above) is a selection, even of the same identity again.
        if self
            .hook_authority
            .as_ref()
            .is_some_and(|authority| authority.session_ref.is_some())
        {
            self.checkpoint_candidate = None;
        }
        let current_session = self.current_session_identity_for_persistence();
        let effective_state_change = self.recompute_effective_state(previous_agent, previous_state);
        HookOutcome::Applied(AgentOwnershipMutation {
            effective_state_change,
            session_ref_changed: previous_session != current_session,
            agent_released: false,
        })
    }
}
