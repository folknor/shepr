use super::*;

impl AgentOwnership {
    pub(in crate::ownership) fn transition_start(
        &mut self,
        origin: &ReportOrigin,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        session_start_source: ReportedSessionStart,
        sample: impl Into<HookClockSample>,
    ) -> HookOutcome {
        let sample = sample.into();
        let Some(session_ref) = session_ref else {
            return HookOutcome::Rejected(HookRejection::MissingSession);
        };
        // The reducer validates references even for non-API callers.
        let Some(persisted_session) = origin.session(session_ref.clone()) else {
            return HookOutcome::Rejected(HookRejection::InvalidSession);
        };

        if let Err(reason) = self.check_origin(origin) {
            return HookOutcome::Rejected(reason);
        }
        let present = self.detected_agent == Some(origin.agent());
        let selection = Self::is_unsequenced_selection(origin, session_start_source, seq);
        let known = matches!(session_start_source, ReportedSessionStart::Known(_));
        let previous_session = self.current_session_identity_for_persistence();
        let changed = previous_session.as_ref() != Some(&persisted_session);
        if origin.is_full_lifecycle() {
            if !present {
                return HookOutcome::Rejected(HookRejection::ProcessRequired);
            }
            if !selection
                && (previous_session.is_none() || (changed && self.restore_seed.is_some()))
            {
                if !known {
                    return HookOutcome::Rejected(HookRejection::UnrecognizedStart);
                }
                if seq.is_none() {
                    return HookOutcome::Rejected(HookRejection::MissingSequence);
                }
            }
        }
        let replacement = origin.allows_session_replacement(session_start_source)
            || (self.restore_seed.is_some() && known);
        if changed && previous_session.is_some() {
            if !replacement {
                return HookOutcome::Rejected(HookRejection::ReplacedSession);
            }
            if !present
                && origin.agent().descriptor().integration.is_some_and(|i| {
                    i.capability == shepr_agent::IntegrationCapability::IdentityOnly
                })
            {
                return HookOutcome::Rejected(HookRejection::ProcessRequired);
            }
        }
        if !selection && !self.history.order_allows(seq, sample) {
            return HookOutcome::Rejected(HookRejection::OutOfOrder);
        }

        let previous_agent = self.effective_agent();
        let previous_state = self.state;
        if selection && changed {
            self.history.sequence = None;
        } else if let Some(value) = seq {
            self.history.sequence = Some(HookSequence::new(value, sample));
        }
        if origin.is_full_lifecycle() {
            self.history.retired.retain(|old| old != &session_ref);
            if changed
                && let Some(old) = self
                    .hook_authority
                    .as_ref()
                    .and_then(|a| a.session_ref.clone())
            {
                self.history.retire(old);
            }
        }

        // A state may overtake its own start. Every committed selection
        // consumes the slot, so a later return cannot revive older state.
        let pending = self.history.pending.take().filter(|pending| {
            pending.authority.session_ref.as_ref() == Some(&session_ref)
                && seq.is_none_or(|value| pending.sequence.value > value)
        });
        let effect = if let Some(pending) = pending {
            self.history.sequence = Some(pending.sequence);
            AuthorityEffect::Set(pending.authority)
        } else if changed {
            AuthorityEffect::Clear
        } else {
            AuthorityEffect::Keep
        };
        self.apply_source_effect(effect, Some(persisted_session));
        self.checkpoint_candidate = None;
        HookOutcome::Applied(AgentOwnershipMutation {
            effective_state_change: self.recompute_effective_state(previous_agent, previous_state),
            session_ref_changed: changed,
            agent_released: false,
        })
    }
}
