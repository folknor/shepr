//! One serial history of process observations per runtime. Only probers
//! take the outer lock. Readers copy the publication without waiting for I/O.

use crate::events::RuntimeGeneration;
use shepr_detect::pane_owner::{self, AgentProcess, Held, Owner};
use shepr_platform::{Pgid, Pid};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerObservation {
    pub runtime: RuntimeGeneration,
    pub revision: u64,
    pub tenure: u64,
    pub owner: Option<AgentProcess>,
    pub observed_at: Instant,
}

#[derive(Default, Clone, Copy)]
struct Publication {
    current: Option<OwnerObservation>,
    // A checkpoint must see a successor even if it too has already gone.
    latest_presence: Option<OwnerObservation>,
}

pub struct OwnerWatch {
    runtime: RuntimeGeneration,
    probe: Mutex<()>,
    published: Mutex<Publication>,
}

pub(super) struct Probe<'a> {
    watch: &'a OwnerWatch,
    _guard: MutexGuard<'a, ()>,
}

pub(super) struct ProbeResult {
    pub observation: OwnerObservation,
    pub group: Option<Pgid>,
    pub name: Option<String>,
    pub uncertain: bool,
}

impl OwnerWatch {
    pub(super) fn new(runtime: RuntimeGeneration) -> Self {
        Self {
            runtime,
            probe: Mutex::new(()),
            published: Mutex::default(),
        }
    }

    fn publication(&self) -> MutexGuard<'_, Publication> {
        self.published
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn current(&self) -> Option<OwnerObservation> {
        self.publication().current
    }

    pub fn latest_presence(&self) -> Option<OwnerObservation> {
        self.publication().latest_presence
    }

    pub(super) fn try_probe(&self) -> Option<Probe<'_>> {
        let guard = match self.probe.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return None,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
        };
        Some(Probe {
            watch: self,
            _guard: guard,
        })
    }
}

impl Probe<'_> {
    pub(super) fn detect(
        self,
        root: Pid,
        now: Instant,
        live: impl FnOnce() -> bool,
    ) -> Option<ProbeResult> {
        let held = self.watch.current().and_then(|o| o.owner);
        let evidence = pane_owner::observe(root, held, None);
        let resolution = evidence.resolve();
        let uncertain = matches!(resolution.owner, Owner::Undecided);
        let (owner, name) = match resolution.owner {
            Owner::Agent(c) => (Some(c.identity), Some(c.display_name.clone())),
            Owner::Undecided
                if matches!(resolution.held, Some(Held::Qualifies | Held::Undecided)) =>
            {
                (held, None)
            }
            Owner::NoAgent | Owner::Undecided => (None, None),
        };
        live().then(|| ProbeResult {
            observation: self.commit(owner, now),
            group: evidence.foreground(),
            name,
            uncertain,
        })
    }

    fn commit(self, owner: Option<AgentProcess>, observed_at: Instant) -> OwnerObservation {
        let mut published = self.watch.publication();
        let previous = published.current;
        let changed = previous.and_then(|o| o.owner) != owner;
        let observation = OwnerObservation {
            runtime: self.watch.runtime,
            revision: previous.map_or(0, |o| o.revision) + 1,
            tenure: previous.map_or(0, |o| o.tenure) + u64::from(changed),
            owner,
            observed_at,
        };
        if changed && owner.is_some() {
            published.latest_presence = Some(observation);
        }
        published.current = Some(observation);
        observation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_agent::Agent;
    use shepr_platform::ProcessInstance;

    #[test]
    fn a_stalled_probe_blocks_neither_readers_nor_another_pane() {
        let watch = OwnerWatch::new(RuntimeGeneration::alloc());
        let other = OwnerWatch::new(RuntimeGeneration::alloc());
        let held = watch.try_probe().expect("free");
        assert!(watch.try_probe().is_none());
        assert_eq!(watch.current(), None);
        other
            .try_probe()
            .expect("independent")
            .commit(None, Instant::now());
        drop(held);
        assert!(watch.try_probe().is_some());
    }

    #[test]
    fn checkpoint_catches_a_successor_that_has_already_left_without_consuming_its_exit() {
        use shepr_agent::resume::{AgentSessionRef, PersistedAgentSession};
        let session = PersistedAgentSession::new(
            shepr_agent::AgentSource::parse("shepr:codex").expect("source"),
            AgentSessionRef::id("first").expect("session id"),
        )
        .expect("session");
        let now = Instant::now();
        for release_delivered in [false, true] {
            let watch = OwnerWatch::new(RuntimeGeneration::alloc());
            let mut terminal = crate::terminal::TerminalState::new(
                shepr_core::absolute_path::AbsolutePath::new("/").expect("absolute"),
            );
            terminal.ownership_mut().seed_restore(session.clone());
            let record = |owner| watch.try_probe().expect("free").commit(owner, now);
            let agent = |start_ticks| {
                Some(AgentProcess {
                    agent: Agent::Codex,
                    process: ProcessInstance {
                        pid: Pid::new(23).expect("pid"),
                        start_ticks,
                    },
                })
            };
            terminal.observe_owner(record(agent(1)));
            assert_eq!(
                terminal.ownership().persisted_agent_session(),
                Some(&session)
            );
            let released = record(None);
            if release_delivered {
                terminal.observe_owner(released);
            }
            let successor = record(agent(2));
            let gone = record(None);
            terminal.observe_owner(watch.latest_presence().expect("presence"));
            assert_eq!(terminal.owner_observation(), Some(successor));
            assert!(
                !terminal
                    .ownership_mut()
                    .adopt_checkpoint_candidate_for_shutdown(now)
            );
            assert_eq!(
                terminal
                    .ownership()
                    .current_session_identity_for_persistence(),
                None
            );
            assert!(terminal.observe_owner(released).is_none());
            assert!(terminal.observe_owner(gone).is_some());
            terminal.ownership_mut().set_pane_process_exit_at(true, now);
            assert_eq!(
                terminal
                    .ownership()
                    .current_session_identity_for_persistence(),
                None
            );
        }
    }

    #[test]
    fn a_lost_successor_and_a_return_are_distinct_tenures_even_at_one_instant() {
        let watch = OwnerWatch::new(RuntimeGeneration::alloc());
        let now = Instant::now();
        let identify = |start_ticks| {
            Some(AgentProcess {
                agent: Agent::Claude,
                process: ProcessInstance {
                    pid: Pid::new(17).expect("pid"),
                    start_ticks,
                },
            })
        };
        let record = |owner| watch.try_probe().expect("free").commit(owner, now);
        assert_eq!(record(None).tenure, 0);
        let first = record(identify(1));
        assert_eq!(record(first.owner).tenure, 1);
        record(identify(2));
        let back = record(first.owner);
        assert_eq!((back.revision, back.tenure), (5, 3));
        assert_eq!(record(None).tenure, 4);
        assert_eq!(watch.latest_presence(), Some(back));
    }
}
