use super::schedule::{ProbeFinding, ProbeScheduleDecision};
use super::state::{DetectorState, TickContext};
use crate::limits::{
    AGENT_STARTUP_GRACE_WINDOW, PROCESS_ACQUISITION_FAST_RECHECK, PROCESS_RECHECK_ACTIVE_AGENT,
    PROCESS_RECHECK_IDENTIFIED, PROCESS_RECHECK_NO_AGENT,
};
use crate::pane::{OwnerObservation, owner::ProbeResult};
use shepr_agent::Agent;
use shepr_detect::Detection;
use shepr_platform::Pgid;

// A relaunch's session start can reach the server before the probe that sees
// the new process group. Ownership holds such a start until this module
// reports the old process's exit and then the replacement's presence, each
// within a window of the one before.
// Loss opens acquisition even within one group. Allow one tick of
// scheduling slack beyond the fast recheck.
const _: () = assert!(
    shepr_detect::ownership::REPLACEMENT_START_EXIT_WINDOW.as_millis()
        >= PROCESS_RECHECK_IDENTIFIED.as_millis() + PROCESS_RECHECK_ACTIVE_AGENT.as_millis()
);
const _: () = assert!(
    shepr_detect::ownership::REPLACEMENT_START_PRESENCE_GAP.as_millis()
        >= PROCESS_ACQUISITION_FAST_RECHECK.as_millis() + PROCESS_RECHECK_NO_AGENT.as_millis()
);

pub(in crate::pane) struct AgentProcessChange {
    pub(in crate::pane) previous_agent: Option<Agent>,
    pub(in crate::pane) agent: Option<Agent>,
    pub(in crate::pane) process_name: Option<String>,
    pub(in crate::pane) process_group_id: Option<Pgid>,
    pub(in crate::pane) observation: OwnerObservation,
}

impl DetectorState {
    pub(super) fn observe_process_probe(
        &mut self,
        tick: &TickContext,
        probe: ProbeResult,
        schedule: ProbeScheduleDecision,
    ) -> Option<AgentProcessChange> {
        let previous_agent = self.current_agent();
        let observation = probe.observation;
        let agent = observation.owner.map(|o| o.agent);
        let changed = self.tenure != observation.tenure;
        self.scheduler.probe_completed(
            tick,
            schedule,
            ProbeFinding {
                probed_process_group: probe.group,
                identified_agent: agent,
                uncertain: probe.uncertain,
                changed,
            },
        );
        if !changed {
            return None;
        }
        self.tenure = observation.tenure;
        self.agent = agent;
        self.pending_idle.clear();
        self.last_screen_scan_detection_content_seq = None;
        self.last_screen_detection = None;
        self.agent_absence_hold_until = None;
        self.agent_startup_grace_until = agent.map(|_| tick.now + AGENT_STARTUP_GRACE_WINDOW);
        self.last_published = self.last_published.map(|_| Detection::Unknown);
        self.last_visible_signal_refresh = None;
        Some(AgentProcessChange {
            previous_agent,
            agent,
            process_name: probe.name,
            process_group_id: probe.group,
            observation,
        })
    }
}
