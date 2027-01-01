//! Inspect the installed pair independently of the launch lock and daemon.
//! Status reports a broken sibling even when no launch is requested.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use shepr_api::schema::SiblingServerJson;

use crate::guidance;
use crate::invocation::{SERVER_BINARY_NAME, ServerInvocation, parse_server_version_line};
use crate::limits::{
    LIFECYCLE_POLL_INTERVAL, SIBLING_VERSION_OUTPUT_BYTES, SIBLING_VERSION_TIMEOUT,
};

/// The `shepr-server` installed beside the running client.
///
/// The client is found through `launch_executable`, which follows an
/// executable an install replaced on disk, and only its file name is swapped:
/// no `PATH` lookup and no environment override chooses the server. A missing
/// or non-executable sibling is an install error naming the path.
pub(crate) fn server_executable() -> io::Result<PathBuf> {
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
    // clock-io-ok: the version child and both pipe reads share this deadline.
    let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "version timeout is too large")
    })?;
    // Reserve the waiter before creating a child. Thread exhaustion then
    // fails the probe without leaving an unowned zombie or blocking cleanup.
    let (send, receive) = std::sync::mpsc::channel::<Child>();
    std::thread::Builder::new()
        .name("version-reaper".into())
        .spawn(move || {
            if let Ok(mut child) = receive.recv()
                && let Err(error) = child.wait()
            {
                shepr_platform::structured_log!(WARN, event = launch.probe_reap, outcome = Error, error_kind = ?error.kind(), "could not reap server version probe");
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
    let result = version_output(
        &mut child,
        deadline,
        server,
        // clock-io-ok: production adapter for the bounded child poll.
        Instant::now,
        std::thread::sleep,
    );
    if result.is_err() {
        // Child::kill leaves a child already reaped by try_wait alone.
        if let Err(error) = child.kill() {
            shepr_platform::structured_log!(WARN, event = launch.probe_kill, outcome = Error, error_kind = ?error.kind(), "could not kill server version probe");
        }
        send.send(child).ok();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::ScratchDir;
    use shepr_test_support::fixture::{self, Step};
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn the_server_is_the_sibling_of_the_client() {
        let dir = ScratchDir::new("sibling-ok");
        let installed = fixture::stand_in(dir.path(), SERVER_BINARY_NAME, &[]);
        let found =
            sibling_server_executable(&dir.join("shepr")).expect("the sibling is installed");
        assert_eq!(found, installed);
    }

    #[test]
    fn a_missing_sibling_is_an_install_error_naming_its_path() {
        let dir = ScratchDir::new("sibling-missing");
        let error = sibling_server_executable(&dir.join("shepr"))
            .expect_err("nothing is installed beside the client");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        let message = error.to_string();
        assert!(
            message.contains(&dir.join(SERVER_BINARY_NAME).display().to_string()),
            "{message}"
        );
        assert!(message.contains("install"), "{message}");
    }

    #[test]
    fn a_nonexecutable_sibling_is_an_install_error() {
        let dir = ScratchDir::new("sibling-not-executable");
        let server = dir.join(SERVER_BINARY_NAME);
        std::fs::write(&server, b"not a program\n").expect("test precondition");
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o644))
            .expect("test precondition");
        let error = sibling_server_executable(&dir.join("shepr"))
            .expect_err("a file without execute access cannot be started");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("not executable"), "{error}");
    }

    #[test]
    fn a_directory_named_like_the_server_is_an_install_error() {
        let dir = ScratchDir::new("sibling-directory");
        std::fs::create_dir(dir.join(SERVER_BINARY_NAME)).expect("test precondition");
        let error =
            sibling_server_executable(&dir.join("shepr")).expect_err("a directory is not a server");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn the_sibling_version_is_read_from_its_first_output_line() {
        let dir = ScratchDir::new("sibling-version");
        let server = fixture::stand_in(
            dir.path(),
            SERVER_BINARY_NAME,
            &[
                Step::Print("shepr-server 0.6.0+0123456789abcdef\nnoise\n".into()),
                Step::Exit(0),
            ],
        );
        let line = read_server_version_line(&server, Duration::from_secs(5)).expect("version runs");
        assert_eq!(line, "shepr-server 0.6.0+0123456789abcdef");
    }

    #[test]
    fn an_inherited_version_writer_does_not_delay_the_answer() {
        // Keep the writer in the command itself. This gives the reader the
        // same open pipe after exit without orphaning a sleeping grandchild.
        let (reader, writer) = std::io::pipe().expect("version pipe");
        let mut command = fixture::command(&[Step::Print("version\n".into())]);
        command.stdout(writer).stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn sibling");
        child.stdout = Some(std::os::fd::OwnedFd::from(reader).into());
        assert!(child.wait().expect("reap sibling").success());
        let start = Instant::now();
        let line = version_output(
            &mut child,
            start + Duration::from_secs(1),
            Path::new(SERVER_BINARY_NAME),
            || start,
            |_| panic!("the sibling already exited"),
        )
        .expect("version");
        assert_eq!(line, "version");
        drop(command);
    }

    #[test]
    fn a_version_probe_rejects_excess_output() {
        let dir = ScratchDir::new("version-overflow");
        let server = fixture::stand_in(
            dir.path(),
            SERVER_BINARY_NAME,
            &[Step::Print("x".repeat(4096)), Step::Exit(0)],
        );
        let error =
            read_server_version_line(&server, Duration::from_secs(5)).expect_err("overflow");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn a_failing_sibling_version_is_an_error() {
        let dir = ScratchDir::new("sibling-version-fails");
        let server = fixture::stand_in(
            dir.path(),
            SERVER_BINARY_NAME,
            &[
                Step::PrintErr(format!("loader failed{}", " x".repeat(2048))),
                Step::Exit(3),
            ],
        );
        let error = read_server_version_line(&server, Duration::from_secs(5))
            .expect_err("a nonzero exit is not an identity");
        assert!(error.to_string().contains("--version failed"), "{error}");
        assert!(error.to_string().contains("loader failed"), "{error}");
    }

    #[test]
    fn a_completed_version_read_at_expiry_cannot_win() {
        let mut child = fixture::command(&[Step::Print("version".into()), Step::Exit(0)])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn sibling");
        assert!(child.wait().expect("wait for exit").success());
        let start = Instant::now();
        let deadline = start + LIFECYCLE_POLL_INTERVAL;
        let time = Cell::new(start);
        let error = version_output(
            &mut child,
            deadline,
            Path::new(SERVER_BINARY_NAME),
            || time.replace(deadline),
            |_| panic!("expired"),
        )
        .expect_err("completion first observed at expiry");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_hung_sibling_version_is_cut_off_at_the_deadline() {
        let dir = ScratchDir::new("sibling-version-hangs");
        let server = fixture::stand_in(
            dir.path(),
            SERVER_BINARY_NAME,
            &[Step::Sleep(Duration::from_secs(60))],
        );
        let error = read_server_version_line(&server, Duration::from_millis(200))
            .expect_err("a hung binary times out");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
