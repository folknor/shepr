//! The remote-host side of a client's wait for a server: `shepr
//! remote-wait-for-server`, which a client runs over its SSH control
//! connection to a machine that is reachable but runs no server. It blocks
//! until a server answers on this host and then exits, so the client can
//! attach. It starts nothing.

use std::io;
use std::os::fd::RawFd;
use std::path::Path;
use std::time::{Duration, Instant};

use shepr_launch::RemoteFailureClass;
use shepr_launch::local_server;
use shepr_launch::status::ServerPresence;
use shepr_platform::{DirectoryWake, DirectoryWatch};

use crate::limits::{
    SERVER_WAIT_MAX, SERVER_WAIT_RECHECK, SERVER_WAIT_SETTLING_RECHECK,
    SERVER_WAIT_UNWATCHED_RECHECK,
};

/// Why a wait for a server ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerWaitEnd {
    /// A server answers as running.
    Ready,
    /// The client went away: its end of stdin closed.
    ClientGone,
    /// The wait reached its longest life without a server. The client checks
    /// the machine again and starts another wait.
    Expired,
}

/// Waits on this host until a server answers as running, its client closes
/// stdin, or the wait has run for its longest life. The socket directory is
/// watched with inotify, so the selected server's socket ends the wait as soon
/// as it appears; unrelated entries are ignored. The server is also checked on
/// a slow timer, which covers a server still starting when its socket appeared
/// and a socket directory that does not exist yet.
pub fn wait_for_server(paths: &shepr_paths::AppPaths) -> io::Result<ServerWaitEnd> {
    let stdin = std::os::fd::AsRawFd::as_raw_fd(&std::io::stdin());
    wait_for_server_with(
        paths.server_address().socket(),
        stdin,
        || {
            let presence = match local_server::server_presence(paths) {
                Ok(presence) => presence,
                Err(error) => {
                    shepr_platform::structured_log!(
                        WARN, event = remote.server_probe, outcome = Error,
                        socket = %paths.server_address().socket().display(),
                        %error,
                        "server presence check failed while waiting for a server"
                    );
                    return Err(error);
                }
            };
            Ok(match presence {
                ServerPresence::Running(_) => ServerSeen::Ready,
                ServerPresence::Gone => ServerSeen::Absent,
                // A server still restoring, one going away, or one not
                // answering yet settles without touching the directory again.
                ServerPresence::Starting(_)
                | ServerPresence::Stopping(_)
                | ServerPresence::Unresponsive => ServerSeen::Settling,
            })
        },
        WaitTimes {
            recheck: SERVER_WAIT_RECHECK,
            settling_recheck: SERVER_WAIT_SETTLING_RECHECK,
            unwatched_recheck: SERVER_WAIT_UNWATCHED_RECHECK,
            max: SERVER_WAIT_MAX,
        },
    )
}

/// Polling the directory and stdin can be interrupted or temporarily
/// unavailable independently of the server probe.
fn watch_failure(error: &io::Error) -> io::Error {
    let class = match error.kind() {
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => RemoteFailureClass::Retry,
        kind if shepr_launch::failure::is_link_error_kind(kind) => RemoteFailureClass::Retry,
        kind => RemoteFailureClass::launch_io(kind),
    };
    crate::host::classified_bridge_failure(class, error.kind(), error)
}

/// What one check of the host's server found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerSeen {
    /// A server answers as running.
    Ready,
    /// Something is at the socket but not ready yet.
    Settling,
    /// No server.
    Absent,
}

#[derive(Clone, Copy)]
struct WaitTimes {
    /// Between checks while the directory is watched and no server is there.
    recheck: Duration,
    /// Between checks while a server is there but not ready.
    settling_recheck: Duration,
    /// Between checks while the directory cannot be watched (it does not
    /// exist yet).
    unwatched_recheck: Duration,
    max: Duration,
}

/// The wait itself, with what it watches, what it reads for the client going
/// away and how it checks the server handed in.
fn wait_for_server_with(
    socket: &Path,
    input: RawFd,
    mut check_server: impl FnMut() -> io::Result<ServerSeen>,
    times: WaitTimes,
) -> io::Result<ServerWaitEnd> {
    let (Some(dir), Some(socket_name)) = (socket.parent(), socket.file_name()) else {
        return Err(crate::host::classified_bridge_failure(
            RemoteFailureClass::Repair,
            io::ErrorKind::InvalidInput,
            &"server socket has no name",
        ));
    };
    // clock-io-ok: the longest life bounds a real wait on another process.
    let started = Instant::now();
    let mut watch = None;
    let mut watch_failure_logged = false;
    loop {
        // The watch is set up before the check, so a socket that appears
        // between the two still wakes the next wait.
        if watch.is_none() {
            match DirectoryWatch::new(dir) {
                Ok(new_watch) => {
                    watch = Some(new_watch);
                    watch_failure_logged = false;
                }
                Err(error) => {
                    if !watch_failure_logged {
                        if error.kind() == io::ErrorKind::NotFound {
                            tracing::debug!(
                                directory = %dir.display(),
                                %error,
                                "could not watch socket directory while waiting for a server"
                            );
                        } else {
                            shepr_platform::structured_log!(
                                WARN, event = remote.server_watch, outcome = Error,
                                directory = %dir.display(),
                                %error,
                                "could not watch socket directory while waiting for a server"
                            );
                        }
                        watch_failure_logged = true;
                    }
                }
            }
        }
        let seen = check_server().map_err(|error| {
            crate::host::classified_bridge_failure(
                RemoteFailureClass::launch_io(error.kind()),
                error.kind(),
                &error,
            )
        })?;
        if seen == ServerSeen::Ready {
            return Ok(ServerWaitEnd::Ready);
        }
        let Some(remaining) = times.max.checked_sub(started.elapsed()) else {
            return Ok(ServerWaitEnd::Expired);
        };
        let recheck = match (seen, &watch) {
            (ServerSeen::Settling, _) => times.settling_recheck,
            (_, Some(_)) => times.recheck,
            (_, None) => times.unwatched_recheck,
        };
        let wake = match &watch {
            Some(watch) => watch
                .wait_for_entry(input, socket_name, remaining.min(recheck))
                .map_err(|error| watch_failure(&error))?,
            None => {
                if shepr_platform::poll_fd_readable(input, remaining.min(recheck))
                    .map_err(|error| watch_failure(&error))?
                {
                    DirectoryWake::Input
                } else {
                    DirectoryWake::TimedOut
                }
            }
        };
        if wake == DirectoryWake::Invalidated {
            // The socket directory was removed or moved; the next pass
            // watches whatever directory has its pathname then.
            watch = None;
        }
        if wake == DirectoryWake::Input
            && input_closed(input).map_err(|error| watch_failure(&error))?
        {
            return Ok(ServerWaitEnd::ClientGone);
        }
    }
}

/// Reads what the client sent, which carries nothing, and says whether its
/// end has closed.
fn input_closed(input: RawFd) -> io::Result<bool> {
    let mut discard = [0_u8; crate::limits::SERVER_WAIT_INPUT_DISCARD_BYTES];
    loop {
        match shepr_platform::read_fd(input, &mut discard) {
            Ok(read) => return Ok(read == 0),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            // A reset or hung-up pipe is a client that went away too.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::BrokenPipe
                ) =>
            {
                return Ok(true);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(stream: &std::os::unix::net::UnixStream) -> RawFd {
        std::os::fd::AsRawFd::as_raw_fd(stream)
    }

    /// The slow recheck is made far longer than the test may take, so only the
    /// directory watch can end the wait in time.
    fn watched_times() -> WaitTimes {
        WaitTimes {
            recheck: Duration::from_secs(600),
            settling_recheck: Duration::from_secs(600),
            unwatched_recheck: Duration::from_secs(600),
            max: Duration::from_secs(1200),
        }
    }

    fn seen(ready: bool) -> ServerSeen {
        if ready {
            ServerSeen::Ready
        } else {
            ServerSeen::Absent
        }
    }

    #[test]
    fn a_failed_wait_probe_reports_the_same_class_as_launch() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-probe");
        let socket = scratch.join("server.sock");
        for kind in [
            io::ErrorKind::Interrupted,
            io::ErrorKind::WouldBlock,
            io::ErrorKind::HostUnreachable,
            io::ErrorKind::NetworkUnreachable,
            io::ErrorKind::NetworkDown,
            io::ErrorKind::TimedOut,
            io::ErrorKind::PermissionDenied,
        ] {
            let error = wait_for_server_with(&socket, -1, || Err(kind.into()), watched_times())
                .expect_err("failed presence check");
            let class = local_server::LaunchError::Io(kind.into()).remote_failure_class();
            let marker = crate::host::BRIDGE_FAILURE_MARKER;
            assert_eq!(error.kind(), kind);
            assert_eq!(
                error.to_string().lines().next(),
                Some(format!("{marker}{}", class.token()).as_str())
            );
        }
    }

    #[test]
    fn the_wait_rebuilds_its_watch_when_the_runtime_directory_is_replaced() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-replaced");
        let dir = scratch.join("runtime");
        std::fs::create_dir(&dir).expect("socket directory");
        let socket = shepr_test_support::socket_route(&dir).join("server.sock");
        let (input, _client) = std::os::unix::net::UnixStream::pair().expect("open input");
        let (replace, replacement) = std::sync::mpsc::channel();
        let binder = {
            let dir = dir.clone();
            let socket = socket.clone();
            std::thread::spawn(move || {
                replacement.recv().expect("watch installed");
                std::fs::remove_dir(&dir).expect("remove watched directory");
                std::fs::create_dir(&dir).expect("replace directory");
                std::thread::sleep(Duration::from_millis(100));
                std::os::unix::net::UnixListener::bind(socket).expect("new server socket")
            })
        };
        let mut replace = Some(replace);
        let started = Instant::now();
        let mut times = watched_times();
        times.unwatched_recheck = Duration::from_millis(10);
        // A failed watch recovery expires quickly instead of hanging the test.
        times.max = Duration::from_secs(3);
        let end = wait_for_server_with(
            &dir.join("server.sock"),
            raw(&input),
            || {
                if let Some(replace) = replace.take() {
                    replace.send(()).expect("replace directory");
                }
                Ok(seen(socket.try_exists().unwrap_or(false)))
            },
            times,
        )
        .expect("wait recovers");
        let _listener = binder.join().expect("binder finished");
        assert_eq!(end, ServerWaitEnd::Ready);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn the_wait_ends_when_a_server_socket_appears() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-socket");
        let (input, _client) = std::os::unix::net::UnixStream::pair().expect("an open input");
        let selected = scratch.join("selected");
        std::fs::create_dir(&selected).expect("second parent");
        let socket = shepr_test_support::socket_route(&selected).join("server.sock");
        let unrelated = scratch.join("server.sock");
        let (unrelated_created, wait_for_unrelated) = std::sync::mpsc::sync_channel(1);
        let binder = {
            let socket = socket.clone();
            std::thread::spawn(move || {
                wait_for_unrelated
                    .recv()
                    .expect("the unrelated entry is created first");
                std::thread::sleep(Duration::from_millis(200));
                std::os::unix::net::UnixListener::bind(&socket).expect("bind the server socket")
            })
        };
        let mut checks = 0;
        let mut announce_unrelated = Some(unrelated_created);
        let started = Instant::now();
        let end = wait_for_server_with(
            &selected.join("server.sock"),
            raw(&input),
            || {
                checks += 1;
                if let Some(unrelated_created) = announce_unrelated.take() {
                    std::fs::write(&unrelated, b"client lock activity")
                        .expect("create unrelated runtime entry");
                    unrelated_created
                        .send(())
                        .expect("wake the delayed socket binder");
                }
                Ok(seen(socket.try_exists().unwrap_or(false)))
            },
            watched_times(),
        )
        .expect("the wait runs");
        let _listener = binder.join().expect("the binder finishes");
        assert_eq!(end, ServerWaitEnd::Ready);
        assert_eq!(checks, 2, "only the initial and socket checks run");
        assert!(started.elapsed() < Duration::from_secs(60));
    }

    #[test]
    fn a_server_already_running_ends_the_wait_at_once() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-running");
        let (input, _client) = std::os::unix::net::UnixStream::pair().expect("an open input");
        let end = wait_for_server_with(
            &scratch.join("server.sock"),
            raw(&input),
            || Ok(ServerSeen::Ready),
            watched_times(),
        )
        .expect("the wait runs");
        assert_eq!(end, ServerWaitEnd::Ready);
    }

    #[test]
    fn a_settling_server_is_checked_again_soon() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-settling");
        let (input, _client) = std::os::unix::net::UnixStream::pair().expect("an open input");
        let mut checks = 0;
        let end = wait_for_server_with(
            &scratch.join("server.sock"),
            raw(&input),
            || {
                checks += 1;
                if checks > 2 {
                    Ok(ServerSeen::Ready)
                } else {
                    Ok(ServerSeen::Settling)
                }
            },
            WaitTimes {
                settling_recheck: Duration::from_millis(10),
                ..watched_times()
            },
        )
        .expect("the wait runs");
        assert_eq!(end, ServerWaitEnd::Ready);
    }

    #[test]
    fn a_bad_descriptor_is_a_read_failure() {
        assert!(
            input_closed(-1)
                .expect_err("bad fd")
                .raw_os_error()
                .is_some()
        );
    }

    #[test]
    fn the_wait_ends_when_its_client_goes_away() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-client-gone");
        let (input, client) = std::os::unix::net::UnixStream::pair().expect("an input pair");
        drop(client);
        let end = wait_for_server_with(
            &scratch.join("server.sock"),
            raw(&input),
            || Ok(ServerSeen::Absent),
            watched_times(),
        )
        .expect("the wait runs");
        assert_eq!(end, ServerWaitEnd::ClientGone);
    }

    #[test]
    fn a_missing_runtime_directory_still_ends_the_wait_on_its_recheck() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-no-dir");
        let (input, _client) = std::os::unix::net::UnixStream::pair().expect("an open input");
        let mut checks = 0;
        let end = wait_for_server_with(
            &scratch.join("absent/server.sock"),
            raw(&input),
            || {
                checks += 1;
                Ok(seen(checks > 2))
            },
            WaitTimes {
                unwatched_recheck: Duration::from_millis(10),
                ..watched_times()
            },
        )
        .expect("the wait runs");
        assert_eq!(end, ServerWaitEnd::Ready);
    }

    #[test]
    fn the_wait_expires_after_its_longest_life() {
        let scratch = shepr_test_support::ScratchDir::new("server-wait-expired");
        let (input, _client) = std::os::unix::net::UnixStream::pair().expect("an open input");
        let end = wait_for_server_with(
            &scratch.join("server.sock"),
            raw(&input),
            || Ok(ServerSeen::Absent),
            WaitTimes {
                max: Duration::from_millis(50),
                ..watched_times()
            },
        )
        .expect("the wait runs");
        assert_eq!(end, ServerWaitEnd::Expired);
    }
}
