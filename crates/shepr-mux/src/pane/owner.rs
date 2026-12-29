//! One serial history of process observations per runtime. Only probers
//! take the outer lock. Readers copy the publication without waiting for I/O.

use super::{exit_arbiter::PaneExitArbiter, teardown::ChildLiveness};
use crate::events::RuntimeGeneration;
use crate::limits::{REPORT_PROBE_CONCURRENCY, REPORT_PROBE_RETRY, REPORT_UNDECIDED_ATTEMPTS};
use shepr_detect::pane_owner::{self, AgentProcess, Held, Owner, Peer};
use shepr_platform::{Pgid, Pid, ProcessHandle, ProcessInstance};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::sync::{OwnedMutexGuard, Semaphore};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnerObservation {
    pub runtime: RuntimeGeneration,
    pub revision: u64,
    pub tenure: u64,
    pub owner: Option<AgentProcess>,
    pub observed_at: Instant,
}

impl OwnerObservation {
    pub fn same_tenure(self, other: Self) -> bool {
        self.runtime == other.runtime && self.tenure == other.tenure && self.owner == other.owner
    }
}

#[derive(Default, Clone, Copy)]
struct Publication {
    current: Option<OwnerObservation>,
    // A checkpoint must see a successor even if it too has already gone.
    latest_presence: Option<OwnerObservation>,
}

pub struct OwnerWatch {
    runtime: RuntimeGeneration,
    probe: Arc<tokio::sync::Mutex<()>>,
    published: Mutex<Publication>,
}

pub(super) struct Probe<'a> {
    watch: &'a OwnerWatch,
    _guard: OwnedMutexGuard<()>,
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
            probe: Arc::default(),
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
        let guard = Arc::clone(&self.probe).try_lock_owned().ok()?;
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
        self.scan(root, now, None, live).map(|(result, _)| result)
    }

    fn scan(
        self,
        root: Pid,
        now: Instant,
        peer: Option<ProcessInstance>,
        live: impl FnOnce() -> bool,
    ) -> Option<(ProbeResult, Option<Peer>)> {
        let held = self.watch.current().and_then(|o| o.owner);
        let evidence = pane_owner::observe(root, held, peer);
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
        live().then(|| {
            (
                ProbeResult {
                    observation: self.commit(owner, now),
                    group: evidence.foreground(),
                    name,
                    uncertain,
                },
                resolution.peer,
            )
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

/// A report holds only the runtime identity and liveness checks. It cannot
/// keep a runtime installed or delay teardown.
#[derive(Clone)]
pub struct ReportTarget {
    pub(super) watch: Arc<OwnerWatch>,
    pub(super) child: Arc<ChildLiveness>,
    pub(super) ending: Arc<PaneExitArbiter>,
    pub(super) root: Pid,
}

/// Keep the peer finding even for a background agent. A receipt can belong
/// to a former owner. Live reports need a sole peer matching the owner.
#[derive(Debug)]
pub struct ReportEvidence {
    pub observation: OwnerObservation,
    pub peer: Peer,
}

impl ReportEvidence {
    fn retry(&self, session: bool, attempts: usize) -> bool {
        match self.peer {
            Peer::Sole(agent) => session && Some(agent) != self.observation.owner,
            Peer::Undecided => attempts < REPORT_UNDECIDED_ATTEMPTS,
            _ => false,
        }
    }
}

impl ReportTarget {
    /// The original child, including while launch settlement is pending.
    pub fn root_pid(&self) -> Pid {
        self.root
    }

    pub fn current(&self) -> Option<OwnerObservation> {
        self.watch.current()
    }

    fn live(&self, deadline: Instant) -> bool {
        !self.ending.is_decided()
            && self.child.is_live_process(self.root)
            && !self.child.has_exited()
            // clock-io-ok: bracket process reads with the socket deadline.
            && Instant::now() < deadline
    }

    pub async fn probe(
        &self,
        peer: Option<ProcessHandle>,
        session: bool,
        deadline: Instant,
    ) -> Option<ReportEvidence> {
        self.probe_with(peer, session, deadline, |_, _| None::<()>)
            .await
            .map(|(report, _)| report)
    }

    /// The connection service bounds the outer wait. A timed-out blocking
    /// job keeps both guards until the read actually returns.
    pub async fn probe_with<T: Send + 'static>(
        &self,
        peer: Option<ProcessHandle>,
        session: bool,
        deadline: Instant,
        inspect: impl Fn(&ReportEvidence, ProcessInstance) -> Option<T> + Copy + Send + 'static,
    ) -> Option<(ReportEvidence, Option<T>)> {
        static REPORTS: Semaphore = Semaphore::const_new(REPORT_PROBE_CONCURRENCY);
        let peer = peer.map(Arc::new);
        let mut attempts = 0;
        loop {
            // clock-io-ok: launch settlement and retries share the connection budget.
            if self.ending.is_decided() || Instant::now() >= deadline {
                return None;
            }
            match self.child.launch_committed() {
                Some(true) => {}
                Some(false) => return None,
                None => {
                    tokio::time::sleep(REPORT_PROBE_RETRY).await;
                    continue;
                }
            }
            let target = self.clone();
            let peer = peer.clone();
            if let Some(job) = self
                .start(&REPORTS, move |probe| {
                    target.read(probe, peer.as_deref(), deadline, inspect)
                })
                .await
            {
                let (evidence, extra) = job.await.ok()??;
                attempts += 1;
                if !evidence.retry(session, attempts) {
                    return Some((evidence, extra));
                }
            }
            tokio::time::sleep(REPORT_PROBE_RETRY).await;
        }
    }

    // Waiting behind one pane must not consume the global pool. Conversely,
    // a full pool must not keep the detector out of an otherwise free pane.
    async fn start<T: Send + 'static>(
        &self,
        reports: &'static Semaphore,
        read: impl FnOnce(Probe<'_>) -> T + Send + 'static,
    ) -> Option<tokio::task::JoinHandle<T>> {
        let guard = Arc::clone(&self.watch.probe).lock_owned().await;
        let permit = reports.try_acquire().ok()?;
        let watch = Arc::clone(&self.watch);
        Some(tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read(Probe {
                watch: &watch,
                _guard: guard,
            })
        }))
    }

    fn read<T>(
        &self,
        probe: Probe<'_>,
        peer: Option<&ProcessHandle>,
        deadline: Instant,
        inspect: impl FnOnce(&ReportEvidence, ProcessInstance) -> Option<T>,
    ) -> Option<(ReportEvidence, Option<T>)> {
        if !self.live(deadline) {
            return None;
        }
        // Losing the reporter cannot veto the ownership observation.
        let instance = peer
            .filter(|p| p.confirmed_live())
            .and_then(|p| ProcessInstance::current(p.process_id()).ok())
            .filter(|_| peer.is_some_and(ProcessHandle::confirmed_live));
        if !self.live(deadline) {
            return None;
        }
        // clock-io-ok: stamp ownership under the same lock as detector ticks.
        let now = Instant::now();
        let (result, finding) = probe.scan(self.root, now, instance, || self.live(deadline))?;
        let mut evidence = ReportEvidence {
            observation: result.observation,
            peer: if peer?.confirmed_live() {
                finding.unwrap_or(Peer::Undecided)
            } else {
                Peer::Gone
            },
        };
        let extra = instance
            .filter(|_| self.live(deadline) && peer.is_some_and(ProcessHandle::confirmed_live))
            .and_then(|p| inspect(&evidence, p));
        if !peer?.confirmed_live() {
            evidence.peer = Peer::Gone;
        }
        self.live(deadline).then_some((evidence, extra))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_agent::Agent;

    fn target() -> ReportTarget {
        let root = Pid::new(std::process::id()).expect("pid");
        ReportTarget {
            root,
            child: Arc::new(ChildLiveness::running_with_handle(Arc::new(
                ProcessHandle::open(root).expect("pidfd"),
            ))),
            watch: Arc::new(OwnerWatch::new(RuntimeGeneration::alloc())),
            ending: Arc::default(),
        }
    }

    #[tokio::test]
    async fn stalled_report_retains_only_its_own_lock_and_permit_until_the_read_returns() {
        use std::time::Duration;
        static POOL: Semaphore = Semaphore::const_new(2);
        use crate::pane::{
            LaunchKind, LaunchPresentation, PaneLaunchRequest, PaneLauncher, PaneShellConfig,
            PaneSpawnHandles,
        };
        use shepr_test_support::fixture;
        let env = shepr_test_support::IsolatedEnv::new();
        let (events, _rx) = tokio::sync::mpsc::channel(16);
        let tracker = Arc::new(crate::pane::PaneTeardownTracker::default());
        let launcher = PaneLauncher::new(
            PaneSpawnHandles {
                events,
                render_notify: Arc::default(),
                render_dirty: Arc::new(crate::render_signal::RenderSignal::new()),
                pane_teardowns: Arc::clone(&tracker),
                socket_path: env.socket_root().join("unused"),
            },
            PaneShellConfig::new(&fixture::resolved_shell(fixture::idle_shell()), false),
            shepr_core::scrollback::ScrollbackBudget::new(0),
            None,
        );
        let launch = |n, name| {
            launcher
                .launch(PaneLaunchRequest {
                    pane_id: shepr_test_fixtures::fixed_pane_id(n),
                    public_id: shepr_test_fixtures::id(name),
                    geometry: shepr_core::geometry::PaneGeometry::cells_only(80, 24),
                    cwd: &shepr_core::absolute_path::AbsolutePath::new(env.path()).expect("cwd"),
                    kind: LaunchKind::Fresh,
                    presentation: LaunchPresentation::Saved(Default::default()),
                })
                .expect("launch")
        };
        let one = launch(1, "w1:p1");
        let two = launch(2, "w1:p2");
        let a = one.report_target().expect("first");
        let b = two.report_target().expect("second");
        let deadline = Instant::now() + Duration::from_secs(30);
        for pane in [&a, &b] {
            pane.probe(None, false, deadline).await;
            assert!(pane.current().is_some());
        }
        let reading = a.clone();
        let (release, wait) = std::sync::mpsc::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        let mut job = a
            .start(&POOL, move |probe| {
                probe
                    .scan(reading.root, Instant::now(), None, || {
                        started.send(()).expect("worker");
                        wait.recv_timeout(Duration::from_secs(10)).expect("release");
                        reading.live(deadline)
                    })
                    .is_some()
            })
            .await
            .expect("slot");
        ready.await.expect("started");
        assert!(
            tokio::time::timeout(Duration::ZERO, &mut job)
                .await
                .is_err()
        );
        assert!(a.watch.try_probe().is_none());
        assert!(
            tokio::time::timeout(Duration::ZERO, a.start(&POOL, |_| ()))
                .await
                .is_err()
        );
        assert_eq!(POOL.available_permits(), 1);
        let held = POOL.try_acquire().expect("last slot");
        assert!(b.start(&POOL, |_| ()).await.is_none());
        drop(held);
        let before = a.current();
        let other = b.clone();
        assert!(
            b.start(&POOL, move |probe| other.read(
                probe,
                Some(&ProcessHandle::open(other.root).expect("peer")),
                deadline,
                |_, _| None::<()>
            ))
            .await
            .expect("other pane")
            .await
            .expect("worker")
            .is_some()
        );
        drop(one);
        assert!(tracker.wait(Duration::from_secs(5)));
        assert!(!a.live(deadline));
        release.send(()).expect("release");
        assert!(!job.await.expect("worker"));
        assert_eq!(a.current(), before);
        drop(two);
        assert!(tracker.wait(Duration::from_secs(5)));
        assert!(a.watch.try_probe().is_some());
        assert_eq!(POOL.available_permits(), 2);
    }

    #[tokio::test]
    async fn dead_or_unpinned_peer_cannot_veto_the_owner_scan() {
        use shepr_test_support::fixture::{self, Step};
        use std::time::Duration;
        let target = target();
        let mut child = fixture::command(&[Step::Sleep(Duration::from_secs(10))])
            .spawn()
            .expect("child");
        let peer = ProcessHandle::open(Pid::new(child.id()).expect("pid")).expect("pin");
        child.kill().expect("exit");
        child.wait().expect("reap");
        let deadline = Instant::now() + Duration::from_secs(5);
        let evidence = target
            .probe(Some(peer), true, deadline)
            .await
            .expect("owner scan");
        assert_eq!(evidence.peer, Peer::Gone);
        assert_eq!(target.current(), Some(evidence.observation));
        assert!(target.probe(None, false, deadline).await.is_none());
        assert_eq!(target.current().expect("second scan").revision, 2);
    }

    #[tokio::test]
    async fn early_hook_waits_for_launch_without_taking_the_lock() {
        use std::time::Duration;
        for committed in [Some(true), Some(false), None] {
            let mut target = target();
            target.child = Arc::new(ChildLiveness::launching(
                target.child.leader().expect("root"),
            ));
            let peer = ProcessHandle::open(target.root).expect("pin");
            let deadline = Instant::now()
                + if committed.is_some() {
                    Duration::from_secs(5)
                } else {
                    Duration::from_millis(15)
                };
            let probe = target.probe(Some(peer), true, deadline);
            tokio::pin!(probe);
            if committed.is_some() {
                assert!(
                    tokio::time::timeout(Duration::ZERO, &mut probe)
                        .await
                        .is_err()
                );
            }
            assert!(target.watch.try_probe().is_some());
            assert_eq!(target.current(), None);
            if let Some(success) = committed {
                target.child.settle_launch(success);
            }
            assert_eq!(probe.await.is_some(), committed == Some(true));
            assert_eq!(target.current().is_some(), committed == Some(true));
        }
    }

    #[tokio::test]
    async fn failed_scan_releases_both_guards() {
        static POOL: Semaphore = Semaphore::const_new(1);
        let target = target();
        let job = target
            .start(&POOL, |_| panic!("scan failed"))
            .await
            .expect("permit");
        assert!(job.await.is_err());
        assert!(target.watch.try_probe().is_some());
        assert_eq!(POOL.available_permits(), 1);
    }

    #[tokio::test]
    async fn report_observes_even_a_non_agent_and_rechecks_after_a_read() {
        let target = target();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        let peer = ProcessHandle::open(target.root).expect("pin");
        let result = target
            .probe(Some(peer), false, deadline)
            .await
            .expect("probe");
        assert_eq!(result.peer, Peer::NoAgent);
        assert_eq!(Some(result.observation), target.current());
        for expired in [true, false] {
            let probe = target.watch.try_probe().expect("released");
            let late = probe.scan(target.root, Instant::now(), None, || {
                if !expired {
                    target
                        .ending
                        .decide(super::super::exit_arbiter::RecordedEnding::Silent);
                }
                target.live(if expired { Instant::now() } else { deadline })
            });
            assert!(late.is_none());
            assert_eq!(Some(result.observation), target.current());
        }
    }

    #[test]
    fn only_a_sole_session_peer_waits_for_foreground_handover() {
        let target = target();
        let agent = AgentProcess {
            agent: Agent::Claude,
            process: ProcessInstance::current(target.root).expect("self"),
        };
        let mut evidence = ReportEvidence {
            observation: target
                .watch
                .try_probe()
                .expect("lock")
                .commit(None, Instant::now()),
            peer: Peer::Sole(agent),
        };
        assert!(evidence.retry(true, 5));
        assert!(!evidence.retry(false, 1));
        evidence.observation.owner = Some(agent);
        assert!(!evidence.retry(true, 1));
        evidence.peer = Peer::Undecided;
        assert!(evidence.retry(false, 1));
        assert!(!evidence.retry(true, 3));
        for peer in [Peer::Nested, Peer::Gone, Peer::Outside, Peer::NoAgent] {
            evidence.peer = peer;
            assert!(!evidence.retry(true, 1));
        }
    }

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

#[cfg(test)]
mod jobs_tests;
