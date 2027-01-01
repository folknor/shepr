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
        observation: Observation,
        now: Instant,
    ) -> AgentOwnershipMutation {
        let exit = matches!(observation, Observation::Exit(_));
        if self.pane_ended
            || self.detector_observed_at.is_some_and(|at| now < at)
            || self
                .process_evidence
                .exit()
                .is_some_and(|last| now < last.observed_at || (exit && now == last.observed_at))
        {
            return AgentOwnershipMutation::default();
        }
        // Hooks invalidate screen evidence, not process evidence.
        if !exit && self.fallback.is_some_and(|f| now < f.observed_at) {
            self.detector_observed_at = Some(now);
            return AgentOwnershipMutation::default();
        }
        let before = self.effective_row();
        let session = self.current_session_identity_for_persistence();
        self.observe_detection(observation, now, session.as_ref());
        let released = exit && before.agent.is_some();
        self.mutation_since(&before, session.as_ref(), released)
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
        let before = self.effective_row();
        let session = self.current_session_identity_for_persistence();
        if let Some(old) = previous {
            // Release against the old identity at the observation time before
            // clearing it or installing even a same-agent successor.
            self.observe_detection(Observation::Exit(old), now, session.as_ref());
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
            self.observe_detection(Observation::Presence(new), now, None);
        }
        self.check_hook_invariants();
        self.mutation_since(&before, session.as_ref(), previous.is_some())
    }

    fn observe_detection(
        &mut self,
        observation: Observation,
        now: Instant,
        previous_session: Option<&shepr_agent::resume::PersistedAgentSession>,
    ) {
        self.detector_observed_at = Some(now);
        let agent = observation.agent();
        self.transition_detection(observation, now);
        if matches!(observation, Observation::Exit(_)) {
            if let Some(identity) = previous_session
                && self.current_session_identity_for_persistence().is_none()
            {
                self.checkpoint_candidate = Some(CheckpointCandidate {
                    identity: identity.clone(),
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
    }

    fn transition_detection(&mut self, observation: Observation, now: Instant) {
        let agent = observation.agent();
        let previous_detected_agent = self.detected_agent;
        if !matches!(observation, Observation::Exit(_))
            && self.full_lifecycle_hook_authority_active()
            && !self.hook_authority_conflicts_with_detected_agent(agent)
        {
            return;
        }
        self.detected_agent = agent;
        self.set_fallback(observation.verdict(), now);
        if let Observation::Exit(exited) = observation {
            self.process_evidence = AgentProcessEvidence::Exited(RecentAgentProcessExit {
                agent: exited,
                observed_at: now,
            });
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
        } else if agent.is_some() {
            self.process_evidence = AgentProcessEvidence::Available;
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
        let before = self.effective_row();
        // A pane's own death is never a candidate: it is resolved here.
        let candidate = self.checkpoint_candidate.take();
        self.pane_ended = true;
        if let Some(agent) = before.agent.or(self.detected_agent) {
            self.transition_detection(Observation::Exit(agent), now);
        } else {
            // A shell can die without ever having an agent to release.
            self.set_fallback(Detection::Idle { visible: false }, now);
            self.reset_history();
        }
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
        let released = before.agent.is_some();
        self.mutation_since(&before, previous_session.as_ref(), released)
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
