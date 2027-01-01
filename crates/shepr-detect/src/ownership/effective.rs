use super::*;

impl AgentOwnership {
    /// A replacement can keep the same state. A change of source alone
    /// affects diagnostics and detector pause, but emits no state change.
    pub(super) fn mutation_since(
        &self,
        before: lifecycle::EffectiveRow,
        session: Option<shepr_agent::resume::PersistedAgentSession>,
        agent_released: bool,
    ) -> AgentOwnershipMutation {
        let after = self.effective_row();
        AgentOwnershipMutation {
            effective_state_change: (before.agent != after.agent || before.state != after.state)
                .then_some(EffectiveStateChange {
                    previous_state: before.state,
                    state: after.state,
                }),
            session_ref_changed: session != self.current_session_identity_for_persistence(),
            agent_released,
        }
    }

    pub fn has_agent(&self) -> bool {
        self.effective_agent().is_some()
    }
}

impl AgentOwnership {
    pub fn state(&self) -> AgentState {
        self.effective_row().state
    }
    pub fn detected_agent(&self) -> Option<Agent> {
        self.detected_agent
    }
    pub fn fallback_state(&self) -> AgentState {
        self.fallback.map_or(AgentState::Unknown, |f| f.verdict.state())
    }
    pub fn state_owner(&self) -> EffectiveStateSource {
        self.effective_row().source
    }
    pub fn last_agent_state_change_seq(&self) -> Option<shepr_agent::StateChangeSeq> {
        self.last_agent_state_change_seq
    }
    pub fn record_agent_state_change_seq(&mut self, seq: shepr_agent::StateChangeSeq) {
        self.last_agent_state_change_seq = Some(seq);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_reports_a_new_agent_even_when_both_states_are_unknown() {
        let mut ownership = AgentOwnership::new();
        let now = Instant::now();
        ownership.change_owner(None, Some(Agent::Codex), 1, false, now);
        let mutation =
            ownership.change_owner(Some(Agent::Codex), Some(Agent::Claude), 2, false, now);
        assert!(mutation.agent_released);
        assert_eq!(ownership.effective_agent(), Some(Agent::Claude));
        assert_eq!(
            mutation.effective_state_change,
            Some(EffectiveStateChange {
                previous_state: AgentState::Unknown,
                state: AgentState::Unknown,
            })
        );
    }

    #[test]
    fn an_equal_state_hook_records_the_winning_source() {
        let mut ownership = AgentOwnership::new();
        let now = Instant::now();
        ownership.observe_screen_at(
            Some(Agent::Codex),
            Detection::Idle { visible: false },
            now,
        );
        assert_eq!(ownership.state_owner(), EffectiveStateSource::Screen);
        let session = shepr_agent::resume::AgentSessionRef::id("session").expect("session ref");
        let mutation = ownership
            .set_hook_authority_at("shepr:codex", AgentState::Idle, Some(session), None, now)
            .expect("partial-state hook report");
        assert_eq!(mutation.effective_state_change, None);
        assert_eq!(ownership.state_owner(), EffectiveStateSource::Hook);
        assert_eq!(ownership.state(), AgentState::Idle);
    }

    #[test]
    fn equal_state_authority_changes_still_move_the_detector_pause() {
        let mut ownership = AgentOwnership::new();
        let now = Instant::now();
        ownership.observe_screen_at(
            Some(Agent::Omp),
            Detection::Idle { visible: false },
            now,
        );
        // Only a full-lifecycle source (Omp, not Codex) pauses detection, and
        // it owns the state only once a session anchors it.
        let session = shepr_agent::resume::AgentSessionRef::id("session").expect("session ref");
        ownership.set_persisted_agent_session(
            shepr_agent::resume::PersistedAgentSession::new(
                shepr_agent::AgentSource::parse("shepr:omp").expect("bundled test source"),
                session.clone(),
            )
            .expect("persisted session"),
        );
        let mutation = ownership
            .set_hook_authority_at("shepr:omp", AgentState::Idle, Some(session), None, now)
            .expect("full lifecycle report");
        assert_eq!(mutation.effective_state_change, None);
        assert_eq!(
            ownership.state_owner(),
            EffectiveStateSource::FullLifecycleHook
        );
        assert!(ownership.full_lifecycle_hook_authority_active());
        ownership.set_pane_process_exit_at(false, now);
        assert_eq!(ownership.state_owner(), EffectiveStateSource::ProcessExit);
        assert!(!ownership.full_lifecycle_hook_authority_active());
    }
}
