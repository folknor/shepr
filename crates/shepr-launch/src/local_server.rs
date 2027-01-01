//! Local server rendezvous for the TUI and the SSH bridge: find the running
//! server, or start one and wait until it proves itself.
//!
//! The server is the `shepr-server` executable installed beside the running
//! `shepr`. A launch is:
//!
//! 1. Probe the server socket and ask a live listener for status. Gone permits
//!    launch, Starting and Stopping are waited out, Running carries the build
//!    identity, and Unresponsive is a failure. An inaccessible socket or a
//!    listener served by another user never permits a successor.
//! 2. Only for the build profile's own runtime address: take the launch lock
//!    in the runtime directory, so simultaneous first clients start one
//!    server, and probe again under it.
//! 3. Start `shepr-server --client-spawned` detached in its own session, its
//!    stderr going to a boot log in the runtime directory until its own
//!    logging is up, and hold it in a
//!    guard that cancels an unpublished daemon on launch failure.
//! 4. Poll until the child answers a status request with this build's
//!    identity, noticing a child that dies on the way. Any answer from the child
//!    already protects its final save from launch cancellation.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use shepr_api::schema::SiblingServerJson;
use shepr_core::env::EnvVar;
use shepr_platform::SpawnedDaemon;
use shepr_platform::ipc::FlockLock;

use crate::daemon_exit::DaemonExit;
use crate::failure::RemoteFailureClass;
use crate::guidance;
use crate::invocation::{SERVER_BINARY_NAME, ServerInvocation, parse_server_version_line};
use crate::limits::{
    BOOT_LOG_MAX_BYTES, DAEMON_RESTART_INTERVAL, LAUNCH_LOCK_WAIT_GRACE, LIFECYCLE_POLL_INTERVAL,
    SIBLING_VERSION_OUTPUT_BYTES, SIBLING_VERSION_TIMEOUT, STATUS_REQUEST_TIMEOUT,
};
use crate::status::{RuntimeStatus, ServerPresence};

pub use crate::limits::SERVER_READY_TIMEOUT;

/// A local launch failure retains its cause and the full operator diagnostic.
#[derive(Debug)]
pub enum LaunchError {
    Unresponsive {
        message: String,
    },
    DifferentBuild {
        message: String,
    },
    OverrideMissing {
        message: String,
    },
    TransitionTimeout {
        message: String,
    },
    DaemonFailed {
        class: DaemonExit,
        message: String,
    },
    BootLogOverflow {
        message: String,
    },
    BootTimeout {
        message: String,
    },
    SiblingBuildMismatch {
        message: String,
    },
    Executable(io::Error),
    LaunchLock(io::Error),
    /// Deliberately one variant: it carries the `io::Error` of the version-line
    /// read and of the daemon spawn, and nothing branches on it beyond
    /// `kind()`, so splitting it would add variants no caller distinguishes.
    /// The failures a caller does tell apart, `Executable` and `LaunchLock`,
    /// are already separate variants.
    Io(io::Error),
}

impl LaunchError {
    pub fn kind(&self) -> io::ErrorKind {
        match self {
            Self::TransitionTimeout { .. } | Self::BootTimeout { .. } => io::ErrorKind::TimedOut,
            Self::OverrideMissing { .. } => io::ErrorKind::NotFound,
            Self::Executable(error) | Self::LaunchLock(error) | Self::Io(error) => error.kind(),
            _ => io::ErrorKind::Other,
        }
    }

    /// What this failure asks of the operator when it ends the SSH bridge on
    /// a remote host, which reports it to the client as this class.
    ///
    /// Every variant is classified here, with no wildcard arm, so a new one
    /// must be. A failure the operator text tells someone to fix on the host
    /// (an install, a server that will not answer, a refused configuration, a
    /// socket override naming no server) needs repair; a wait that ran out
    /// while a server was starting or another launcher held the lock is
    /// retried.
    pub fn remote_failure_class(&self) -> RemoteFailureClass {
        use RemoteFailureClass::{Repair, Retry};
        match self {
            Self::Unresponsive { .. }
            | Self::DifferentBuild { .. }
            | Self::OverrideMissing { .. }
            | Self::BootLogOverflow { .. }
            | Self::SiblingBuildMismatch { .. }
            | Self::Executable(_) => Repair,
            Self::TransitionTimeout { .. } | Self::BootTimeout { .. } => Retry,
            Self::DaemonFailed { class, .. } => match class {
                DaemonExit::ConfigRefused | DaemonExit::Failed => Repair,
                // A clean boot exit can be transient; an AlreadyRunning exit
                // means the next attempt can probe the competing occupant.
                DaemonExit::Clean | DaemonExit::AlreadyRunning => Retry,
            },
            Self::LaunchLock(error) | Self::Io(error) => {
                RemoteFailureClass::launch_io(error.kind())
            }
        }
    }
}

impl std::fmt::Display for LaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unresponsive { message }
            | Self::DifferentBuild { message }
            | Self::OverrideMissing { message }
            | Self::TransitionTimeout { message }
            | Self::DaemonFailed { message, .. }
            | Self::BootLogOverflow { message }
            | Self::BootTimeout { message }
            | Self::SiblingBuildMismatch { message } => f.write_str(message),
            Self::Executable(error) | Self::LaunchLock(error) | Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for LaunchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Executable(error) | Self::LaunchLock(error) | Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for LaunchError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A direct client checks the build before attaching. An SSH bridge accepts a
/// running server of another build and answers the client with that build's
/// preamble itself, so the client still reports a typed mismatch.
#[derive(Clone, Copy)]
pub enum BuildCheck {
    BeforeAttach,
    AtClientHandshake,
}

/// The server [`ensure_running`] accepted.
#[derive(Debug)]
pub struct ServerReady {
    /// The status of the server: the one probed, or the one launched and
    /// verified.
    pub status: RuntimeStatus,
    /// What the server this call launched wrote to its boot log before it was
    /// ready, for the operator: usually that it could not open its own log
    /// file, so the boot log is its only record. `None` when this call did not
    /// launch the accepted server or the boot log was empty. This crate does
    /// not print.
    pub boot_notice: Option<String>,
}

/// Ensures a server is listening, with the caller's build-check policy, and
/// returns the server it accepted.
///
/// A server this call starts is verified to be this build before it returns,
/// whatever the policy: the policy governs only a server that was already
/// running.
// `timeout` is already an explicit tuning point. The lock, socket transition
// and daemon readiness are separate phases: a lock waiter must still give its
// own daemon a full boot window after the prior launcher leaves.
pub fn ensure_running(
    paths: &shepr_paths::AppPaths,
    timeout: Duration,
    build_check: BuildCheck,
) -> Result<ServerReady, LaunchError> {
    // Reject an unrepresentable budget even on the fast attach path.
    let lock_wait = timeout.saturating_add(LAUNCH_LOCK_WAIT_GRACE);
    launch_deadline(real_now(), lock_wait)?;
    let already_running = |status| ServerReady {
        status,
        boot_notice: None,
    };
    match probe_server(paths)? {
        Probed::Running(status) => {
            shepr_platform::structured_log!(INFO, event = launch.server_start, outcome = Unchanged, socket = %paths.server_address().socket().display(), build_id = %status.build_id, boot_id = %status.boot_id, "server already running");
            return accept_running(paths, status, build_check).map(already_running);
        }
        Probed::Unresponsive => return Err(unresponsive_error(paths)),
        Probed::Starting(_) | Probed::Stopping(_)
            if !paths.server_address().is_runtime_address() =>
        {
            return wait_for_overridden_server(paths, timeout, build_check).map(already_running);
        }
        Probed::NoServer | Probed::Starting(_) | Probed::Stopping(_) => {}
    }
    require_own_runtime_address(paths)?;
    let _lock = acquire_launch_lock(paths, lock_wait).map_err(LaunchError::LaunchLock)?;
    // One budget covers every socket transition while this client owns the
    // launch lock; a server that repeatedly starts and releases cannot reset it.
    let transition_deadline = launch_deadline(real_now(), timeout)?;
    // A client that held the lock before us may have finished its launch.
    match wait_for_server_socket_to_settle_until(paths, transition_deadline, timeout)? {
        SettledServer::Running(status) => {
            shepr_platform::structured_log!(INFO, event = launch.server_start, outcome = Unchanged, socket = %paths.server_address().socket().display(), build_id = %status.build_id, boot_id = %status.boot_id, "server started by another client");
            return accept_running(paths, status, build_check).map(already_running);
        }
        SettledServer::Unresponsive => return Err(unresponsive_error(paths)),
        SettledServer::NoServer => {}
    }

    // The sibling is needed only if this client actually has to start a
    // daemon. Resolve it after transition waits so a missing install cannot
    // prevent attaching to a server that is already coming up.
    let server = server_executable().map_err(LaunchError::Executable)?;
    shepr_platform::structured_log!(INFO, event = launch.server_start, outcome = Started, server = %server.display(), "no server running, starting the server daemon");
    let launched = launch_daemon(paths, &server, timeout)?;
    let status = accept_running(paths, launched.status, build_check)?;
    Ok(ServerReady {
        status,
        boot_notice: launched.boot_notice,
    })
}

/// The operator notice for a boot log a ready server left non-empty, or `None`
/// when it is empty. `launch_with_outcome` keeps the file for this.
fn ready_boot_notice(boot_log: &Path) -> Option<String> {
    let tail = match shepr_platform::read_boot_log_tail(boot_log) {
        Ok(tail) if tail.is_empty() => return None,
        Ok(tail) => tail,
        Err(error) => format!("(unreadable: {error})"),
    };
    Some(crate::guidance::ready_boot_log_notice(boot_log, &tail))
}

/// Only attribute boot-log output to a server whose boot identity names the
/// daemon this launch spawned. A competing server can answer while this
/// daemon reports `AlreadyRunning`, and its boot log may contain that failed
/// daemon's stderr.
fn ready_boot_notice_for_launch(boot_log: &Path, started_by_this_call: bool) -> Option<String> {
    if started_by_this_call {
        ready_boot_notice(boot_log)
    } else {
        None
    }
}

/// What is running at the local server address, without ever starting a server:
/// the status of a stable server that answers, or `None` when no restartable
/// server is present or the server is stopping. A server that is still
/// starting is waited out first, within the launcher's readiness budget, so
/// the pre-TUI restart offer sees a different-build server once it has
/// finished restoring; one that does not settle in time is a
/// [`LaunchError::TransitionTimeout`]. A live listener that does not answer,
/// or a socket that cannot be judged, is an error, as it is for a launch, and
/// the same [`LaunchError`] a launch would report: `Unresponsive` for the
/// silent listener, `Io` for the socket. `on_starting` runs once before that
/// wait, so the CLI can say why it pauses; this crate does not print.
pub fn running_server_status(
    paths: &shepr_paths::AppPaths,
    on_starting: impl FnOnce(),
) -> Result<Option<RuntimeStatus>, LaunchError> {
    let probed = match probe_server(paths)? {
        Probed::Starting(_) => {
            on_starting();
            // The launcher's readiness budget. A boot that cannot settle
            // within it gets no restart offer: the error says so, and the
            // launch that follows waits for it under its own budget.
            // clock-io-ok: bounds a wait on another process's real socket.
            let deadline = Instant::now() + SERVER_READY_TIMEOUT;
            wait_for_server_socket_to_settle_until(paths, deadline, SERVER_READY_TIMEOUT)?.into()
        }
        probed => probed,
    };
    match probed {
        Probed::Running(status) => Ok(Some(status)),
        Probed::NoServer | Probed::Starting(_) | Probed::Stopping(_) => Ok(None),
        Probed::Unresponsive => Err(unresponsive_error(paths)),
    }
}

/// What is at the local server address, read the way a launch probes it but
/// never starting a server: an attach-only SSH bridge and the remote watcher
/// that waits for a server to appear read this.
pub fn server_presence(paths: &shepr_paths::AppPaths) -> io::Result<ServerPresence> {
    crate::status::read_server_presence_at(paths.server_address().socket(), STATUS_REQUEST_TIMEOUT)
}

// ---------------------------------------------------------------------------
// Probing
// ---------------------------------------------------------------------------

/// What a probe of the local server found.
#[derive(Debug)]
enum Probed {
    /// The socket has no live listener.
    NoServer,
    /// The socket answers that the server is still restoring.
    Starting(u32),
    /// A server listens and answered a status request.
    Running(RuntimeStatus),
    /// Something listens but gave no status answer within the deadline.
    Unresponsive,
    /// The server is stopping and no longer accepts TUI connections.
    Stopping(u32),
}

fn probe_server(paths: &shepr_paths::AppPaths) -> io::Result<Probed> {
    probe_server_until(paths, real_now() + STATUS_REQUEST_TIMEOUT)
}

fn probe_server_until(paths: &shepr_paths::AppPaths, deadline: Instant) -> io::Result<Probed> {
    let deadline = deadline.min(real_now() + STATUS_REQUEST_TIMEOUT);
    crate::status::read_timely_server_presence(paths.server_address().socket(), deadline)
        .map(Probed::from)
        .map_err(|error| with_build_guidance(paths, error))
}

fn observe_server_until(paths: &shepr_paths::AppPaths, deadline: Instant) -> io::Result<Probed> {
    probe_server_at_until(paths.server_address().socket(), deadline)
        .map_err(|error| with_build_guidance(paths, error))
}

/// An answer this build cannot read usually comes from another build.
fn with_build_guidance(paths: &shepr_paths::AppPaths, error: io::Error) -> io::Error {
    if error.kind() != io::ErrorKind::InvalidData {
        return error;
    }
    io::Error::new(
        error.kind(),
        format!("{error}\n\n{}", build_mismatch_guidance(paths)),
    )
}

/// Probes the server socket, and follows a live one with a bounded status
/// request rather than trusting that a connect succeeded. An unreachable
/// socket (permission, a non-socket in the way, a symlink loop) and a listener
/// served by another user are errors: neither proves absence, so neither may
/// lead to a second server. The status request itself checks who serves the
/// socket before writing to it.
fn probe_server_at_until(socket: &Path, deadline: Instant) -> io::Result<Probed> {
    crate::status::read_server_presence_until(socket, deadline).map(Probed::from)
}

impl From<ServerPresence> for Probed {
    fn from(presence: ServerPresence) -> Self {
        match presence {
            ServerPresence::Gone => Self::NoServer,
            ServerPresence::Starting(status) => Self::Starting(status.boot_id.process_id()),
            ServerPresence::Running(status) => Self::Running(status),
            ServerPresence::Stopping(status) => Self::Stopping(status.boot_id.process_id()),
            ServerPresence::Unresponsive => Self::Unresponsive,
        }
    }
}

/// What a transition wait settles on: never a socket still in transition.
#[derive(Debug)]
enum SettledServer {
    NoServer,
    Running(RuntimeStatus),
    Unresponsive,
}

impl From<SettledServer> for Probed {
    fn from(settled: SettledServer) -> Self {
        match settled {
            SettledServer::NoServer => Self::NoServer,
            SettledServer::Running(status) => Self::Running(status),
            SettledServer::Unresponsive => Self::Unresponsive,
        }
    }
}

/// Waits through a server transition until the server socket disappears or
/// a different stable probe result appears. Launch callers hold their profile
/// lock while waiting, so another client cannot start a competing successor
/// in that interval; startup preflight uses this only to observe a transition.
fn wait_for_server_socket_to_settle_until(
    paths: &shepr_paths::AppPaths,
    deadline: Instant,
    timeout: Duration,
) -> Result<SettledServer, LaunchError> {
    let mut probe = || probe_server_until(paths, deadline);
    wait_for_server_socket_to_settle_until_with(
        paths,
        deadline,
        timeout,
        &mut probe,
        &mut real_now,
        &mut std::thread::sleep,
    )
}

fn wait_for_server_socket_to_settle_until_with(
    paths: &shepr_paths::AppPaths,
    deadline: Instant,
    timeout: Duration,
    probe: &mut impl FnMut() -> io::Result<Probed>,
    now: &mut impl FnMut() -> Instant,
    sleep: &mut impl FnMut(Duration),
) -> Result<SettledServer, LaunchError> {
    let mut first = true;
    while now() < deadline {
        let observation = probe();
        let remaining = deadline.saturating_duration_since(now());
        if remaining.is_zero() {
            break;
        }
        match observation? {
            Probed::NoServer => return Ok(SettledServer::NoServer),
            Probed::Running(status) => return Ok(SettledServer::Running(status)),
            Probed::Unresponsive => return Ok(SettledServer::Unresponsive),
            Probed::Starting(_) | Probed::Stopping(_) => {}
        }
        if first {
            first = false;
            shepr_platform::structured_log!(
                INFO,
                event = launch.server_start,
                outcome = Pending,
                "the server socket is in transition; waiting for it to settle"
            );
        }
        sleep(LIFECYCLE_POLL_INTERVAL.min(deadline.saturating_duration_since(now())));
    }
    Err(server_transition_timeout(paths, timeout))
}

fn server_transition_timeout(paths: &shepr_paths::AppPaths, timeout: Duration) -> LaunchError {
    LaunchError::TransitionTimeout {
        message: guidance::server_transition_timeout(paths.server_address().socket(), timeout),
    }
}

/// An override names an existing server and can never launch one. If that
/// server is transitioning, wait for it to become attachable or disappear
/// before reporting the stable result.
fn wait_for_overridden_server(
    paths: &shepr_paths::AppPaths,
    timeout: Duration,
    build_check: BuildCheck,
) -> Result<RuntimeStatus, LaunchError> {
    let deadline = launch_deadline(real_now(), timeout)?;
    match wait_for_server_socket_to_settle_until(paths, deadline, timeout)? {
        SettledServer::Running(status) => accept_running(paths, status, build_check),
        SettledServer::NoServer => Err(no_server_at_override(paths)),
        SettledServer::Unresponsive => Err(unresponsive_error(paths)),
    }
}

fn unresponsive_error(paths: &shepr_paths::AppPaths) -> LaunchError {
    LaunchError::Unresponsive {
        message: guidance::unresponsive_server(paths.server_address()),
    }
}

/// Applies the caller's policy to a running server's build.
fn accept_running(
    paths: &shepr_paths::AppPaths,
    status: RuntimeStatus,
    build_check: BuildCheck,
) -> Result<RuntimeStatus, LaunchError> {
    if status.build_id.is_this_build() {
        return Ok(status);
    }
    match build_check {
        BuildCheck::BeforeAttach => Err(running_build_mismatch(paths, &status)),
        BuildCheck::AtClientHandshake => Ok(status),
    }
}

fn running_build_mismatch(paths: &shepr_paths::AppPaths, status: &RuntimeStatus) -> LaunchError {
    LaunchError::DifferentBuild {
        message: guidance::running_build_mismatch(paths.server_address(), status),
    }
}

fn build_mismatch_guidance(paths: &shepr_paths::AppPaths) -> String {
    guidance::build_mismatch_guidance(paths.server_address())
}

/// A client starts a server only for its profile's own runtime address. A
/// socket override names a server that is already running (a pane's own, or a
/// test's); a server started for it would only meet the data directory lease
/// the profile's real server holds.
fn require_own_runtime_address(paths: &shepr_paths::AppPaths) -> Result<(), LaunchError> {
    let address = paths.server_address();
    if address.is_runtime_address() {
        return Ok(());
    }
    Err(no_server_at_override(paths))
}

fn no_server_at_override(paths: &shepr_paths::AppPaths) -> LaunchError {
    LaunchError::OverrideMissing {
        message: guidance::no_server_at_override(paths.server_address(), paths.runtime_dir()),
    }
}

// ---------------------------------------------------------------------------
// The server executable
// ---------------------------------------------------------------------------

/// The `shepr-server` installed beside the running client.
///
/// The client is found through `launch_executable`, which follows an
/// executable an install replaced on disk, and only its file name is swapped:
/// no `PATH` lookup and no environment override chooses the server. A missing
/// or non-executable sibling is an install error naming the path.
pub fn server_executable() -> io::Result<PathBuf> {
    let client = shepr_platform::launch_executable().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("failed to determine the shepr executable path: {error}"),
        )
    })?;
    sibling_server_executable(&client)
}

fn sibling_server_executable(client: &Path) -> io::Result<PathBuf> {
    // Filesystem details stay at this boundary; actionable installation wording
    // belongs to guidance, which also names both executables.
    let server = client.with_file_name(SERVER_BINARY_NAME);
    let install_hint = guidance::local_install_hint();
    match std::fs::metadata(&server) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file; {install_hint}", server.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "{SERVER_BINARY_NAME} was not found at {}; {install_hint}",
                    server.display()
                ),
            ));
        }
        Err(error) => {
            return Err(io::Error::new(
                error.kind(),
                format!("cannot inspect {}: {error}", server.display()),
            ));
        }
    }
    if let Err(error) = shepr_platform::check_execute_access(&server) {
        return Err(io::Error::new(
            error.kind(),
            format!(
                "{} is not executable: {error}; {install_hint}",
                server.display()
            ),
        ));
    }
    Ok(server)
}

/// The identity of the `shepr-server` installed beside the running client, for
/// `status client`: its resolved path and the build its `--version` reports, or
/// why neither could be had. It never fails, since a broken installation is what
/// the report exists to show; a remote client's discovery reads it to check
/// that the installed pair is one build.
pub fn sibling_server_status() -> SiblingServerJson {
    let client = match shepr_platform::launch_executable() {
        Ok(client) => client,
        Err(error) => {
            return SiblingServerJson {
                binary: None,
                identity: Err(format!(
                    "failed to determine the shepr executable path: {error}"
                )),
            };
        }
    };
    let binary = client.with_file_name(SERVER_BINARY_NAME);
    let identity = sibling_server_executable(&client)
        .and_then(|server| read_server_version_line(&server, SIBLING_VERSION_TIMEOUT))
        .and_then(|line| {
            parse_server_version_line(&line).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unrecognized --version output {line:?}"),
                )
            })
        });
    SiblingServerJson {
        binary: Some(binary.display().to_string()),
        identity: identity.map_err(|error| error.to_string()),
    }
}

/// Drain both pipes on each poll, including one last pass after exit. A
/// descendant may keep either writer open indefinitely.
fn version_output(
    child: &mut Child,
    deadline: Instant,
    server: &Path,
    mut now: impl FnMut() -> Instant,
    mut sleep: impl FnMut(Duration),
) -> io::Result<String> {
    use std::os::fd::AsRawFd as _;

    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr"))?;
    shepr_platform::set_nonblocking(stdout.as_raw_fd())?;
    shepr_platform::set_nonblocking(stderr.as_raw_fd())?;
    let mut output = Vec::new();
    let mut diagnostic = Vec::new();
    while now() < deadline {
        let status = child.try_wait()?;
        if drain_version_pipe(&mut stdout, &mut output)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} --version printed more than {SIBLING_VERSION_OUTPUT_BYTES} bytes",
                    server.display()
                ),
            ));
        }
        // Keep the start of a long diagnostic. It must neither fail a good
        // answer nor hide the exit status it explains.
        if drain_version_pipe(&mut stderr, &mut diagnostic)? {
            diagnostic.truncate(SIBLING_VERSION_OUTPUT_BYTES);
        }
        let remaining = deadline.saturating_duration_since(now());
        if remaining.is_zero() {
            break;
        }
        if let Some(status) = status {
            if !status.success() {
                let detail = String::from_utf8_lossy(&diagnostic);
                return Err(io::Error::other(format!(
                    "{} --version failed ({status}): {}",
                    server.display(),
                    detail.trim()
                )));
            }
            let text = String::from_utf8_lossy(&output);
            return Ok(text.lines().next().unwrap_or_default().to_owned());
        }
        sleep(LIFECYCLE_POLL_INTERVAL.min(remaining));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("{} --version timed out", server.display()),
    ))
}

/// Appends what the pipe holds now. Stops and returns true once `output`
/// exceeds [`SIBLING_VERSION_OUTPUT_BYTES`], so an endless writer cannot hold
/// the caller past its deadline.
fn drain_version_pipe(pipe: &mut impl io::Read, output: &mut Vec<u8>) -> io::Result<bool> {
    let mut buffer = [0; SIBLING_VERSION_OUTPUT_BYTES + 1];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => return Ok(false),
            Ok(count) => {
                output.extend_from_slice(&buffer[..count]);
                if output.len() > SIBLING_VERSION_OUTPUT_BYTES {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Runs `server --version` under a deadline and returns its first output line.
/// A child that outlives the deadline is killed and reaped.
fn read_server_version_line(server: &Path, timeout: Duration) -> io::Result<String> {
    let deadline = launch_deadline(real_now(), timeout)?;
    // Reserve the waiter before creating a child. Thread exhaustion then
    // fails the probe without leaving an unowned zombie or blocking cleanup.
    let (send, receive) = std::sync::mpsc::channel::<Child>();
    std::thread::Builder::new()
        .name("version-reaper".into())
        .spawn(move || {
            if let Ok(mut child) = receive.recv()
                && let Err(error) = child.wait()
            {
                shepr_platform::structured_log!(WARN, event = launch.probe_reap, outcome = Error, %error, "could not reap server version probe");
            }
        })?;
    let mut command = shepr_platform::child_command(server, Path::new("/"));
    command
        .args(ServerInvocation::Version.args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("failed to run {} --version: {error}", server.display()),
        )
    })?;
    let result = version_output(&mut child, deadline, server, real_now, std::thread::sleep);
    if result.is_err() {
        // Child::kill leaves a child already reaped by try_wait alone.
        if let Err(error) = child.kill() {
            shepr_platform::structured_log!(WARN, event = launch.probe_kill, outcome = Error, %error, server = %server.display(), "could not kill server version probe");
        }
        send.send(child).ok();
    }
    result
}

// ---------------------------------------------------------------------------
// The launch lock
// ---------------------------------------------------------------------------

/// Takes the launch lock of the profile's runtime directory, polling without
/// blocking for at most `wait`.
///
/// The lock is keyed to the profile, not to a socket path: socket overrides
/// move only the socket, so every server of one profile competes for the same
/// data directory lease anyway.
fn acquire_launch_lock(paths: &shepr_paths::AppPaths, wait: Duration) -> io::Result<FlockLock> {
    shepr_platform::create_private_runtime_directory(paths.runtime_dir()).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot create the runtime directory {}: {error}",
                paths.runtime_dir().display()
            ),
        )
    })?;
    acquire_launch_lock_with(
        &paths.launch_lock_path(),
        wait,
        &mut real_now,
        &mut std::thread::sleep,
    )
}

// Keep clock and sleep paired: callers can advance a fake monotonic clock on
// each sleep without waiting out a contended lock's production budget.
fn acquire_launch_lock_with(
    lock_path: &Path,
    wait: Duration,
    now: &mut impl FnMut() -> Instant,
    sleep: &mut impl FnMut(Duration),
) -> io::Result<FlockLock> {
    let deadline = launch_deadline(now(), wait)?;
    while now() < deadline {
        let attempt = shepr_platform::ipc::acquire_flock_lock(
            lock_path,
            shepr_platform::ipc::LockWait::FailIfHeld,
        );
        let remaining = deadline.saturating_duration_since(now());
        if remaining.is_zero() {
            break;
        }
        match attempt {
            Ok(lock) => return Ok(lock),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                sleep(LIFECYCLE_POLL_INTERVAL.min(remaining));
            }
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!(
                        "cannot take the launch lock {}: {error}",
                        lock_path.display()
                    ),
                ));
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!(
            "timed out waiting {}ms for the launch lock {}",
            wait.as_millis(),
            lock_path.display()
        ),
    ))
}

fn launch_deadline(start: Instant, timeout: Duration) -> io::Result<Instant> {
    start
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "launch timeout is too large"))
}

/// The production clock of the launch loops.
fn real_now() -> Instant {
    // clock-io-ok: the production adapter measures actual launch wait time.
    Instant::now()
}

// ---------------------------------------------------------------------------
// Starting the daemon
// ---------------------------------------------------------------------------

/// The files a launch names in its failure messages.
struct LaunchFiles<'a> {
    /// The `shepr-server` being started.
    server: &'a Path,
    /// Where its stderr goes while it boots.
    boot_log: &'a Path,
    /// Where it logs once tracing is up.
    server_log: &'a Path,
}

fn launch_daemon(
    paths: &shepr_paths::AppPaths,
    server: &Path,
    timeout: Duration,
) -> Result<LaunchOutcome, LaunchError> {
    let boot_log = paths.boot_log_path();
    let server_log = paths.server_log();
    let working_dir = server_daemon_working_dir(paths);
    launch_with_outcome(
        &LaunchFiles {
            server,
            boot_log: &boot_log,
            server_log: &server_log,
        },
        timeout,
        |stderr| {
            // Keep startup attached to the child guard below. A transient
            // `systemd-run --user --scope` needs an active user manager and
            // waits synchronously for its command to exit, which would block
            // readiness checks; an asynchronous service launch would need a
            // different owner for startup failure cleanup. Without lingering,
            // a user scope also ends with the user manager after the last login.
            // `setsid` separates the terminal session, but logind's cgroup
            // policy still applies.
            let mut command = build_server_daemon_command(
                server,
                &working_dir,
                paths
                    .current_dir()
                    .map(shepr_core::absolute_path::AbsolutePath::as_path),
            );
            command.stderr(stderr);
            command.spawn()
        },
        |deadline| observe_server_until(paths, deadline),
        &mut real_now,
        &mut std::thread::sleep,
    )
}

struct LaunchOutcome {
    status: RuntimeStatus,
    boot_notice: Option<String>,
}

/// Starts the daemon through `spawn` (handed the boot log as its stderr) and
/// polls `probe` until the daemon answers with this build's identity.
///
/// Any answer from this daemon retires cancellation:
/// it can already have accepted a stop that waits on an unbounded save. A
/// daemon that first listens after the last probe, or that never answers one in
/// time, can still be killed while it saves after such a stop. That race is
/// accepted: it needs a stop sent within the launch to a server nobody has seen
/// answer, the save replaces the old file whole, and the alternatives are
/// leaving hung startups alive or a cancellation protocol for this alone. The
/// daemon exiting because another server already holds the runtime is not a
/// failure yet: the occupant is what the client will attach to, so polling
/// goes on for it until the deadline. An occupant of another build that
/// answers is returned for the caller's build-check policy; one that answers
/// that it is stopping is never returned, only polled past until its socket
/// goes. While nothing listens, such a daemon is started again every
/// [`DAEMON_RESTART_INTERVAL`]: the holder may be a server that is still
/// starting before its socket bind, or one that has released its socket and
/// still holds its lease. The launch is owed a daemon of its own once the
/// lease is free. The result records whether the accepted boot identity names
/// the daemon this call spawned, so only that daemon's stderr is reported as
/// its boot notice.
// The injected clock and sleeper also permit deterministic daemon restart
// pacing; real subprocess IO tests may still choose the real clock.
fn launch_with_outcome(
    files: &LaunchFiles<'_>,
    timeout: Duration,
    mut spawn: impl FnMut(Stdio) -> io::Result<Child>,
    mut probe: impl FnMut(Instant) -> io::Result<Probed>,
    now: &mut impl FnMut() -> Instant,
    sleep: &mut impl FnMut(Duration),
) -> Result<LaunchOutcome, LaunchError> {
    let boot_log = shepr_platform::open_boot_log(files.boot_log).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot open the server boot log {}: {error}",
                files.boot_log.display()
            ),
        )
    })?;
    // The launcher's own handle on the log, to bound its size while the daemon
    // boots and to see whether the daemon left anything in it once it is up.
    let boot_log_handle = boot_log.try_clone().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot open the server boot log {}: {error}",
                files.boot_log.display()
            ),
        )
    })?;
    let spawn_daemon = |spawn: &mut dyn FnMut(Stdio) -> io::Result<Child>| {
        let stderr = boot_log.try_clone().map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot open the server boot log {}: {error}",
                    files.boot_log.display()
                ),
            )
        })?;
        let child = spawn(Stdio::from(stderr)).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("failed to start {}: {error}", files.server.display()),
            )
        })?;
        let process_id = child.id();
        shepr_platform::structured_log!(
            INFO,
            event = launch.server_spawn,
            outcome = Ok,
            pid = child.id(),
            "server daemon spawned"
        );
        Ok::<_, io::Error>((SpawnedDaemon::new(child), process_id))
    };
    let (mut daemon, mut daemon_process_id) = spawn_daemon(&mut spawn)?;
    let mut last_spawn = now();

    let deadline = launch_deadline(last_spawn, timeout)?;
    let mut exited: Option<ExitStatus> = None;
    loop {
        if exited.is_none() {
            exited = daemon.try_wait().map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("cannot check the server daemon: {error}"),
                )
            })?;
            if let Some(status) = exited {
                shepr_platform::structured_log!(INFO, event = launch.server_start, outcome = Ended, %status, "server daemon exited during boot");
            }
        }

        // A daemon that failed outright takes precedence over what the probe
        // says, unless a server is up: the failure may be a race that some
        // other server won.
        let failed = exited
            .filter(|status| DaemonExit::from_code(status.code()) != DaemonExit::AlreadyRunning);
        let started = now();
        if started >= deadline {
            return Err(failed.map_or_else(
                || boot_timeout(files, timeout, exited.is_some()),
                |status| boot_failure(files, status),
            ));
        }
        let probe_deadline = deadline.min(started + STATUS_REQUEST_TIMEOUT);
        let probed = match probe(probe_deadline) {
            Ok(probed) => probed,
            Err(error) => {
                return Err(
                    failed.map_or(LaunchError::Io(error), |status| boot_failure(files, status))
                );
            }
        };
        // Even a late answer protects this daemon's possible final save.
        // Record publication before rejecting a late readiness result.
        let answering_pid = match &probed {
            Probed::Starting(pid) | Probed::Stopping(pid) => Some(*pid),
            Probed::Running(status) => Some(status.boot_id.process_id()),
            Probed::NoServer | Probed::Unresponsive => None,
        };
        if answering_pid == Some(daemon_process_id) {
            daemon.mark_published();
        }
        let observed = now();
        if observed >= deadline {
            return Err(boot_timeout(files, timeout, exited.is_some()));
        }
        let probed = if observed >= probe_deadline {
            Probed::Unresponsive
        } else {
            probed
        };
        let nothing_listens = matches!(probed, Probed::NoServer);
        if let Probed::Running(status) = probed {
            if status.build_id.is_this_build() {
                let started_by_this_call =
                    boot_id_names_process(&status.boot_id, daemon_process_id);
                // The boot log is not emptied here: a server whose own log
                // file could not be opened writes its ready notice saying so
                // into it and keeps it as the only record of its later
                // panics, so emptying it would hide that there is no server
                // log. A server with a log points stderr at /dev/null once
                // it is up and leaves nothing here; one without reports only
                // a capped number of panics. The next launch empties it.
                daemon.disarm();
                let boot_notice =
                    ready_boot_notice_for_launch(files.boot_log, started_by_this_call);
                if let Some(notice) = &boot_notice {
                    shepr_platform::structured_log!(
                        WARN,
                        event = launch.server_start,
                        outcome = Unexpected,
                        boot_log = %files.boot_log.display(),
                        output = %notice,
                        "the server wrote to its boot log before it was ready, and may have no server log"
                    );
                }
                return Ok(LaunchOutcome {
                    status,
                    boot_notice,
                });
            }
            if exited.is_none() {
                if daemon
                    .process_id()
                    .is_some_and(|pid| boot_id_process_id(&status.boot_id) == Some(pid))
                {
                    return Err(sibling_build_mismatch(files, &status));
                }
                // A directly launched server can bind after our second probe
                // and before this daemon reaches its own bind. Its answer is
                // not proof that the daemon we started has the wrong build.
                // Keep polling until that daemon reports AlreadyRunning or
                // otherwise exits; then this external occupant can be handed
                // back without the launch guard killing a healthy process.
            } else {
                // The daemon gave way to a different build, so this is the
                // external occupant the caller's build-check policy handles.
                return Ok(LaunchOutcome {
                    status,
                    boot_notice: None,
                });
            }
        }
        if let Some(status) = failed {
            return Err(boot_failure(files, status));
        }
        if boot_log_handle.metadata()?.len() > BOOT_LOG_MAX_BYTES {
            return Err(boot_log_overflow(files));
        }
        let current = now();
        if current >= deadline {
            return Err(boot_timeout(files, timeout, exited.is_some()));
        }
        // The daemon gave way and nothing listens, so what it met was not a
        // server that will answer: a holder still booting before its socket
        // bind, or an older server that released its socket before its lease.
        // A server of this build retires its lease first. Retry; the
        // lease keeps from ever sharing the directory with the holder. A
        // holder that is a live, healthy server listens, which the probe
        // above turns into an answer instead of reaching here.
        if exited.is_some()
            && nothing_listens
            && current.saturating_duration_since(last_spawn) >= DAEMON_RESTART_INTERVAL
        {
            shepr_platform::structured_log!(
                INFO,
                event = launch.server_start,
                outcome = Retry,
                "the server daemon found the data directory held while nothing listens, starting it again"
            );
            // The prior daemon exited after finding a holder. Its stderr is
            // not evidence about the process that will answer this attempt.
            // Truncate through the launcher's validated handle before giving
            // a fresh clone to the next daemon.
            truncate_boot_log_before_retry(&boot_log_handle, files.boot_log)?;
            if now() >= deadline {
                return Err(boot_timeout(files, timeout, true));
            }
            let (next_daemon, next_process_id) = spawn_daemon(&mut spawn)?;
            daemon = next_daemon;
            daemon_process_id = next_process_id;
            last_spawn = now();
            exited = None;
            continue;
        }
        sleep(LIFECYCLE_POLL_INTERVAL.min(deadline.saturating_duration_since(current)));
    }
}

/// The Linux process id in a canonical boot identity; `None` when its number
/// is outside the valid Linux pid range.
fn boot_id_process_id(boot_id: &shepr_protocol::BootId) -> Option<shepr_platform::Pid> {
    shepr_platform::Pid::new(boot_id.process_id())
}

fn boot_id_names_process(boot_id: &shepr_protocol::BootId, process_id: u32) -> bool {
    boot_id.process_id() == process_id
}

fn truncate_boot_log_before_retry(
    boot_log_handle: &std::fs::File,
    boot_log: &Path,
) -> io::Result<()> {
    boot_log_handle.set_len(0).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot clear the server boot log {} before retry: {error}",
                boot_log.display()
            ),
        )
    })
}

/// The daemon exited during boot: how, and what it printed.
fn boot_failure(files: &LaunchFiles<'_>, status: ExitStatus) -> LaunchError {
    let class = DaemonExit::from_code(status.code());
    let mut message =
        guidance::server_boot_notice(guidance::ServerBootNotice::Exited { class, status });
    append_boot_log(&mut message, files);
    LaunchError::DaemonFailed { class, message }
}

/// The daemon printed more than [`BOOT_LOG_MAX_BYTES`] while booting; the
/// guard cancels only a daemon that has not answered status.
fn boot_log_overflow(files: &LaunchFiles<'_>) -> LaunchError {
    let mut message = guidance::server_boot_notice(guidance::ServerBootNotice::LogOverflow {
        max_bytes: BOOT_LOG_MAX_BYTES,
    });
    append_boot_log(&mut message, files);
    LaunchError::BootLogOverflow { message }
}

/// The daemon did not answer with this build's identity in time.
fn boot_timeout(files: &LaunchFiles<'_>, timeout: Duration, occupant_only: bool) -> LaunchError {
    let mut message = guidance::server_boot_notice(guidance::ServerBootNotice::TimedOut {
        timeout,
        occupant_only,
    });
    append_boot_log(&mut message, files);
    LaunchError::BootTimeout { message }
}

fn append_boot_log(message: &mut String, files: &LaunchFiles<'_>) {
    let tail = shepr_platform::read_boot_log_tail(files.boot_log);
    guidance::append_boot_log_notice(message, files.boot_log, files.server_log, tail);
}

/// The daemon this client just started answered as another build, so the
/// installed pair is inconsistent.
fn sibling_build_mismatch(files: &LaunchFiles<'_>, status: &RuntimeStatus) -> LaunchError {
    LaunchError::SiblingBuildMismatch {
        message: guidance::sibling_build_mismatch(files.server, status),
    }
}

/// The working directory the server daemon runs in: the user's home
/// directory, or `/` when there is none. Not the launching shell's directory:
/// the daemon outlives that shell, and inheriting it would pin the directory
/// for the server's whole life (an unmount fails with EBUSY, a deleted
/// directory stays referenced). The directory the user launched from still
/// reaches the server, as `SHEPR_STARTUP_CWD`, and is the server's resolved
/// current directory (`AppPaths::resolve_for_server`): new terminals,
/// `terminal.new_cwd = "current"` and a relative `terminal.new_cwd` resolve
/// against it, not against this working directory. Home rather than `/` in
/// case a launch hands over no directory, since the server then falls back
/// to its own.
fn server_daemon_working_dir(paths: &shepr_paths::AppPaths) -> PathBuf {
    paths
        .home_dir()
        .map_or_else(|| PathBuf::from("/"), |home| home.as_path().to_path_buf())
}

/// The command that starts the server daemon, fully detached:
/// - runs in its own session (setsid), so it survives the client exiting and
///   leads a process group the launch guard can kill as a whole;
/// - stdin and stdout are `/dev/null`; stderr is `/dev/null` here and the
///   launch replaces it with the boot log;
/// - inherits the surrounding environment with `SHEPR_SOCKET_PATH` removed;
///   the daemon resolves its own profile runtime address.
fn build_server_daemon_command(
    exe: &Path,
    working_dir: &Path,
    startup_cwd: Option<&Path>,
) -> Command {
    let mut command = shepr_platform::child_command(exe, working_dir);
    command
        .args(
            ServerInvocation::Serve {
                client_spawned: true,
            }
            .args(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    shepr_platform::detach_server_daemon_command(&mut command);

    // A private daemon-start hint that seeds a fresh headless server from the
    // directory where the user ran `shepr`.
    if let Some(startup_cwd) = startup_cwd {
        command.env(EnvVar::SheprStartupCwd, startup_cwd);
    } else {
        command.env_remove(EnvVar::SheprStartupCwd);
    }

    shepr_paths::ServerAddress::apply_to_child_command(&mut command);

    command
}

/// Test adapter preserving the status-only launch fixture interface.
#[cfg(test)]
fn launch_with(
    files: &LaunchFiles<'_>,
    timeout: Duration,
    spawn: impl FnMut(Stdio) -> io::Result<Child>,
    mut probe: impl FnMut() -> io::Result<Probed>,
    now: &mut impl FnMut() -> Instant,
    sleep: &mut impl FnMut(Duration),
) -> Result<RuntimeStatus, LaunchError> {
    launch_with_outcome(files, timeout, spawn, |_| probe(), now, sleep)
        .map(|outcome| outcome.status)
}

#[cfg(test)]
mod launch_outcome_tests {
    use super::*;

    #[test]
    fn a_competing_servers_boot_log_is_not_reported_as_ours() {
        let dir = shepr_test_support::ScratchDir::new("launch-external-boot-notice");
        let boot_log = dir.join("shepr-boot.log");
        std::fs::write(&boot_log, b"error: shepr-server is already running\n")
            .expect("write the refused daemon's output");

        assert_eq!(ready_boot_notice_for_launch(&boot_log, false), None);
        assert!(ready_boot_notice_for_launch(&boot_log, true).is_some());
    }

    #[test]
    fn the_boot_identity_must_name_the_daemon_this_call_spawned() {
        let boot_id = shepr_protocol::BootId::from_process_clock(
            41233,
            Ok(Duration::from_secs(1_700_000_000)),
        );

        assert!(boot_id_names_process(&boot_id, 41233));
        assert!(!boot_id_names_process(&boot_id, 41234));
    }

    #[test]
    fn a_retry_clears_the_previous_daemons_stderr_before_the_next_one_writes() {
        use std::io::Write as _;

        let dir = shepr_test_support::ScratchDir::new("launch-retry-boot-log");
        let boot_log = dir.join("shepr-boot.log");
        std::fs::write(&boot_log, b"error: shepr-server is already running\n")
            .expect("write the refused daemon's output");
        let handle = std::fs::OpenOptions::new()
            .append(true)
            .open(&boot_log)
            .expect("open the launcher's log handle");

        truncate_boot_log_before_retry(&handle, &boot_log).expect("clear the old daemon output");
        let mut next_daemon_stderr = handle.try_clone().expect("clone the log handle");
        next_daemon_stderr
            .write_all(b"logs: unavailable\n")
            .expect("write the next daemon's output");

        assert_eq!(
            std::fs::read_to_string(&boot_log).expect("read the boot log"),
            "logs: unavailable\n"
        );
    }
}

#[cfg(test)]
#[path = "local_server_tests.rs"]
mod local_server_tests;
