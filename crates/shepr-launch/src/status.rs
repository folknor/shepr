//! What answers at a server socket: whether a listener is live, and the
//! identity and readiness it gives in its `ping` answer. A launch is
//! permitted only on [`ServerPresence::Gone`].

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use shepr_api::client::{ApiClient, ApiClientDeadlineError, ApiClientError, Pong};
use shepr_api::error::ApiErrorCode;

/// A server's identity and readiness, as its `ping` answer gave them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeStatus {
    pub version: String,
    pub build_id: shepr_protocol::BuildIdentity,
    /// The server process's boot identity: what a conditional stop names to
    /// stop this instance and no other.
    pub boot_id: shepr_protocol::BootId,
    pub lifecycle: RuntimeLifecycle,
}

impl From<Pong> for RuntimeStatus {
    fn from(pong: Pong) -> Self {
        Self {
            version: pong.version,
            build_id: pong.build_id,
            boot_id: pong.boot_id,
            lifecycle: if pong.stopping {
                RuntimeLifecycle::Stopping
            } else if pong.starting {
                RuntimeLifecycle::Starting
            } else {
                RuntimeLifecycle::Running
            },
        }
    }
}

/// Readiness reported by ping. Stopping takes precedence over starting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeLifecycle {
    /// The server is restoring panes and does not accept TUI connections yet.
    Starting,
    /// The server accepts TUI connections.
    Running,
    /// The server is stopping and accepts no new clients.
    Stopping,
}

fn status_probe_io_error(error: ApiClientDeadlineError) -> io::Error {
    match error {
        ApiClientDeadlineError::Connect(error)
        | ApiClientDeadlineError::Request(ApiClientError::Io(error)) => error,
        ApiClientDeadlineError::Request(error @ ApiClientError::Json(_)) => {
            io::Error::new(io::ErrorKind::InvalidData, error)
        }
        ApiClientDeadlineError::Request(error) => io::Error::other(error),
    }
}

/// Only a failed connect can establish that nobody listens. Once connected,
/// even a peer that drops every request may still own the listening socket.
#[derive(Debug)]
pub(crate) enum ProbeFailure {
    NoListener,
    PeerClosed,
    TimedOut,
    Busy,
    Invalid(ApiClientDeadlineError),
}

impl From<ApiClientDeadlineError> for ProbeFailure {
    fn from(error: ApiClientDeadlineError) -> Self {
        use shepr_platform::ipc::{StreamFailure, classify_stream_error};

        match &error {
            ApiClientDeadlineError::Connect(source)
            | ApiClientDeadlineError::Request(ApiClientError::Io(source)) => {
                match classify_stream_error(source.kind()) {
                    StreamFailure::NoListener
                        if matches!(&error, ApiClientDeadlineError::Connect(_)) =>
                    {
                        Self::NoListener
                    }
                    StreamFailure::PeerGone | StreamFailure::NoListener => Self::PeerClosed,
                    StreamFailure::TimedOut => Self::TimedOut,
                    StreamFailure::Other => Self::Invalid(error),
                }
            }
            ApiClientDeadlineError::Request(ApiClientError::EmptyResponse) => Self::PeerClosed,
            ApiClientDeadlineError::Request(ApiClientError::ErrorResponse(response))
                if response.error.code == ApiErrorCode::EndpointBusy =>
            {
                Self::Busy
            }
            ApiClientDeadlineError::Request(_) => Self::Invalid(error),
        }
    }
}

pub(crate) fn read_runtime_status_until(
    socket_path: &Path,
    deadline: Instant,
) -> Result<RuntimeStatus, ProbeFailure> {
    ApiClient::for_socket(socket_path)
        .ping_until(deadline)
        .map(RuntimeStatus::from)
        .map_err(ProbeFailure::from)
}

/// Presence of the server socket and its readiness for TUI connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerPresence {
    /// No live listener at the socket, including one that went away while its
    /// status answer was awaited.
    Gone,
    /// Live, answering `starting`: still restoring panes. The answer already
    /// names the server's build and boot.
    Starting(RuntimeStatus),
    /// Live and accepting TUI connections.
    Running(RuntimeStatus),
    /// Live, answering `stopping` (which wins over `starting`).
    Stopping(RuntimeStatus),
    /// Observed live, with no timely status or subsequent proof of absence.
    Unresponsive,
}

/// Probes liveness, then asks for status, then probes liveness again when the
/// status request got no answer, so a server that finished shutting down
/// between the two reads as gone rather than unresponsive. A liveness probe
/// that cannot decide is the error.
pub fn read_server_presence_at(socket: &Path, timeout: Duration) -> io::Result<ServerPresence> {
    // clock-io-ok: the deadline bounds real socket connects and a request.
    let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "presence timeout is too large")
    })?;
    read_timely_server_presence(socket, deadline)
}

/// One deadline covers both liveness connects and the ping. Platform liveness
/// takes a duration and can spend time inspecting the path before its connect
/// starts, so the result is checked against the deadline too. An absence found
/// late is an error, since only [`ServerPresence::Gone`] permits a launch.
pub(crate) fn read_timely_server_presence(
    socket: &Path,
    deadline: Instant,
) -> io::Result<ServerPresence> {
    let presence = read_server_presence_until(socket, deadline)?;
    // clock-io-ok: a late ping cannot establish readiness for this request.
    if Instant::now() >= deadline {
        return match presence {
            ServerPresence::Gone => Err(io::ErrorKind::TimedOut.into()),
            _ => Ok(ServerPresence::Unresponsive),
        };
    }
    Ok(presence)
}

/// Launch checks expiry after recording which daemon answered. A late
/// identity still protects a published daemon from cancellation.
pub(crate) fn read_server_presence_until(
    socket: &Path,
    deadline: Instant,
) -> io::Result<ServerPresence> {
    let live = || {
        // clock-io-ok: each liveness connect gets what is left of the real budget.
        let remaining = deadline.saturating_duration_since(Instant::now());
        shepr_platform::ipc::socket_is_live_within(socket, remaining).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "cannot tell whether a shepr server listens at {}: {error}",
                    socket.display()
                ),
            )
        })
    };
    if !live()? {
        return Ok(ServerPresence::Gone);
    }
    // The first liveness check already inspected the path. Keep the same
    // deadline through the ping even when filesystem operations were slow.
    let status = match read_runtime_status_until(socket, deadline) {
        Ok(status) => Some(status),
        Err(ProbeFailure::Invalid(error)) => {
            let error = status_probe_io_error(error);
            return Err(io::Error::new(
                error.kind(),
                format!(
                    "the shepr server at {} did not give a usable status answer: {error}",
                    socket.display()
                ),
            ));
        }
        Err(
            ProbeFailure::NoListener
            | ProbeFailure::PeerClosed
            | ProbeFailure::Busy
            | ProbeFailure::TimedOut,
        ) => None,
    };
    match status {
        Some(status) if status.lifecycle == RuntimeLifecycle::Stopping => {
            Ok(ServerPresence::Stopping(status))
        }
        Some(status) if status.lifecycle == RuntimeLifecycle::Starting => {
            Ok(ServerPresence::Starting(status))
        }
        Some(status) => Ok(ServerPresence::Running(status)),
        // A ping timeout can consume the whole budget. Once it has, use
        // the earlier evidence of a live, silent listener.
        // clock-io-ok: do not start another liveness check after expiry.
        None if Instant::now() >= deadline => Ok(ServerPresence::Unresponsive),
        None => match live() {
            Ok(false) => Ok(ServerPresence::Gone),
            Ok(true) => Ok(ServerPresence::Unresponsive),
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                Ok(ServerPresence::Unresponsive)
            }
            Err(error) => Err(error),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead as _, BufReader};

    fn pong_presence(stopping: bool, starting: bool) -> ServerPresence {
        use std::io::Write;
        let scratch = shepr_test_support::ScratchDir::new("presence-pong");
        let socket = scratch.socket_root().join("server.sock");
        let listener = shepr_platform::ipc::bind_private_local_listener(&socket).expect("bind");
        let server = std::thread::spawn(move || {
            loop {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut line = String::new();
                BufReader::new(stream.try_clone().expect("clone"))
                    .read_line(&mut line)
                    .expect("request");
                if line.is_empty() {
                    continue;
                }
                let response = serde_json::json!({"id":shepr_api::schema::RequestId::StatusPing.as_str(),"result":{"type":"pong","version":"0.1.0","build_id":"0123456789abcdef","boot_id":"17-23","stopping":stopping,"starting":starting}});
                writeln!(stream, "{response}").expect("pong");
                break;
            }
        });
        let presence = read_server_presence_at(&socket, Duration::from_secs(1)).expect("presence");
        server.join().expect("server");
        presence
    }

    #[test]
    fn a_dead_socket_is_gone() {
        let scratch = shepr_test_support::ScratchDir::new("presence-dead");
        let socket = scratch.socket_root().join("server.sock");
        assert_eq!(
            read_server_presence_at(&socket, Duration::from_millis(30)).expect("absent"),
            ServerPresence::Gone
        );
        drop(shepr_platform::ipc::bind_private_local_listener(&socket).expect("bind stale"));
        assert_eq!(
            read_server_presence_at(&socket, Duration::from_millis(30)).expect("stale"),
            ServerPresence::Gone
        );
    }

    #[test]
    fn a_starting_pong_is_starting() {
        assert!(matches!(
            pong_presence(false, true),
            ServerPresence::Starting(status) if status.build_id.to_string() == "0123456789abcdef"
        ));
    }

    #[test]
    fn stopping_wins_over_starting() {
        assert!(matches!(
            pong_presence(true, true),
            ServerPresence::Stopping(_)
        ));
        let pong = |stopping, starting| Pong {
            version: "0.1.0".into(),
            build_id: "0123456789abcdef".parse().expect("build identity"),
            boot_id: "17-23".parse().expect("boot identity"),
            stopping,
            starting,
        };
        for (stopping, starting, lifecycle) in [
            (true, true, RuntimeLifecycle::Stopping),
            (true, false, RuntimeLifecycle::Stopping),
            (false, true, RuntimeLifecycle::Starting),
            (false, false, RuntimeLifecycle::Running),
        ] {
            assert_eq!(
                RuntimeStatus::from(pong(stopping, starting)).lifecycle,
                lifecycle
            );
        }
    }

    #[test]
    fn a_silent_listener_is_unresponsive() {
        let scratch = shepr_test_support::ScratchDir::new("presence-silent");
        let socket = scratch.socket_root().join("server.sock");
        let _listener = shepr_platform::ipc::bind_private_local_listener(&socket).expect("bind");
        assert_eq!(
            read_server_presence_at(&socket, Duration::from_millis(30)).expect("presence"),
            ServerPresence::Unresponsive
        );
    }

    #[test]
    fn a_listener_that_vanishes_before_answering_is_gone() {
        let scratch = shepr_test_support::ScratchDir::new("presence-vanished");
        let socket = scratch.socket_root().join("server.sock");
        let listener = shepr_platform::ipc::bind_private_local_listener(&socket).expect("bind");
        let path = socket.clone();
        let server = std::thread::spawn(move || {
            loop {
                let (stream, _) = listener.accept().expect("accept");
                let mut line = String::new();
                let mut reader = BufReader::new(stream);
                reader.read_line(&mut line).expect("request");
                if line.is_empty() {
                    continue;
                }
                drop(listener);
                std::fs::remove_file(path).expect("remove socket before closing request");
                break;
            }
        });
        assert_eq!(
            read_server_presence_at(&socket, Duration::from_secs(1)).expect("presence"),
            ServerPresence::Gone
        );
        server.join().expect("server");
    }

    #[test]
    fn launch_and_stop_share_status_transport_failure_classification() {
        use ProbeFailure::*;
        for kind in [io::ErrorKind::ConnectionRefused, io::ErrorKind::NotFound] {
            let connect = ApiClientDeadlineError::Connect(io::Error::from(kind));
            let request = ApiClientDeadlineError::Request(ApiClientError::Io(kind.into()));
            assert!(matches!(ProbeFailure::from(connect), NoListener));
            assert!(matches!(ProbeFailure::from(request), PeerClosed));
        }
        for kind in [
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::ConnectionReset,
            io::ErrorKind::UnexpectedEof,
            io::ErrorKind::NotConnected,
        ] {
            let request = ApiClientDeadlineError::Request(ApiClientError::Io(kind.into()));
            assert!(matches!(ProbeFailure::from(request), PeerClosed));
        }
        for kind in [io::ErrorKind::TimedOut, io::ErrorKind::WouldBlock] {
            let connect = ApiClientDeadlineError::Connect(kind.into());
            assert!(matches!(ProbeFailure::from(connect), TimedOut));
        }
        let denied = ApiClientDeadlineError::Connect(io::ErrorKind::PermissionDenied.into());
        assert!(matches!(ProbeFailure::from(denied), Invalid(_)));
        let invalid = ApiClientDeadlineError::Request(ApiClientError::UnexpectedResult(
            "invalid status result".into(),
        ));
        assert!(matches!(ProbeFailure::from(invalid), Invalid(_)));
        let busy = ApiClientDeadlineError::Request(ApiClientError::ErrorResponse(
            shepr_api::schema::ErrorResponse {
                id: None,
                error: shepr_api::schema::ErrorBody::new(
                    &ApiErrorCode::EndpointBusy,
                    "server is busy",
                ),
            },
        ));
        assert!(matches!(ProbeFailure::from(busy), Busy));
        let unavailable = ApiClientDeadlineError::Request(ApiClientError::ErrorResponse(
            shepr_api::schema::ErrorResponse {
                id: None,
                error: shepr_api::schema::ErrorBody::new(
                    &ApiErrorCode::ServerUnavailable,
                    "server is stopping",
                ),
            },
        ));
        assert!(matches!(ProbeFailure::from(unavailable), Invalid(_)));
    }

    #[test]
    fn a_stalled_status_request_reports_timeout() {
        let scratch = shepr_test_support::ScratchDir::new("status");
        let path = scratch.socket_root().join("stalled.sock");
        let listener =
            shepr_platform::ipc::bind_private_local_listener(&path).expect("test precondition");
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let stream = listener.accept().expect("test precondition").0;
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("test precondition");
            // Hold the connection open without answering.
            release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("the test releases the stalled connection");
        });

        let status = read_runtime_status_until(&path, Instant::now() + Duration::from_millis(100));
        release_tx
            .send(())
            .expect("the stalled server is still holding the connection");
        server.join().expect("test precondition");
        assert!(
            matches!(status, Err(ProbeFailure::TimedOut)),
            "a stalled server must time out: {status:?}"
        );
    }

    #[test]
    fn an_empty_status_reply_reports_peer_closure() {
        let scratch = shepr_test_support::ScratchDir::new("status-empty-response");
        let path = scratch.socket_root().join("empty.sock");
        let listener =
            shepr_platform::ipc::bind_private_local_listener(&path).expect("test precondition");
        let server = std::thread::spawn(move || {
            let stream = listener.accept().expect("test precondition").0;
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .expect("read the status request");
            assert!(!line.is_empty(), "the client sent a status request");
        });

        let status = read_runtime_status_until(&path, Instant::now() + Duration::from_millis(100));
        server.join().expect("test precondition");
        assert!(
            matches!(status, Err(ProbeFailure::PeerClosed)),
            "an empty response must identify a closed peer: {status:?}"
        );
    }
}
