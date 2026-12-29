//! Stopping a server, unconditionally or only if it is the boot that was
//! observed, and waiting until it is gone.

use shepr_api::client::{ApiClient, ApiClientDeadlineError, ApiClientError};
use shepr_api::error::ApiErrorCode;
use shepr_api::schema::{Request, ResponseResult};
use shepr_protocol::BootId;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Stopping a server only connects to its socket (to stop or probe it); it
// never binds one. Binding goes through
// `ipc::bind_private_local_listener` in the server and API, and the peer check
// on accept is theirs, so nothing here needs the staged bind or `SO_PEERCRED`.

use crate::restart::StopOutcome;

use crate::limits::{
    STOP_LEASE_WAIT_TIMEOUT, STOP_REQUEST_TIMEOUT, STOP_STATUS_PROBE_TIMEOUT, STOP_WAIT_POLL,
    STOP_WAIT_TIMEOUT,
};

/// The exit status `shepr stop` ends with when no server is running at
/// the address, so a caller that ran it over SSH can tell "the server already
/// exited" from any other failure without parsing stderr.
// limits-exempt: process exit status shared by the stop command and its SSH caller.
const NO_SERVER_EXIT_CODE: i32 = crate::process_status::ProcessStatus::NoServer as i32;

/// The exit status `shepr stop --expect-boot` ends with when a different
/// boot is found, either at the stop request or while the named boot shuts
/// down, so an SSH caller can identify a changed occupant without parsing stderr.
// limits-exempt: process exit status shared by the stop command and its SSH caller.
const BOOT_MISMATCH_EXIT_CODE: i32 = crate::process_status::ProcessStatus::BootMismatch as i32;

/// A server-stop outcome that a caller can distinguish by process exit code.
/// The CLI uses this to encode the outcome; SSH callers use it to decode it.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerStopExit {
    NoServer = NO_SERVER_EXIT_CODE,
    BootMismatch = BOOT_MISMATCH_EXIT_CODE,
}

impl ServerStopExit {
    /// The process exit status for this stop outcome.
    pub const fn code(self) -> i32 {
        self as i32
    }

    pub const fn process_status(self) -> crate::process_status::ProcessStatus {
        match self {
            Self::NoServer => crate::process_status::ProcessStatus::NoServer,
            Self::BootMismatch => crate::process_status::ProcessStatus::BootMismatch,
        }
    }

    /// The outcome an SSH caller reads from this exit status.
    pub const fn outcome(self) -> StopOutcome {
        match self {
            Self::NoServer => StopOutcome::NoServer,
            Self::BootMismatch => StopOutcome::BootChanged,
        }
    }

    /// Decodes a process exit status emitted by `shepr stop`.
    pub const fn from_code(code: i32) -> Option<Self> {
        match code {
            NO_SERVER_EXIT_CODE => Some(Self::NoServer),
            BOOT_MISMATCH_EXIT_CODE => Some(Self::BootMismatch),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum ServerStopError {
    NotRunning {
        path: PathBuf,
        source: io::Error,
    },
    Unreachable {
        path: PathBuf,
        source: io::Error,
    },
    TimedOut {
        timeout: Duration,
        socket: PathBuf,
    },
    /// The server kept refusing stop requests as busy until the bounded
    /// request window ended; no stop was accepted by this caller.
    RequestBusy {
        timeout: Duration,
        socket: PathBuf,
    },
    /// The server no longer answers, or its socket disappeared, but a process
    /// still holds the data directory lease.
    LeaseHeld {
        timeout: Duration,
        path: PathBuf,
    },
    Io {
        context: String,
        source: io::Error,
    },
    Protocol(String),
    /// A conditional stop reached a server that is not the boot it named, so
    /// it was refused and the server keeps running. The occupant of the socket
    /// changed after it was observed (it stopped and another server started).
    BootMismatch {
        expected_boot_id: BootId,
        /// The server's own words, naming the boot it is.
        detail: String,
    },
    /// A conditional stop was accepted for one boot, but a different boot
    /// answered while the requested boot was shutting down.
    OccupantChanged {
        expected_boot_id: BootId,
        actual_boot_id: BootId,
    },
    /// The server reported that its final session save failed. The stop may
    /// also have failed to finish cleanly after that result was received.
    FinalSaveFailed {
        message: String,
        stop_error: Option<Box<ServerStopError>>,
    },
    /// The stop answer was lost or the server did not report its final-save result
    /// within its answer window. We still wait for shutdown, so `stop_error`
    /// is `None` when the server stopped and the save outcome is unknown.
    FinalSaveUnreported {
        message: String,
        stop_error: Option<Box<ServerStopError>>,
    },
}

impl ServerStopError {
    /// Whether a conditional stop found a different boot, either when the
    /// request arrived or while the requested boot was shutting down.
    ///
    /// A failed final save is not one, even when the stop's wait then met a
    /// different boot: the requested boot did stop and reported that its
    /// layout was not saved, and that is the outcome the caller must act on.
    /// Reading it as a changed occupant would exit 3 ("replaced, nothing
    /// lost") and let a restart offer carry on over the unsaved layout. The
    /// wrapped stop error stays in the message.
    fn is_boot_mismatch(&self) -> bool {
        matches!(
            self,
            Self::BootMismatch { .. } | Self::OccupantChanged { .. }
        )
    }

    /// Whether the stop found no server at the address; nothing was stopped.
    fn is_not_running(&self) -> bool {
        matches!(self, Self::NotRunning { .. })
    }

    /// The outcome of a stop that ended without a failure to report. Every
    /// caller reads a stop through this: the CLI's exit status and rows, and
    /// the restart offer. `Err` is a stop that failed or whose save did.
    pub fn outcome(result: Result<(), Self>) -> Result<StopOutcome, Self> {
        match result {
            Ok(()) => Ok(StopOutcome::Stopped),
            Err(error) if error.is_not_running() => Ok(StopOutcome::NoServer),
            Err(error) if error.is_boot_mismatch() => Ok(StopOutcome::BootChanged),
            Err(error) => Err(error),
        }
    }

    /// The exit status that tells an SSH caller which outcome this was.
    pub fn exit(&self) -> Option<ServerStopExit> {
        if self.is_not_running() {
            Some(ServerStopExit::NoServer)
        } else if self.is_boot_mismatch() {
            Some(ServerStopExit::BootMismatch)
        } else {
            None
        }
    }
}

// Transport and boot-identity details describe the observed failure here.
// Instructions about waiting or forcing shutdown belong to guidance.
impl std::fmt::Display for ServerStopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(message) => f.write_str(message),
            Self::NotRunning { path, source } => {
                write!(
                    f,
                    "the server is not running at {}: {source}",
                    path.display()
                )
            }
            Self::Unreachable { path, source } => {
                write!(
                    f,
                    "the server cannot be reached at {}: {source}",
                    path.display()
                )
            }
            // The final save has no bounded duration. A caller's expired wait
            // budget is not evidence that the saving server is wedged.
            Self::TimedOut { timeout, socket } => {
                f.write_str(&crate::guidance::stop_timeout(*timeout, socket))
            }
            Self::RequestBusy { timeout, socket } => write!(
                f,
                "the server kept refusing stop requests as busy for {}ms at {}; no stop was accepted",
                timeout.as_millis(),
                socket.display()
            ),
            Self::LeaseHeld { timeout, path } => write!(
                f,
                "the data directory lease at {} was still held {}ms after the server stopped answering or its socket disappeared; another process may still be using it",
                path.display(),
                timeout.as_millis()
            ),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::BootMismatch {
                expected_boot_id,
                detail,
            } => write!(
                f,
                "the server was not stopped: it is not the server instance that was expected (boot {expected_boot_id}); it may have been restarted since. {detail}"
            ),
            Self::OccupantChanged {
                expected_boot_id,
                actual_boot_id,
            } => write!(
                f,
                "the server stopped answering as boot {expected_boot_id}, but boot {actual_boot_id} now answers; no stop was sent to the new occupant"
            ),
            Self::FinalSaveFailed {
                message,
                stop_error,
            } => {
                write!(f, "the server's final session save failed: {message}")?;
                if let Some(stop_error) = stop_error {
                    write!(f, "; the stop outcome was also not confirmed: {stop_error}")?;
                }
                Ok(())
            }
            Self::FinalSaveUnreported {
                message,
                stop_error,
            } => {
                write!(f, "the final session save is unconfirmed: {message}")?;
                if let Some(stop_error) = stop_error {
                    write!(f, "; the stop outcome was also not confirmed: {stop_error}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ServerStopError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotRunning { source, .. }
            | Self::Unreachable { source, .. }
            | Self::Io { source, .. } => Some(source),
            Self::FinalSaveFailed {
                stop_error: Some(error),
                ..
            }
            | Self::FinalSaveUnreported {
                stop_error: Some(error),
                ..
            } => Some(error.as_ref()),
            _ => None,
        }
    }
}

/// Stops the server the resolved address names, whatever its build. This never
/// launches a server: with none listening it fails with
/// [`ServerStopError::NotRunning`].
///
/// With `expected_boot_id` (a boot identity read from that server's status) the
/// stop is conditional: the server checks the identity itself, in the same
/// request that stops it, and refuses with [`ServerStopError::BootMismatch`]
/// when it is a different boot. After accepting the request, this function
/// waits for that boot to stop answering, for the server socket to stop
/// accepting connections, and for the data-directory lease to be released. It
/// reports another boot that answers during shutdown as
/// [`ServerStopError::OccupantChanged`]. Nothing here reads the status before
/// sending the stop, because a separate read could not close that race. The
/// stop is the same for a remote server: the remote `shepr stop
/// --expect-boot <id>` runs this function on its own host.
///
/// # Errors
///
/// When there is no server to stop, the stop request fails, the named server
/// does not stop answering in time, a different boot answers, or the server
/// reports that its final session save failed.
pub fn stop_active_server(
    paths: &shepr_paths::AppPaths,
    expected_boot_id: Option<&BootId>,
) -> Result<(), ServerStopError> {
    stop_active_server_with_timeout(
        paths,
        // Without `expected_boot_id` the stop targets whatever answers, on
        // purpose (`shepr stop`, and the local leg of `stop --all`); a caller
        // that observed a boot passes it to make the stop conditional.
        StopOrigin::Operator(expected_boot_id),
        STOP_WAIT_TIMEOUT,
    )
}

/// [`stop_active_server`] for the startup restart offer, which always names
/// the boot it observed. Its request carries its own id, so the server's log
/// tells it from an operator's `shepr stop`.
///
/// # Errors
///
/// As [`stop_active_server`].
pub fn stop_for_startup_restart(
    paths: &shepr_paths::AppPaths,
    expected_boot_id: &BootId,
) -> Result<(), ServerStopError> {
    stop_active_server_with_timeout(
        paths,
        StopOrigin::StartupRestart(expected_boot_id),
        STOP_WAIT_TIMEOUT,
    )
}

/// Who asks for a stop, which names the stop's request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopOrigin<'a> {
    /// `shepr stop`, also when a remote Restart or `stop --all` runs it on its
    /// host over SSH.
    Operator(Option<&'a BootId>),
    /// The startup restart offer; always with the boot it observed.
    StartupRestart(&'a BootId),
}

// This private seam and stop_socket_with_timeout let inline tests shorten both
// socket and lease waits. Public stop commands deliberately use the operator
// budgets; exposing test tuning there would expand the production API.
fn stop_active_server_with_timeout(
    paths: &shepr_paths::AppPaths,
    origin: StopOrigin<'_>,
    timeout: Duration,
) -> Result<(), ServerStopError> {
    let expected_boot_id = origin.boot();
    let address = paths.server_address();
    let socket_path = address.socket().to_path_buf();
    shepr_platform::structured_log!(INFO, event = launch.server_stop, outcome = Started, socket = %socket_path.display(), ?origin, expected_boot_id = ?expected_boot_id, "server stop requested");
    let result = stop_socket_with_timeout(
        &socket_path,
        // An override identifies a socket but says nothing about its data root.
        address.is_runtime_address().then_some((
            paths.data_dir_lease_path().as_path(),
            STOP_LEASE_WAIT_TIMEOUT,
        )),
        timeout,
        origin,
    );
    match &result {
        Ok(()) => {
            shepr_platform::structured_log!(INFO, event = launch.server_stop, outcome = Ok, socket = %socket_path.display(), ?origin, expected_boot_id = ?expected_boot_id, "server stop completed");
        }
        Err(error) => {
            shepr_platform::structured_log!(WARN, event = launch.server_stop, outcome = Error, socket = %socket_path.display(), ?origin, expected_boot_id = ?expected_boot_id, %error, "server stop failed");
        }
    }
    result
}

/// Stops the server at `socket_path` and waits for the named boot to stop
/// answering and its socket to stop accepting connections when the request is
/// conditional, or for the socket to disappear otherwise. With
/// `lease` (the lease file and how long to wait for it), it also waits for the
/// data-directory lease to become available.
fn stop_socket_with_timeout(
    socket_path: &Path,
    lease: Option<(&Path, Duration)>,
    timeout: Duration,
    origin: StopOrigin<'_>,
) -> Result<(), ServerStopError> {
    stop_socket_with_budgets(socket_path, lease, STOP_REQUEST_TIMEOUT, timeout, origin)
}

fn stop_socket_with_budgets(
    socket_path: &Path,
    lease: Option<(&Path, Duration)>,
    request_timeout: Duration,
    timeout: Duration,
    origin: StopOrigin<'_>,
) -> Result<(), ServerStopError> {
    let expected_boot_id = origin.boot();
    let request = server_stop_request(origin);
    // The server's answer can wait for its final save, so it has a separate
    // budget derived from the API's connect, save-answer and response-write
    // limits. Busy refusals retry inside that same request window.
    // clock-io-ok: the request deadline bounds real socket requests.
    let request_deadline = Instant::now() + request_timeout;
    let answer = loop {
        match send_stop_request(socket_path, &request, request_deadline, expected_boot_id)? {
            StopRequestAnswer::Busy => {
                // clock-io-ok: a busy retry waits within the real request window.
                let remaining = request_deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ServerStopError::RequestBusy {
                        timeout: request_timeout,
                        socket: socket_path.to_path_buf(),
                    });
                }
                std::thread::sleep(STOP_WAIT_POLL.min(remaining));
            }
            answer => break answer,
        }
    };

    // clock-io-ok: the post-answer deadline bounds the real server shutdown.
    let deadline = Instant::now() + timeout;
    let stop_result =
        wait_for_stopped_server(socket_path, lease, timeout, deadline, expected_boot_id);
    match answer {
        StopRequestAnswer::Accepted(Some(message)) => Err(ServerStopError::FinalSaveFailed {
            message,
            stop_error: stop_result.err().map(Box::new),
        }),
        StopRequestAnswer::LostAnswer(message)
        | StopRequestAnswer::FinalSaveUnreported(message) => {
            Err(ServerStopError::FinalSaveUnreported {
                message,
                stop_error: stop_result.err().map(Box::new),
            })
        }
        StopRequestAnswer::Accepted(None) | StopRequestAnswer::LegacyOk => stop_result,
        StopRequestAnswer::Busy => unreachable!("busy answers are retried before waiting"),
    }
}

#[derive(Debug)]
enum StopRequestAnswer {
    LegacyOk,
    LostAnswer(String),
    Accepted(Option<String>),
    FinalSaveUnreported(String),
    Busy,
}

/// The waits of [`stop_socket_with_timeout`] after its stop request was
/// delivered: for the named boot (or the socket) to go by `deadline`, then
/// for the lease and the socket.
fn wait_for_stopped_server(
    socket_path: &Path,
    lease: Option<(&Path, Duration)>,
    timeout: Duration,
    deadline: Instant,
    expected_boot_id: Option<&BootId>,
) -> Result<(), ServerStopError> {
    let stopped = if let Some(expected_boot_id) = expected_boot_id {
        match wait_until_boot_stops(socket_path, expected_boot_id, deadline)? {
            BootStopWait::Gone => true,
            BootStopWait::Changed(actual_boot_id) => {
                return Err(ServerStopError::OccupantChanged {
                    expected_boot_id: expected_boot_id.clone(),
                    actual_boot_id,
                });
            }
            BootStopWait::TimedOut => false,
        }
    } else {
        // Success here is "the socket stopped accepting connections", so an
        // unconditional stop cannot tell its server's exit from a successor
        // that binds the socket within the wait; that case reports `TimedOut`.
        // Accepted: only an operator action starts a server, and a conditional
        // stop (which names the boot) is the form that detects a successor.
        wait_until_stopped_until(socket_path, deadline).map_err(|source| ServerStopError::Io {
            context: "could not check whether the server stopped".to_owned(),
            source,
        })?
    };
    if !stopped {
        return Err(ServerStopError::TimedOut {
            timeout,
            socket: socket_path.to_path_buf(),
        });
    }
    let mut socket_deadline = deadline;
    if let Some((lease_path, lease_timeout)) = lease {
        // clock-io-ok: the lease wait polls another process's lock.
        let lease_deadline = Instant::now() + lease_timeout;
        let released = if let Some(expected_boot_id) = expected_boot_id {
            match wait_for_lease_release_or_new_boot(
                lease_path,
                lease_deadline,
                socket_path,
                expected_boot_id,
            )? {
                LeaseWait::Released => true,
                LeaseWait::Held => false,
                LeaseWait::NewBoot(actual_boot_id) => {
                    return Err(ServerStopError::OccupantChanged {
                        expected_boot_id: expected_boot_id.clone(),
                        actual_boot_id,
                    });
                }
            }
        } else {
            wait_for_lease_release(lease_path, lease_deadline).map_err(|source| {
                ServerStopError::Io {
                    context: format!(
                        "could not check whether the server released {}",
                        lease_path.display()
                    ),
                    source,
                }
            })?
        };
        if !released {
            return Err(ServerStopError::LeaseHeld {
                timeout: lease_timeout,
                path: lease_path.into(),
            });
        }
        // Lease release may consume its separate budget before the socket
        // disappears, so retain the later deadline for that wait.
        socket_deadline = socket_deadline.max(lease_deadline);
    }
    if let Some(expected_boot_id) = expected_boot_id {
        match wait_until_socket_stopped_or_new_boot(socket_path, expected_boot_id, socket_deadline)?
        {
            BootStopWait::Gone => {}
            BootStopWait::Changed(actual_boot_id) => {
                return Err(ServerStopError::OccupantChanged {
                    expected_boot_id: expected_boot_id.clone(),
                    actual_boot_id,
                });
            }
            BootStopWait::TimedOut => {
                return Err(ServerStopError::TimedOut {
                    timeout,
                    socket: socket_path.to_path_buf(),
                });
            }
        }
        // clock-io-ok: the final probe is one real socket request.
        let final_probe_deadline = Instant::now() + STOP_STATUS_PROBE_TIMEOUT;
        match probe_boot(socket_path, expected_boot_id, final_probe_deadline)? {
            BootProbe::Gone => {}
            BootProbe::Changed(actual_boot_id) => {
                return Err(ServerStopError::OccupantChanged {
                    expected_boot_id: expected_boot_id.clone(),
                    actual_boot_id,
                });
            }
            BootProbe::Expected | BootProbe::Unanswered => {
                // The lease wait may have extended the socket deadline beyond
                // the original stop budget; keep using that later budget if
                // the expected boot answers or this final probe times out.
                match wait_until_boot_stops(socket_path, expected_boot_id, socket_deadline)? {
                    BootStopWait::Gone => {}
                    BootStopWait::Changed(actual_boot_id) => {
                        return Err(ServerStopError::OccupantChanged {
                            expected_boot_id: expected_boot_id.clone(),
                            actual_boot_id,
                        });
                    }
                    BootStopWait::TimedOut => {
                        return Err(ServerStopError::TimedOut {
                            timeout,
                            socket: socket_path.to_path_buf(),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

/// Waits until `deadline` for the data directory lease at `lease_path` to be
/// free, by taking and dropping its lock. A directory with no lease file has
/// never been served, so there is nothing to wait for (and nothing is created).
fn wait_for_lease_release(lease_path: &Path, deadline: Instant) -> io::Result<bool> {
    if !lease_path.try_exists()? {
        return Ok(true);
    }
    loop {
        if data_dir_lease_is_free(lease_path)? {
            return Ok(true);
        }
        // clock-io-ok: polls another process's lock while it shuts down.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(STOP_WAIT_POLL.min(remaining));
    }
}

// Flock has no nonintrusive ownership query. This brief exclusive probe can
// race a server start before its socket bind; the client launcher retries a
// daemon that loses the probe. Keeping it lets a stop detect a successor that
// acquired the lease before the socket appeared.
fn data_dir_lease_is_free(lease_path: &Path) -> io::Result<bool> {
    shepr_platform::DataDirectoryLease::probe(lease_path)
}

// The boot probe says which process answers; the socket check says whether
// anything listens. Both must hold for a conditional stop to be complete.
enum BootProbe {
    Gone,
    Expected,
    /// A timeout proves neither absence nor the identity of the occupant.
    Unanswered,
    Changed(BootId),
}

enum BootStopWait {
    Gone,
    Changed(BootId),
    TimedOut,
}

enum LeaseWait {
    Released,
    Held,
    NewBoot(BootId),
}

fn probe_boot(
    socket_path: &Path,
    expected_boot_id: &BootId,
    deadline: Instant,
) -> Result<BootProbe, ServerStopError> {
    // clock-io-ok: bounds one real status request on the socket.
    let probe_deadline = (Instant::now() + STOP_STATUS_PROBE_TIMEOUT).min(deadline);
    match crate::status::read_runtime_status_until(socket_path, probe_deadline) {
        Ok(status) if &status.boot_id == expected_boot_id => Ok(BootProbe::Expected),
        Ok(status) => Ok(BootProbe::Changed(status.boot_id)),
        // A busy listener can miss a probe budget without exiting. Keep
        // polling until the stop deadline; a timeout is not evidence of exit.
        Err(
            ApiClientDeadlineError::Connect(error)
            | ApiClientDeadlineError::Request(ApiClientError::Io(error)),
        ) if matches!(
            shepr_platform::ipc::classify_stream_error(error.kind()),
            shepr_platform::ipc::StreamFailure::TimedOut
        ) =>
        {
            Ok(BootProbe::Unanswered)
        }
        Err(error) if crate::status::status_probe_is_busy(&error) => Ok(BootProbe::Unanswered),
        Err(error) if crate::status::status_probe_has_no_answer(&error) => Ok(BootProbe::Gone),
        Err(error) => Err(status_probe_error(error)),
    }
}

fn wait_until_boot_stops(
    socket_path: &Path,
    expected_boot_id: &BootId,
    deadline: Instant,
) -> Result<BootStopWait, ServerStopError> {
    loop {
        // clock-io-ok: the wait bounds real status probes of a shutting-down server.
        if deadline.saturating_duration_since(Instant::now()).is_zero() {
            return Ok(BootStopWait::TimedOut);
        }
        match probe_boot(socket_path, expected_boot_id, deadline)? {
            BootProbe::Gone => return Ok(BootStopWait::Gone),
            BootProbe::Changed(actual_boot_id) => {
                return Ok(BootStopWait::Changed(actual_boot_id));
            }
            BootProbe::Expected | BootProbe::Unanswered => {}
        }
        // clock-io-ok: polls the server status while its real shutdown proceeds.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(BootStopWait::TimedOut);
        }
        std::thread::sleep(STOP_WAIT_POLL.min(remaining));
    }
}

/// Waits for the socket to go while checking that a successor has not taken
/// the address during lease retirement or socket removal.
fn wait_until_socket_stopped_or_new_boot(
    socket_path: &Path,
    expected_boot_id: &BootId,
    deadline: Instant,
) -> Result<BootStopWait, ServerStopError> {
    loop {
        // clock-io-ok: the wait bounds real probes of a shutting-down server.
        if deadline.saturating_duration_since(Instant::now()).is_zero() {
            return Ok(BootStopWait::TimedOut);
        }
        match probe_boot(socket_path, expected_boot_id, deadline)? {
            BootProbe::Gone | BootProbe::Expected | BootProbe::Unanswered => {}
            BootProbe::Changed(actual_boot_id) => {
                return Ok(BootStopWait::Changed(actual_boot_id));
            }
        }
        // clock-io-ok: the liveness connect gets what is left of the real wait.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(BootStopWait::TimedOut);
        }
        let socket_stopped =
            server_socket_is_stopped_within(socket_path, remaining).map_err(|source| {
                ServerStopError::Io {
                    context: "could not check whether the server stopped".to_owned(),
                    source,
                }
            })?;
        if socket_stopped {
            return Ok(BootStopWait::Gone);
        }
        // clock-io-ok: polls the server socket while the named process exits.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(BootStopWait::TimedOut);
        }
        std::thread::sleep(STOP_WAIT_POLL.min(remaining));
    }
}

fn wait_for_lease_release_or_new_boot(
    lease_path: &Path,
    deadline: Instant,
    socket_path: &Path,
    expected_boot_id: &BootId,
) -> Result<LeaseWait, ServerStopError> {
    if !lease_path
        .try_exists()
        .map_err(|source| ServerStopError::Io {
            context: format!(
                "could not check whether the server released {}",
                lease_path.display()
            ),
            source,
        })?
    {
        return Ok(LeaseWait::Released);
    }
    loop {
        let free = data_dir_lease_is_free(lease_path).map_err(|source| ServerStopError::Io {
            context: format!(
                "could not check whether the server released {}",
                lease_path.display()
            ),
            source,
        })?;
        if free {
            return Ok(LeaseWait::Released);
        }
        // clock-io-ok: polls another process's lock while it shuts down.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(LeaseWait::Held);
        }
        match probe_boot(socket_path, expected_boot_id, deadline)? {
            BootProbe::Changed(actual_boot_id) => {
                return Ok(LeaseWait::NewBoot(actual_boot_id));
            }
            BootProbe::Gone | BootProbe::Expected | BootProbe::Unanswered => {}
        }
        std::thread::sleep(STOP_WAIT_POLL.min(remaining));
    }
}

fn status_probe_error(error: ApiClientDeadlineError) -> ServerStopError {
    match error {
        ApiClientDeadlineError::Connect(source)
        | ApiClientDeadlineError::Request(ApiClientError::Io(source)) => ServerStopError::Io {
            context: "could not check whether the server stopped".to_owned(),
            source,
        },
        ApiClientDeadlineError::Request(error) => ServerStopError::Protocol(error.to_string()),
    }
}

fn send_stop_request(
    socket_path: &Path,
    request: &Request,
    deadline: Instant,
    expected_boot_id: Option<&BootId>,
) -> Result<StopRequestAnswer, ServerStopError> {
    // clock-io-ok: the deadline is the one the real socket reader below keeps.
    if deadline.saturating_duration_since(Instant::now()).is_zero() {
        return Err(ServerStopError::Io {
            context: "could not send stop request to the server".to_owned(),
            source: io::Error::new(
                io::ErrorKind::TimedOut,
                "stop deadline expired before the request was sent",
            ),
        });
    }
    let client = ApiClient::for_socket(socket_path);
    match client.request_until(request, deadline) {
        Ok(response) => match response.result {
            // Older servers acknowledge a stop with `ok`; their final save
            // result cannot be recovered by this client.
            ResponseResult::Ok {} => Ok(StopRequestAnswer::LegacyOk),
            ResponseResult::ServerStopCompleted { final_save_error } => {
                Ok(StopRequestAnswer::Accepted(final_save_error))
            }
            _ => Err(ServerStopError::Protocol(
                "unexpected stop result from server".into(),
            )),
        },
        Err(ApiClientDeadlineError::Connect(error)) => {
            // clock-io-ok: the liveness connect gets what is left of the real request.
            let remaining = deadline.saturating_duration_since(Instant::now());
            Err(stop_socket_io_error(socket_path, error, remaining))
        }
        // A connection closed without an answer is ambiguous. The server may
        // have begun stopping before it wrote one, or it may have dropped the
        // connection unanswered, which the listener and the API connection
        // handler do in several failure paths (a refused peer, a worker that
        // cannot spawn, a saturated overflow queue, a request line it cannot
        // read). Wait for shutdown without inferring acknowledgement.
        Err(ApiClientDeadlineError::Request(error @ ApiClientError::EmptyResponse)) => {
            Ok(StopRequestAnswer::LostAnswer(error.to_string()))
        }
        Err(ApiClientDeadlineError::Request(ApiClientError::Io(error)))
            if stop_request_error_allows_wait(&error) =>
        {
            Ok(StopRequestAnswer::LostAnswer(error.to_string()))
        }
        Err(ApiClientDeadlineError::Request(ApiClientError::Io(source))) => {
            Err(ServerStopError::Io {
                context: format!(
                    "could not send the stop request to the server at {}",
                    socket_path.display()
                ),
                source,
            })
        }
        Err(ApiClientDeadlineError::Request(ApiClientError::Json(error))) => {
            Err(ServerStopError::Protocol(error.to_string()))
        }
        Err(ApiClientDeadlineError::Request(ApiClientError::ErrorResponse(response))) => {
            match expected_boot_id {
                Some(expected) if response.error.code == ApiErrorCode::ServerBootMismatch => {
                    Err(ServerStopError::BootMismatch {
                        expected_boot_id: expected.clone(),
                        detail: response.error.message,
                    })
                }
                _ if response.error.code == ApiErrorCode::EndpointBusy => {
                    Ok(StopRequestAnswer::Busy)
                }
                // A stop method answers `server_unavailable` only when it
                // accepted the stop and its final save did not report within
                // the server's answer window. The named server is already
                // stopping, so wait for it to finish before returning the
                // unreported outcome.
                _ if response.error.code == ApiErrorCode::ServerUnavailable => Ok(
                    StopRequestAnswer::FinalSaveUnreported(response.error.message),
                ),
                _ => Err(ServerStopError::Protocol(response.error.message)),
            }
        }
        Err(ApiClientDeadlineError::Request(ApiClientError::UnexpectedResult(result))) => {
            Err(ServerStopError::Protocol(result))
        }
    }
}

fn stop_socket_io_error(
    socket_path: &Path,
    error: io::Error,
    remaining: Duration,
) -> ServerStopError {
    match shepr_platform::ipc::socket_is_live_within(socket_path, remaining) {
        Ok(false) => ServerStopError::NotRunning {
            path: socket_path.into(),
            source: error,
        },
        Ok(true) => ServerStopError::Unreachable {
            path: socket_path.into(),
            source: error,
        },
        Err(probe_error) => ServerStopError::Io {
            context: format!(
                "could not connect to the server at {} ({error}); could not determine socket liveness",
                socket_path.display()
            ),
            source: probe_error,
        },
    }
}

impl<'a> StopOrigin<'a> {
    fn boot(self) -> Option<&'a BootId> {
        match self {
            Self::Operator(boot) => boot,
            Self::StartupRestart(boot) => Some(boot),
        }
    }
}

fn server_stop_request(origin: StopOrigin<'_>) -> Request {
    match origin {
        StopOrigin::StartupRestart(boot) => Request::startup_restart_stop(boot),
        StopOrigin::Operator(boot) => Request::server_stop(boot),
    }
}

fn stop_request_error_allows_wait(err: &std::io::Error) -> bool {
    // This error came from the request after connecting; a refused or missing
    // listener cannot mean that an already-sent stop may be in flight.
    matches!(
        shepr_platform::ipc::classify_stream_error(err.kind()),
        shepr_platform::ipc::StreamFailure::PeerGone | shepr_platform::ipc::StreamFailure::TimedOut
    )
}

/// Whether the server socket has no listener. Errors never prove absence.
fn server_socket_is_stopped_within(socket: &Path, timeout: Duration) -> io::Result<bool> {
    match shepr_platform::ipc::socket_is_live_within(socket, timeout) {
        Ok(live) => Ok(!live),
        // A full backlog can hide a live listener until this phase's budget
        // ends. Keep waiting; only a confirmed stale or absent socket is
        // evidence that the server stopped.
        Err(error)
            if matches!(
                shepr_platform::ipc::classify_stream_error(error.kind()),
                shepr_platform::ipc::StreamFailure::TimedOut
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn wait_until_stopped_until(socket_path: &Path, deadline: Instant) -> io::Result<bool> {
    loop {
        // clock-io-ok: polls another process's socket while it exits.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        if server_socket_is_stopped_within(socket_path, remaining)? {
            return Ok(true);
        }
        // clock-io-ok: the poll sleeps within the same real wait.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(STOP_WAIT_POLL.min(remaining));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::{IsolatedEnv, ScratchDir};
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::Ordering;

    /// An isolated environment with config and state directories under its
    /// scratch HOME.
    fn isolated_config_env() -> (IsolatedEnv, shepr_paths::AppPaths) {
        let env = IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve().expect("isolated paths resolve");
        (env, paths)
    }

    #[test]
    fn a_failed_liveness_probe_preserves_both_errors() {
        let scratch = ScratchDir::new("stop-probe-error");
        let socket = scratch.socket_root().join("loop.sock");
        std::os::unix::fs::symlink(&socket, &socket).expect("symlink loop");
        let error = stop_socket_io_error(
            &socket,
            io::Error::other("original connect failure"),
            Duration::from_millis(20),
        );
        assert!(matches!(error, ServerStopError::Io { .. }));
        let message = error.to_string();
        assert!(message.contains("original connect failure"));
        assert!(message.contains("could not determine socket liveness"));
        assert!(message.contains(&socket.display().to_string()));
        assert!(std::error::Error::source(&error).is_some());
    }

    #[test]
    fn stop_error_display_names_the_one_reachable_socket() {
        let error = ServerStopError::TimedOut {
            timeout: Duration::from_millis(75),
            socket: PathBuf::from("/run/test.sock"),
        };
        assert_eq!(
            error.to_string(),
            "the server did not stop within 75ms; the socket at /run/test.sock is still \
             reachable. The server may still be finishing shutdown; wait for it to finish and \
             inspect the server log before retrying or forcing it to exit"
        );
    }

    #[test]
    fn stop_request_errors_wait_for_socket_state() {
        for kind in [
            std::io::ErrorKind::BrokenPipe,
            std::io::ErrorKind::ConnectionReset,
            std::io::ErrorKind::UnexpectedEof,
            std::io::ErrorKind::NotConnected,
            std::io::ErrorKind::TimedOut,
            std::io::ErrorKind::WouldBlock,
        ] {
            let err = std::io::Error::from(kind);
            assert!(stop_request_error_allows_wait(&err), "{kind:?}");
        }
    }

    #[test]
    fn empty_stop_answer_leaves_the_save_unconfirmed() {
        let scratch = ScratchDir::new("stop-empty");
        let socket_path = scratch.socket_root().join("s.sock");
        let listener =
            shepr_platform::ipc::bind_local_listener(&socket_path).expect("bind test stop socket");
        let handle = std::thread::spawn(move || {
            let server = listener.accept().expect("accept stop request").0;
            let mut request = String::new();
            BufReader::new(server)
                .read_line(&mut request)
                .expect("stop request line");
            request
        });
        let request = server_stop_request(StopOrigin::StartupRestart(
            &"17-23".parse().expect("boot identity"),
        ));

        let error = stop_socket_with_timeout(
            &socket_path,
            None,
            Duration::from_secs(1),
            StopOrigin::StartupRestart(&"17-23".parse().expect("boot identity")),
        )
        .expect_err("socket disappearance cannot confirm a save");
        assert!(matches!(
            error,
            ServerStopError::FinalSaveUnreported {
                stop_error: None,
                ..
            }
        ));
        let received = handle.join().expect("test precondition");
        let received: Request =
            serde_json::from_str(&received).expect("stop request is valid API JSON");
        assert_eq!(received, request);
        assert_eq!(
            received.id,
            shepr_api::schema::RequestId::StartupRestart.as_str()
        );
        assert_ne!(
            received.id,
            server_stop_request(StopOrigin::Operator(None)).id,
            "a startup restart is told apart from an operator stop"
        );
        assert_eq!(received.method.traits().name, "server.stop_if_boot");
    }

    #[test]
    fn an_overridden_socket_does_not_wait_for_the_local_lease() {
        let env = IsolatedEnv::new();
        let socket = env.socket_root().join("named.sock");
        env.set(shepr_core::env::EnvVar::SheprSocketPath, &socket);
        let paths = shepr_paths::AppPaths::resolve().expect("isolated paths");
        std::fs::create_dir_all(paths.data_dir()).expect("local data directory");
        let _held = shepr_platform::ipc::acquire_flock_lock(
            &paths.data_dir_lease_path(),
            shepr_platform::ipc::LockWait::FailIfHeld,
        )
        .expect("local lease");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("override");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("stop");
            let mut request = String::new();
            BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut request)
                .expect("request");
            stream.write_all(operator_stop_ok().as_bytes()).expect("ok");
        });
        stop_active_server_with_timeout(&paths, StopOrigin::Operator(None), Duration::from_secs(1))
            .expect("only the overridden socket matters");
        server.join().expect("server");
    }

    #[test]
    fn a_busy_stop_refusal_is_retried_until_the_server_accepts_it() {
        let scratch = ScratchDir::new("stop-busy-retry");
        let socket_path = scratch.socket_root().join("server.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket_path).expect("bind socket");
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept stop request");
                let mut request = String::new();
                BufReader::new(stream.try_clone().expect("clone"))
                    .read_line(&mut request)
                    .expect("request line");
                requests.push(request);
                if attempt == 0 {
                    stream
                        .write_all(
                            b"{\"id\":null,\"error\":{\"code\":\"endpoint_busy\",\"message\":\"busy\"}}\n",
                        )
                        .expect("busy answer");
                } else {
                    stream
                        .write_all(operator_stop_ok().as_bytes())
                        .expect("accepted answer");
                }
            }
            drop(listener);
            requests
        });

        stop_socket_with_budgets(
            &socket_path,
            None,
            Duration::from_secs(1),
            Duration::from_secs(1),
            StopOrigin::Operator(None),
        )
        .expect("stop is retried after the busy refusal");
        let requests = server.join().expect("server thread");
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn a_late_save_failure_after_busy_cannot_be_mistaken_for_success() {
        let scratch = ScratchDir::new("stop-late");
        let socket = scratch.socket_root().join("late.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind");
        let server = std::thread::spawn(move || {
            for busy in [true, false] {
                let (mut stream, _) = listener.accept().expect("stop");
                let mut request = String::new();
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                reader.read_line(&mut request).expect("request");
                if request.is_empty() {
                    // The test's own wake: the client never asked again.
                    return;
                }
                if busy {
                    stream
                        .write_all(
                            b"{\"id\":null,\"error\":{\"code\":\"endpoint_busy\",\"message\":\"busy\"}}\n",
                        )
                        .expect("busy");
                } else {
                    // Late by construction: the client has hung up.
                    drop(reader.read_line(&mut request));
                    drop(stream.write_all(operator_stop_final_save_failed().as_bytes()));
                }
            }
        });
        let error = stop_socket_with_budgets(
            &socket,
            None,
            Duration::from_secs(1),
            Duration::from_secs(2),
            StopOrigin::Operator(None),
        )
        .expect_err("late answer");
        // A client that ran out of time before its second request leaves the
        // server in accept. Wake it, so that fails below instead of hanging.
        drop(std::os::unix::net::UnixStream::connect(&socket));
        server.join().expect("server");
        assert!(matches!(
            error,
            ServerStopError::FinalSaveUnreported {
                stop_error: None,
                ..
            }
        ));
    }

    #[test]
    fn an_unreported_final_save_answer_is_seen_and_shutdown_is_waited_for() {
        let scratch = ScratchDir::new("stop-save-unreported");
        let socket_path = scratch.socket_root().join("server.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket_path).expect("bind socket");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept stop request");
            let mut request = String::new();
            BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut request)
                .expect("request line");
            stream
                .write_all(
                    operator_stop_reply(
                        r#""error":{"code":"server_unavailable","message":"final save not reported"}"#,
                    )
                    .as_bytes(),
                )
                .expect("unreported answer");
            drop(listener);
        });

        let error = stop_socket_with_budgets(
            &socket_path,
            None,
            Duration::from_secs(1),
            Duration::from_secs(1),
            StopOrigin::Operator(None),
        )
        .expect_err("an unreported final save is surfaced after shutdown");
        server.join().expect("server thread");
        assert!(matches!(
            error,
            ServerStopError::FinalSaveUnreported {
                message,
                stop_error: None
            } if message == "final save not reported"
        ));
    }

    #[test]
    fn a_busy_status_answer_does_not_mean_the_named_boot_is_gone() {
        let scratch = ScratchDir::new("stop-status-busy");
        let socket_path = scratch.socket_root().join("server.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket_path).expect("bind socket");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept ping");
            let mut request = String::new();
            BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut request)
                .expect("ping request");
            stream
                .write_all(
                    b"{\"id\":null,\"error\":{\"code\":\"endpoint_busy\",\"message\":\"busy\"}}\n",
                )
                .expect("busy answer");
        });

        let result = probe_boot(
            &socket_path,
            &"17-23".parse().expect("boot identity"),
            Instant::now() + Duration::from_secs(1),
        )
        .expect("busy means retry status later");
        server.join().expect("server thread");
        assert!(matches!(result, BootProbe::Unanswered));
    }

    #[test]
    fn stop_times_out_when_socket_stays_open_without_response() {
        let (_env, paths) = isolated_config_env();
        let socket_path = paths.server_address().socket().to_path_buf();
        std::fs::create_dir_all(socket_path.parent().expect("test precondition"))
            .expect("test precondition");
        let listener =
            std::os::unix::net::UnixListener::bind(&socket_path).expect("test precondition");
        listener.set_nonblocking(true).expect("test precondition");
        let keep_running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let keep_running_for_thread = std::sync::Arc::clone(&keep_running);
        let handle = std::thread::spawn(move || {
            let mut held_streams = Vec::new();
            while keep_running_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if let Ok(reader_stream) = stream.try_clone() {
                            let mut request = String::new();
                            match BufReader::new(reader_stream).read_line(&mut request) {
                                Ok(0) | Err(_) => continue,
                                Ok(_) if request.contains("server.stop") => {
                                    held_streams.push(stream);
                                }
                                Ok(_) => {}
                            }
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let err = stop_socket_with_budgets(
            &socket_path,
            None,
            Duration::from_millis(75),
            Duration::from_millis(75),
            StopOrigin::Operator(None),
        )
        .expect_err("silent server should fail after timeout");

        // No answer also leaves the save unconfirmed.
        assert!(
            matches!(
                &err,
                ServerStopError::FinalSaveUnreported {
                    stop_error: Some(stop_error),
                    ..
                } if matches!(**stop_error, ServerStopError::TimedOut { .. })
            ),
            "{err}"
        );
        keep_running.store(false, Ordering::Relaxed);
        handle.join().expect("test precondition");
    }

    /// A reply line to an operator stop with `body` (a `"result"` or
    /// `"error"` member), under that stop's request id.
    fn operator_stop_reply(body: &str) -> String {
        format!(
            "{{\"id\":\"{}\",{body}}}\n",
            shepr_api::schema::RequestId::OperatorStop.as_str()
        )
    }

    /// The success answer to an operator stop.
    fn operator_stop_ok() -> String {
        operator_stop_reply(r#""result":{"type":"ok"}"#)
    }

    /// Answers every request at `socket_path` with `reply` and records each
    /// request line, so a test can see what a stop sent.
    fn serve_reply(
        socket_path: &Path,
        reply: String,
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<Vec<String>>,
    ) {
        std::fs::create_dir_all(socket_path.parent().expect("test precondition"))
            .expect("test precondition");
        let listener =
            std::os::unix::net::UnixListener::bind(socket_path).expect("test precondition");
        listener.set_nonblocking(true).expect("test precondition");
        let keep_running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let keep_running_for_thread = std::sync::Arc::clone(&keep_running);
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            while keep_running_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).expect("test precondition");
                        let mut request = String::new();
                        let reader = stream.try_clone().expect("test precondition");
                        // A bare connect that closes without a request is the
                        // stop's reachability poll, not a request.
                        match BufReader::new(reader).read_line(&mut request) {
                            Ok(0) | Err(_) => continue,
                            Ok(_) => {}
                        }
                        // A client may close before reading this reply; the test
                        // asserts on the requests recorded, not on the reply
                        // reaching every one of them.
                        drop(stream.write_all(reply.as_bytes()));
                        requests.push(request);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            requests
        });
        (keep_running, handle)
    }

    #[test]
    fn a_live_listener_missing_the_boot_probe_deadline_is_not_gone() {
        let scratch = ScratchDir::new("stop-silent-boot-probe");
        let socket = scratch.socket_root().join("server.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket)
            .expect("bind a live but silent listener");
        let boot = "1-1".parse().expect("boot identity");
        let result = probe_boot(&socket, &boot, Instant::now() + STOP_STATUS_PROBE_TIMEOUT)
            .expect("a missed probe budget keeps the stop waiting");
        assert!(matches!(result, BootProbe::Unanswered));
        drop(listener);
    }

    #[test]
    fn a_conditional_stop_refused_by_another_boot_reports_the_changed_occupant() {
        let (_env, paths) = isolated_config_env();
        let socket_path = paths.server_address().socket().to_path_buf();
        let (keep_running, handle) = serve_reply(
            &socket_path,
            operator_stop_reply(
                r#""error":{"code":"server_boot_mismatch","message":"this server is boot 9-9"}"#,
            ),
        );

        let error = stop_active_server(&paths, Some(&"1-1".parse().expect("boot identity")))
            .expect_err("a stop aimed at another boot is refused");

        keep_running.store(false, Ordering::Relaxed);
        let requests = handle.join().expect("test precondition");
        assert!(
            matches!(&error, ServerStopError::BootMismatch { expected_boot_id, .. }
                if expected_boot_id == "1-1"),
            "{error}"
        );
        assert!(error.is_boot_mismatch());
        // The expected boot travelled in the one stop request; nothing else was sent.
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(requests[0].contains("server.stop"), "{requests:?}");
        assert!(
            requests[0].contains("\"expected_boot_id\":\"1-1\""),
            "{requests:?}"
        );
    }

    #[test]
    fn a_conditional_stop_reports_a_new_boot_after_acceptance() {
        let scratch = ScratchDir::new("stop-replaced");
        let socket_path = scratch.socket_root().join("api.sock");
        let listener =
            std::os::unix::net::UnixListener::bind(&socket_path).expect("test precondition");
        listener.set_nonblocking(true).expect("test precondition");
        let keep_running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let keep_running_for_thread = std::sync::Arc::clone(&keep_running);
        let handle = std::thread::spawn(move || {
            let mut status_requests = 0;
            while keep_running_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut request = String::new();
                        if BufReader::new(stream.try_clone().expect("test precondition"))
                            .read_line(&mut request)
                            .is_err()
                        {
                            continue;
                        }
                        let response = if request.contains("server.stop") {
                            operator_stop_ok()
                        } else {
                            status_requests += 1;
                            let boot_id = if status_requests == 1 {
                                "17-23"
                            } else {
                                "17-24"
                            };
                            format!(
                                "{{\"id\":\"{}\",\"result\":{{\"type\":\"pong\",\"version\":\"0.1.0\",\"build_id\":\"0123456789abcdef\",\"boot_id\":\"{boot_id}\"}}}}\n",
                                shepr_api::schema::RequestId::StatusPing.as_str()
                            )
                        };
                        drop(stream.write_all(response.as_bytes()));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let error = stop_socket_with_timeout(
            &socket_path,
            None,
            Duration::from_secs(2),
            StopOrigin::Operator(Some(&"17-23".parse().expect("boot identity"))),
        )
        .expect_err("a new boot must be reported instead of waiting for its socket");

        keep_running.store(false, Ordering::Relaxed);
        handle.join().expect("test precondition");
        assert!(
            matches!(
                &error,
                ServerStopError::OccupantChanged {
                    expected_boot_id,
                    actual_boot_id,
                    ..
                } if expected_boot_id == "17-23" && actual_boot_id == "17-24"
            ),
            "{error}"
        );
        assert!(error.is_boot_mismatch());
    }

    #[test]
    fn an_unconditional_stop_sends_no_expected_boot_and_never_reads_the_build() {
        let (_env, paths) = isolated_config_env();
        let socket_path = paths.server_address().socket().to_path_buf();
        let (keep_running, handle) = serve_reply(&socket_path, operator_stop_ok());

        // The fake keeps its socket up, so the stop times out: what is under
        // test is the request it sent.
        let error = stop_active_server_with_timeout(
            &paths,
            StopOrigin::Operator(None),
            Duration::from_millis(75),
        )
        .expect_err("the fake never exits");

        keep_running.store(false, Ordering::Relaxed);
        let requests = handle.join().expect("test precondition");
        assert!(matches!(error, ServerStopError::TimedOut { .. }), "{error}");
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert!(requests[0].contains("server.stop"), "{requests:?}");
        assert!(!requests[0].contains("ping"), "{requests:?}");
    }

    #[test]
    fn a_stop_rejects_a_success_response_with_the_wrong_result() {
        let scratch = ScratchDir::new("stop-wrong-result");
        let socket_path = scratch.socket_root().join("api.sock");
        let reply = operator_stop_reply(concat!(
            r#""result":{"type":"pong","version":"0.1.0","#,
            r#""build_id":"0123456789abcdef","boot_id":"17-23"}"#,
        ));
        let (keep_running, handle) = serve_reply(&socket_path, reply);
        let request = server_stop_request(StopOrigin::Operator(None));

        let error = send_stop_request(
            &socket_path,
            &request,
            Instant::now() + Duration::from_secs(1),
            None,
        )
        .expect_err("a pong is not a stop acceptance");

        keep_running.store(false, Ordering::Relaxed);
        let requests = handle.join().expect("test precondition");
        assert!(
            matches!(
                &error,
                ServerStopError::Protocol(message)
                    if message == "unexpected stop result from server"
            ),
            "{error}"
        );
        assert_eq!(requests.len(), 1, "{requests:?}");
    }

    #[test]
    fn a_stop_with_no_server_reports_not_running_without_starting_one() {
        let (_env, paths) = isolated_config_env();
        let error = stop_active_server(&paths, None).expect_err("nothing is listening");
        assert!(
            matches!(error, ServerStopError::NotRunning { .. }),
            "{error}"
        );
        assert!(
            !paths
                .server_address()
                .socket()
                .try_exists()
                .expect("test precondition"),
            "a stop must not create a server socket"
        );
    }

    #[test]
    fn stop_fails_when_socket_remains_reachable_after_timeout() {
        let (_env, paths) = isolated_config_env();
        let socket_path = paths.server_address().socket().to_path_buf();
        std::fs::create_dir_all(socket_path.parent().expect("test precondition"))
            .expect("test precondition");
        let listener =
            std::os::unix::net::UnixListener::bind(&socket_path).expect("test precondition");
        listener.set_nonblocking(true).expect("test precondition");
        let keep_running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let keep_running_for_thread = std::sync::Arc::clone(&keep_running);
        let handle = std::thread::spawn(move || {
            while keep_running_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if let Ok(reader_stream) = stream.try_clone() {
                            let mut request = String::new();
                            match BufReader::new(reader_stream).read_line(&mut request) {
                                Ok(_) if !request.trim().is_empty() => {}
                                _ => continue,
                            }
                        }
                        // A client may close before reading this reply; the test
                        // asserts on the stop call's timeout, not on the reply. A
                        // Unix stream has nothing to flush.
                        drop(stream.write_all(operator_stop_ok().as_bytes()));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let err = stop_active_server_with_timeout(
            &paths,
            StopOrigin::Operator(None),
            Duration::from_millis(75),
        )
        .expect_err("still-running server should fail");

        assert!(
            matches!(&err, ServerStopError::TimedOut { socket, .. } if socket == &socket_path),
            "{err}"
        );
        keep_running.store(false, Ordering::Relaxed);
        handle.join().expect("test precondition");
    }

    #[test]
    fn lease_wait_sees_a_held_lease_and_its_release() {
        let scratch = ScratchDir::new("stop-lease");
        let lease_path = shepr_paths::data_dir_lease_path(scratch.path());
        let soon = || Instant::now() + Duration::from_millis(60);

        // No lease file: never served, nothing to wait for, nothing created.
        assert!(wait_for_lease_release(&lease_path, soon()).expect("absent lease"));
        assert!(!lease_path.try_exists().expect("test precondition"));

        let held = shepr_platform::ipc::acquire_flock_lock(
            &lease_path,
            shepr_platform::ipc::LockWait::FailIfHeld,
        )
        .expect("hold the lease");
        assert!(!wait_for_lease_release(&lease_path, soon()).expect("held lease"));
        drop(held);
        assert!(wait_for_lease_release(&lease_path, soon()).expect("released lease"));
    }

    #[test]
    fn a_conditional_stop_waits_for_the_socket_to_disappear() {
        let scratch = ScratchDir::new("stop-socket");
        let path = scratch.socket_root().join("server.sock");
        // Answers the stop, then keeps listening without answering a ping.
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind socket");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let answer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("stop");
            let mut request = String::new();
            BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut request)
                .expect("request");
            assert!(request.contains("server.stop_if_boot"));
            stream
                .write_all(operator_stop_ok().as_bytes())
                .expect("answer");
            held_tx.send(listener).expect("retain listener");
        });
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let stop = std::thread::spawn(move || {
            done_tx
                .send(stop_socket_with_timeout(
                    &path,
                    None,
                    Duration::from_secs(2),
                    StopOrigin::Operator(Some(&"17-23".parse().expect("boot identity"))),
                ))
                .expect("result");
        });
        let held = held_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("listener retained");
        assert!(done_rx.recv_timeout(Duration::from_millis(75)).is_err());
        drop(held);
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("stop completes")
            .expect("stopped");
        answer.join().expect("answer thread");
        stop.join().expect("stop thread");
    }

    /// The answer to an operator stop whose final session save failed.
    fn operator_stop_final_save_failed() -> String {
        operator_stop_reply(
            r#""result":{"type":"server_stop_completed","final_save_error":"data directory is read-only"}"#,
        )
    }

    #[test]
    fn a_stop_answered_with_a_final_save_error_fails_even_when_the_server_goes() {
        let scratch = ScratchDir::new("stop-final-save-failed");
        let path = scratch.socket_root().join("server.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind socket");
        // Answers the stop with the failed save, then goes away.
        let answer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("stop");
            let mut request = String::new();
            BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut request)
                .expect("request");
            stream
                .write_all(operator_stop_final_save_failed().as_bytes())
                .expect("answer");
        });

        let error = stop_socket_with_timeout(
            &path,
            None,
            Duration::from_secs(2),
            StopOrigin::Operator(None),
        )
        .expect_err("a failed final save fails the stop");

        answer.join().expect("answer thread");
        assert!(
            matches!(
                &error,
                ServerStopError::FinalSaveFailed { message, stop_error: None }
                    if message == "data directory is read-only"
            ),
            "{error}"
        );
        assert!(!error.is_boot_mismatch());
        assert!(!error.is_not_running());
        assert!(
            error
                .to_string()
                .contains("final session save failed: data directory is read-only"),
            "{error}"
        );
    }

    #[test]
    fn a_failed_final_save_is_not_a_changed_occupant_when_a_new_boot_follows() {
        let scratch = ScratchDir::new("stop-final-save-failed-replaced");
        let socket_path = scratch.socket_root().join("api.sock");
        let listener =
            std::os::unix::net::UnixListener::bind(&socket_path).expect("test precondition");
        listener.set_nonblocking(true).expect("test precondition");
        let keep_running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let keep_running_for_thread = std::sync::Arc::clone(&keep_running);
        let handle = std::thread::spawn(move || {
            while keep_running_for_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut request = String::new();
                        if BufReader::new(stream.try_clone().expect("test precondition"))
                            .read_line(&mut request)
                            .is_err()
                        {
                            continue;
                        }
                        let response = if request.contains("server.stop") {
                            operator_stop_final_save_failed()
                        } else {
                            // The successor already answers as another boot.
                            format!(
                                "{{\"id\":\"{}\",\"result\":{{\"type\":\"pong\",\"version\":\"0.1.0\",\"build_id\":\"0123456789abcdef\",\"boot_id\":\"17-24\"}}}}\n",
                                shepr_api::schema::RequestId::StatusPing.as_str()
                            )
                        };
                        drop(stream.write_all(response.as_bytes()));
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let error = stop_socket_with_timeout(
            &socket_path,
            None,
            Duration::from_secs(2),
            StopOrigin::Operator(Some(&"17-23".parse().expect("boot identity"))),
        )
        .expect_err("the failed save fails the stop");

        keep_running.store(false, Ordering::Relaxed);
        handle.join().expect("test precondition");
        assert!(
            matches!(
                &error,
                ServerStopError::FinalSaveFailed {
                    stop_error: Some(wrapped),
                    ..
                } if matches!(**wrapped, ServerStopError::OccupantChanged { .. })
            ),
            "{error}"
        );
        assert!(
            !error.is_boot_mismatch(),
            "the unsaved layout is what the caller must act on, not the new occupant"
        );
    }

    #[test]
    fn a_conditional_stop_uses_the_lease_deadline_for_the_socket() {
        let scratch = ScratchDir::new("stop-lease-socket");
        let path = scratch.socket_root().join("server.sock");
        let lease_path = shepr_paths::data_dir_lease_path(scratch.path());
        let held_lease = shepr_platform::ipc::acquire_flock_lock(
            &lease_path,
            shepr_platform::ipc::LockWait::FailIfHeld,
        )
        .expect("lease");
        // Answers the stop, then keeps listening and closes every later
        // connection unanswered: the boot reads as gone while the socket
        // still accepts, until the test lets the listener go. (A listener
        // that merely stays silent is not evidence of exit; the stop keeps
        // waiting on it within its own budget.)
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("bind socket");
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let answer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("stop");
            let mut request = String::new();
            BufReader::new(stream.try_clone().expect("clone"))
                .read_line(&mut request)
                .expect("request");
            stream
                .write_all(operator_stop_ok().as_bytes())
                .expect("answer");
            drop(stream);
            listener.set_nonblocking(true).expect("nonblocking");
            held_tx.send(()).expect("listener retained");
            while release_rx.try_recv().is_err() {
                // Dropping the accepted stream closes it without an answer.
                drop(listener.accept());
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let stop = std::thread::spawn(move || {
            done_tx
                .send(stop_socket_with_timeout(
                    &path,
                    Some((&lease_path, Duration::from_millis(500))),
                    Duration::from_millis(75),
                    StopOrigin::Operator(Some(&"17-23".parse().expect("boot identity"))),
                ))
                .expect("result");
        });
        held_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("listener retained");
        assert!(done_rx.recv_timeout(Duration::from_millis(125)).is_err());
        drop(held_lease);
        assert!(
            done_rx.recv_timeout(Duration::from_millis(75)).is_err(),
            "lease release alone must not finish the stop"
        );
        release_tx.send(()).expect("release the listener");
        done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("stop completes")
            .expect("stopped");
        answer.join().expect("answer thread");
        stop.join().expect("stop thread");
    }
}
