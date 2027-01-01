use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::limits::{
    PIPE_DRAIN_GRACE, SSH_CHILD_PROCESS_POLL_INTERVAL, SSH_PIPE_READ_BUFFER_BYTES,
    SSH_STDERR_CAPTURE_LIMIT, SSH_STDOUT_CAPTURE_LIMIT,
};

/// SSH descendants may inherit either pipe. Check cancellation even while a
/// descendant writes continuously, and bound idle cancellation by one poll.
pub(crate) struct PipeReader<R> {
    reader: R,
    stop: Arc<AtomicBool>,
}

impl<R: Read + AsRawFd> Read for PipeReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while !self.stop.load(Ordering::Acquire) {
            // This pipe has a single reader, so readiness lasts until our read.
            if shepr_platform::poll_fd_readable(
                self.reader.as_raw_fd(),
                SSH_CHILD_PROCESS_POLL_INTERVAL,
            )? {
                return self.reader.read(buffer);
            }
        }
        Ok(0)
    }
}

impl<R> PipeReader<R> {
    pub(crate) fn new(reader: R, stop: Arc<AtomicBool>) -> Self {
        Self { reader, stop }
    }
}

pub(crate) struct PipeCapture {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    require_eof: bool,
    done: mpsc::Receiver<io::Result<Vec<u8>>>,
    context: Option<(u32, &'static str)>,
}

impl PipeCapture {
    /// Keep the end of a diagnostic stream. OpenSSH reports a refusal after any
    /// banner or setup warnings, even when those exceed the capture limit.
    pub(crate) fn spawn_tail(
        reader: impl Read + AsRawFd + Send + 'static,
        limit: usize,
    ) -> io::Result<Self> {
        Self::spawn(reader, limit, None)
    }

    fn spawn(
        reader: impl Read + AsRawFd + Send + 'static,
        limit: usize,
        marker: Option<Arc<AtomicBool>>,
    ) -> io::Result<Self> {
        let require_eof = marker.is_some();
        // limits-exempt: one-shot completion protocol; the reader sends exactly
        // one result and must never wait for its consumer to send it.
        let (done_tx, done) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let reader = PipeReader::new(reader, Arc::clone(&stop));
        let worker = thread::Builder::new().spawn(move || {
            let result = if let Some(marker) = marker {
                let mut reader = io::BufReader::with_capacity(SSH_PIPE_READ_BUFFER_BYTES, reader);
                crate::bridge::discard_remote_output_preamble(&mut reader).and_then(|()| {
                    marker.store(true, Ordering::Release);
                    read_complete(reader, limit)
                })
            } else {
                read_tail(reader, limit)
            };
            drop(done_tx.send(result));
        })?;
        Ok(Self {
            stop,
            worker: Some(worker),
            require_eof,
            done,
            context: None,
        })
    }

    pub(crate) fn with_context(mut self, child_pid: u32, pipe: &'static str) -> Self {
        self.context = Some((child_pid, pipe));
        self
    }

    /// A diagnostic can be partial when a descendant inherits the pipe.
    /// A command reply needs EOF even if the bytes so far parse as valid JSON.
    pub(crate) fn finish(self, grace: Duration) -> io::Result<Vec<u8>> {
        match self.done.recv_timeout(grace) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                tracing::debug!(
                    bridge_pid = std::process::id(),
                    child_pipe = ?self.context,
                    "ssh pipe is still open after the child exited; another process holds it"
                );
                if self.require_eof {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "SSH command stdout incomplete after drain deadline",
                    ));
                }
                // The sole reader checks stop between polls and writes its
                // tail to the one-shot channel before exiting.
                self.stop.store(true, Ordering::Release);
                self.done
                    .recv()
                    .map_err(|_| io::Error::other("ssh pipe reader panicked"))?
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("ssh pipe reader panicked"))
            }
        }
    }
}

impl Drop for PipeCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            drop(worker.join());
        }
    }
}

/// The marker was already consumed and recorded. Keep draining on overflow so
/// ssh can finish normally. Losing a reply tells us nothing about delivery.
fn read_complete(mut reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        io::copy(&mut reader, &mut io::sink())?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SSH command stdout exceeded {limit} bytes"),
        ));
    }
    Ok(bytes)
}

fn read_tail(mut reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut captured = VecDeque::new();
    let mut buffer = [0_u8; SSH_PIPE_READ_BUFFER_BYTES];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => return Ok(captured.into()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let bytes = &buffer[..read];
        if bytes.len() >= limit {
            captured.clear();
            captured.extend(bytes[bytes.len() - limit..].iter().copied());
        } else {
            let overflow = captured
                .len()
                .saturating_add(bytes.len())
                .saturating_sub(limit);
            captured.drain(..overflow);
            captured.extend(bytes.iter().copied());
        }
    }
}

#[derive(Debug)]
pub(crate) struct CommandOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) reached_shell: bool,
}

/// `reached_shell` is set once this command's output marker arrives. It is the
/// caller's, so a timeout, which returns no output, keeps that evidence.
pub(crate) fn wait_with_output_timeout(
    child: std::process::Child,
    mut input: &[u8],
    deadline: Instant,
    reached_shell: &Arc<AtomicBool>,
    before_write: impl Fn() -> io::Result<()>,
) -> io::Result<(io::Result<()>, CommandOutput)> {
    let mut running = RunningCommand::new(child);
    let stdout = running
        .child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("SSH command stdout was not captured"))?;
    let stderr = running
        .child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("SSH command stderr was not captured"))?;
    // Discovery and status responses are small. Drain both pipes to avoid a
    // child blocking, but retain only bounded output from the remote host.
    running.stdout = Some(
        PipeCapture::spawn(
            stdout,
            SSH_STDOUT_CAPTURE_LIMIT,
            Some(Arc::clone(reached_shell)),
        )?
        .with_context(running.child.id(), "command stdout"),
    );
    running.stderr = Some(
        PipeCapture::spawn_tail(stderr, SSH_STDERR_CAPTURE_LIMIT)?
            .with_context(running.child.id(), "command stderr"),
    );
    let mut stdin = running.child.stdin.take();
    let mut written = Ok(());
    if let Some(pipe) = &stdin {
        shepr_platform::set_nonblocking(pipe.as_raw_fd())?;
    } else if !input.is_empty() {
        return Err(io::Error::other("SSH command stdin missing"));
    }
    // Advance only past bytes accepted by this pipe. A timeout can leave
    // delivery unknown even if ssh has not produced a response.
    let status = loop {
        // clock-io-ok: every write and child poll shares the spawn deadline.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            kill_and_reap(&mut running.child, "SSH command");
            break None;
        }
        if input.is_empty() {
            stdin = None;
        }
        if let Some(pipe) = &mut stdin {
            // A spawned ssh has no stop command until we feed it the script.
            before_write()?;
            match pipe.write(input) {
                Ok(0) => written = Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    input = &input[count..];
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    match shepr_platform::poll_fd_writable(pipe.as_raw_fd(), remaining) {
                        Err(error) if error.kind() != io::ErrorKind::Interrupted => {
                            return Err(error);
                        }
                        // Ready, out of time or interrupted. The deadline above decides.
                        _ => continue,
                    }
                }
                Err(error) => written = Err(error),
            }
            stdin = None;
        }
        if let Some(status) = running.child.try_wait()? {
            break Some(status);
        }
        thread::sleep(SSH_CHILD_PROCESS_POLL_INTERVAL.min(remaining));
    };
    running.armed = false;
    let stdout = running
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("SSH stdout capture missing"))?;
    let stderr = running
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("SSH stderr capture missing"))?;
    // clock-io-ok: inherited descriptors share one drain window after reap.
    let end = Instant::now() + PIPE_DRAIN_GRACE;
    let stdout = stdout.finish(PIPE_DRAIN_GRACE);
    let stderr = stderr.finish(end.saturating_duration_since(Instant::now()));
    let Some(status) = status else {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "SSH command timed out",
        ));
    };
    let reached_shell = reached_shell.load(Ordering::Acquire);
    let stdout = match stdout {
        Ok(bytes) => bytes,
        Err(_) if !status.success() && !reached_shell => Vec::new(),
        Err(error) => return Err(error),
    };
    if status.success() && !reached_shell {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "missing SSH output marker",
        ));
    }
    let output = CommandOutput {
        reached_shell,
        status,
        stdout,
        stderr: stderr?,
    };
    Ok((written, output))
}

/// Reaps the command and stops its capture threads on every incomplete return.
struct RunningCommand {
    child: std::process::Child,
    stdout: Option<PipeCapture>,
    stderr: Option<PipeCapture>,
    armed: bool,
}

impl RunningCommand {
    fn new(child: std::process::Child) -> Self {
        Self {
            child,
            stdout: None,
            stderr: None,
            armed: true,
        }
    }
}

impl Drop for RunningCommand {
    fn drop(&mut self) {
        if self.armed {
            kill_and_reap(&mut self.child, "SSH command");
            // Early local errors need no diagnostic. Cancel both readers now.
            for capture in [&self.stdout, &self.stderr].into_iter().flatten() {
                capture.stop.store(true, Ordering::Release);
            }
        }
    }
}

/// Sends SIGKILL to an ssh child being abandoned. `kill` succeeds on a child
/// that exited but is not yet reaped, so an error means the signal did not
/// reach it and the process may outlive shepr's interest in it.
pub(crate) fn kill_child(child: &mut std::process::Child, what: &str) {
    if let Err(error) = child.kill() {
        shepr_platform::structured_log!(WARN, event = remote.child_kill, outcome = Error, pid = child.id(), error_kind = ?error.kind(), "could not kill {what}");
    }
}

/// Kills and reaps an ssh child being abandoned, logging (with its pid) a child
/// that could not be killed or reaped rather than leaving it unexplained.
pub(crate) fn kill_and_reap(child: &mut std::process::Child, what: &str) {
    kill_child(child, what);
    if let Err(error) = child.wait() {
        shepr_platform::structured_log!(WARN, event = remote.child_reap, outcome = Error, pid = child.id(), error_kind = ?error.kind(), "could not reap {what}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::fixture::{self, Held, Step};
    use std::process::Stdio;

    fn fixture_process_group_is_gone(group: libc::pid_t) -> bool {
        // SAFETY: signal zero checks whether this test-owned group exists; it
        // does not signal or alter any process.
        let result = unsafe { libc::kill(-group, 0) };
        result != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    struct FixtureProcessGroupGuard(libc::pid_t);

    impl Drop for FixtureProcessGroupGuard {
        fn drop(&mut self) {
            // SAFETY: the test fixture is started in a new process group below,
            // so its pid is the group id for it and its spawned fixture.
            let result = unsafe { libc::kill(-self.0, libc::SIGKILL) };
            if result != 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ESRCH) {
                    return;
                }
                if !std::thread::panicking() {
                    panic!("could not kill fixture process group {}: {error}", self.0);
                }
                return;
            }

            let deadline = Instant::now() + Duration::from_secs(5);
            while !fixture_process_group_is_gone(self.0) {
                if Instant::now() >= deadline {
                    if !std::thread::panicking() {
                        panic!("fixture process group {} survived cleanup", self.0);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn command_overflow_preserves_the_marker_and_rejects_the_entire_reply() {
        let (reader, mut writer) = io::pipe().expect("pipe");
        let marker = Arc::new(AtomicBool::new(false));
        let capture = PipeCapture::spawn(reader, 3, Some(Arc::clone(&marker))).expect("reader");
        writeln!(
            writer,
            "{}",
            crate::shell_command::REMOTE_OUTPUT_READY_MARKER
        )
        .expect("marker");
        writer.write_all(&vec![b'x'; 128 * 1024]).expect("drained");
        writer.write_all(b"\n{}").expect("valid JSON tail");
        drop(writer);
        let error = capture
            .finish(Duration::from_secs(3))
            .expect_err("overflow");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("exceeded 3 bytes"));
        assert!(marker.load(Ordering::Acquire));
    }

    #[test]
    fn complete_capture_accepts_exactly_the_limit_and_requires_eof() {
        assert_eq!(read_complete(&b"abc"[..], 3).expect("fits"), b"abc");
        let (reader, mut writer) = io::pipe().expect("pipe");
        let marker = Arc::new(AtomicBool::new(false));
        let capture = PipeCapture::spawn(reader, 3, Some(marker)).expect("reader");
        writeln!(
            writer,
            "{}",
            crate::shell_command::REMOTE_OUTPUT_READY_MARKER
        )
        .expect("marker");
        writer.write_all(b"{}").expect("partial reply");
        let error = capture.finish(Duration::ZERO).expect_err("still open");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn timeout_retains_only_the_current_commands_marker() {
        for marked in [true, false] {
            let prefix = if marked {
                crate::shell_command::REMOTE_OUTPUT_READY_MARKER
            } else {
                "banner"
            };
            let mut command = fixture::command(&[
                Step::Print(format!("{prefix}\n")),
                Step::Sleep(Duration::from_secs(10)),
            ]);
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            let marker = Arc::new(AtomicBool::new(false));
            let error = wait_with_output_timeout(
                command.spawn().expect("fixture"),
                &[],
                Instant::now() + Duration::from_secs(1),
                &marker,
                || Ok(()),
            )
            .expect_err("command hangs");
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
            assert_eq!(marker.load(Ordering::Acquire), marked);
        }
    }

    #[test]
    fn shutdown_after_spawn_cancels_script_delivery() {
        let mut command = fixture::command(&[Step::Drain]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let shutdown = AtomicBool::new(false);
        let child = command.spawn().expect("fixture");
        shutdown.store(true, Ordering::Release);
        let error = wait_with_output_timeout(
            child,
            b"stop",
            Instant::now() + Duration::from_secs(5),
            &Arc::new(AtomicBool::new(false)),
            || crate::ssh::check_shutdown(Some(&shutdown)),
        )
        .expect_err("cancelled before writing");
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn timeout_kills_the_child_even_when_stdin_is_full() {
        let mut command = fixture::command(&[
            Step::PrintErr("banner".repeat(16000)),
            Step::PrintErr("banner".repeat(16000)),
            Step::Sleep(Duration::from_secs(10)),
        ]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let error = wait_with_output_timeout(
            command.spawn().expect("test precondition"),
            &vec![b'x'; 2 * 1024 * 1024],
            started + Duration::from_millis(25),
            &Arc::new(AtomicBool::new(false)),
            || Ok(()),
        )
        .expect_err("test precondition");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// Models a configured `LocalCommand` that leaves a background descendant
    /// holding stderr open while the ssh child itself exits.
    #[test]
    fn a_stderr_pipe_held_by_a_background_process_does_not_block_the_result() {
        let mut command = fixture::command(&[
            Step::Spawn {
                argv0: "local-command-descendant".into(),
                sleep: Duration::from_secs(5),
                held: Held::Stderr,
            },
            Step::Print(format!(
                "{}\nout",
                crate::shell_command::REMOTE_OUTPUT_READY_MARKER
            )),
            Step::PrintErr("err".into()),
        ]);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        // This stand-in intentionally leaves a background fixture holding
        // stderr. Put it and that child in a test-owned group so drop can clean
        // up and wait for the simulated LocalCommand process tree, even on panic.
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let child = command.spawn().expect("test precondition");
        let process_group = libc::pid_t::try_from(child.id()).expect("fixture pid fits");
        let fixture_group = FixtureProcessGroupGuard(process_group);
        let started = Instant::now();
        let (_, output) = wait_with_output_timeout(
            child,
            &[],
            started + Duration::from_secs(10),
            &Arc::new(AtomicBool::new(false)),
            || Ok(()),
        )
        .expect("the child itself exits immediately");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "waited on the background holder: {:?}",
            started.elapsed()
        );
        assert!(output.status.success());
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"err");
        drop(fixture_group);
        assert!(
            fixture_process_group_is_gone(process_group),
            "the fixture's background child outlived the test"
        );
    }

    fn capture_bytes(input: &[u8], limit: usize) -> PipeCapture {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        let capture = PipeCapture::spawn_tail(reader, limit).expect("reader");
        writer.write_all(input).expect("write fixture");
        capture
    }

    #[test]
    fn abandoned_captures_close_the_reader_before_the_writer_exits() {
        for finish in [true, false, true] {
            let (reader, mut writer) = std::io::pipe().expect("pipe");
            let capture =
                PipeCapture::spawn_tail(reader, SSH_STDERR_CAPTURE_LIMIT).expect("reader");
            if finish {
                capture.finish(Duration::ZERO).expect("partial capture");
            } else {
                drop(capture);
            }
            assert_eq!(
                writer.write(b"x").expect_err("reader joined").kind(),
                io::ErrorKind::BrokenPipe
            );
        }
    }

    #[test]
    fn capture_is_bounded() {
        let input = vec![b'x'; 64 * 1024];
        let capture = capture_bytes(&input, 16 * 1024);
        let captured = capture
            .finish(Duration::from_secs(3))
            .expect("test precondition");
        assert_eq!(captured.len(), 16 * 1024);
    }

    #[test]
    fn tail_capture_keeps_the_newest_bytes_within_its_limit() {
        let capture = capture_bytes(b"hello world", 5);
        let captured = capture
            .finish(Duration::from_secs(3))
            .expect("test precondition");
        assert_eq!(captured, b"world");
    }
}
