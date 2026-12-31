use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::connection_io::EndpointConnectionIo;
use super::{ClientEndpointId, EndpointFailureStatus};
use crate::events::ClientLoopEvent;
use crate::limits::{
    ATTEMPT_BUDGET, ATTENTION_RETRY_DELAY, INITIAL_RETRY_DELAY, MAX_RETRY_DELAY,
    RESTART_ATTEMPT_BUDGET, STABLE_CONNECTION_PERIOD, START_ATTEMPT_BUDGET,
};
use shepr_protocol::ConnectionGeneration;
use shepr_remote::{ConnectMode, ServerWatchEnd};

#[derive(Clone, Copy)]
pub(crate) struct EndpointConnectOptions {
    pub(crate) geometry: shepr_protocol::TerminalGeometry,
    pub(crate) mouse_capture: bool,
}

pub(crate) struct EndpointSupervisorEvent {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) generation: ConnectionGeneration,
    // Only a worker that unwound can lose its input.
    target: Option<ConnectTarget>,
    result: Result<AttemptEnd, shepr_launch::EndpointFailure>,
}

pub(super) enum AttemptEnd {
    Connected(EndpointConnectionIo),
    Watched(ServerWatchEnd),
}

enum ConnectTarget {
    Local {
        path: PathBuf,
        mismatch_guidance: Arc<str>,
    },
    // The connector keeps launch settings, managed config and executable discovery
    // across attempts. Only the worker owns it while an operation runs.
    Ssh(Box<shepr_remote::MachineSshConnector>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Connect(ConnectMode),
    WatchForServer,
}

enum Job {
    Connect(ConnectMode, EndpointConnectOptions),
    Watch(Arc<AtomicBool>),
}

enum Running {
    Automatic,
    Requested,
    Watch(Arc<AtomicBool>),
}

enum Phase {
    Scheduled {
        target: ConnectTarget,
        at: Instant,
        watch: bool,
    },
    // Authentication or interactive host trust requires an operator request.
    Parked(ConnectTarget),
    InFlight {
        generation: ConnectionGeneration,
        started: Instant,
        work: Running,
    },
    // The handshake starts the stability clock. Only the shell can promote
    // the presentation to Online when this generation's snapshot arrives.
    Connected {
        target: ConnectTarget,
        generation: ConnectionGeneration,
        since: Instant,
    },
    Stopped,
}

struct ReconnectState {
    phase: Phase,
    attempts: u32,
    // A request can arrive while a watch or an automatic attachment runs.
    requested: Option<(ConnectMode, Instant)>,
}

impl ReconnectState {
    fn new(
        target: ConnectTarget,
        outcome: Option<Result<ConnectionGeneration, &shepr_launch::EndpointFailure>>,
        now: Instant,
    ) -> Self {
        let mut state = Self {
            phase: Phase::Stopped,
            attempts: 0,
            requested: None,
        };
        // Only Local can have a foreground attempt at launch.
        match outcome {
            Some(Ok(generation)) => state.connected(target, generation, now),
            Some(Err(failure)) => state.failed(target, failure, now, false),
            None => state.schedule_attach(target, now),
        }
        state
    }

    fn schedule_attach(&mut self, target: ConnectTarget, at: Instant) {
        self.phase = Phase::Scheduled {
            target,
            at,
            watch: false,
        };
    }

    /// The loop's wake and the launch decision use the same priority order.
    fn pending(&self) -> Option<(Operation, Instant)> {
        match (&self.phase, self.requested) {
            (Phase::Scheduled { .. } | Phase::Parked(_), Some((mode, at))) => {
                Some((Operation::Connect(mode), at))
            }
            (Phase::Scheduled { at, watch, .. }, None) => Some((
                if *watch {
                    Operation::WatchForServer
                } else {
                    Operation::Connect(ConnectMode::Attach)
                },
                *at,
            )),
            _ => None,
        }
    }

    fn begin(
        &mut self,
        generation: ConnectionGeneration,
        started: Instant,
        operation: Operation,
        options: impl FnOnce() -> EndpointConnectOptions,
    ) -> (ConnectTarget, Job) {
        let (work, job) = match operation {
            Operation::WatchForServer => {
                let cancel = Arc::new(AtomicBool::new(false));
                (Running::Watch(Arc::clone(&cancel)), Job::Watch(cancel))
            }
            Operation::Connect(mode) => {
                let work = if self.requested.take().is_some() {
                    Running::Requested
                } else {
                    Running::Automatic
                };
                (work, Job::Connect(mode, options()))
            }
        };
        let next = Phase::InFlight {
            generation,
            started,
            work,
        };
        match std::mem::replace(&mut self.phase, next) {
            Phase::Scheduled { target, .. } | Phase::Parked(target) => (target, job),
            _ => unreachable!("only pending work can start"),
        }
    }

    fn watch_cancel(&self) -> Option<&Arc<AtomicBool>> {
        match &self.phase {
            Phase::InFlight {
                work: Running::Watch(cancel),
                ..
            } => Some(cancel),
            _ => None,
        }
    }

    fn stop(&mut self) {
        self.phase = Phase::Stopped;
        self.requested = None;
    }

    fn connected(&mut self, target: ConnectTarget, generation: ConnectionGeneration, now: Instant) {
        self.requested = None;
        self.phase = Phase::Connected {
            target,
            generation,
            since: now,
        };
    }

    /// Count a failed attempt from its start and a dropped connection from
    /// the loss. A brief SSH connection must not reset the backoff.
    fn failed(
        &mut self,
        target: ConnectTarget,
        failure: &shepr_launch::EndpointFailure,
        base: Instant,
        window_login: bool,
    ) {
        use shepr_launch::{FailureCause, FailureDisposition};
        // Repeated refused logins can get this client's address banned.
        if let ConnectTarget::Ssh(ssh) = &target
            && (failure.disposition() == FailureDisposition::Authentication
                || (window_login && failure.disposition() == FailureDisposition::HostKey))
        {
            shepr_platform::structured_log!(
                INFO, event = endpoint.attempt, outcome = Pending,
                endpoint = %ssh.label(), "waiting for the operator to retry SSH login"
            );
            self.phase = Phase::Parked(target);
            return;
        }
        let delay = match EndpointFailureStatus::after_failure(failure) {
            // A version or configuration can be repaired outside this client.
            EndpointFailureStatus::Attention => ATTENTION_RETRY_DELAY,
            EndpointFailureStatus::Reconnecting => {
                self.attempts = self.attempts.saturating_add(1);
                retry_delay(self.attempts)
            }
        };
        // Even a wait that ends immediately must not spin.
        let watch = if let ConnectTarget::Ssh(ssh) = &target
            && failure.cause() == FailureCause::NoServer
        {
            shepr_platform::structured_log!(
                INFO, event = endpoint.server_wait, outcome = Pending,
                endpoint = %ssh.label(), "endpoint wait for a server scheduled"
            );
            true
        } else {
            false
        };
        self.phase = Phase::Scheduled {
            target,
            at: base + delay,
            watch,
        };
    }
}

pub(crate) struct EndpointSupervisors {
    /// A window handles host trust itself. Strict background checks must
    /// stay parked while its interactive login owns the shared control path.
    pub(crate) window_login: bool,
    endpoints: HashMap<ClientEndpointId, ReconnectState>,
    /// The newest generation issued: the reserved launch generation until a
    /// background attempt takes its successor.
    last_generation: ConnectionGeneration,
    shutdown: Arc<AtomicBool>,
}

impl EndpointSupervisors {
    /// Reserves the first generation for the foreground Local attempt at launch.
    /// Background attempts start at its successor, including when Local failed.
    pub(crate) const fn initial_local_generation() -> ConnectionGeneration {
        ConnectionGeneration::FIRST
    }

    /// Supervises one SSH endpoint per connector, keyed by its machine label. The
    /// connectors come from startup preflight (carrying the transport and remote
    /// executable it verified) or from [`Self::fresh_connectors`] when no preflight ran.
    pub(crate) fn new(
        connectors: Vec<shepr_remote::MachineSshConnector>,
        now: Instant,
    ) -> io::Result<Self> {
        let mut supervisors = Self {
            window_login: false,
            endpoints: HashMap::new(),
            last_generation: Self::initial_local_generation(),
            shutdown: Arc::new(AtomicBool::new(false)),
        };
        for mut connector in connectors {
            // The target moves into a detached worker in Phase::InFlight.
            // Its SSH children must still observe this supervisor's drop.
            connector.set_shutdown(Arc::clone(&supervisors.shutdown));
            let connector = Box::new(connector);
            if let Some(error) = connector.launch_fatal_setup_error() {
                return Err(error);
            }
            supervisors.endpoints.insert(
                ClientEndpointId::Ssh(connector.label().clone()),
                ReconnectState::new(ConnectTarget::Ssh(connector), None, now),
            );
        }
        Ok(supervisors)
    }

    /// Both hosts admit the same connectors. Only the TUI probes them before attach.
    pub(crate) fn fresh_connectors(
        paths: &shepr_paths::AppPaths,
        machines: &[shepr_config::MachineConfig],
    ) -> Vec<shepr_remote::MachineSshConnector> {
        machines
            .iter()
            .map(|machine| shepr_remote::MachineSshConnector::new(paths, machine))
            .collect()
    }

    pub(crate) fn add_local(
        &mut self,
        path: PathBuf,
        mismatch_guidance: Arc<str>,
        outcome: Option<Result<ConnectionGeneration, &shepr_launch::EndpointFailure>>,
        now: Instant,
    ) {
        let target = ConnectTarget::Local {
            path,
            mismatch_guidance,
        };
        self.endpoints.insert(
            ClientEndpointId::Local,
            ReconnectState::new(target, outcome, now),
        );
    }

    pub(crate) fn spawn_due(
        &mut self,
        now: Instant,
        make_options: impl Fn() -> EndpointConnectOptions,
        event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    ) {
        // Deriving the shell layout is only necessary for a due connection.
        let mut options = None;
        for (endpoint_id, state) in &mut self.endpoints {
            let Some((operation, _)) = state.pending().filter(|(_, at)| *at <= now) else {
                continue;
            };
            let Some(generation) = self.last_generation.checked_next() else {
                shepr_platform::structured_log!(
                    ERROR, event = endpoint.generation, outcome = Exhausted,
                    endpoint = ?endpoint_id,
                    "connection generations exhausted; not starting another attempt"
                );
                state.stop();
                continue;
            };
            self.last_generation = generation;
            shepr_platform::structured_log!(INFO, event = endpoint.operation, outcome = Started, endpoint = %endpoint_id, %generation, mode = ?operation, "endpoint operation starting");
            let (target, job) = state.begin(generation, now, operation, || {
                *options.get_or_insert_with(&make_options)
            });
            let endpoint_id = endpoint_id.clone();
            let event_tx = event_tx.clone();
            let shutdown = Arc::clone(&self.shutdown);
            let deadline = now
                + match operation {
                    Operation::Connect(ConnectMode::Restart(_)) => RESTART_ATTEMPT_BUDGET,
                    Operation::Connect(ConnectMode::Start) => START_ATTEMPT_BUDGET,
                    _ => ATTEMPT_BUDGET,
                };
            tokio::spawn(async move {
                if shutdown.load(Ordering::Acquire) {
                    return;
                }
                let reader_event_tx = event_tx.clone();
                let id = endpoint_id.clone();
                let event = run_attempt(endpoint_id, generation, target, move |target| {
                    match (job, target) {
                        (Job::Connect(mode, options), target) => connect_once(
                            target,
                            mode,
                            options,
                            id,
                            generation,
                            deadline,
                            &reader_event_tx,
                        )
                        .map(AttemptEnd::Connected),
                        // The deadline bounds executable resolution. Cancellation
                        // ends the wait itself, including during runtime shutdown.
                        (Job::Watch(cancel), ConnectTarget::Ssh(ssh)) => ssh
                            .wait_for_server(deadline, &cancel)
                            .map(AttemptEnd::Watched),
                        _ => unreachable!("only SSH machines wait for a server"),
                    }
                })
                .await;
                if !shutdown.load(Ordering::Acquire) {
                    // The receiver goes only with the client loop.
                    event_tx
                        .send(ClientLoopEvent::EndpointSupervisor(event))
                        .await
                        .ok();
                }
            });
        }
    }

    pub(crate) fn next_retry_deadline(&self) -> Option<Instant> {
        self.endpoints
            .values()
            .filter_map(|state| state.pending().map(|(_, at)| at))
            .min()
    }

    pub(crate) fn request(
        &mut self,
        endpoint_id: &ClientEndpointId,
        mode: ConnectMode,
        now: Instant,
    ) -> bool {
        let Some(state) = self.endpoints.get_mut(endpoint_id) else {
            return false;
        };
        if endpoint_id.is_local() || matches!(state.phase, Phase::Connected { .. } | Phase::Stopped)
        {
            return false;
        }
        shepr_platform::structured_log!(INFO, event = endpoint.operation, outcome = Accepted, endpoint = %endpoint_id, ?mode, "endpoint operator request accepted");
        state.requested = Some((mode, now));
        if let Some(cancel) = state.watch_cancel() {
            cancel.store(true, Ordering::Release);
        }
        true
    }

    pub(crate) fn request_pending(&self, endpoint_id: &ClientEndpointId) -> bool {
        self.endpoints.get(endpoint_id).is_some_and(|state| {
            state.requested.is_some()
                || matches!(
                    state.phase,
                    Phase::InFlight {
                        work: Running::Requested,
                        ..
                    }
                )
        })
    }

    /// Accept the target and its outcome together, exactly once. Even a duplicate
    /// for the latest generation cannot displace a connected or scheduled target.
    pub(super) fn complete(
        &mut self,
        event: EndpointSupervisorEvent,
        now: Instant,
    ) -> Option<Result<AttemptEnd, shepr_launch::EndpointFailure>> {
        let state = self.endpoints.get_mut(&event.endpoint_id)?;
        let Phase::InFlight {
            generation,
            started,
            ..
        } = state.phase
        else {
            return None;
        };
        if generation != event.generation {
            return None;
        }
        let Some(target) = event.target else {
            // The TUI latches panics, but a WindowSession can survive one.
            // The worker may already have acted. Drop even queued consent
            // and expose a terminal diagnostic instead of replaying it.
            state.stop();
            return Some(Err(shepr_launch::EndpointFailure::fatal_local_setup(
                "Connection worker stopped unexpectedly. Relaunch the client to reconnect.",
            )));
        };
        match &event.result {
            Ok(AttemptEnd::Connected(_)) => {
                // Local retries quickly after every successful handshake.
                if event.endpoint_id.policy().resets_attempts_on_online() {
                    state.attempts = 0;
                }
                state.connected(target, generation, now);
            }
            Ok(AttemptEnd::Watched(end)) => {
                shepr_platform::structured_log!(INFO, event = endpoint.server_wait, outcome = Ok, endpoint = %event.endpoint_id, %generation, ?end, "endpoint wait for a server ended");
                // A request that cancelled the wait takes priority over attach.
                state.schedule_attach(target, now);
            }
            Err(failure) => state.failed(target, failure, started.min(now), self.window_login),
        }
        Some(event.result)
    }

    pub(crate) fn record_failure(
        &mut self,
        endpoint_id: &ClientEndpointId,
        generation: ConnectionGeneration,
        failure: &shepr_launch::EndpointFailure,
        now: Instant,
    ) -> Option<EndpointFailureStatus> {
        let state = self.endpoints.get_mut(endpoint_id)?;
        let (target, since) = match std::mem::replace(&mut state.phase, Phase::Stopped) {
            Phase::Connected {
                target,
                generation: current,
                since,
            } if current == generation => (target, since),
            other => {
                state.phase = other;
                return None;
            }
        };
        let status = EndpointFailureStatus::after_failure(failure);
        if status == EndpointFailureStatus::Reconnecting
            && now.saturating_duration_since(since) >= STABLE_CONNECTION_PERIOD
        {
            state.attempts = 0;
        }
        state.failed(target, failure, now, self.window_login);
        Some(status)
    }
}

impl Drop for EndpointSupervisors {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // A wait for a server blocks until cancelled; the runtime's shutdown
        // must not wait on one.
        for state in self.endpoints.values() {
            if let Some(cancel) = state.watch_cancel() {
                cancel.store(true, Ordering::Release);
            }
        }
    }
}

fn connect_once(
    target: &mut ConnectTarget,
    mode: ConnectMode,
    options: EndpointConnectOptions,
    endpoint_id: ClientEndpointId,
    generation: ConnectionGeneration,
    deadline: Instant,
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
) -> io::Result<EndpointConnectionIo> {
    match target {
        ConnectTarget::Local {
            path,
            mismatch_guidance,
        } => {
            let remaining = attempt_time_remaining(deadline)?;
            let stream = shepr_platform::ipc::connect_trusted_local_stream_within(path, remaining)
                .map_err(|error| {
                    // This boundary knows that an absent socket is a local server outage.
                    if error.kind() == std::io::ErrorKind::NotFound {
                        std::io::Error::new(
                            error.kind(),
                            shepr_launch::EndpointFailure::retry(
                                shepr_launch::guidance::LOCAL_RECONNECT_HINT,
                            ),
                        )
                    } else {
                        error
                    }
                })?;
            establish(
                stream.into_local_stream(),
                EndpointLink::Local {
                    mismatch_guidance: mismatch_guidance.as_ref(),
                },
                options,
                endpoint_id,
                generation,
                deadline,
                event_tx,
            )
        }
        ConnectTarget::Ssh(connector) => connector.connect(deadline, mode, |connected| {
            establish(
                connected.stream()?,
                EndpointLink::Ssh(connected),
                options,
                endpoint_id.clone(),
                generation,
                deadline,
                event_tx,
            )
        }),
    }
}

async fn run_attempt(
    endpoint_id: ClientEndpointId,
    generation: ConnectionGeneration,
    target: ConnectTarget,
    job: impl FnOnce(&mut ConnectTarget) -> io::Result<AttemptEnd> + Send + 'static,
) -> EndpointSupervisorEvent {
    let (target, result) = match on_blocking_thread(target, move |mut target| {
        let result = job(&mut target);
        (target, result)
    })
    .await
    {
        Ok((target, result)) => (Some(target), result),
        Err((target, error)) => (target, Err(error)),
    };
    EndpointSupervisorEvent {
        endpoint_id,
        generation,
        target,
        result: result.map_err(|error| shepr_launch::EndpointFailure::from_error(&error)),
    }
}

/// Runs one blocking job on its own thread. Tokio's pool panics when a thread cannot
/// start, which would end the client. Here the job's input comes back with the error, so
/// a machine keeps its connector and is retried. It comes back without one only when the
/// job panicked.
async fn on_blocking_thread<T: Send + 'static, R: Send + 'static>(
    input: T,
    job: impl FnOnce(T) -> R + Send + 'static,
) -> Result<R, (Option<T>, io::Error)> {
    let (give, take) = std::sync::mpsc::sync_channel(1);
    let (finished, result) = tokio::sync::oneshot::channel();
    let started = std::thread::Builder::new().spawn(move || {
        if let Ok(input) = take.recv() {
            // The receiver goes only with the runtime at exit.
            finished.send(job(input)).ok();
        }
    });
    if let Err(error) = started {
        return Err((Some(input), error));
    }
    if let Err(std::sync::mpsc::SendError(input)) = give.send(input) {
        return Err((Some(input), io::Error::other("the endpoint thread stopped")));
    }
    result
        .await
        .map_err(|_| (None, io::Error::other("the endpoint thread panicked")))
}

fn attempt_time_remaining(deadline: Instant) -> Result<Duration, std::io::Error> {
    // clock-io-ok: what is left of the attempt's budget bounds the socket connect.
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "endpoint connection attempt deadline passed",
        ));
    }
    Ok(remaining)
}

/// Connection-owned state needed after connect: SSH owns its stream, worker and end classification,
/// while Local carries the mismatch guidance available from its local launch check. This is
/// separate from EndpointPolicy, which selects behavior from the endpoint identity.
enum EndpointLink<'a> {
    Local { mismatch_guidance: &'a str },
    Ssh(shepr_remote::MachineSshConnection),
}

/// Handshakes over a fresh endpoint stream and hands the connection to the loop.
fn establish(
    stream: shepr_platform::ipc::LocalStream,
    link: EndpointLink<'_>,
    options: EndpointConnectOptions,
    endpoint_id: ClientEndpointId,
    generation: ConnectionGeneration,
    deadline: Instant,
    event_tx: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
) -> io::Result<EndpointConnectionIo> {
    // The link carries the remote connection's ownership and end classification, or Local's mismatch guidance.
    let (remote_connection, mismatch_guidance) = match link {
        EndpointLink::Local { mismatch_guidance } => (None, Some(mismatch_guidance)),
        EndpointLink::Ssh(connection) => (Some(connection), None),
    };
    let attached = crate::endpoint::connection_io::attach_endpoint_stream(
        stream,
        shepr_protocol::endpoint::EndpointClientHello {
            geometry: options.geometry,
            mouse_capture: options.mouse_capture,
            // A recovery connection stays hidden until a move requests its surface.
            surface_active: false,
        },
        endpoint_id.policy(),
        Some(deadline),
        mismatch_guidance,
        remote_connection,
    )?;
    EndpointConnectionIo::start(attached, event_tx, endpoint_id, generation)
}

/// Endpoint reconnect backoff: attempt one uses the initial delay, and each
/// later attempt doubles it up to the maximum retry delay.
fn retry_delay(attempt: u32) -> Duration {
    INITIAL_RETRY_DELAY
        .saturating_mul(
            1_u32
                .checked_shl(attempt.saturating_sub(1))
                .unwrap_or(u32::MAX),
        )
        .min(MAX_RETRY_DELAY)
}

#[cfg(test)]
impl EndpointSupervisors {
    fn supervises(&self, endpoint_id: &ClientEndpointId) -> bool {
        self.endpoints.contains_key(endpoint_id)
    }

    fn begin_for_test(
        &mut self,
        id: &ClientEndpointId,
        generation: ConnectionGeneration,
        now: Instant,
    ) -> ConnectTarget {
        let state = self.endpoints.get_mut(id).expect("supervised endpoint");
        let (operation, at) = state.pending().expect("pending attempt");
        assert!(at <= now);
        let (target, _) = state.begin(generation, now, operation, || EndpointConnectOptions {
            geometry: shepr_protocol::TerminalGeometry::from_host(
                shepr_core::geometry::GridSize::clamped(80, 24),
                shepr_core::geometry::HostCell::from_host(8, 16, false),
            ),
            mouse_capture: false,
        });
        target
    }

    pub(super) fn failed_attempt(
        &mut self,
        id: &ClientEndpointId,
        generation: ConnectionGeneration,
        now: Instant,
        failure: shepr_launch::EndpointFailure,
    ) -> EndpointSupervisorEvent {
        EndpointSupervisorEvent {
            endpoint_id: id.clone(),
            generation,
            target: Some(self.begin_for_test(id, generation, now)),
            result: Err(failure),
        }
    }

    /// The operator's request waiting to run for this endpoint.
    pub(crate) fn pending_request(&self, endpoint_id: &ClientEndpointId) -> Option<ConnectMode> {
        self.endpoints
            .get(endpoint_id)
            .and_then(|state| state.requested)
            .map(|(mode, _)| mode)
    }

    /// Supervisors for `machines` whose connectors never reach a host: their
    /// runtime directory does not exist, so nothing is created or bound.
    pub(crate) fn unreachable_for_tests(
        machines: &[shepr_config::MachineConfig],
        now: Instant,
    ) -> Self {
        let paths = shepr_paths::AppPaths::rooted_at(
            std::path::Path::new("/nonexistent/shepr-supervisor-tests"),
            None,
            None,
        )
        .expect("short test root");
        Self::new(Self::fresh_connectors(&paths, machines), now)
            .expect("test saved SSH setup is retryable")
    }

    pub(crate) fn disconnected(
        &mut self,
        endpoint_id: &ClientEndpointId,
        generation: ConnectionGeneration,
        now: Instant,
    ) -> bool {
        self.record_failure(
            endpoint_id,
            generation,
            &shepr_launch::EndpointFailure::retry("link lost"),
            now,
        )
        .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::RETRY_PROMISE;
    use crate::tests::test_generation as generation;
    use shepr_launch::EndpointFailure;

    fn machine() -> shepr_config::MachineConfig {
        shepr_config::MachineConfig {
            label: shepr_config::MachineLabel::parse("Build").expect("test precondition"),
            ssh: shepr_config::SshTarget::parse("build").expect("test precondition"),
            palette: shepr_config::DEFAULT_LOCAL_HUE,
        }
    }

    /// Paths whose XDG runtime directory is as short as a real `/run/user/<uid>` and does
    /// not exist. These tests never connect, and no directory under the build tree is short
    /// enough for the SSH control socket's staging path. The missing directory fails the
    /// connector's runtime directory check with a plain `NotFound`, which is transient, not
    /// launch-fatal, and it is checked before any path length, so nothing is created or bound
    /// and the production launch check is untouched. Nothing reads the developer's config.
    fn short_runtime_paths() -> shepr_paths::AppPaths {
        shepr_paths::AppPaths::rooted_at(
            std::path::Path::new("/nonexistent/shepr-supervisor-tests"),
            None,
            None,
        )
        .expect("short test root")
    }

    /// `_env` is held by the caller only to keep the process environment isolated.
    fn supervisors_for(
        _env: &shepr_test_support::IsolatedEnv,
        machines: &[shepr_config::MachineConfig],
        now: Instant,
    ) -> EndpointSupervisors {
        EndpointSupervisors::new(
            EndpointSupervisors::fresh_connectors(&short_runtime_paths(), machines),
            now,
        )
        .expect("test saved SSH setup is retryable")
    }

    fn connected(
        supervisors: &mut EndpointSupervisors,
        id: &ClientEndpointId,
        position: u64,
        now: Instant,
    ) {
        let target = supervisors.begin_for_test(id, generation(position), now);
        supervisors
            .endpoints
            .get_mut(id)
            .expect("supervised")
            .connected(target, generation(position), now);
    }

    #[test]
    fn only_the_current_attempt_can_return_its_target_once() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        let event =
            supervisors.failed_attempt(&id, generation(3), now, EndpointFailure::retry("lost"));
        let lost = |position| EndpointSupervisorEvent {
            endpoint_id: id.clone(),
            generation: generation(position),
            target: None,
            result: Err(EndpointFailure::retry("lost worker")),
        };
        assert!(supervisors.complete(lost(2), now).is_none());
        assert_eq!(supervisors.next_retry_deadline(), None);
        assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
        assert!(supervisors.complete(lost(3), now).is_none());
        let retry = now + INITIAL_RETRY_DELAY;
        assert_eq!(supervisors.next_retry_deadline(), Some(retry));
        assert!(matches!(
            supervisors.begin_for_test(&id, generation(4), retry),
            ConnectTarget::Ssh(_)
        ));
    }

    #[test]
    fn shutdown_cancels_a_restart_already_handed_to_the_worker() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        let mode = ConnectMode::Restart(shepr_launch::RestartBoot::fixture());
        assert!(supervisors.request(&id, mode, now));
        let ConnectTarget::Ssh(mut connector) = supervisors.begin_for_test(&id, generation(2), now)
        else {
            panic!("expected SSH worker");
        };
        drop(supervisors);
        let error = connector
            .connect::<()>(now + RESTART_ATTEMPT_BUDGET, mode, |_| panic!("cancelled"))
            .expect_err("shutdown precedes even transport setup");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[tokio::test]
    async fn lost_watch_and_connect_workers_stop_without_replaying_consent() {
        let env = shepr_test_support::IsolatedEnv::new();
        let id = ClientEndpointId::Ssh(machine().label);
        for watch in [true, false] {
            let now = Instant::now();
            let mut supervisors = supervisors_for(&env, &[machine()], now);
            if watch {
                let event = supervisors.failed_attempt(
                    &id,
                    generation(2),
                    now,
                    EndpointFailure::no_server("absent"),
                );
                assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
            } else {
                let restart = ConnectMode::Restart(shepr_launch::RestartBoot::fixture());
                assert!(supervisors.request(&id, restart, now));
            }
            let started = supervisors.next_retry_deadline().expect("due");
            let target = supervisors.begin_for_test(&id, generation(3), started);
            assert_eq!(supervisors.endpoints[&id].watch_cancel().is_some(), watch);
            if watch {
                assert!(supervisors.request(&id, ConnectMode::Start, started));
            }
            assert!(supervisors.request_pending(&id));
            let event = run_attempt(id.clone(), generation(3), target, |_| {
                panic!("worker unwound in a nonfatal host")
            })
            .await;
            let Some(Err(failure)) = supervisors.complete(event, started) else {
                panic!("expected worker loss")
            };
            assert!(failure.to_string().contains("Relaunch"));
            assert_eq!(
                crate::shell::MachineState::after_failure(&failure),
                crate::shell::MachineState::Unavailable
            );
            assert!(!supervisors.request_pending(&id));
            assert!(!supervisors.request(&id, ConnectMode::Start, started));
            assert_eq!(supervisors.next_retry_deadline(), None);
        }
    }

    #[test]
    fn brief_ssh_reconnections_do_not_reset_backoff() {
        let env = shepr_test_support::IsolatedEnv::new();
        let mut now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        for attempt in 1..=5 {
            connected(&mut supervisors, &id, attempt, now);
            let failed = now + Duration::from_secs(15);
            assert!(supervisors.disconnected(&id, generation(attempt), failed));
            now = failed + INITIAL_RETRY_DELAY * (1 << (attempt - 1));
            assert_eq!(supervisors.next_retry_deadline(), Some(now));
        }
        connected(&mut supervisors, &id, 6, now);
        let failed = now + STABLE_CONNECTION_PERIOD;
        assert!(supervisors.disconnected(&id, generation(6), failed));
        assert_eq!(
            supervisors.next_retry_deadline(),
            Some(failed + INITIAL_RETRY_DELAY)
        );
    }

    #[test]
    fn retry_backoff_is_bounded() {
        assert_eq!(retry_delay(1), INITIAL_RETRY_DELAY);
        assert_eq!(retry_delay(100), MAX_RETRY_DELAY);
    }

    #[test]
    fn a_reconnecting_machine_retries_within_the_retry_promise() {
        let env = shepr_test_support::IsolatedEnv::new();
        let mut now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        for position in 2..22 {
            let event = supervisors.failed_attempt(
                &id,
                generation(position),
                now,
                EndpointFailure::retry("offline"),
            );
            assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
            let next = supervisors.next_retry_deadline().expect("retry");
            assert!(next <= now + RETRY_PROMISE);
            now = next;
        }
    }

    #[test]
    fn unavailable_saved_machine_stays_supervised_and_retries() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        let event = supervisors.failed_attempt(
            &id,
            generation(9),
            now,
            EndpointFailure::incompatible("old"),
        );
        assert_eq!(supervisors.next_retry_deadline(), None);
        assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
        let retry_at = now + ATTENTION_RETRY_DELAY;
        assert_eq!(supervisors.next_retry_deadline(), Some(retry_at));
        let event = supervisors.failed_attempt(
            &id,
            generation(10),
            retry_at,
            EndpointFailure::retry("link"),
        );
        assert!(matches!(
            supervisors.complete(event, retry_at),
            Some(Err(_))
        ));
        assert_eq!(
            supervisors.next_retry_deadline(),
            Some(retry_at + INITIAL_RETRY_DELAY)
        );
    }

    #[test]
    fn only_a_window_parks_for_host_key_confirmation() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        for window in [false, true] {
            let id = ClientEndpointId::Ssh(machine().label);
            let mut supervisors = supervisors_for(&env, &[machine()], now);
            supervisors.window_login = window;
            let failure = EndpointFailure::ssh(
                shepr_launch::SshFailureClass::HostKey,
                "Host key verification failed",
            );
            let event = supervisors.failed_attempt(&id, generation(9), now, failure);
            assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
            assert_eq!(supervisors.next_retry_deadline().is_none(), window);
        }
    }

    #[test]
    fn a_refused_login_waits_for_the_operators_retry() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        let refused = EndpointFailure::ssh(
            shepr_launch::SshFailureClass::Authentication,
            "Permission denied (publickey)",
        );
        let event = supervisors.failed_attempt(&id, generation(9), now, refused);
        assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
        assert_eq!(supervisors.next_retry_deadline(), None);
        let retry_at = now + ATTENTION_RETRY_DELAY;
        assert!(supervisors.request(&id, ConnectMode::Attach, retry_at));
        assert_eq!(supervisors.next_retry_deadline(), Some(retry_at));
        assert_eq!(
            due(&supervisors, &id, retry_at),
            Some(Operation::Connect(ConnectMode::Attach))
        );
    }

    #[test]
    fn a_slow_failed_attempt_still_meets_the_retry_promise_from_any_moment() {
        assert!(ATTEMPT_BUDGET < MAX_RETRY_DELAY);
        let env = shepr_test_support::IsolatedEnv::new();
        for failure in [
            EndpointFailure::retry("lost"),
            EndpointFailure::incompatible("old"),
        ] {
            let started = Instant::now();
            let id = ClientEndpointId::Ssh(machine().label);
            let mut supervisors = supervisors_for(&env, &[machine()], started);
            supervisors
                .endpoints
                .get_mut(&id)
                .expect("machine")
                .attempts = 30;
            let event = supervisors.failed_attempt(&id, generation(7), started, failure);
            let promised_at = started + Duration::from_millis(10);
            let gave_up = started + ATTEMPT_BUDGET;
            assert!(matches!(supervisors.complete(event, gave_up), Some(Err(_))));
            let next = supervisors.next_retry_deadline().expect("retry");
            assert!(next <= promised_at + RETRY_PROMISE);
            assert!(next < gave_up + RETRY_PROMISE);
        }
    }

    #[test]
    fn launch_machines_are_supervised_and_due_immediately() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let supervisors = supervisors_for(&env, &[machine()], now);
        let id = ClientEndpointId::Ssh(machine().label);
        assert!(supervisors.supervises(&id));
        assert_eq!(supervisors.next_retry_deadline(), Some(now));
        assert!(!supervisors_for(&env, &[], now).supervises(&id));
    }

    #[test]
    fn handshake_network_failures_retry_but_incompatibility_needs_attention() {
        let timeout = crate::errors::HandshakeError::ConnectionLost(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out",
        ))
        .class(None);
        assert!(
            !shepr_launch::EndpointFailure::from_error(&timeout)
                .disposition()
                .needs_attention()
        );
        let rejected = crate::errors::HandshakeError::HandshakeRejected {
            error: shepr_protocol::HandshakeRefusal::InvalidSurface(
                shepr_protocol::SurfaceRefusal::CellTooLarge,
            ),
        }
        .class(None);
        assert_eq!(rejected.kind(), std::io::ErrorKind::Unsupported);
        assert!(
            shepr_launch::EndpointFailure::from_error(&rejected)
                .disposition()
                .needs_attention()
        );
    }

    #[test]
    fn a_full_server_refusal_is_retried_and_names_the_limit() {
        let full = crate::errors::HandshakeError::HandshakeRejected {
            error: shepr_protocol::HandshakeRefusal::ConnectionLimit(
                shepr_protocol::LimitExceeded::new(
                    shepr_protocol::Limit::new(shepr_protocol::LimitKind::ConnectionCount, 64),
                    65,
                ),
            ),
        }
        .class(None);
        assert_eq!(full.kind(), std::io::ErrorKind::ConnectionAborted);
        assert!(
            !shepr_launch::EndpointFailure::from_error(&full)
                .disposition()
                .needs_attention()
        );
        assert!(
            full.to_string().contains("limit of 64 client connections"),
            "{full}"
        );
    }

    #[test]
    fn a_starting_server_refusal_is_retried() {
        let starting = crate::errors::HandshakeError::HandshakeRejected {
            error: shepr_protocol::HandshakeRefusal::ServerStarting,
        }
        .class(None);
        assert_eq!(starting.kind(), std::io::ErrorKind::ConnectionAborted);
        assert!(
            !shepr_launch::EndpointFailure::from_error(&starting)
                .disposition()
                .needs_attention()
        );
    }

    #[test]
    fn early_end_of_stream_and_shutdown_during_handshake_are_transient() {
        let eof =
            crate::errors::HandshakeError::Protocol(shepr_protocol::FramingError::UnexpectedEof)
                .class(None);
        assert_eq!(eof.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(
            !shepr_launch::EndpointFailure::from_error(&eof)
                .disposition()
                .needs_attention()
        );
        let shutdown = crate::errors::HandshakeError::ServerShutdown {
            reason: shepr_protocol::ShutdownReason::Stopping,
        }
        .class(None);
        assert!(
            !shepr_launch::EndpointFailure::from_error(&shutdown)
                .disposition()
                .needs_attention()
        );
        let malformed = crate::errors::HandshakeError::Protocol(
            shepr_protocol::FramingError::LimitExceeded(shepr_protocol::LimitExceeded::new(
                shepr_protocol::Limit::new(shepr_protocol::LimitKind::MessageBytes, 1),
                2,
            )),
        )
        .class(None);
        assert!(
            shepr_launch::EndpointFailure::from_error(&malformed)
                .disposition()
                .needs_attention()
        );
    }

    /// A welcome that does not decode surfaces as a handshake failure
    /// that needs attention: the endpoint is marked and the others keep running.
    #[test]
    fn a_welcome_that_does_not_decode_needs_attention() {
        let error = crate::errors::HandshakeError::Protocol(shepr_protocol::FramingError::Codec(
            shepr_protocol::codec::CodecError::InvalidUtf8,
        ))
        .class(None);
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        let diagnostic = shepr_launch::EndpointFailure::from_error(&error);
        assert!(diagnostic.disposition().needs_attention());
        assert!(diagnostic.to_string().contains("handshake failed"));
    }

    fn different_build() -> crate::errors::HandshakeError {
        crate::errors::HandshakeError::Preamble(
            shepr_protocol::preamble::PreambleError::DifferentBuild(
                shepr_protocol::preamble::PeerBuild {
                    build_id: "00000000deadbeef"
                        .parse()
                        .expect("canonical build fingerprint"),
                },
            ),
        )
    }

    /// With configured machines the launch check's refusal cannot fail the launch,
    /// so the Local endpoint's own diagnostic carries it: both builds, the
    /// forced stop and the plain attach command.
    #[test]
    fn a_local_build_mismatch_names_the_restart_guidance() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve().expect("isolated paths resolve");
        let now = Instant::now();
        let mut supervisors = EndpointSupervisors::new(Vec::new(), now).expect("test precondition");
        let guidance: Arc<str> =
            shepr_launch::guidance::build_mismatch_guidance(paths.server_address()).into();
        supervisors.add_local(paths.server_address().socket().into(), guidance, None, now);
        let Phase::Scheduled {
            target: ConnectTarget::Local {
                mismatch_guidance, ..
            },
            ..
        } = &supervisors.endpoints[&ClientEndpointId::Local].phase
        else {
            panic!("Local must have a Local target");
        };

        let error = different_build().class(Some(&**mismatch_guidance));
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        let diagnostic = shepr_launch::EndpointFailure::from_error(&error);
        assert!(diagnostic.disposition().needs_attention());
        let message = diagnostic.to_string();
        // The commands name this build's own entry point, which for a test
        // build is its running executable rather than the installed `shepr`.
        let entrypoint = shepr_launch::guidance::operator_entrypoint();
        for expected in [
            "handshake failed".to_owned(),
            "00000000deadbeef".to_owned(),
            shepr_protocol::BUILD_ID.to_owned(),
            format!("`{entrypoint} stop`"),
            format!("`{entrypoint}`"),
        ] {
            assert!(message.contains(&expected), "{expected}: {message}");
        }
        assert!(!message.contains('\n'), "{message}");
    }

    /// A configured machine's mismatch keeps the generic preamble text; its bridge
    /// and remote checks report the machine-specific way out.
    #[test]
    fn a_machine_build_mismatch_keeps_the_preamble_text() {
        let error = different_build().class(None);
        assert!(error.to_string().contains("Install the same shepr build"));
        assert!(error.to_string().contains("handshake failed"));
    }

    #[test]
    fn local_in_attention_is_retried() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let mut supervisors = supervisors_for(&env, &[], now);
        supervisors.add_local(
            PathBuf::from("local.sock"),
            Arc::from(""),
            Some(Err(&EndpointFailure::incompatible("old"))),
            now,
        );
        assert_eq!(
            supervisors.next_retry_deadline(),
            Some(now + ATTENTION_RETRY_DELAY)
        );
    }

    #[test]
    fn healthy_local_only_retries_after_its_connection_fails() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        supervisors.add_local(
            PathBuf::from("local.sock"),
            Arc::from(""),
            Some(Ok(generation(1))),
            now,
        );
        assert!(
            supervisors.endpoints[&ClientEndpointId::Local]
                .pending()
                .is_none()
        );
        assert!(!supervisors.disconnected(&ClientEndpointId::Local, generation(0), now));
        assert!(
            supervisors.endpoints[&ClientEndpointId::Local]
                .pending()
                .is_none()
        );
        assert!(supervisors.disconnected(&ClientEndpointId::Local, generation(1), now));
        assert_eq!(
            supervisors.endpoints[&ClientEndpointId::Local]
                .pending()
                .map(|(_, at)| at),
            Some(now + INITIAL_RETRY_DELAY)
        );
        assert_eq!(
            supervisors.endpoints[&ClientEndpointId::Ssh(machine().label)]
                .pending()
                .map(|(_, at)| at),
            Some(now)
        );
    }

    #[test]
    fn ssh_recovery_rejects_stale_generations_and_rechecks_attention() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        connected(&mut supervisors, &id, 4, now);
        assert!(!supervisors.disconnected(&id, generation(3), now));
        assert_eq!(supervisors.next_retry_deadline(), None);
        assert!(supervisors.disconnected(&id, generation(4), now));
        assert!(!supervisors.disconnected(&id, generation(4), now));
        let retry = now + INITIAL_RETRY_DELAY;
        assert_eq!(supervisors.next_retry_deadline(), Some(retry));
        let event = supervisors.failed_attempt(
            &id,
            generation(5),
            retry,
            EndpointFailure::incompatible("old"),
        );
        assert!(matches!(supervisors.complete(event, retry), Some(Err(_))));
        assert_eq!(
            supervisors.next_retry_deadline(),
            Some(retry + ATTENTION_RETRY_DELAY)
        );
    }

    fn due(
        supervisors: &EndpointSupervisors,
        id: &ClientEndpointId,
        now: Instant,
    ) -> Option<Operation> {
        let (operation, at) = supervisors.endpoints[id].pending()?;
        (at <= now).then_some(operation)
    }

    #[test]
    fn a_dropped_connection_reattaches_and_never_starts_a_server() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        let attach = Some(Operation::Connect(ConnectMode::Attach));
        assert_eq!(due(&supervisors, &id, now), attach);
        connected(&mut supervisors, &id, 2, now);
        let lost = now + Duration::from_secs(5);
        let shutdown = EndpointFailure::server_shutdown(shepr_protocol::ShutdownReason::Stopping);
        assert_eq!(
            supervisors.record_failure(&id, generation(2), &shutdown, lost),
            Some(EndpointFailureStatus::Reconnecting)
        );
        let retry_at = lost + MAX_RETRY_DELAY;
        assert_eq!(due(&supervisors, &id, retry_at), attach);
        let event = supervisors.failed_attempt(
            &id,
            generation(3),
            retry_at,
            EndpointFailure::no_server("no server"),
        );
        assert!(matches!(
            supervisors.complete(event, retry_at),
            Some(Err(_))
        ));
        let watch_at = retry_at + MAX_RETRY_DELAY;
        assert_eq!(
            due(&supervisors, &id, watch_at),
            Some(Operation::WatchForServer)
        );
        let event = EndpointSupervisorEvent {
            endpoint_id: id.clone(),
            generation: generation(4),
            target: Some(supervisors.begin_for_test(&id, generation(4), watch_at)),
            result: Ok(AttemptEnd::Watched(ServerWatchEnd::Ended)),
        };
        assert!(matches!(supervisors.complete(event, watch_at), Some(Ok(_))));
        assert_eq!(due(&supervisors, &id, watch_at), attach);
    }

    #[test]
    fn connect_runs_a_starting_attempt_ahead_of_anything_scheduled() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        let event = supervisors.failed_attempt(
            &id,
            generation(2),
            now,
            EndpointFailure::no_server("no server"),
        );
        assert!(matches!(supervisors.complete(event, now), Some(Err(_))));
        let watch_at = supervisors.next_retry_deadline().expect("scheduled watch");
        let target = supervisors.begin_for_test(&id, generation(3), watch_at);
        let cancel = Arc::clone(supervisors.endpoints[&id].watch_cancel().expect("watch"));
        let asked = watch_at + Duration::from_secs(1);
        assert!(supervisors.request(&id, ConnectMode::Start, asked));
        assert!(cancel.load(Ordering::Acquire));
        assert!(supervisors.request_pending(&id));
        assert_eq!(supervisors.next_retry_deadline(), None);
        let event = EndpointSupervisorEvent {
            endpoint_id: id.clone(),
            generation: generation(3),
            target: Some(target),
            result: Ok(AttemptEnd::Watched(ServerWatchEnd::Cancelled)),
        };
        assert!(matches!(supervisors.complete(event, asked), Some(Ok(_))));
        assert_eq!(supervisors.next_retry_deadline(), Some(asked));
        assert_eq!(
            due(&supervisors, &id, asked),
            Some(Operation::Connect(ConnectMode::Start))
        );
        let event =
            supervisors.failed_attempt(&id, generation(4), asked, EndpointFailure::retry("lost"));
        assert_eq!(supervisors.pending_request(&id), None);
        assert!(supervisors.request_pending(&id));
        assert!(matches!(supervisors.complete(event, asked), Some(Err(_))));
        assert!(!supervisors.request_pending(&id));
        assert_eq!(
            due(&supervisors, &id, asked + MAX_RETRY_DELAY),
            Some(Operation::Connect(ConnectMode::Attach))
        );
    }

    #[test]
    fn restart_is_its_own_attempt_mode() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        assert!(supervisors.request(
            &id,
            ConnectMode::Restart(shepr_launch::RestartBoot::fixture()),
            now
        ));
        assert_eq!(
            due(&supervisors, &id, now),
            Some(Operation::Connect(ConnectMode::Restart(
                shepr_launch::RestartBoot::fixture()
            )))
        );
    }

    #[test]
    fn requests_are_refused_for_local_and_for_a_connected_machine() {
        let env = shepr_test_support::IsolatedEnv::new();
        let now = Instant::now();
        let id = ClientEndpointId::Ssh(machine().label);
        let mut supervisors = supervisors_for(&env, &[machine()], now);
        supervisors.add_local(
            PathBuf::from("local.sock"),
            Arc::from(""),
            Some(Ok(generation(1))),
            now,
        );
        assert!(!supervisors.request(&ClientEndpointId::Local, ConnectMode::Start, now));

        connected(&mut supervisors, &id, 2, now);
        assert!(!supervisors.request(&id, ConnectMode::Start, now));
        assert_eq!(due(&supervisors, &id, now), None);
    }
}
