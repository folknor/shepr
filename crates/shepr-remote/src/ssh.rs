use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::failure::{
    SshFailureDiagnostic, attempt_deadline_passed, local_setup_error, ssh_runtime_error,
};
use crate::limits::{SSH_COMMAND_TIMEOUT, SSH_KEEPALIVE};
use crate::machine::SshTarget;
use crate::process::{CommandOutput as Output, wait_with_output_timeout};
use crate::shell_command::{AccountShellCommand, PosixScript, posix_remote_output_command};
use crate::ssh_paths::{
    SshControlKey, create_remote_ssh_config_dir, release_remote_ssh_config_dir,
    remote_ssh_config_file_path, shared_ssh_control_path, validate_ssh_runtime_dir,
};

mod ssh_options {
    use std::process::Command;

    pub(super) const BATCH_MODE_NO: &str = "BatchMode=no";
    pub(super) const BATCH_MODE_YES: &str = "BatchMode=yes";
    pub(super) const CONTROL_MASTER: &str = "ControlMaster=auto";
    pub(super) const STRICT_HOST_KEY_CHECKING: &str = "StrictHostKeyChecking=yes";
    pub(super) const REMOTE_COMMAND_NONE: &str = "RemoteCommand=none";
    pub(super) const LOG_LEVEL_ERROR: &str = "LogLevel=ERROR";

    // Numeric options are formatted from limits, not embedded in string literals.
    // A blanket `=[0-9]` string ban would also reject remote scripts and protocol
    // fixtures; enforcing option assembly belongs at this builder boundary.
    /// Appends OpenSSH options using the same `-o` argument shape at each call site.
    pub(super) fn append(command: &mut Command, options: &[&str]) {
        for option in options {
            command.arg("-o").arg(*option);
        }
    }

    /// Keep user config from replacing shepr's remote command or hiding SSH
    /// diagnostics, while still requiring an explicitly trusted host key.
    pub(super) fn append_shepr_options(command: &mut Command, mode: super::SshMode) {
        append(
            command,
            &[
                match mode {
                    super::SshMode::Window => "StrictHostKeyChecking=ask",
                    _ => STRICT_HOST_KEY_CHECKING,
                },
                // Even an explicit user config must not accept additional
                // host keys via DNS or learn them from a connected server.
                "VerifyHostKeyDNS=no",
                "UpdateHostKeys=no",
                REMOTE_COMMAND_NONE,
                LOG_LEVEL_ERROR,
            ],
        );
    }

    /// Bound connection establishment consistently for foreground and
    /// non-interactive SSH commands.
    pub(super) fn append_connection_bounds(command: &mut Command) {
        append(
            command,
            &[
                &format!(
                    "ConnectTimeout={}",
                    crate::limits::SSH_CONNECT_TIMEOUT.as_secs()
                ),
                &format!(
                    "ConnectionAttempts={}",
                    crate::limits::SSH_CONNECTION_ATTEMPTS
                ),
            ],
        );
    }
}

#[derive(Clone)]
pub(crate) struct ManagedSshOptions {
    pub(crate) config_path: PathBuf,
    control_path: PathBuf,
    pub(crate) shutdown: Option<Arc<AtomicBool>>,
    // Bridge workers may launch SSH after the helper that created this config
    // has gone away. The last options owner removes only the temporary config.
    _directory: Arc<ManagedSshConfigDirectory>,
}

/// Each SSH dispatch is admitted independently. A stop already sent can
/// finish after shutdown, but it never commits the client to sending Start.
/// The final check admits one spawn or pipe write, which cannot be recalled.
pub(crate) fn check_shutdown(shutdown: Option<&AtomicBool>) -> io::Result<()> {
    if shutdown.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "client closed"));
    }
    Ok(())
}

struct ManagedSshConfig {
    options: ManagedSshOptions,
}

struct ManagedSshConfigDirectory {
    path: PathBuf,
    _teardown: TeardownRegistration,
}

impl ManagedSshConfigDirectory {
    fn new(path: PathBuf) -> io::Result<Self> {
        let teardown = SSH_TEARDOWN.register(directory_teardown(path.clone()))?;
        Ok(Self {
            path,
            _teardown: teardown,
        })
    }
}

/// Cleanup owed by an owner or by the process exit, whichever takes it first.
type Teardown = Box<dyn FnOnce() + Send>;

fn directory_teardown(path: PathBuf) -> Teardown {
    Box::new(move || release_remote_ssh_config_dir(&path))
}

/// Tracks temporary SSH config directories until their owners release them,
/// so client finalization can clean up resources whose owners outlive the loop.
pub(crate) struct TeardownRegistry {
    pending: std::sync::Mutex<Vec<(u64, Option<Teardown>)>>,
    closed: std::sync::atomic::AtomicBool,
    changed: std::sync::Condvar,
    next_id: std::sync::atomic::AtomicU64,
}

// The client has one process exit sweep, but bridge/config owners can still be
// unwinding on other threads when it runs. Normal cleanup belongs to each
// managed directory's RAII owner; the final sweep covers owners that have not
// dropped yet. A per-endpoint registry would require the client supervisor to
// own and pass a tracker through every bridge and managed config, then retain
// and sweep those trackers at process exit too, so it would move the registry
// without removing the required finalization step.
pub(crate) static SSH_TEARDOWN: TeardownRegistry = TeardownRegistry::new();

impl TeardownRegistry {
    const fn new() -> Self {
        Self {
            pending: std::sync::Mutex::new(Vec::new()),
            closed: std::sync::atomic::AtomicBool::new(false),
            changed: std::sync::Condvar::new(),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<(u64, Option<Teardown>)>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn register(&'static self, teardown: Teardown) -> io::Result<TeardownRegistration> {
        let mut pending = self.lock();
        if self.closed.load(Ordering::Relaxed) {
            drop(pending);
            teardown();
            return Err(io::Error::other("SSH cleanup has started"));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        pending.push((id, Some(teardown)));
        Ok(TeardownRegistration { registry: self, id })
    }

    /// Gives owners that are already dropping up to `grace` to finish, then
    /// removes whatever is still registered.
    fn release_all(&self, grace: Duration) {
        // clock-io-ok: the grace covers owners dropping on other threads.
        let deadline = Instant::now() + grace;
        let mut pending = self.lock();
        self.closed.store(true, Ordering::Relaxed);
        while !pending.is_empty() {
            // clock-io-ok: condvar waits consume the grace period.
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            pending = match self.changed.wait_timeout(pending, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        let remaining = std::mem::take(&mut *pending);
        drop(pending);
        for teardown in remaining.into_iter().filter_map(|(_, teardown)| teardown) {
            teardown();
        }
    }
}

pub(crate) struct TeardownRegistration {
    registry: &'static TeardownRegistry,
    id: u64,
}

impl Drop for TeardownRegistration {
    fn drop(&mut self) {
        let mut pending = self.registry.lock();
        // An empty slot keeps the grace wait active during owner IO.
        let Some((_, teardown)) = pending.iter_mut().find(|(id, _)| *id == self.id) else {
            return;
        };
        let teardown = teardown.take();
        drop(pending);
        if let Some(teardown) = teardown {
            teardown();
        }
        let mut pending = self.registry.lock();
        pending.retain(|(id, _)| *id != self.id);
        drop(pending);
        self.registry.changed.notify_all();
    }
}

/// Removes the temporary SSH config directories this process still owns.
/// Call it once during launch finalization, after the client loop has returned.
///
/// Owners that are mid-teardown get up to `grace` to finish cleanly; anything left
/// after that is removed directly. SSH children are not waited for: a bridge's ssh
/// sees its stdin close when this process exits and ends on its own.
pub fn release_ssh_resources_before_exit(grace: Duration) {
    SSH_TEARDOWN.release_all(grace);
}

/// Keep this owner alive until the child has exited: OpenSSH reads its temporary
/// config after spawn. Dropping it never stops the shared authenticated master.
pub struct SshAuthenticationCommand {
    pub command: Command,
    _config: ManagedSshConfig,
}

impl SshAuthenticationCommand {
    /// The managed config lives in a fresh private directory per login. The
    /// socket goes beside it, and the directory's cleanup covers both.
    pub fn prompt_socket(&self) -> PathBuf {
        self._config
            .options
            .config_path
            .with_file_name(crate::ssh_paths::PROMPT_SOCKET)
    }
}

/// Force every question through the window's helper. Keep the config owner
/// alive until the child exits, just as for terminal authentication.
pub fn window_authentication_command(
    paths: &shepr_paths::AppPaths,
    target: &SshTarget,
    helper: &Path,
) -> io::Result<SshAuthenticationCommand> {
    let config = write_managed_ssh_config(target, SshControlDir::runtime(paths)?)?;
    Ok(window_command_with_config(target, helper, config))
}

fn window_command_with_config(
    target: &SshTarget,
    helper: &Path,
    config: ManagedSshConfig,
) -> SshAuthenticationCommand {
    use shepr_core::env::{ChildEnv, EnvVar};
    let command = ssh_invocation(target, &config.options, SshMode::Window);
    let mut login = SshAuthenticationCommand {
        command,
        _config: config,
    };
    let socket = login.prompt_socket();
    login
        .command
        .env(ChildEnv::SshAskpassRequire, "force")
        .env(ChildEnv::SshAskpass, helper)
        .env(EnvVar::SheprAskpass, socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .arg("exit");
    login
}

/// A configured machine's ssh, always in BatchMode: its commands do not open
/// authentication prompts. An agent can still wait for security-key presence
/// until the bounded command timeout; preflight then tries foreground SSH.
/// Interactive authentication uses a dedicated terminal or window command.
pub(crate) struct RemoteSsh {
    target: SshTarget,
    managed_config: ManagedSshConfig,
    /// Bounds commands launched by `sh_output`:
    /// each gets the shorter of its own timeout and the time left, and none
    /// starts once it has passed. A machine connection attempt sets it so
    /// discovery cannot outlast its budget.
    attempt_deadline: Instant,
}

impl RemoteSsh {
    /// Creates the managed transport with a mandatory command deadline.
    /// A cached transport replaces it at the start of each connection attempt.
    pub(crate) fn new(
        target: SshTarget,
        paths: &shepr_paths::AppPaths,
        deadline: Instant,
    ) -> io::Result<Self> {
        let control_dir = SshControlDir::runtime(paths).map_err(|error| {
            local_setup_error("could not prepare local SSH configuration", error)
        })?;
        let managed_config = write_managed_ssh_config(&target, control_dir).map_err(|error| {
            local_setup_error("could not prepare local SSH configuration", error)
        })?;
        Ok(Self {
            target,
            managed_config,
            attempt_deadline: deadline,
        })
    }

    pub(crate) fn set_shutdown(&mut self, shutdown: Option<Arc<AtomicBool>>) {
        self.managed_config.options.shutdown = shutdown;
    }

    pub(crate) fn set_attempt_deadline(&mut self, deadline: Instant) {
        self.attempt_deadline = deadline;
    }

    /// The timeout for the next command, or `TimedOut` when the attempt
    /// deadline has already passed and no further command may start.
    fn command_timeout(&self, now: Instant) -> io::Result<CommandTimeout> {
        let deadline = self.attempt_deadline;
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            return Err(attempt_deadline_passed());
        }
        // A shorter command may be capped by time already spent in the attempt,
        // so its timeout alone is not enough evidence to offer foreground SSH.
        Ok(CommandTimeout {
            deadline: deadline.min(now + SSH_COMMAND_TIMEOUT),
            authentication_candidate: remaining >= SSH_COMMAND_TIMEOUT,
        })
    }

    pub(crate) fn target(&self) -> &SshTarget {
        &self.target
    }

    pub(crate) fn options(&self) -> &ManagedSshOptions {
        &self.managed_config.options
    }

    /// The connector holds the same config through the foreground child and
    /// the batch check that follows it. Only the prompt policy changes.
    pub(crate) fn authentication_command(&self) -> Command {
        let mut command = ssh_invocation(&self.target, self.options(), SshMode::Interactive);
        command
            .env(shepr_core::env::ChildEnv::SshAskpassRequire, "never")
            .env_remove(shepr_core::env::ChildEnv::SshAskpass)
            .arg("exit");
        command
    }

    fn command(&self) -> Command {
        ssh_invocation(&self.target, self.options(), SshMode::Batch)
    }

    /// Runs `script` under `/bin/sh` on the remote host. sshd hands the account
    /// shell only `/bin/sh -s`, a plain external command any shell accepts, and
    /// the script travels on stdin for `/bin/sh` to parse. `/bin/sh` inherits
    /// the environment the account shell's non-login startup exported, so a
    /// `command -v` here sees that shell's PATH.
    pub(crate) fn sh_output(&self, script: &PosixScript) -> io::Result<Output> {
        // clock-io-ok: earlier SSH round trips may have used the attempt budget.
        let timeout = self.command_timeout(Instant::now())?;
        self.sh_output_until(script, timeout.deadline, timeout.authentication_candidate)
    }

    /// Receipt waiting adds to the SSH round trip. Reject overflow before
    /// starting a command whose delivery could then be uncertain.
    pub(crate) fn drive_output(
        &self,
        script: &PosixScript,
        wait: Duration,
    ) -> io::Result<Output> {
        // clock-io-ok: drive supplies its own receipt lifetime.
        let deadline = drive_deadline(Instant::now(), wait)?;
        self.sh_output_until(script, deadline, false)
    }

    pub(crate) fn stop_output(
        &self,
        script: &PosixScript,
        timeout: Duration,
    ) -> io::Result<Output> {
        // clock-io-ok: operator restart shares its deadline with the stop.
        let deadline = self.attempt_deadline.min(Instant::now() + timeout);
        self.sh_output_until(script, deadline, false)
    }

    fn sh_output_until(
        &self,
        script: &PosixScript,
        deadline: Instant,
        authentication_candidate: bool,
    ) -> io::Result<Output> {
        let script = posix_remote_output_command(script);
        // clock-io-ok: spawning and feeding ssh share the command budget.
        if Instant::now() >= deadline {
            return Err(attempt_deadline_passed());
        }
        let mut command = self.command();
        command
            .arg(AccountShellCommand::posix_script_stdin().as_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let shutdown = self.options().shutdown.as_deref();
        check_shutdown(shutdown)?;
        let child = command
            .spawn()
            .map_err(|error| local_setup_error("could not start local ssh", error))?;

        let reached_shell = Arc::new(AtomicBool::new(false));
        let (write_result, output) = wait_with_output_timeout(
            child,
            script.as_str().as_bytes(),
            deadline,
            &reached_shell,
            || check_shutdown(shutdown),
        )
        .map_err(|error| {
            classify_command_timeout(
                error,
                authentication_candidate && !reached_shell.load(Ordering::Acquire),
            )
        })?;
        finish_ssh_command(write_result, output)
    }
}

fn drive_deadline(start: Instant, wait: Duration) -> io::Result<Instant> {
    wait.checked_add(SSH_COMMAND_TIMEOUT)
        .and_then(|budget| start.checked_add(budget))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "drive wait is too large"))
}

#[derive(Debug)]
struct CommandTimeout {
    deadline: Instant,
    authentication_candidate: bool,
}

fn classify_command_timeout(error: io::Error, authentication_candidate: bool) -> io::Error {
    if error.kind() == io::ErrorKind::TimedOut && authentication_candidate {
        io::Error::new(
            error.kind(),
            SshFailureDiagnostic::authentication_wait_timeout(),
        )
    } else {
        error
    }
}

/// A failed ssh process has the diagnostic needed to classify authentication,
/// host-key and connection failures. Preserve it when writing the script also
/// failed because ssh closed stdin; only surface the write error if ssh itself
/// completed successfully.
fn finish_ssh_command(write_result: io::Result<()>, output: Output) -> io::Result<Output> {
    if output.status.success() {
        write_result
            .map_err(|error| local_setup_error("could not write the local SSH command", error))?;
    }
    Ok(output)
}

/// Whether an ssh command may prompt the operator.
#[derive(Clone, Copy)]
pub(crate) enum SshMode {
    /// A background command: no prompt, no password.
    Batch,
    /// The startup login command, which may ask for authentication.
    Interactive,
    /// Only a window with its own confirmation dialog may ask about an unknown key.
    Window,
}

/// The one place an `ssh` command line is assembled: the managed config and
/// shared control master, the mode's prompt policy, the connection bounds,
/// `-T` and the target. Every ssh child shepr runs is built here; the caller
/// adds only the remote command and its stdio.
pub(crate) fn ssh_invocation(
    target: &SshTarget,
    options: &ManagedSshOptions,
    mode: SshMode,
) -> Command {
    let mut command = ssh_command();
    apply_managed_ssh_options(&mut command, options);
    ssh_options::append_shepr_options(&mut command, mode);
    let (batch, prompts) = match mode {
        SshMode::Batch => (
            ssh_options::BATCH_MODE_YES,
            crate::limits::SSH_NO_PASSWORD_PROMPTS,
        ),
        SshMode::Interactive | SshMode::Window => (
            ssh_options::BATCH_MODE_NO,
            crate::limits::SSH_AUTHENTICATION_PASSWORD_PROMPTS,
        ),
    };
    ssh_options::append(
        &mut command,
        &[batch, &format!("NumberOfPasswordPrompts={prompts}")],
    );
    ssh_options::append_connection_bounds(&mut command);
    command.arg("-T");
    target.append_to(&mut command);
    command
}

fn apply_managed_ssh_options(command: &mut Command, options: &ManagedSshOptions) {
    // Compress the first connection too: multiplexed bridges inherit the master's transport.
    command.arg("-C");
    command.arg("-F").arg(&options.config_path);
    // Never reuse or remove a master belonging to the user's SSH setup.
    command.arg("-S").arg(&options.control_path);
    ssh_options::append(
        command,
        &[
            ssh_options::CONTROL_MASTER,
            &format!(
                "ControlPersist={}",
                crate::limits::SSH_CONTROL_PERSIST.as_secs()
            ),
        ],
    );
}

/// An `ssh` child. Every one runs in `/`: shepr passes it only absolute paths,
/// and a ControlPersist master it forks outlives the command, so inheriting
/// shepr's working directory would pin that directory for the master's life.
/// Only [`ssh_invocation`] calls it.
fn ssh_command() -> Command {
    shepr_platform::child_command("ssh", Path::new("/"))
}

/// The directory a managed config names the shared OpenSSH control socket
/// under.
///
/// Production uses the private profile runtime directory under the validated
/// XDG runtime root, so an isolated environment never reaches a user's live
/// master. Construction requires the profile runtime directory to pass the
/// ownership, permission and path checks.
#[derive(Clone, Copy)]
struct SshControlDir<'a> {
    path: &'a Path,
}

impl<'a> SshControlDir<'a> {
    /// The private profile runtime directory under the XDG runtime root.
    fn runtime(app_paths: &'a shepr_paths::AppPaths) -> io::Result<Self> {
        let path = ensure_ssh_runtime_dir(app_paths)?;
        Ok(Self { path })
    }
}

/// Creates shepr's per-profile runtime directory below the validated XDG root,
/// then checks the resulting directory before SSH names sockets or config files
/// under it.
pub(crate) fn ensure_ssh_runtime_dir(app_paths: &shepr_paths::AppPaths) -> io::Result<&Path> {
    // Keep SSH control sockets and managed configs under the
    // same validated XDG runtime root. A missing root returns its local setup
    // error, which the connector reports as Attention and retries; do not move
    // private SSH state to a fallback with a different lifetime or socket policy.
    validate_ssh_runtime_dir(app_paths.xdg_runtime_dir()).map_err(ssh_runtime_error)?;
    let runtime_dir = app_paths.runtime_dir();
    shepr_platform::create_private_runtime_directory(runtime_dir)?;
    validate_ssh_runtime_dir(runtime_dir).map_err(ssh_runtime_error)?;
    Ok(runtime_dir)
}

/// The configs the managed one includes, in OpenSSH's own spelling. Passing
/// `-F` stops OpenSSH reading its defaults, so these restore them. The user's
/// is written `~/.ssh/config` for OpenSSH to expand: it takes `~` from the
/// passwd home, as it does for `IdentityFile`, `UserKnownHostsFile` and the
/// rest, so the config and the keys always come from the same home whatever
/// `HOME` says. An `Include` that matches no file is skipped by OpenSSH.
const MANAGED_SSH_CONFIG_INCLUDES: [&str; 2] = ["~/.ssh/config", "/etc/ssh/ssh_config"];

/// Builds a temporary ssh config that includes the user's settings first, so
/// OpenSSH's first-value-wins behavior preserves explicit user keepalives.
fn write_managed_ssh_config(
    target: &SshTarget,
    control_dir: SshControlDir<'_>,
) -> io::Result<ManagedSshConfig> {
    let runtime_dir = control_dir.path;
    let control_path = shared_ssh_control_path(control_dir.path, SshControlKey::for_target(target))
        .map_err(ssh_runtime_error)?;

    write_managed_ssh_config_at(runtime_dir, control_path)
}

fn write_managed_ssh_config_at(
    runtime_dir: &Path,
    control_path: PathBuf,
) -> io::Result<ManagedSshConfig> {
    let dir = ManagedSshConfigDirectory::new(
        create_remote_ssh_config_dir(runtime_dir).map_err(ssh_runtime_error)?,
    )?;
    let path = remote_ssh_config_file_path(&dir.path);
    let mut contents = String::new();
    for include in MANAGED_SSH_CONFIG_INCLUDES {
        contents.push_str(&format!("Include {include}\n"));
    }
    contents.push_str("Host *\n");
    contents.push_str(&SSH_KEEPALIVE.config_lines());

    let mut file = shepr_platform::create_private_file(&path)?;
    file.write_all(contents.as_bytes())?;
    drop(file);
    Ok(ManagedSshConfig {
        options: ManagedSshOptions {
            config_path: path,
            control_path,
            shutdown: None,
            _directory: Arc::new(dir),
        },
    })
}

/// Preserve the SSH process exit code and its classified diagnostic in the error source.
///
/// The captured remote stderr becomes the diagnostic. `SshFailureDiagnostic`
/// wraps it in `RemoteText` once, so line breaks remain readable and terminal
/// control characters cannot affect local output. Only this invocation's
/// wrapper can prove that its shell ran. A shared master may have expired.
pub(crate) fn command_failed(context: &str, output: &Output) -> io::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    io::Error::other(exit_diagnostic(
        context,
        output.status,
        stderr,
        output.reached_shell,
    ))
}

pub(crate) fn exit_diagnostic(
    context: &str,
    status: std::process::ExitStatus,
    stderr: &str,
    established_session: bool,
) -> SshFailureDiagnostic {
    use crate::failure::{
        REMAPPED_REMOTE_255_EXIT_CODE, RemoteExit, SSH_OWN_FAILURE_EXIT_CODE, SshExit,
    };

    let exit = SshExit::from_code(status.code());
    let exit_status = match exit {
        SshExit::SshFailed => format!("exit status {SSH_OWN_FAILURE_EXIT_CODE}"),
        // SSH exposes a single byte. A native 254 aliases the remapped 255.
        SshExit::Remote(RemoteExit::Remapped255Or254) => format!(
            "reported exit status {REMAPPED_REMOTE_255_EXIT_CODE} (remote status {SSH_OWN_FAILURE_EXIT_CODE} is remapped to {REMAPPED_REMOTE_255_EXIT_CODE}; a native {REMAPPED_REMOTE_255_EXIT_CODE} is indistinguishable)"
        ),
        SshExit::Remote(remote) => format!("exit status {}", remote.code()),
        SshExit::Signalled => status.to_string(),
    };
    let message = if stderr.is_empty() {
        format!("{context} ({exit_status})")
    } else {
        format!("{context} ({exit_status}): {stderr}")
    };
    if established_session && stderr.is_empty() && exit == SshExit::SshFailed {
        SshFailureDiagnostic::silent_established_session_link(&message)
    } else {
        SshFailureDiagnostic::from_ssh_output(status.code(), &message)
    }
}

/// The command an operator runs to check SSH access to `target` by hand, with
/// the target quoted for a POSIX shell.
pub fn ssh_check_command(target: &SshTarget) -> String {
    format!("ssh {}", target.shell_word())
}

#[cfg(test)]
pub(crate) fn normalize_remote_stdout(
    stdout: &mut Vec<u8>,
    command_succeeded: bool,
) -> io::Result<()> {
    let consumed = {
        let mut reader = io::Cursor::new(stdout.as_slice());
        match crate::bridge::discard_remote_output_preamble(&mut reader) {
            Ok(()) => usize::try_from(reader.position()).unwrap_or(usize::MAX),
            Err(_) if !command_succeeded => return Ok(()),
            Err(err) => return Err(err),
        }
    };
    stdout.drain(..consumed.min(stdout.len()));
    Ok(())
}

/// Managed options for a test that runs a stand-in `ssh`, with the config
/// directory under `paths`' runtime root. The control socket is never bound,
/// so it names a short path under no directory.
#[cfg(test)]
pub(crate) fn managed_ssh_options_for_test(
    target: &SshTarget,
    paths: &shepr_paths::AppPaths,
) -> io::Result<ManagedSshOptions> {
    let runtime_dir = ensure_ssh_runtime_dir(paths)?;
    let control_path = crate::ssh_paths::ssh_control_path_under(
        Path::new("/nonexistent/ssh"),
        SshControlKey::for_target(target),
    )?;
    Ok(write_managed_ssh_config_at(runtime_dir, control_path)?.options)
}

#[cfg(test)]
impl RemoteSsh {
    pub(crate) fn for_test(target: SshTarget, paths: &shepr_paths::AppPaths) -> io::Result<Self> {
        let runtime_dir = ensure_ssh_runtime_dir(paths)?;
        // Stand-in SSH never binds a control socket. Keep path admission out
        // of connection tests, as managed_ssh_options_for_test already does.
        let control_path = crate::ssh_paths::ssh_control_path_under(
            Path::new("/nonexistent/ssh"),
            SshControlKey::for_target(&target),
        )?;
        Ok(Self::test_with_state(
            target,
            write_managed_ssh_config_at(runtime_dir, control_path)?,
        ))
    }

    fn test_with_state(target: SshTarget, managed_config: ManagedSshConfig) -> Self {
        let deadline = Instant::now() + SSH_COMMAND_TIMEOUT;
        Self {
            target,
            managed_config,
            attempt_deadline: deadline,
        }
    }
}

#[cfg(test)]
mod tests;
