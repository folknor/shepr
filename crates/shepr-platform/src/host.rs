use std::{
    path::{Path, PathBuf},
    process::Command,
};

pub fn terminal_grid_size() -> std::io::Result<shepr_core::geometry::GridSize> {
    let size = crossterm::terminal::window_size()?;
    shepr_core::geometry::GridSize::new(size.columns, size.rows).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "terminal reported a zero-sized grid",
        )
    })
}

/// Raised by the SIGWINCH handler, consumed by the host resize watcher.
static TERMINAL_RESIZE_SIGNALLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

extern "C" fn record_terminal_resize_signal(_signal: libc::c_int) {
    TERMINAL_RESIZE_SIGNALLED.store(true, std::sync::atomic::Ordering::Release);
}

/// Records SIGWINCH events that size polling can miss.
///
/// The handler stays for the life of the process. Nothing needs the previous
/// disposition back: the one caller is the TUI, which exits after its watcher
/// ends, the default action ignores this signal, and a child gets that default
/// because `exec` resets a handled signal.
pub fn watch_terminal_resize_signal() -> std::io::Result<()> {
    install_signal(
        libc::SIGWINCH,
        record_terminal_resize_signal,
        libc::SA_RESTART,
    )
}

fn install_signal(
    signal: libc::c_int,
    handler: extern "C" fn(libc::c_int),
    flags: libc::c_int,
) -> std::io::Result<()> {
    set_disposition(signal, handler as libc::sighandler_t, flags)
}

fn set_disposition(
    signal: libc::c_int,
    handler: libc::sighandler_t,
    flags: libc::c_int,
) -> std::io::Result<()> {
    // SAFETY: zero initializes the plain C struct, including unused fields.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = handler;
    action.sa_flags = flags;
    // SAFETY: the mask is writable and the action lives through registration.
    // Callers supply SIG_DFL or an async-signal-safe process-lifetime handler.
    unsafe {
        if libc::sigemptyset(&mut action.sa_mask) != 0
            || libc::sigaction(signal, &action, std::ptr::null_mut()) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Returns whether a terminal size change was signalled since the last call.
pub fn take_terminal_resize_signal() -> bool {
    TERMINAL_RESIZE_SIGNALLED.swap(false, std::sync::atomic::Ordering::AcqRel)
}

pub fn begin_cli_output() {
    static WARNING: std::sync::Once = std::sync::Once::new();
    if let Err(error) = set_disposition(libc::SIGPIPE, libc::SIG_DFL, 0) {
        WARNING.call_once(|| {
            use std::io::Write;
            // stderr-relay-ok: only command line entry points call this, and
            // they have no log to report it in.
            writeln!(std::io::stderr(), "could not restore SIGPIPE: {error}").ok();
        });
    }
}

extern "C" fn discard_signal(_signal: libc::c_int) {}

/// Makes the server survive the hangup of the terminal or shell that launched
/// it. The daemon calls this first thing in `main`, so a SIGHUP cannot stop it
/// before the server's own signal task exists (which then logs and ignores it).
///
/// A no-op handler, not `SIG_IGN`: an ignored disposition survives `exec`, so
/// pane children would inherit it, while a handled one resets to the default.
pub fn ignore_server_hangup() -> std::io::Result<()> {
    install_signal(libc::SIGHUP, discard_signal, libc::SA_RESTART)
}

/// A child process command that runs in `cwd` rather than inheriting this
/// process's working directory. A long-lived child that inherits it pins that
/// directory (an unmount fails with EBUSY, a deleted one stays referenced) and
/// resolves any relative path against wherever shepr happened to start.
///
/// The command never inherits `SHEPR_STARTUP_CWD`: it is a one-time handoff
/// from a client to the server daemon it spawns, which the server reads at
/// launch and leaves in its own environment. The daemon spawn sets it again
/// explicitly on the returned command.
pub fn child_command(program: impl AsRef<std::ffi::OsStr>, cwd: &Path) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "the shared constructor; it states the working directory on the next line"
    )]
    let mut command = Command::new(program);
    command.current_dir(cwd);
    command.env_remove(shepr_core::env::EnvVar::SheprStartupCwd);
    command
}

pub fn detach_server_daemon_command(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    // SAFETY: the pre-exec closure runs in the forked child and only calls
    // setsid(2), which is async-signal-safe and touches no memory.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// The path to run to start this program again. Use this, never raw
/// `current_exe()`, for anything that re-executes shepr or hands its path to
/// another process: once an install replaces the binary, Linux reports the
/// running inode as an unlinked path that nothing can execute.
#[expect(
    clippy::disallowed_methods,
    reason = "the resolver the raw path is sealed behind"
)]
pub fn launch_executable() -> std::io::Result<PathBuf> {
    resolve_launch_executable(std::env::current_exe()?, is_regular_file)
}

/// Whether `path` names a regular file (following symlinks). Absence is
/// `false`; any other stat failure is an error, not absence.
fn is_regular_file(path: &Path) -> std::io::Result<bool> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn resolve_launch_executable(
    executable: PathBuf,
    is_file: impl Fn(&Path) -> std::io::Result<bool>,
) -> std::io::Result<PathBuf> {
    if !is_file(&executable)? {
        // Linux marks the old inode as deleted after an update replaces the binary.
        if let Some(replacement) = super::proc_tree::strip_proc_deleted_suffix(&executable)
            && is_file(&replacement)?
        {
            return Ok(replacement);
        }
    }
    Ok(executable)
}

/// The machine's node name in both spellings: the full name as the kernel
/// reports it (possibly fully qualified), and the short form up to the first
/// dot that tmux's `#h` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostNames {
    full: String,
    short: String,
}

impl HostNames {
    /// `None` when the name is empty or has an empty short form.
    pub fn from_node_name(name: &str) -> Option<Self> {
        let short = short_hostname(name);
        (!short.is_empty()).then(|| Self {
            full: name.to_owned(),
            short: short.to_owned(),
        })
    }

    pub fn full(&self) -> &str {
        &self.full
    }

    pub fn short(&self) -> &str {
        &self.short
    }
}

/// The machine's node name, `None` when it cannot be read or is empty.
pub fn host_names() -> Option<HostNames> {
    let mut buffer = [0_u8; super::limits::HOSTNAME_BUFFER_BYTES];
    // SAFETY: gethostname(2) writes at most `buffer.len()` bytes into a live
    // stack buffer.
    let result =
        unsafe { libc::gethostname(buffer.as_mut_ptr().cast::<libc::c_char>(), buffer.len()) };
    if result != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    let name = String::from_utf8_lossy(&buffer[..end]);
    HostNames::from_node_name(&name)
}

fn short_hostname(name: &str) -> &str {
    name.split_once('.').map_or(name, |(short, _)| short)
}

/// Whether `fd` is this process's controlling terminal with this process in
/// its foreground: a question written there is seen, and its answer can be
/// read.
///
/// The kernel answers `tcgetpgrp` only for the controlling terminal and a
/// process has at most one, so two descriptors that both pass are the same
/// terminal. That holds whatever name each was opened under (`/dev/tty`, a
/// `/dev/pts` entry, or one from another mount namespace), which comparing
/// device nodes would get wrong. The one exception is a pty master, which
/// reports the group of its other side, and no shell hands one out as stdin.
pub fn is_foreground_terminal(fd: std::os::fd::BorrowedFd<'_>) -> bool {
    use std::os::fd::AsRawFd as _;

    // SAFETY: tcgetpgrp(3) on a descriptor borrowed for the call, and
    // getpgrp(2), which cannot fail; neither touches memory of ours.
    let (foreground, own) = unsafe { (libc::tcgetpgrp(fd.as_raw_fd()), libc::getpgrp()) };
    foreground == own
}

pub fn effective_uid() -> libc::uid_t {
    // SAFETY: geteuid(2) takes no arguments, cannot fail and touches no memory.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
mod tests {
    use super::{HostNames, short_hostname};

    #[test]
    fn failed_registration_preserves_the_os_error() {
        let error = super::install_signal(libc::SIGKILL, super::discard_signal, 0)
            .expect_err("uncatchable");
        assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
    }

    /// Neither a file nor a terminal this process does not run on.
    #[test]
    fn only_the_controlling_terminal_can_be_prompted_on() {
        use std::os::fd::{AsFd as _, AsRawFd as _, FromRawFd as _, OwnedFd};

        let null = std::fs::File::open("/dev/null").expect("open the null device");
        assert!(!super::is_foreground_terminal(null.as_fd()));

        // SAFETY: posix_openpt returns a new descriptor or a negative value.
        let master = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC) };
        assert!(master >= 0, "{}", std::io::Error::last_os_error());
        // SAFETY: the open succeeded, so the descriptor is ours to own.
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        // SAFETY: isatty only inspects the live descriptor.
        assert_eq!(unsafe { libc::isatty(master.as_raw_fd()) }, 1);
        assert!(!super::is_foreground_terminal(master.as_fd()));
    }

    #[test]
    fn hostname_matches_tmux_short_hostname_form() {
        assert_eq!(short_hostname("buildbox.example.org"), "buildbox");
        assert_eq!(short_hostname("buildbox"), "buildbox");
    }

    #[test]
    fn host_names_keep_the_full_name_and_the_short_form() {
        let names = HostNames::from_node_name("buildbox.example.org").expect("a name");
        assert_eq!(names.full(), "buildbox.example.org");
        assert_eq!(names.short(), "buildbox");
        let plain = HostNames::from_node_name("buildbox").expect("a name");
        assert_eq!((plain.full(), plain.short()), ("buildbox", "buildbox"));
        assert_eq!(HostNames::from_node_name(""), None);
        assert_eq!(HostNames::from_node_name(".lan"), None);
    }
}
