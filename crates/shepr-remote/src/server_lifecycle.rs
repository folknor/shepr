use std::io;

use shepr_launch::restart::StopOutcome;
use shepr_launch::stop::ServerStopExit;
use shepr_launch::{EndpointFailure, RemoteText};

use crate::args::RemoteCliCommand;
use crate::limits::REMOTE_STOP_SSH_TIMEOUT;
use crate::machine::RemoteExecutable;
use crate::ssh::{RemoteSsh, command_failed};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RemoteServerStatus {
    Running {
        build_id: shepr_protocol::BuildIdentity,
        boot_id: shepr_protocol::BootId,
    },
    NotRunning,
}

/// Queries the remote server's state without judging its build. The JSON
/// schema requires both identities whenever a server is starting or running,
/// so a partial identity cannot be represented.
pub(crate) fn remote_server_status(
    ssh: &RemoteSsh,
    remote_shepr: &RemoteExecutable,
) -> io::Result<RemoteServerStatus> {
    let args = RemoteCliCommand::ServerStatus.args();
    let script = crate::discovery::candidate_command(remote_shepr, &remote_shepr.command(&args));
    let output = ssh.sh_output(&script)?;
    if !output.status.success() {
        return Err(command_failed("remote server status failed", &output));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_remote_server_status_json(stdout.trim())
}

/// Reads the remote `status server --json`. A starting server is judged like a
/// running one: it already names its build and boot, and one of another build
/// would refuse the bridge once it opens. A stopping server counts as none,
/// since a starting bridge waits it out and starts a successor from the
/// verified install. A server that listens but does not answer fails the
/// check: a bridge could neither use nor replace it.
pub(crate) fn parse_remote_server_status_json(status: &str) -> io::Result<RemoteServerStatus> {
    use shepr_api::schema::ServerStatus;
    let parsed: shepr_api::schema::ServerStatusJson = crate::discovery::single_json_record(status)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                EndpointFailure::incompatible(
                    "remote server status command returned no valid status JSON",
                ),
            )
        })?;
    match parsed.state {
        ServerStatus::Gone | ServerStatus::Stopping(_) => Ok(RemoteServerStatus::NotRunning),
        ServerStatus::Starting(identity) | ServerStatus::Running(identity) => {
            Ok(RemoteServerStatus::Running {
                build_id: identity.build_id,
                boot_id: identity.boot_id,
            })
        }
        // Not a link failure kind: SSH answered, the remote server did not.
        ServerStatus::Unresponsive => {
            Err(io::Error::other(EndpointFailure::remote_repair(format!(
                "the remote shepr server at {} is not answering status requests",
                remote_display_value(Some(&parsed.socket))
            ))))
        }
    }
}

/// A remote-reported display value (a version, build id or socket path),
/// restricted to printable ASCII and spaces, else `unknown`.
pub(crate) fn remote_display_value(value: Option<&str>) -> RemoteText {
    let value = value
        .filter(|value| {
            !value.is_empty() && value.chars().all(|ch| ch.is_ascii_graphic() || ch == ' ')
        })
        .unwrap_or("unknown");
    RemoteText::from_untrusted(value)
}

/// Before an operator's Restart starts this build's server on a machine:
/// stops the running server of another build there, naming the boot its
/// status reported. No server, and a server of this build, need no stop.
///
/// A stopping server is deliberately treated as no server here, while the
/// fleet stop (`fleet::stop_plan`) stops it by its boot. A Restart goes on to
/// a starting bridge, which waits out the shutdown and starts the successor
/// itself, so stopping again would only add a round trip and a boot-changed
/// race. The fleet stop has no successor to wait for: its caller reports "no
/// server" only once the stopping one is really gone, so it waits on it.
///
/// The stop's notices are dropped here and passed on by the fleet stop. They
/// tell an operator who leaves a machine without a server that a deploy runs
/// on there. A Restart starts the successor, whose Master follows that deploy
/// from its record, and a Restart has only a failure to report text through.
pub(crate) fn stop_server_of_another_build(
    ssh: &RemoteSsh,
    executable: &RemoteExecutable,
    expected: shepr_launch::RestartBoot,
) -> io::Result<()> {
    stop_for_restart(
        expected,
        remote_server_status(ssh, executable)?,
        |boot_id| stop_remote_server_with_ssh(ssh, executable, boot_id).map(|(outcome, _)| outcome),
    )
}

/// What a Restart does with the status it read: `stop` runs only for a
/// server of another build, with that server's boot identity, so the stop
/// cannot reach a server that replaced it. A stop that met another boot fails
/// the Restart and leaves that server running; the client's next attempt
/// reads whatever runs there now.
fn stop_for_restart(
    expected: shepr_launch::RestartBoot,
    status: RemoteServerStatus,
    stop: impl FnOnce(&shepr_protocol::BootId) -> io::Result<StopOutcome>,
) -> io::Result<()> {
    let RemoteServerStatus::Running { build_id, boot_id } = status else {
        return Ok(());
    };
    if build_id.is_this_build() {
        return Ok(());
    }
    if shepr_launch::RestartBoot::observed(&boot_id) != expected {
        return Err(io::Error::other(EndpointFailure::retry(
            "the server changed since confirmation was offered; the new one was left running",
        )));
    }
    match stop(&boot_id)? {
        StopOutcome::Stopped | StopOutcome::NoServer => Ok(()),
        StopOutcome::BootChanged => Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            EndpointFailure::retry(
                "the server was replaced while it was being stopped; the new one was left running",
            ),
        )),
    }
}

/// Stops the remote server instance that reported `boot_id`, and no other, by
/// running the discovered remote `shepr stop --expect-boot` over a BatchMode
/// connection. The remote command waits for the server's named boot to stop
/// answering. It exits with `ServerStopExit::BootMismatch` when another boot
/// answers the stop request or appears while the named boot shuts down, or
/// `ServerStopExit::NoServer` when the observed server was already gone by the
/// time its stop request ran.
///
/// `ssh` is the machine's transport; the stop must fit both its own timeout and
/// the remaining operator budget.
pub(crate) fn stop_remote_server_with_ssh(
    ssh: &RemoteSsh,
    executable: &RemoteExecutable,
    boot_id: &shepr_protocol::BootId,
) -> io::Result<(StopOutcome, Option<RemoteText>)> {
    let args = RemoteCliCommand::ServerStop {
        expected_boot: boot_id,
    }
    .args();
    let output = ssh.stop_output(&executable.command(&args), REMOTE_STOP_SSH_TIMEOUT)?;
    stop_result(&output)
}

fn stop_result(
    output: &crate::process::CommandOutput,
) -> io::Result<(StopOutcome, Option<RemoteText>)> {
    if !output.reached_shell {
        return Err(command_failed("remote stop wrapper did not start", output));
    }
    let outcome = if output.status.success() {
        StopOutcome::Stopped
    } else if let Some(exit) = output.status.code().and_then(ServerStopExit::from_code) {
        exit.outcome()
    } else {
        return Err(command_failed("remote server stop failed", output));
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let notice = (!stderr.trim().is_empty()).then(|| RemoteText::from_untrusted(stderr.trim()));
    Ok((outcome, notice))
}

#[cfg(test)]
mod tests;
