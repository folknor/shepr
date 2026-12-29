use super::*;

impl AgentOwnership {
    /// A detector observation. An agent's exit releases at once: the pane
    /// shows no agent the moment its process is gone, and nothing has to
    /// guess who owns the pane while a release waits. When the release
    /// removes the pane's resume identity, that identity is kept aside as the
    /// checkpoint candidate (see `CheckpointCandidate`); a later genuine
    /// release replaces it. Newer accepted evidence of an agent process
    /// discards it, since that process is not the one that exited.
    pub(super) fn transition_detector_observation(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        process_exited: bool,
        now: Instant,
    ) -> AgentOwnershipMutation {
        self.observe_detection(
            agent,
            fallback_state,
            visible_blocker,
            process_exited,
            now,
            false,
        )
    }

    /// The caller has ordered this change by runtime and revision. Process
    /// loss and replacement can share a timestamp, even for the same agent.
    /// Keep screen watermarks out of that decision.
    pub fn change_owner(
        &mut self,
        previous: Option<Agent>,
        next: Option<Agent>,
        tenure: u64,
        skipped_successor: bool,
        now: Instant,
    ) -> AgentOwnershipMutation {
        if self.pane_ended {
            return AgentOwnershipMutation::default();
        }
        let before = self.current_session_identity_for_persistence();
        let agent = self.effective_agent();
        let state = self.state;
        if let Some(old) = previous {
            self.observe_detection(Some(old), AgentState::Idle, false, true, now, true);
            self.detected_agent = None;
        } else {
            self.reset_history();
        }
        if next.is_some() || skipped_successor {
            self.checkpoint_candidate = None;
            // The first matching owner may have inherited this session or
            // started fresh before identification. Keep the seed provisional
            // until that owner confirms or supersedes it.
            self.restore_seed = self
                .restore_seed
                .take()
                .filter(|seed| tenure == 1 && Some(seed.agent()) == next);
        }
        if let Some(new) = next {
            self.hook_authority = None;
            self.persisted_agent_session = None;
            self.observe_detection(Some(new), AgentState::Unknown, false, false, now, true);
        }
        self.check_hook_invariants();
        AgentOwnershipMutation {
            effective_state_change: self.recompute_effective_state(agent, state),
            session_ref_changed: before != self.current_session_identity_for_persistence(),
            agent_released: previous.is_some(),
        }
    }

    fn observe_detection(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        process_exited: bool,
        now: Instant,
        ordered: bool,
    ) -> AgentOwnershipMutation {
        if self.pane_ended
            || (!ordered
                && (self
                    .detector_observed_at
                    .is_some_and(|observed_at| now < observed_at)
                    || self.process_evidence.exit().is_some_and(|exit| {
                        now < exit.observed_at || (process_exited && now == exit.observed_at)
                    })))
        {
            return AgentOwnershipMutation::default();
        }
        // Hooks invalidate screen evidence, not process evidence. An exit
        // sampled before activation still releases that process; only a newer
        // detector observation can supersede it. The mux publishes it once.
        self.detector_observed_at = Some(now);
        if !ordered
            && !process_exited
            && self
                .fallback_observed_at
                .is_some_and(|observed_at| now < observed_at)
        {
            return AgentOwnershipMutation::default();
        }
        let previous_session = self.current_session_identity_for_persistence();
        let mutation =
            self.transition_detection(agent, fallback_state, visible_blocker, process_exited, now);
        if process_exited {
            if let Some(identity) = previous_session
                && self.current_session_identity_for_persistence().is_none()
            {
                self.checkpoint_candidate = Some(CheckpointCandidate {
                    identity,
                    observed_at: now,
                });
            }
        } else if agent.is_some()
            && self.detected_agent == agent
            && self
                .checkpoint_candidate
                .as_ref()
                .is_some_and(|candidate| candidate.observed_at < now)
        {
            self.checkpoint_candidate = None;
        }
        mutation
    }

    pub(super) fn transition_detection(
        &mut self,
        agent: Option<Agent>,
        fallback_state: AgentState,
        visible_blocker: bool,
        process_exited: bool,
        now: Instant,
    ) -> AgentOwnershipMutation {
        let previous_agent = self.effective_agent();
        let previous_state = self.state;
        let previous_detected_agent = self.detected_agent;
        let previous_session = self.current_session_identity_for_persistence();
        let agent_released = process_exited && previous_agent.is_some();
        if self.should_ignore_detected_state_under_full_lifecycle_hook(agent, process_exited) {
            return AgentOwnershipMutation {
                effective_state_change: self
                    .recompute_effective_state(previous_agent, previous_state),
                session_ref_changed: previous_session
                    != self.current_session_identity_for_persistence(),
                agent_released: false,
            };
        }
        self.detected_agent = agent;
        self.fallback_state = fallback_state;
        self.fallback_visible_blocker = visible_blocker && fallback_state == AgentState::Blocked;
        // An exit may be older than the activation watermark (see
        // `transition_detector_observation`); it must not move that watermark
        // back and readmit screen verdicts from before the activation.
        self.fallback_observed_at = self.fallback_observed_at.max(Some(now));
        if process_exited {
            if let Some(agent) = agent {
                self.process_evidence = AgentProcessEvidence::Exited(RecentAgentProcessExit {
                    agent,
                    observed_at: now,
                });
            }
        } else if agent.is_some() {
            self.process_evidence = AgentProcessEvidence::Available;
        }
        if process_exited {
            self.reset_history();
            if self
                .restore_seed
                .as_ref()
                .is_some_and(|seed| Some(seed.agent()) == agent)
            {
                self.restore_seed = None;
            }
            if self
                .hook_authority
                .as_ref()
                .is_some_and(|authority| Some(authority.origin.agent()) == agent)
            {
                self.apply_source_effect(
                    AuthorityEffect::Clear,
                    self.persisted_agent_session.clone(),
                );
            }
            if self
                .persisted_agent_session
                .as_ref()
                .is_some_and(|session| Some(session.agent()) == agent)
            {
                // An exit under a live shell clears the completed agent. Pane
                // death retains the pre-release identity when interrupted.
                self.apply_source_effect(AuthorityEffect::Keep, None);
            }
        }
        if self.hook_authority_not_newer_than(now)
            && (self.hook_authority_conflicts_with_detected_agent(agent)
                || (previous_detected_agent.is_some()
                    && agent != previous_detected_agent
                    && self.hook_authority.as_ref().is_some_and(|authority| {
                        Some(authority.origin.agent()) == previous_detected_agent
                    })))
        {
            let durable_session = match &self.persisted_agent_session {
                Some(persisted) if agent == Some(persisted.agent()) => Some(persisted.clone()),
                persisted => {
                    self.hook_authority
                        .as_ref()
                        .and_then(|authority| {
                            authority.session_ref.as_ref().and_then(|session_ref| {
                                authority.origin.session(session_ref.clone())
                            })
                        })
                        .or_else(|| persisted.clone())
                }
            };
            self.apply_source_effect(AuthorityEffect::Clear, durable_session);
        }
        let effective_state_change = self.recompute_effective_state(previous_agent, previous_state);
        AgentOwnershipMutation {
            effective_state_change,
            session_ref_changed: previous_session
                != self.current_session_identity_for_persistence(),
            agent_released,
        }
    }

    pub(super) fn transition_pane_exit(
        &mut self,
        needs_checkpoint: bool,
        now: Instant,
    ) -> AgentOwnershipMutation {
        if self.pane_ended {
            return AgentOwnershipMutation::default();
        }
        let previous_session = self.current_session_identity_for_persistence();
        let agent = self.effective_agent().or(self.detected_agent);
        // A pane's own death is never a candidate: it is resolved here.
        let candidate = self.checkpoint_candidate.take();
        self.pane_ended = true;
        let mut mutation = self.transition_detection(agent, AgentState::Idle, false, true, now);
        if needs_checkpoint {
            // What the pane held when it died; failing that, an identity a
            // detector release removed just before, as a group kill that took
            // the agent first leaves it. The pane is gone once its checkpoint
            // settles, so writing it back into the slot only feeds that
            // checkpoint, and it changes the saved identity, which marks the
            // session dirty so an older checkpoint cannot settle this exit.
            let identity = previous_session.clone().or_else(|| {
                candidate
                    .filter(|candidate| {
                        candidate.qualifies(CheckpointContext::PaneEnding { ended_at: now })
                    })
                    .map(|candidate| candidate.identity)
            });
            self.apply_source_effect(AuthorityEffect::Keep, identity);
        }
        mutation.session_ref_changed =
            previous_session != self.current_session_identity_for_persistence();
        mutation
    }

    /// The final save after a termination signal: pane deaths are no longer
    /// processed, so a pane whose agent a detector release took within the
    /// grace of the signal, on either side of it, has its removed identity
    /// written back for that save. Returns whether the saved identity changed.
    pub fn adopt_checkpoint_candidate_for_shutdown(&mut self, signaled_at: Instant) -> bool {
        if self.current_session_identity_for_persistence().is_some() {
            return false;
        }
        let Some(candidate) = self.checkpoint_candidate.take().filter(|candidate| {
            candidate.qualifies(CheckpointContext::SignalShutdown { signaled_at })
        }) else {
            return false;
        };
        self.apply_source_effect(AuthorityEffect::Keep, Some(candidate.identity));
        true
    }
}

impl CheckpointCandidate {
    /// Whether `context` may turn this candidate back into the saved identity.
    /// Lifetime is judged against the recorded ending, never the time it is
    /// handled, so a qualifying ending delivered late still counts.
    fn qualifies(&self, context: CheckpointContext) -> bool {
        let grace = crate::limits::AGENT_PROCESS_EXIT_RELEASE_GRACE;
        match context {
            CheckpointContext::PaneEnding { ended_at } => {
                self.observed_at <= ended_at && ended_at.duration_since(self.observed_at) <= grace
            }
            // The release can land on either side of the signal: the agent
            // may die from the same kill a moment before or after the server
            // hears of it.
            CheckpointContext::SignalShutdown { signaled_at } => {
                self.observed_at.saturating_duration_since(signaled_at) <= grace
                    && signaled_at.saturating_duration_since(self.observed_at) <= grace
            }
        }
    }
}
