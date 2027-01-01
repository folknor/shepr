//! Clipboard data may contain credentials or other private text. Never put it
//! in logs or error messages; diagnostics on this path may include byte counts
//! and error kinds only.

use super::*;
use crate::daemon::ChildSlot;
use crate::supervised::{
    ChildBudget, ChildEnd, ChildReport, Overflow, PreparedChild, StreamSpec, Streams,
    SupervisedRun, run_supervised,
};
use std::{io::Write, os::fd::AsRawFd, process::Stdio, time::Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClipboardCommand {
    pub(super) program: &'static str,
    pub(super) args: &'static [&'static str],
    /// Whether the helper can stay alive serving a selection after stdin closes.
    pub(super) may_stay_running: bool,
}

/// Clipboard helpers read no paths. A selection-owning helper can outlive the
/// request, so it must not pin the directory shepr happened to start in.
fn clipboard_helper_dir() -> &'static std::path::Path {
    std::path::Path::new("/")
}

/// The clock shared by selection helpers in a single request.
fn system_clock() -> std::sync::Arc<dyn Fn() -> Instant + Send + Sync> {
    // clock-io-ok: the public clipboard entry points supply the real clock.
    std::sync::Arc::new(Instant::now)
}

/// How clipboard writes leave this host, decided once from the host's
/// environment: through the host terminal's OSC 52, or through the display
/// server's clipboard helpers. Remote and VS Code remote sessions route through
/// the terminal so bytes reach the user's own machine. Prompt reads use this
/// same route, and return no text when it is OSC 52 because that route has no
/// portable read operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardRoute {
    /// The host terminal carries the bytes; no helper is run.
    Osc52,
    /// Helpers for these display servers take the bytes first.
    Helpers(ClipboardSession),
}

impl ClipboardRoute {
    pub fn from_env() -> Self {
        if crate::terminal_environment::prefers_osc52_clipboard() {
            Self::Osc52
        } else {
            Self::Helpers(ClipboardSession::from_env())
        }
    }

    /// Whether to stop here instead of falling back to OSC 52. A helper
    /// still running after handoff may be serving the selection. Its status
    /// is unknown, so do not repeat the copy. Primary is best effort.
    pub fn write_with_helpers(self, bytes: &[u8]) -> bool {
        match self {
            Self::Osc52 => false,
            Self::Helpers(session) => write_clipboard_and_primary_with(
                &clipboard_commands(session),
                &primary_selection_commands(session),
                bytes,
            ),
        }
    }

    /// The package with the clipboard helpers this route runs, or `None` when
    /// it runs none and OSC 52 is the expected way out. It says nothing about
    /// what is installed. Keep this a route hint. A PATH probe from the
    /// client's working directory could disagree with a launch from `/`.
    pub fn helper_package(self) -> Option<&'static str> {
        match self {
            Self::Helpers(session) if session.wayland => Some("wl-clipboard"),
            Self::Helpers(session) if session.x11 => Some("xclip or xsel"),
            Self::Osc52 | Self::Helpers(_) => None,
        }
    }
}

/// Try both selections under one deadline. Return whether to suppress
/// terminal fallback for the clipboard.
pub(super) fn write_clipboard_and_primary_with(
    clipboard: &[ClipboardCommand],
    primary: &[ClipboardCommand],
    bytes: &[u8],
) -> bool {
    let now = system_clock();
    let deadline = now() + super::limits::CLIPBOARD_HELPER_TIMEOUT;
    let (clipboard_handoff, primary_handoff) =
        write_selections_until(clipboard, primary, deadline, now.as_ref(), |command| {
            run_clipboard_command_with_clock(command, bytes, deadline, &now)
        });
    if clipboard_handoff && !primary_handoff {
        tracing::debug!(bytes = bytes.len(), "no primary selection handoff");
    }
    clipboard_handoff
}

/// Stop each search on handoff, including uncertain delivery. Start no
/// helper after the shared deadline, even for the best-effort primary.
fn write_selections_until(
    clipboard: &[ClipboardCommand],
    primary: &[ClipboardCommand],
    deadline: Instant,
    now: &dyn Fn() -> Instant,
    mut run: impl FnMut(&ClipboardCommand) -> bool,
) -> (bool, bool) {
    let mut write = |commands: &[ClipboardCommand]| {
        commands
            .iter()
            .any(|command| remaining_until(deadline, now()).is_some() && run(command))
    };
    if !write(clipboard) {
        return (false, false);
    }
    (true, write(primary))
}

/// Reads from the launch-selected helper route, or returns no text when the
/// client routes clipboard writes through OSC 52.
pub fn read_clipboard_text(route: ClipboardRoute) -> Option<String> {
    read_selection_text_with_clock(route, read_clipboard_text_commands, &system_clock())
}

/// Reads the primary selection, the one middle-click pastes, from the same
/// route and under the same rules as [`read_clipboard_text`].
pub fn read_primary_text(route: ClipboardRoute) -> Option<String> {
    read_selection_text_with_clock(route, read_primary_text_commands, &system_clock())
}

fn read_selection_text_with_clock(
    route: ClipboardRoute,
    commands: fn(ClipboardSession) -> Vec<ClipboardCommand>,
    now: &std::sync::Arc<dyn Fn() -> Instant + Send + Sync>,
) -> Option<String> {
    let ClipboardRoute::Helpers(session) = route else {
        // OSC 52 is a write-only route here: terminals do not provide a
        // portable clipboard read query. In particular, do not read an SSH
        // host's forwarded display variable as though it were the user's clipboard.
        return None;
    };
    let deadline = now() + super::limits::CLIPBOARD_HELPER_TIMEOUT;
    read_until(&commands(session), deadline, now.as_ref())
}

fn read_until(
    commands: &[ClipboardCommand],
    deadline: Instant,
    now: &dyn Fn() -> Instant,
) -> Option<String> {
    commands
        .iter()
        .take_while(|_| now() < deadline)
        .find_map(|command| match read_helper(command, deadline) {
            Ok(text) => Some(text),
            Err(reason) => {
                tracing::debug!(?reason, "clipboard read failed");
                None
            }
        })
}

/// Which display servers the clipboard commands may talk to. Captured from the
/// environment when the client selects its route, so the command lists are
/// pure and tests never have to mutate the process environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardSession {
    pub(super) wayland: bool,
    pub(super) x11: bool,
}

impl ClipboardSession {
    /// A session with no display server, so no helper is selected.
    pub const fn none() -> Self {
        Self {
            wayland: false,
            x11: false,
        }
    }

    fn from_env() -> Self {
        Self {
            wayland: crate::env_present(shepr_core::env::EnvVar::WaylandDisplay),
            x11: crate::env_present(shepr_core::env::EnvVar::Display),
        }
    }
}

/// Selects Linux clipboard helpers from the current display session. Keep this
/// beside the bounded child and pipe plumbing it uses; moving the selection
/// would leave the platform dependency in place without removing a crate edge.
pub(super) fn clipboard_commands(session: ClipboardSession) -> Vec<ClipboardCommand> {
    let mut commands = Vec::new();

    if session.wayland {
        commands.push(ClipboardCommand {
            program: "wl-copy",
            args: &["--type", "text/plain;charset=utf-8"],
            may_stay_running: true,
        });
    }

    if session.x11 {
        commands.push(ClipboardCommand {
            program: "xclip",
            args: &["-selection", "clipboard", "-in"],
            may_stay_running: false,
        });
        commands.push(ClipboardCommand {
            program: "xsel",
            args: &["--clipboard", "--input"],
            may_stay_running: false,
        });
    }

    commands
}

/// The helpers that set the primary selection, the one middle-click pastes,
/// in the same order as [`clipboard_commands`].
pub(super) fn primary_selection_commands(session: ClipboardSession) -> Vec<ClipboardCommand> {
    let mut commands = Vec::new();

    if session.wayland {
        commands.push(ClipboardCommand {
            program: "wl-copy",
            args: &["--primary", "--type", "text/plain;charset=utf-8"],
            may_stay_running: true,
        });
    }

    if session.x11 {
        commands.push(ClipboardCommand {
            program: "xclip",
            args: &["-selection", "primary", "-in"],
            may_stay_running: false,
        });
        commands.push(ClipboardCommand {
            program: "xsel",
            args: &["--primary", "--input"],
            may_stay_running: false,
        });
    }

    commands
}

pub(super) fn read_clipboard_text_commands(session: ClipboardSession) -> Vec<ClipboardCommand> {
    let mut commands = Vec::new();

    if session.wayland {
        commands.push(ClipboardCommand {
            program: "wl-paste",
            args: &["--no-newline", "--type", "text/plain;charset=utf-8"],
            may_stay_running: false,
        });
        commands.push(ClipboardCommand {
            program: "wl-paste",
            args: &["--no-newline", "--type", "text/plain"],
            may_stay_running: false,
        });
    }

    if session.x11 {
        commands.push(ClipboardCommand {
            program: "xclip",
            args: &["-selection", "clipboard", "-out"],
            may_stay_running: false,
        });
        commands.push(ClipboardCommand {
            program: "xsel",
            args: &["--clipboard", "--output"],
            may_stay_running: false,
        });
    }

    commands
}

/// The primary selection counterparts of [`read_clipboard_text_commands`].
pub(super) fn read_primary_text_commands(session: ClipboardSession) -> Vec<ClipboardCommand> {
    let mut commands = Vec::new();

    if session.wayland {
        commands.push(ClipboardCommand {
            program: "wl-paste",
            args: &[
                "--primary",
                "--no-newline",
                "--type",
                "text/plain;charset=utf-8",
            ],
            may_stay_running: false,
        });
        commands.push(ClipboardCommand {
            program: "wl-paste",
            args: &["--primary", "--no-newline", "--type", "text/plain"],
            may_stay_running: false,
        });
    }

    if session.x11 {
        commands.push(ClipboardCommand {
            program: "xclip",
            args: &["-selection", "primary", "-out"],
            may_stay_running: false,
        });
        commands.push(ClipboardCommand {
            program: "xsel",
            args: &["--primary", "--output"],
            may_stay_running: false,
        });
    }

    commands
}

/// A failed write cannot wait for a stuck helper to die.
fn kill_and_reap(mut child: std::process::Child, slot: ChildSlot) {
    if let Err(err) = child.kill() {
        crate::structured_log!(
            WARN, event = clipboard.helper_kill, outcome = Error,
            pid = child.id(),
            error_kind = ?err.kind(),
            "failed to kill clipboard helper"
        );
    }
    slot.detach(child);
}

/// Write all of `bytes` to a nonblocking pipe, failing with `TimedOut` once
/// `deadline` passes. The deadline is checked before every write, not only
/// when the pipe is full, so a helper that keeps reading slowly cannot hold
/// the write past it either.
fn write_all_until(
    pipe: &mut std::process::ChildStdin,
    mut bytes: &[u8],
    deadline: Instant,
    now: &dyn Fn() -> Instant,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    while !bytes.is_empty() {
        if remaining_until(deadline, now()).is_none() {
            return Err(ErrorKind::TimedOut.into());
        }
        match pipe.write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let remaining = remaining_until(deadline, now())
                    .ok_or_else(|| std::io::Error::from(ErrorKind::TimedOut))?;
                match poll_fd_writable(pipe.as_raw_fd(), remaining) {
                    Ok(false) => return Err(ErrorKind::TimedOut.into()),
                    Ok(true) => {}
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

// Selection owners must survive a successful copy. Only finite helpers
// belong to the supervisor, which kills the group on failure.
static CLIPBOARD_BUDGET: ChildBudget =
    ChildBudget::new("clipboard", super::limits::MAX_CLIPBOARD_HELPERS);

fn run_finite_helper(
    command: &ClipboardCommand,
    deadline: Instant,
    stdin: Option<Vec<u8>>,
) -> ChildReport {
    let streams = if stdin.is_none() {
        Streams::stdout(StreamSpec {
            cap: super::limits::MAX_CLIPBOARD_TEXT_BYTES,
            overflow: Overflow::Terminate,
        })
    } else {
        Streams::default()
    };
    let run = SupervisedRun {
        budget: &CLIPBOARD_BUDGET,
        streams,
        deadline,
    };
    let program = command.program;
    let args = command.args;
    run_supervised(run, move |_| {
        let mut helper = child_command(program, clipboard_helper_dir());
        helper.args(args);
        PreparedChild {
            command: helper,
            stdin,
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ReadFailure {
    Empty,
    InvalidUtf8,
    Oversized,
    TimedOut,
    Spawn,
    Failed,
}

fn read_helper(command: &ClipboardCommand, deadline: Instant) -> Result<String, ReadFailure> {
    let report = run_finite_helper(command, deadline, None);
    match report.end {
        ChildEnd::Exited(status) if status.success() => {}
        ChildEnd::TimedOut => return Err(ReadFailure::TimedOut),
        ChildEnd::Overflowed => return Err(ReadFailure::Oversized),
        ChildEnd::Spawn(_) => return Err(ReadFailure::Spawn),
        _ => return Err(ReadFailure::Failed),
    }
    let output = report.streams.stdout.ok_or(ReadFailure::Failed)?;
    if output.complete().is_none() {
        return Err(ReadFailure::Failed);
    }
    if output.bytes.is_empty() {
        return Err(ReadFailure::Empty);
    }
    String::from_utf8(output.bytes).map_err(|_| ReadFailure::InvalidUtf8)
}

fn run_clipboard_command_with_clock(
    command: &ClipboardCommand,
    bytes: &[u8],
    deadline: Instant,
    now: &std::sync::Arc<dyn Fn() -> Instant + Send + Sync>,
) -> bool {
    // A helper started with no time left could only be killed again, after
    // stretching the copy past its budget.
    if remaining_until(deadline, now()).is_none() {
        return false;
    }
    if !command.may_stay_running {
        let report = run_finite_helper(command, deadline, Some(bytes.to_vec()));
        return report.stdin_error.is_none()
            && matches!(report.end, ChildEnd::Exited(status) if status.success());
    }
    let Some(slot) = ChildSlot::selection() else {
        return false;
    };
    let mut child = match child_command(command.program, clipboard_helper_dir())
        .args(command.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };

    let Some(mut stdin) = child.stdin.take() else {
        kill_and_reap(child, slot);
        return false;
    };

    // Nonblocking, so a helper that stops reading cannot hold this write
    // past the deadline.
    let written = set_nonblocking(stdin.as_raw_fd())
        .and_then(|()| write_all_until(&mut stdin, bytes, deadline, now.as_ref()));
    if written.is_err() {
        kill_and_reap(child, slot);
        return false;
    }
    drop(stdin);

    match wait_for_selection_owner_startup(child, slot, deadline, now.as_ref()) {
        Startup::Exited(success) => success,
        Startup::Unconfirmed => true, // Suppress a second send.
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Startup {
    Exited(bool),
    Unconfirmed,
}

/// A wrapper can read stdin and sleep without ever owning the selection.
/// There is no acknowledgement on this pipe. Waiting for exit could block
/// until the next copy, and reading back matching text cannot identify the
/// owner. Keep the short early-failure window, then leave the helper alone
/// until later copies supersede it (see [`ChildSlot::selection`]).
fn wait_for_selection_owner_startup(
    mut child: std::process::Child,
    slot: ChildSlot,
    budget: Instant,
    now: &dyn Fn() -> Instant,
) -> Startup {
    let deadline = (now() + super::limits::CLIPBOARD_OWNER_STARTUP_WAIT).min(budget);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Startup::Exited(status.success()),
            Ok(None) if now() < deadline => {
                std::thread::sleep(super::limits::HELPER_PROCESS_POLL_INTERVAL);
            }
            Ok(None) | Err(_) => {
                slot.detach(child);
                return Startup::Unconfirmed;
            }
        }
    }
}

use super::set_nonblocking;

#[cfg(test)]
pub(super) fn read_clipboard_text_with_command(
    command: &ClipboardCommand,
    deadline: Instant,
) -> Option<String> {
    read_helper(command, deadline).ok()
}

#[cfg(test)]
pub(super) fn run_clipboard_command(
    command: &ClipboardCommand,
    bytes: &[u8],
    deadline: Instant,
) -> bool {
    run_clipboard_command_with_clock(command, bytes, deadline, &system_clock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::fixture::{self, Step};
    use std::time::Duration;

    #[test]
    fn missing_reader_and_expired_search_are_distinct() {
        let scratch = shepr_test_support::ScratchDir::new("missing-reader");
        let command = ClipboardCommand {
            program: Box::leak(
                scratch
                    .join("missing")
                    .to_string_lossy()
                    .into_owned()
                    .into_boxed_str(),
            ),
            args: &[],
            may_stay_running: false,
        };
        // clock-io-ok: real supervisor deadline for the missing program.
        let start = Instant::now();
        assert_eq!(
            read_helper(&command, start + Duration::from_secs(2)),
            Err(ReadFailure::Spawn)
        );
        let reads = std::cell::Cell::new(0);
        let expired = || {
            reads.set(reads.get() + 1);
            start
        };
        assert_eq!(
            read_until(&[command.clone(), command], start, &expired),
            None
        );
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn osc52_route_does_not_read_display_clipboard_helpers() {
        assert_eq!(
            read_selection_text_with_clock(
                ClipboardRoute::Osc52,
                read_clipboard_text_commands,
                &system_clock()
            ),
            None
        );
    }

    /// Every clipboard helper has a primary selection counterpart, in the same
    /// order, with the same policy for helpers that stay running.
    #[test]
    fn primary_selection_helpers_mirror_the_clipboard_helpers() {
        let session = ClipboardSession {
            wayland: true,
            x11: true,
        };
        let clipboard = clipboard_commands(session);
        let primary = primary_selection_commands(session);
        assert_eq!(
            primary
                .iter()
                .map(|command| (command.program, command.may_stay_running))
                .collect::<Vec<_>>(),
            clipboard
                .iter()
                .map(|command| (command.program, command.may_stay_running))
                .collect::<Vec<_>>()
        );
        for command in &primary {
            assert!(
                command
                    .args
                    .iter()
                    .any(|arg| *arg == "--primary" || *arg == "primary"),
                "{command:?}"
            );
        }
        assert!(primary_selection_commands(ClipboardSession::none()).is_empty());
    }

    /// A helper still running when the injected clock reaches the startup
    /// wait is detached with ownership unknown, on that very reading.
    #[test]
    fn selection_owner_is_detached_when_the_injected_clock_ends_the_startup_wait() {
        let child = fixture::command(&[Step::Sleep(Duration::from_secs(30))])
            .spawn()
            .expect("test precondition");
        let pid = libc::pid_t::try_from(child.id()).expect("test precondition");
        let started = Instant::now();
        let reads = std::cell::Cell::new(0_u32);
        let now = || {
            let read = reads.get();
            reads.set(read + 1);
            started + super::super::limits::CLIPBOARD_OWNER_STARTUP_WAIT * read
        };

        let budget = started + super::super::limits::CLIPBOARD_OWNER_STARTUP_WAIT * 10;
        let detached = wait_for_selection_owner_startup(
            child,
            ChildSlot::selection().expect("selection slot"),
            budget,
            &now,
        );
        // The reaper thread owns the child now; end it so the reaper returns.
        // SAFETY: kill(2) on the pid of the helper this test spawned, which
        // the detached reaper has not reaped while it still runs.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }

        assert_eq!(detached, Startup::Unconfirmed);
        assert_eq!(reads.get(), 2, "the wait ends on the read at the deadline");
    }

    /// The owner startup wait ends at the copy's shared deadline when that
    /// comes before the wait's own end.
    #[test]
    fn selection_owner_startup_wait_ends_at_the_shared_deadline() {
        let child = fixture::command(&[Step::Sleep(Duration::from_secs(30))])
            .spawn()
            .expect("test precondition");
        let pid = libc::pid_t::try_from(child.id()).expect("test precondition");
        let started = Instant::now();
        let step = super::super::limits::CLIPBOARD_OWNER_STARTUP_WAIT / 4;
        let reads = std::cell::Cell::new(0_u32);
        let now = || {
            let read = reads.get();
            reads.set(read + 1);
            started + step * read
        };

        // Its own wait would end on the fifth read; the budget ends on the
        // third.
        let detached = wait_for_selection_owner_startup(
            child,
            ChildSlot::selection().expect("selection slot"),
            started + step * 2,
            &now,
        );
        // SAFETY: kill(2) on the pid of the helper this test spawned, which
        // the detached reaper has not reaped while it still runs.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }

        assert_eq!(detached, Startup::Unconfirmed);
        assert_eq!(reads.get(), 3, "the wait ends on the read at the budget");
    }

    fn both_sessions() -> (Vec<ClipboardCommand>, Vec<ClipboardCommand>) {
        let session = ClipboardSession {
            wayland: true,
            x11: true,
        };
        (
            clipboard_commands(session),
            primary_selection_commands(session),
        )
    }

    /// A clipboard helper that takes the whole budget leaves no time for the
    /// primary selection, so no primary helper is started after it.
    #[test]
    fn no_primary_helper_starts_once_the_clipboard_used_the_budget() {
        let (clipboard, primary) = both_sessions();
        let started = Instant::now();
        let deadline = started + super::super::limits::CLIPBOARD_HELPER_TIMEOUT;
        let clock = std::cell::Cell::new(started);
        let now = || clock.get();
        let mut ran = Vec::new();

        let written = write_selections_until(&clipboard, &primary, deadline, &now, |command| {
            ran.push(command.args);
            clock.set(deadline);
            true
        });

        assert_eq!(written, (true, false));
        assert_eq!(ran, [clipboard[0].args]);
    }

    /// A clipboard helper that fails at the deadline is the last one tried.
    #[test]
    fn no_fallback_clipboard_helper_starts_after_the_deadline() {
        let (clipboard, primary) = both_sessions();
        let started = Instant::now();
        let deadline = started + super::super::limits::CLIPBOARD_HELPER_TIMEOUT;
        let clock = std::cell::Cell::new(started);
        let now = || clock.get();
        let mut ran = 0;

        let written = write_selections_until(&clipboard, &primary, deadline, &now, |_| {
            ran += 1;
            clock.set(deadline);
            false
        });

        assert_eq!(written, (false, false));
        assert_eq!(ran, 1);
    }

    /// Within the budget, the clipboard and then the primary selection each
    /// take the first helper that succeeds, under the one shared deadline.
    #[test]
    fn clipboard_and_primary_share_one_budget() {
        let (clipboard, primary) = both_sessions();
        let started = Instant::now();
        let deadline = started + super::super::limits::CLIPBOARD_HELPER_TIMEOUT;
        let step = super::super::limits::CLIPBOARD_HELPER_TIMEOUT / 4;
        let clock = std::cell::Cell::new(started);
        let now = || clock.get();
        let mut ran = Vec::new();

        // The first helper of each list fails and the second succeeds, each
        // taking a quarter of the budget.
        let written = write_selections_until(&clipboard, &primary, deadline, &now, |command| {
            ran.push(command.args);
            clock.set(clock.get() + step);
            ran.len() % 2 == 0
        });

        assert_eq!(written, (true, true));
        assert_eq!(
            ran,
            [
                clipboard[0].args,
                clipboard[1].args,
                primary[0].args,
                primary[1].args
            ]
        );

        // One more quarter would have left the second primary helper no time.
        let clock = std::cell::Cell::new(started + step);
        let now = || clock.get();
        let mut ran = 0;
        let written = write_selections_until(&clipboard, &primary, deadline, &now, |_| {
            ran += 1;
            clock.set(clock.get() + step);
            ran % 2 == 0
        });
        assert_eq!(written, (true, false));
        assert_eq!(ran, 3);
    }
}
