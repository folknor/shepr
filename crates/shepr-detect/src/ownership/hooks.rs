use super::*;

/// A report's description, taken before arbitration consumes its parts.
struct UnappliedHookReportDraft {
    origin: ReportOrigin,
    kind: HookReportKind,
    seq: Option<u64>,
    session_ref: Option<shepr_agent::resume::AgentSessionRef>,
    received: HookClockSample,
}

impl AgentOwnership {
    pub fn set_hook_report_at(
        &mut self,
        origin: ReportOrigin,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        sample: HookClockSample,
    ) -> Option<AgentOwnershipMutation> {
        self.transition_hook_event(HookEvent::Report {
            origin,
            state,
            session_ref,
            seq,
            sample,
        })
    }

    pub fn report_hook_outcome_at(
        &mut self,
        origin: ReportOrigin,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        sample: HookClockSample,
    ) -> HookOutcome {
        let outcome = self.admit_state_report(origin, state, session_ref, seq, sample);
        self.check_hook_invariants();
        outcome
    }

    /// A state report through arbitration, with its outcome recorded.
    pub(super) fn admit_state_report(
        &mut self,
        origin: ReportOrigin,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        sample: HookClockSample,
    ) -> HookOutcome {
        let report = UnappliedHookReportDraft {
            origin,
            kind: HookReportKind::State(state),
            seq,
            session_ref: session_ref.clone(),
            received: sample,
        };
        let outcome = self.transition_report(origin, state, session_ref, seq, sample);
        self.record_hook_outcome(report, &outcome);
        outcome
    }

    /// A session start report through arbitration, with its outcome recorded.
    pub(super) fn admit_session_start(
        &mut self,
        origin: &ReportOrigin,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        session_start_source: ReportedSessionStart,
        sample: HookClockSample,
    ) -> HookOutcome {
        let report = UnappliedHookReportDraft {
            origin: *origin,
            kind: HookReportKind::SessionStart(session_start_source),
            seq,
            session_ref: session_ref.clone(),
            received: sample,
        };
        let outcome = self.transition_start(origin, session_ref, seq, session_start_source, sample);
        self.record_hook_outcome(report, &outcome);
        outcome
    }

    pub fn last_unapplied_hook_report(&self) -> Option<&UnappliedHookReport> {
        self.last_unapplied_hook_report.as_ref()
    }

    /// An unapplied outcome replaces the record; an applied one clears a
    /// record of the same source, whose report the new one supersedes.
    fn record_hook_outcome(&mut self, report: UnappliedHookReportDraft, outcome: &HookOutcome) {
        let disposition = match outcome {
            HookOutcome::Applied(_) => {
                if self
                    .last_unapplied_hook_report
                    .as_ref()
                    .is_some_and(|last| last.origin.source() == report.origin.source())
                {
                    self.last_unapplied_hook_report = None;
                }
                return;
            }
            HookOutcome::Parked => {
                UnappliedHookDisposition::Parked(ParkedHookAwaiting::SessionStart)
            }
            HookOutcome::Rejected(reason) => UnappliedHookDisposition::Rejected(*reason),
        };
        self.last_unapplied_hook_report = Some(UnappliedHookReport {
            origin: report.origin,
            kind: report.kind,
            seq: report.seq,
            session_ref: report.session_ref,
            received: report.received,
            disposition,
        });
    }

    pub(super) fn reset_history(&mut self) {
        self.history = HookHistory::default();
        if self
            .last_unapplied_hook_report
            .as_ref()
            .is_some_and(|last| matches!(last.disposition, UnappliedHookDisposition::Parked(_)))
        {
            self.last_unapplied_hook_report = None;
        }
    }

    pub fn current_session_identity_for_persistence(
        &self,
    ) -> Option<shepr_agent::resume::PersistedAgentSession> {
        self.reported_session()
            .or_else(|| self.restore_seed.clone())
    }

    /// Only a live report can confirm a conversation for drive. The
    /// provisional resume seed is useful solely for recovery.
    pub fn reported_session(&self) -> Option<shepr_agent::resume::PersistedAgentSession> {
        if let Some(authority) = self.hook_authority.as_ref()
            && let Some(session_ref) = authority.session_ref.as_ref()
            && let Some(session) = authority.origin.session(session_ref.clone())
        {
            return Some(session);
        }
        self.persisted_agent_session.clone()
    }
}

#[cfg(test)]
impl AgentOwnership {
    /// Convenience seam for fixtures, taking the source as a string. The event
    /// reducer uses the typed report entry point.
    pub fn set_hook_authority_at(
        &mut self,
        source: &str,
        state: AgentState,
        session_ref: Option<shepr_agent::resume::AgentSessionRef>,
        seq: Option<u64>,
        sample: impl Into<HookClockSample>,
    ) -> Option<AgentOwnershipMutation> {
        self.set_hook_report_at(
            ReportOrigin::parse(source).ok()?,
            state,
            session_ref,
            seq,
            sample.into(),
        )
    }
}
