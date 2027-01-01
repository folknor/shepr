//! Operator guidance for launch, CLI, preflight and endpoint failures.
//!
//! The text needs the server's address (its socket override) and this build's
//! entry point, and every launcher shows it: the CLI, the local server
//! launcher and the TUI client, and the `shepr-server` executable's ready
//! notice names the client to run. They share one CLI lookup. Keep any
//! installation diagnostic outside the quoted shell command.

use std::path::Path;

use shepr_paths::{BuildProfile, ServerAddress};
use shepr_protocol::{BuildIdentity, BuildVersion};

use crate::RemoteText;
use crate::invocation::{COMMAND_STOP, PROGRAM_NAME};

/// The command that attaches to the server at `address`:
/// [`operator_entrypoint`], prefixed with the socket override that selected
/// the server, if one did.
pub fn attach_command(address: &ServerAddress) -> String {
    attach_command_with(address, &CLI.command)
}

/// What to tell an operator whose build met a running server of another build
/// at `address`. A dev and a release build keep separate runtime directories,
/// so a runtime address can be switched by stopping the old server and
/// starting this build. A socket override only names an existing server; this
/// client cannot start its replacement there.
pub fn build_mismatch_guidance(address: &ServerAddress) -> String {
    CLI.explain(build_mismatch_guidance_with(address, &CLI.command))
}

/// The one-line hint `shepr status` prints under a server of another build at
/// `address`: stop it and start this build, or, at a socket override this
/// client cannot start a server at, only how to stop it.
pub fn status_build_mismatch_hint(address: &ServerAddress) -> String {
    CLI.explain(status_build_mismatch_hint_with(address, &CLI.command))
}

/// What the TUI tells the operator on the restored terminal after they
/// detached from the server at `address`: how to attach again and how to stop
/// the server. `machines_configured` adds that the servers on configured
/// machines were left running too.
pub fn detach_guidance(address: &ServerAddress, machines_configured: bool) -> String {
    CLI.explain(detach_guidance_with(
        address,
        &CLI.command,
        machines_configured,
    ))
}

/// What to tell an operator whose command found no server at the selected
/// address. A socket override can attach to or stop a server, but cannot start
/// one, so it gets the override-specific guidance.
pub fn server_not_running(
    address: &ServerAddress,
    runtime_dir: &Path,
    attach_command: &str,
) -> String {
    if !address.is_runtime_address() {
        return no_server_at_override(address, runtime_dir);
    }
    CLI.explain(format!(
        "no shepr server is running at {}; run `{attach_command}` to start or attach it",
        address.socket().display()
    ))
}

fn attach_command_with(address: &ServerAddress, entrypoint: &str) -> String {
    address.command(entrypoint)
}

fn stop_command_with(address: &ServerAddress, entrypoint: &str) -> String {
    address.command(&format!("{entrypoint} {COMMAND_STOP}"))
}

fn detach_guidance_with(
    address: &ServerAddress,
    entrypoint: &str,
    machines_configured: bool,
) -> String {
    let attach_command = attach_command_with(address, entrypoint);
    let stop_command = stop_command_with(address, entrypoint);
    let mut guidance = format!(
        "Detached. Run `{attach_command}` to re-attach, or `{stop_command}` to stop the local server and everything running in it."
    );
    if machines_configured {
        guidance.push_str(" Servers on configured machines keep running.");
    }
    guidance
}

fn build_mismatch_guidance_with(address: &ServerAddress, entrypoint: &str) -> String {
    let stop_command = stop_command_with(address, entrypoint);
    if !address.is_runtime_address() {
        return format!(
            "To keep the running server and its panes, keep using the shepr build that started it.\nThis shepr cannot start a server at the selected socket override, so it cannot restart this address. To stop the running server anyway, run `{stop_command}`."
        );
    }
    let attach_command = attach_command_with(address, entrypoint);
    format!(
        "To keep the running server and its panes, keep using the shepr build that started it.\nTo use this build here instead, stop the running server; stopping exits its pane processes. Run `{stop_command}`, then run `{attach_command}` again."
    )
}

fn status_build_mismatch_hint_with(address: &ServerAddress, entrypoint: &str) -> String {
    let stop_command = stop_command_with(address, entrypoint);
    if !address.is_runtime_address() {
        return format!(
            "this shepr cannot start a server at the socket override; run `{stop_command}` to stop it"
        );
    }
    let attach_command = attach_command_with(address, entrypoint);
    format!("run `{stop_command}`, then `{attach_command}`")
}

// All three executables live beside the CLI. PATH can select a different
// installation or profile. A checkout and a build tool are optional.
struct OperatorCli {
    command: String,
    diagnostic: Option<String>,
}

static CLI: std::sync::LazyLock<OperatorCli> = std::sync::LazyLock::new(|| {
    OperatorCli::resolve(BuildProfile::current(), shepr_platform::launch_executable())
});

impl OperatorCli {
    fn resolve(profile: BuildProfile, running: std::io::Result<std::path::PathBuf>) -> Self {
        let profile = profile.marker();
        let path = running.map(|path| path.with_file_name(PROGRAM_NAME));
        let Some(name) = path.as_ref().ok().and_then(|path| path.to_str()) else {
            let reason = match path {
                Ok(path) => format!("non-UTF-8 path {}", path.display()),
                Err(error) => error.to_string(),
            };
            return Self {
                command: format!("/path/to/{profile}/shepr"),
                diagnostic: Some(format!(
                    "Cannot locate the {profile} CLI ({reason}). Substitute its full path."
                )),
            };
        };
        let command = shepr_core::shell_quote::quote(name);
        let path = Path::new(name);
        let diagnostic = std::fs::metadata(path)
            .and_then(|metadata| {
                if !metadata.is_file() {
                    return Err(std::io::Error::other("not a regular file"));
                }
                shepr_platform::check_execute_access(path)
            })
            .err()
            .map(|error| format!("Restore the {profile} CLI at {command} first ({error})."));
        Self {
            command,
            diagnostic,
        }
    }

    fn explain(&self, guidance: String) -> String {
        match &self.diagnostic {
            Some(note) => format!("{note} {guidance}"),
            None => guidance,
        }
    }
}

/// The shell word naming the CLI beside this executable.
pub fn operator_entrypoint() -> String {
    CLI.command.clone()
}

/// The line a foreground server ends its ready notice with.
pub fn server_ready_hint() -> String {
    CLI.explain(format!(
        "did you mean to open the shepr TUI? run `{}`, which starts the server itself.",
        CLI.command
    ))
}

/// Usage guidance names this build's executable, including dev builds.
pub fn usage_hint() -> String {
    CLI.explain(format!("run `{} --help` for usage", CLI.command))
}

/// A TUI launch from one of its own profile's panes is refused.
pub const NESTED_REFUSAL: &str =
    "shepr does not run inside a pane of a server of its own build profile.";

/// A missing local connection is retried while other machines stay usable.
pub const LOCAL_RECONNECT_HINT: &str = "the local server is unavailable; start it to reconnect";

/// The second line of a machine entry whose SSH refused the client's
/// credentials, `ssh` being the command that checks access by hand. The client
/// does not retry a refusal by itself: once access is fixed the operator
/// selects the entry, or restarts the client, whose startup prompts. The
/// sidebar clips the line, so the retry comes first.
pub fn machine_login_hint(entrypoint: &str, ssh: &str) -> String {
    let mut hint = format!("select to retry, or run {entrypoint} again, or {ssh}");
    if let Some(note) = &CLI.diagnostic {
        hint.push(' ');
        hint.push_str(note);
    }
    hint
}

pub fn fleet_login_hint(message: &impl std::fmt::Display) -> String {
    CLI.explain(format!(
        "needs an SSH login: run `{}` or ssh to it ({message})",
        CLI.command
    ))
}

pub fn local_startup_notice(error: &impl std::fmt::Display) -> String {
    format!("shepr: the local server is unavailable; configured machines stay available.\n{error}")
}

pub fn terminal_geometry_failure(error: &impl std::fmt::Display) -> String {
    format!("cannot attach without a usable terminal: {error}; run inside a terminal")
}

pub fn cli_build_mismatch(
    address: &ServerAddress,
    build_id: shepr_protocol::BuildIdentity,
) -> String {
    let next_step = if address.is_runtime_address() {
        "restart the server with this build before using this command"
    } else {
        "this client cannot use the running server at the selected socket override"
    };
    format!(
        "this shepr client (build {}) differs from the running server (build {build_id}); {next_step}. {}",
        shepr_protocol::BUILD_ID,
        build_mismatch_guidance(address)
    )
}

pub fn unresponsive_server(address: &ServerAddress) -> String {
    format!(
        "a shepr server is listening at {}, but it is not answering status requests, so its build cannot be confirmed and no second server is started.\n\n{}\nIf that fails, inspect the server log and stop the server process manually; forcing it to exit can lose the final save.",
        address.socket().display(),
        build_mismatch_guidance(address)
    )
}

/// Ping sends the display version, while client and sibling status send
/// the package version. Only strip a suffix that repeats the reported ID.
fn displayed_build(version: &str, build_id: BuildIdentity) -> BuildVersion {
    let version = version
        .strip_suffix(&format!("+{build_id}"))
        .unwrap_or(version);
    BuildVersion {
        version: RemoteText::single_line(version).to_string(),
        build_id,
    }
}

fn running_builds(status: &crate::status::RuntimeStatus) -> String {
    format!(
        "server: v{}\nclient: v{}",
        displayed_build(&status.version, status.build_id),
        shepr_protocol::build_version()
    )
}

/// Preambles carry only the fingerprint. Keep both identities on the
/// endpoint line, followed by the remedy for the peer we actually met.
fn preamble_builds(peer: BuildIdentity) -> String {
    format!(
        "build {peer}, and this client is build {}",
        BuildIdentity::for_this_build()
    )
}

pub fn local_handshake_mismatch(peer: BuildIdentity, guidance: &str) -> String {
    format!(
        "build mismatch: the local server runs shepr {}. {}",
        preamble_builds(peer),
        guidance.replace('\n', " ")
    )
}

pub fn remote_bridge_mismatch(peer: BuildIdentity) -> String {
    format!(
        "remote executable build check failed: the shepr installed there is {}. {}",
        preamble_builds(peer),
        remote_install_advice()
    )
}

pub fn running_build_mismatch(
    address: &ServerAddress,
    status: &crate::status::RuntimeStatus,
) -> String {
    let summary = if address.is_runtime_address() {
        "the running shepr server is a different build; restart it before attaching."
    } else {
        "the running shepr server is a different build, and this client cannot start a replacement at the selected socket override."
    };
    format!(
        "{summary}\n\n{}\n\n{}",
        running_builds(status),
        build_mismatch_guidance(address)
    )
}

pub fn no_server_at_override(address: &ServerAddress, runtime_dir: &Path) -> String {
    let selected_by = shepr_core::env::EnvVar::SheprSocketPath;
    format!(
        "no shepr server is running at {}, which {selected_by} selects. A client starts a server only for its own runtime address ({}); a socket override names a server that is already running.",
        address.socket().display(),
        runtime_dir.display()
    )
}

pub fn stop_timeout(timeout: std::time::Duration, socket: &Path) -> String {
    format!(
        "could not confirm shutdown at {} within {}ms. \
         The server may still be finishing shutdown; wait for it to finish and inspect \
         the server log before retrying or forcing it to exit",
        socket.display(),
        timeout.as_millis()
    )
}

pub fn local_install_hint() -> String {
    let server = crate::invocation::SERVER_BINARY_NAME;
    format!(
        "{PROGRAM_NAME} starts its server from the same directory as itself; install {PROGRAM_NAME} and {server} together (`brokkr install`)"
    )
}

pub fn server_already_running() -> String {
    format!(
        "{} is already running",
        crate::invocation::SERVER_BINARY_NAME
    )
}

/// Discovery classifies the installation; guidance renders the typed cause.
pub enum RemoteInstallationFailure<'a> {
    MissingSibling,
    UnusableSibling {
        binary: Option<&'a str>,
        error: &'a str,
    },
    DifferentSibling(&'a BuildVersion),
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the cause is a one-shot typed value built at the call site"
)]
pub fn remote_sibling_mismatch(
    target: &impl std::fmt::Display,
    cause: RemoteInstallationFailure<'_>,
) -> String {
    use crate::invocation::SERVER_BINARY_NAME;
    let install_hint = format!(
        "Install {PROGRAM_NAME} and {SERVER_BINARY_NAME} together from the same build on the host and retry"
    );
    match cause {
        RemoteInstallationFailure::MissingSibling => format!(
            "remote shepr installation error on {target}: {PROGRAM_NAME} did not report a {SERVER_BINARY_NAME} beside it. {install_hint}"
        ),
        RemoteInstallationFailure::UnusableSibling { binary, error } => {
            let binary = binary.map_or_else(String::new, |binary| {
                format!(" ({})", RemoteText::single_line(binary))
            });
            let error = RemoteText::from_untrusted(error);
            format!(
                "remote shepr installation error on {target}: {SERVER_BINARY_NAME}{binary} is unusable: {error}. {install_hint}"
            )
        }
        RemoteInstallationFailure::DifferentSibling(identity) => format!(
            "remote shepr installation error on {target}: the {SERVER_BINARY_NAME} beside {PROGRAM_NAME} is version {}; this client is version {}. {install_hint}",
            displayed_build(&identity.version, identity.build_id),
            shepr_protocol::build_version()
        ),
    }
}

fn remote_install_advice() -> &'static str {
    if BuildProfile::current() == BuildProfile::Dev {
        "This is a dev client, which needs a dev build of shepr on the remote host; discovery only finds installed builds (normally release), so install a dev build there and retry"
    } else {
        "Install the same shepr build on the host and retry"
    }
}

pub fn remote_client_mismatch(target: &impl std::fmt::Display, identity: &BuildVersion) -> String {
    format!(
        "remote shepr compatibility error on {target}: found version {}; this client is version {}. {}",
        displayed_build(&identity.version, identity.build_id),
        shepr_protocol::build_version(),
        remote_install_advice()
    )
}

pub fn remote_install_not_ready(target: &impl std::fmt::Display, rejection: &str) -> String {
    format!(
        "matching {PROGRAM_NAME} is not ready on {target}{rejection}; checked /bin/sh PATH, $CARGO_HOME/bin (or $HOME/.cargo/bin) and $HOME/.local/bin when set; install or update it there manually and retry"
    )
}

pub const RESTART_RESTORE: [&str; 2] = [
    "The saved layout is restored with fresh shells for terminals.",
    "For each agent, choose Resume (New shell if unknown) or Close pane.",
];

pub fn local_offer(status: &crate::status::RuntimeStatus) -> String {
    format!("{} [y/N] ", local_question(status))
}

pub fn remote_question() -> String {
    format!(
        "This server runs another build. Restarting stops its panes and their processes, then starts the installed build.\n{}",
        RESTART_RESTORE.join("\n")
    )
}

pub fn local_question(status: &crate::status::RuntimeStatus) -> String {
    format!(
        "shepr: the local shepr server is a different build (server build {}, boot {}, this shepr build {}).\n\
         Restarting it stops that server, which ends every pane process it hosts.\n\
         {}\n\
         Restart it now?",
        status.build_id,
        status.boot_id,
        shepr_protocol::BUILD_ID,
        RESTART_RESTORE.join("\n")
    )
}

/// How to run shepr so that it can ask a startup question.
fn prompt_terminal_hint() -> String {
    format!(
        "run `{}` in the foreground of a terminal, with stdin and stderr both on it",
        CLI.command
    )
}

/// What the operator is told about the local server's restart. A server the
/// operator chose to keep is reported by the launch that follows, with the
/// stop command. One that no one could be asked about gets that report too,
/// after this notice of why there was no question.
pub fn local_notice(local: &crate::restart::RestartResult) -> Option<String> {
    match local {
        crate::restart::RestartResult::NotNeeded | crate::restart::RestartResult::Declined => None,
        crate::restart::RestartResult::NoTerminal => Some(CLI.explain(format!(
            "shepr: the local server is a different build, but there is no terminal to ask about a restart on, so it was left running. To be asked, {}.",
            prompt_terminal_hint()
        ))),
        crate::restart::RestartResult::ObservationFailed(error) => Some(format!(
            "shepr: could not check the local server for a restart: {error}"
        )),
        crate::restart::RestartResult::Stopped => Some(
            "shepr: stopped the local server of a different build; one of this build starts now."
                .to_owned(),
        ),
        crate::restart::RestartResult::NoServer => Some(
            "shepr: the local server of a different build had already stopped; one of this build starts now."
                .to_owned(),
        ),
        crate::restart::RestartResult::OccupantChanged => Some(
            "shepr: the local server changed while it was being stopped; no stop was sent to a new occupant."
                .to_owned(),
        ),
        // The server went, and what failed is the layout it saved on the way
        // out: it is not a server that could not be stopped.
        crate::restart::RestartResult::Failed(crate::stop::ServerStopError::FinalSaveFailed {
            message,
            stop_error: None,
        }) => Some(format!(
            "shepr: stopped the local server of a different build, but its final session save failed: {message}; the saved layout may lack its latest changes. One of this build starts now."
        )),
        crate::restart::RestartResult::Failed(
            crate::stop::ServerStopError::FinalSaveUnreported {
                message,
                stop_error: None,
            },
        ) => Some(format!(
            "shepr: stopped the local server of a different build, but it did not report its final session save: {message}. One of this build starts now."
        )),
        crate::restart::RestartResult::Failed(error) => {
            Some(format!("shepr: could not stop the local server: {error}"))
        }
    }
}

pub fn ssh_prompt_notice(
    label: &impl std::fmt::Display,
    target: &impl std::fmt::Display,
) -> String {
    format!("shepr: machine {label} ({target}) needs authentication; running ssh for it.")
}

/// Preflight decisions retain their typed cause until this wording boundary.
pub enum MachinePreflightNotice<'a> {
    /// A failed foreground login parks the machine even after a batch timeout.
    AuthenticationFailed(&'a dyn std::fmt::Display),
    NoTerminal,
    AuthenticationRefused(&'a crate::EndpointFailure),
    HostKey(&'a crate::EndpointFailure),
    Incompatible(&'a crate::EndpointFailure),
    Failed(&'a crate::EndpointFailure),
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the notice is a one-shot typed value built at the call site"
)]
pub fn machine_preflight_notice(
    label: &impl std::fmt::Display,
    notice: MachinePreflightNotice<'_>,
) -> String {
    match notice {
        MachinePreflightNotice::AuthenticationFailed(error) => format!(
            "shepr: authentication for machine {label} failed: {error}. The client will not retry it automatically; after fixing SSH access, select its login entry to try again or restart shepr to authenticate again."
        ),
        MachinePreflightNotice::NoTerminal => CLI.explain(format!(
            "shepr: machine {label} needs authentication, but there is no terminal to prompt on; {}.",
            prompt_terminal_hint()
        )),
        MachinePreflightNotice::AuthenticationRefused(failure) => format!(
            "shepr: machine {label} still refuses the client's connection after ssh authenticated: {failure}. After fixing SSH access, select its login entry to retry; the client will not retry it automatically."
        ),
        MachinePreflightNotice::HostKey(failure) => format!("shepr: machine {label}: {failure}"),
        MachinePreflightNotice::Incompatible(failure) => format!(
            "shepr: machine {label} cannot be used: {failure}. {}",
            failure.disposition().client_action()
        ),
        MachinePreflightNotice::Failed(failure) => format!(
            "shepr: machine {label} could not be checked: {failure}. {}",
            failure.disposition().client_action()
        ),
    }
}

pub fn machine_failure_hints(
    failure: &crate::EndpointFailure,
    ssh_check_command: &str,
) -> Vec<String> {
    use crate::{FailureCause, SshFailureClass};
    match failure.cause() {
        FailureCause::Ssh(SshFailureClass::HostKey) => vec![
            "hint: configured machines use strict host-key checking; add the host key to the configured known_hosts file, then retry.".to_owned(),
        ],
        FailureCause::Ssh(SshFailureClass::Configuration) => vec![
            "hint: check the configured SSH target and local SSH configuration; OpenSSH reports the file and line for configuration errors.".to_owned(),
        ],
        FailureCause::Ssh(SshFailureClass::Authentication) => vec![
            format!("hint: verify SSH access first with `{ssh_check_command}`."),
            "hint: if your SSH key has a passphrase, load it into ssh-agent with `ssh-add` before retrying.".to_owned(),
        ],
        _ => Vec::new(),
    }
}

pub fn failure_client_action(disposition: crate::FailureDisposition) -> &'static str {
    match disposition {
        crate::FailureDisposition::Authentication => {
            "After access is fixed, select the machine's login entry to retry it; the client does not retry automatically."
        }
        disposition if disposition.needs_attention() => {
            "The client shows it as unavailable and needs attention; it keeps retrying it."
        }
        _ => "The client keeps retrying it.",
    }
}

/// The boot outcome is determined by the launcher; guidance only renders it.
pub enum ServerBootNotice {
    Exited {
        class: crate::daemon_exit::DaemonExit,
        status: std::process::ExitStatus,
    },
    LogOverflow {
        max_bytes: u64,
    },
    TimedOut {
        timeout: std::time::Duration,
        occupant_only: bool,
    },
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the notice is a one-shot typed value built at the call site"
)]
pub fn server_boot_notice(notice: ServerBootNotice) -> String {
    use crate::invocation::SERVER_BINARY_NAME;
    match notice {
        ServerBootNotice::Exited { class, status } => format!(
            "{SERVER_BINARY_NAME} {} ({status})",
            class.describe_boot_end()
        ),
        ServerBootNotice::LogOverflow { max_bytes } => format!(
            "{SERVER_BINARY_NAME} wrote more than {max_bytes} bytes to its boot log while starting and was stopped"
        ),
        ServerBootNotice::TimedOut {
            timeout,
            occupant_only: true,
        } => format!(
            "{SERVER_BINARY_NAME} found another server already running, but that server did not answer a status request within {}s",
            timeout.as_secs()
        ),
        ServerBootNotice::TimedOut {
            timeout,
            occupant_only: false,
        } => format!(
            "{SERVER_BINARY_NAME} did not become ready within {}s and was stopped",
            timeout.as_secs()
        ),
    }
}

/// What the operator is told when a server this launch started was ready but
/// had written to its boot log, usually because it could not open its own log
/// file and keeps the boot log instead, for bounded summaries of severe
/// events and a few panic reports.
pub fn ready_boot_log_notice(boot_log: &Path, tail: &str) -> String {
    format!(
        "shepr: the local server started, but reported this before it was ready \
         (kept in {}):\n{}",
        boot_log.display(),
        tail.trim_end()
    )
}

pub fn append_boot_log_notice(
    message: &mut String,
    boot_log: &Path,
    server_log: &Path,
    tail: Result<String, std::io::Error>,
) {
    match tail {
        Ok(tail) if !tail.is_empty() => message.push_str(&format!(
            "\nserver output ({}):\n{tail}",
            boot_log.display()
        )),
        Ok(_) => message.push_str(&format!(
            "\nthe server printed nothing during boot ({})",
            boot_log.display()
        )),
        Err(error) => message.push_str(&format!(
            "\ncould not read the server boot log {}: {error}",
            boot_log.display()
        )),
    }
    message.push_str(&format!(
        "\nonce it is running, the server logs to {}",
        server_log.display()
    ));
}

pub fn sibling_build_mismatch(server: &Path, status: &crate::status::RuntimeStatus) -> String {
    let server_name = crate::invocation::SERVER_BINARY_NAME;
    format!(
        "{} is a different build than this {PROGRAM_NAME} and is running; install {PROGRAM_NAME} and {server_name} together (`brokkr install`).\n\n{}",
        server.display(),
        running_builds(status)
    )
}

pub fn server_transition_timeout(socket: &Path, timeout: std::time::Duration) -> String {
    format!(
        "the shepr server at {} did not finish starting or release its socket within {}ms",
        socket.display(),
        timeout.as_millis()
    )
}

pub fn disconnect_notice(
    cause: crate::FailureCause,
    disposition: crate::FailureDisposition,
) -> &'static str {
    use crate::FailureCause;
    use shepr_platform::ipc::{StreamFailure, classify_stream_error};
    if disposition.needs_attention() {
        return "connection failed; needs attention";
    }
    match cause {
        FailureCause::Backpressure => "local output queue filled; reconnecting",
        FailureCause::Shutdown(_) => "server shut down; reconnecting",
        FailureCause::Io(kind) => match classify_stream_error(kind) {
            StreamFailure::TimedOut => "connection timed out; reconnecting",
            StreamFailure::PeerGone => "connection was lost; reconnecting",
            StreamFailure::NoListener | StreamFailure::Other => "connection failed; reconnecting",
        },
        _ => "connection failed; reconnecting",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime_address() -> ServerAddress {
        ServerAddress::for_runtime_dir(Path::new("/run/user/1/shepr"), None)
            .expect("valid test socket path")
    }

    fn overridden_address(socket: &str) -> ServerAddress {
        ServerAddress::for_runtime_dir(Path::new("/run/user/1/shepr"), Some(Path::new(socket)))
            .expect("valid test socket path")
    }

    #[test]
    fn a_restart_whose_final_save_failed_says_the_server_stopped() {
        use crate::restart::RestartResult;
        use crate::stop::ServerStopError;

        let notice = local_notice(&RestartResult::Failed(ServerStopError::FinalSaveFailed {
            message: "disk full".to_owned(),
            stop_error: None,
        }))
        .expect("a notice");
        assert!(notice.contains("stopped the local server"), "{notice}");
        assert!(notice.contains("disk full"), "{notice}");
        assert!(!notice.contains("could not stop"), "{notice}");

        // With the stop itself unconfirmed, the server may still be running.
        let unconfirmed = local_notice(&RestartResult::Failed(ServerStopError::FinalSaveFailed {
            message: "disk full".to_owned(),
            stop_error: Some(Box::new(ServerStopError::Protocol("slow".to_owned()))),
        }))
        .expect("a notice");
        assert!(unconfirmed.contains("could not stop"), "{unconfirmed}");
    }

    #[test]
    fn runtime_address_guidance_is_plain() {
        let address = runtime_address();
        assert_eq!(attach_command_with(&address, "shepr"), "shepr");
        assert_eq!(stop_command_with(&address, "shepr"), "shepr stop");
    }

    #[test]
    fn stop_timeout_does_not_guess_whether_the_final_save_is_still_running() {
        let message = stop_timeout(
            std::time::Duration::from_millis(250),
            Path::new("/tmp/shepr.sock"),
        );
        assert!(
            message.contains("may still be finishing shutdown"),
            "{message}"
        );
        assert!(!message.contains("saving its layout"), "{message}");
        assert!(!message.contains("lose the final save"), "{message}");
    }

    #[test]
    fn every_launcher_names_the_cli_in_its_own_installation() {
        let dir = shepr_test_support::ScratchDir::new("operator-cli");
        let client = shepr_test_support::fixture::stand_in(dir.path(), PROGRAM_NAME, &[]);
        for profile in [BuildProfile::Dev, BuildProfile::Release] {
            for name in ["shepr", "shepr-gui", "shepr-server"] {
                let cli = OperatorCli::resolve(profile, Ok(dir.join(name)));
                assert_eq!(
                    cli.command,
                    shepr_core::shell_quote::quote(&client.to_string_lossy())
                );
                assert_eq!(cli.diagnostic, None);
            }
        }
        std::fs::remove_file(&client).expect("remove sibling");
        let cli = OperatorCli::resolve(BuildProfile::Dev, Ok(dir.join("shepr-gui")));
        let note = cli.diagnostic.expect("missing CLI");
        assert!(note.contains("dev") && note.contains(&cli.command));
        std::fs::create_dir(&client).expect("directory at the CLI path");
        let cli = OperatorCli::resolve(BuildProfile::Release, Ok(dir.join("shepr-server")));
        assert!(
            cli.diagnostic
                .expect("directory")
                .contains("not a regular file")
        );
        let cli = OperatorCli::resolve(BuildProfile::Release, Err(std::io::Error::other("lookup")));
        assert!(cli.diagnostic.expect("no installation").contains("lookup"));
        assert_eq!(cli.command, "/path/to/release/shepr");
    }

    #[test]
    fn the_status_hint_restarts_a_runtime_address_and_only_stops_an_override() {
        assert_eq!(
            status_build_mismatch_hint_with(&runtime_address(), "shepr"),
            "run `shepr stop`, then `shepr`"
        );
        assert_eq!(
            status_build_mismatch_hint_with(&runtime_address(), "/src/shepr/target/debug/shepr"),
            "run `/src/shepr/target/debug/shepr stop`, then `/src/shepr/target/debug/shepr`"
        );
        assert_eq!(
            status_build_mismatch_hint_with(&overridden_address("/x/a.sock"), "shepr"),
            "this shepr cannot start a server at the socket override; run `SHEPR_SOCKET_PATH=/x/a.sock shepr stop` to stop it"
        );
    }

    #[test]
    fn build_mismatch_guidance_names_the_stop_and_attach_commands() {
        let guidance = build_mismatch_guidance_with(&runtime_address(), "shepr");
        assert_eq!(
            guidance,
            "To keep the running server and its panes, keep using the shepr build that started it.\nTo use this build here instead, stop the running server; stopping exits its pane processes. Run `shepr stop`, then run `shepr` again."
        );
    }

    #[test]
    fn build_mismatch_guidance_keeps_the_socket_override() {
        let guidance = build_mismatch_guidance_with(&overridden_address("/x/a.sock"), "shepr");
        assert_eq!(
            guidance,
            "To keep the running server and its panes, keep using the shepr build that started it.\nThis shepr cannot start a server at the selected socket override, so it cannot restart this address. To stop the running server anyway, run `SHEPR_SOCKET_PATH=/x/a.sock shepr stop`."
        );
    }

    #[test]
    fn override_guidance_names_the_override() {
        let address = overridden_address("/x/a b.sock");
        assert_eq!(
            stop_command_with(&address, "shepr"),
            "SHEPR_SOCKET_PATH='/x/a b.sock' shepr stop"
        );
        assert_eq!(
            attach_command_with(&address, "shepr"),
            "SHEPR_SOCKET_PATH='/x/a b.sock' shepr"
        );
    }

    #[test]
    fn detach_guidance_names_the_attach_and_stop_commands() {
        assert_eq!(
            detach_guidance_with(&runtime_address(), "shepr", false),
            "Detached. Run `shepr` to re-attach, or `shepr stop` to stop the local server and everything running in it."
        );
        assert_eq!(
            detach_guidance_with(&runtime_address(), "shepr", true),
            "Detached. Run `shepr` to re-attach, or `shepr stop` to stop the local server and everything running in it. Servers on configured machines keep running."
        );
    }

    #[test]
    fn detach_guidance_follows_the_entry_point_and_the_socket_override() {
        assert_eq!(
            detach_guidance_with(
                &overridden_address("/x/a.sock"),
                "/src/shepr/target/debug/shepr",
                false
            ),
            "Detached. Run `SHEPR_SOCKET_PATH=/x/a.sock /src/shepr/target/debug/shepr` to re-attach, or `SHEPR_SOCKET_PATH=/x/a.sock /src/shepr/target/debug/shepr stop` to stop the local server and everything running in it."
        );
    }

    #[test]
    fn a_missing_server_names_its_socket_and_the_attach_command() {
        let message =
            server_not_running(&runtime_address(), Path::new("/run/user/1/shepr"), "shepr");
        assert!(message.ends_with(
            "no shepr server is running at /run/user/1/shepr/shepr.sock; run `shepr` to start or attach it"
        ));
    }

    #[test]
    fn a_missing_server_at_an_override_does_not_suggest_starting_it() {
        assert_eq!(
            server_not_running(
                &overridden_address("/x/a.sock"),
                Path::new("/run/user/1/shepr"),
                "SHEPR_SOCKET_PATH=/x/a.sock shepr"
            ),
            "no shepr server is running at /x/a.sock, which SHEPR_SOCKET_PATH selects. A client starts a server only for its own runtime address (/run/user/1/shepr); a socket override names a server that is already running."
        );
    }

    #[test]
    fn mismatches_show_each_build_once() {
        let other = shepr_test_fixtures::other_build_id();
        let peer = BuildVersion {
            version: "1.2.3".into(),
            build_id: other.parse().expect("peer identity"),
        };
        let running = crate::status::RuntimeStatus {
            version: peer.to_string(),
            build_id: peer.build_id,
            boot_id: "17-23".parse().expect("boot"),
            lifecycle: crate::status::RuntimeLifecycle::Running,
        };
        for message in [
            running_build_mismatch(&runtime_address(), &running),
            sibling_build_mismatch(Path::new("shepr-server"), &running),
            remote_client_mismatch(&"host", &peer),
            remote_sibling_mismatch(&"host", RemoteInstallationFailure::DifferentSibling(&peer)),
            local_handshake_mismatch(peer.build_id, "keep\nor restart"),
            remote_bridge_mismatch(peer.build_id),
        ] {
            for id in [other, shepr_protocol::BUILD_ID] {
                assert_eq!(message.matches(id).count(), 1, "{message}");
            }
        }
    }

    #[test]
    fn cli_build_mismatch_guidance_matches_the_selected_address() {
        let runtime = cli_build_mismatch(
            &runtime_address(),
            shepr_protocol::BuildIdentity::Unidentifiable,
        );
        assert!(
            runtime.contains("restart the server with this build before using this command"),
            "{runtime}"
        );

        let overridden = cli_build_mismatch(
            &overridden_address("/x/a.sock"),
            shepr_protocol::BuildIdentity::Unidentifiable,
        );
        assert!(
            overridden.contains("cannot use the running server at the selected socket override"),
            "{overridden}"
        );
        assert!(
            !overridden.contains("restart the server with this build before using this command"),
            "{overridden}"
        );
    }

    #[test]
    fn refused_authentication_guidance_waits_for_an_operator_retry() {
        let error = "Permission denied (publickey).";
        let failed = machine_preflight_notice(
            &"build",
            MachinePreflightNotice::AuthenticationFailed(&error),
        );
        assert!(
            failed.contains("will not retry it automatically"),
            "{failed}"
        );
        let failure = crate::EndpointFailure::ssh(crate::SshFailureClass::Authentication, error);
        let refused = machine_preflight_notice(
            &"build",
            MachinePreflightNotice::AuthenticationRefused(&failure),
        );
        assert!(
            refused.contains("select its login entry to retry"),
            "{refused}"
        );
        assert!(
            refused.contains("will not retry it automatically"),
            "{refused}"
        );
        assert!(
            failure_client_action(crate::FailureDisposition::Authentication)
                .contains("does not retry automatically")
        );
        assert_eq!(
            failure_client_action(crate::FailureDisposition::PossibleAuthentication),
            "The client keeps retrying it."
        );
    }
}
