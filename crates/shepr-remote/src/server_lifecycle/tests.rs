use super::*;

fn status_json(presence: &str, identity: bool) -> String {
    let identity = if identity {
        r#""version":"0.6.0","build_id":"0123456789abcdef","boot_id":"4242-1700000000""#
    } else {
        r#""version":null,"build_id":null,"boot_id":null"#
    };
    format!(r#"{{"presence":"{presence}",{identity},"socket":"/run/shepr.sock"}}"#)
}

fn answered() -> RemoteServerStatus {
    RemoteServerStatus::Running {
        build_id: "0123456789abcdef".parse().expect("build identity"),
        boot_id: "4242-1700000000".parse().expect("boot identity"),
    }
}

#[test]
fn parse_remote_server_status_json_reads_running_server() {
    assert_eq!(
        parse_remote_server_status_json(&status_json("running", true)).expect("test precondition"),
        answered()
    );
}

#[test]
fn a_starting_remote_server_is_judged_by_its_identity() {
    assert_eq!(
        parse_remote_server_status_json(&status_json("starting", true)).expect("test precondition"),
        answered()
    );
}

#[test]
fn parse_remote_server_status_json_reads_stopped_server() {
    assert_eq!(
        parse_remote_server_status_json(&status_json("gone", false)).expect("test precondition"),
        RemoteServerStatus::NotRunning
    );
}

#[test]
fn a_stopping_remote_server_counts_as_none() {
    assert_eq!(
        parse_remote_server_status_json(&status_json("stopping", true)).expect("test precondition"),
        RemoteServerStatus::NotRunning
    );
}

#[test]
fn an_unresponsive_remote_server_fails_the_check() {
    let error = parse_remote_server_status_json(&status_json("unresponsive", false))
        .expect_err("a hung server is not ready");
    assert!(
        error.to_string().contains("not answering status requests"),
        "{error}"
    );
    assert_eq!(
        EndpointFailure::from_error(&error).cause(),
        shepr_launch::FailureCause::RemoteRepair
    );
}

fn running(build_id: &str, boot_id: &str) -> RemoteServerStatus {
    RemoteServerStatus::Running {
        build_id: build_id.parse().expect("build identity"),
        boot_id: boot_id.parse().expect("boot identity"),
    }
}

/// A Restart stops only a server of another build, and only the boot its
/// status named.
#[test]
fn a_restart_stops_the_observed_boot_of_another_build_only() {
    let expected = shepr_launch::RestartBoot::observed(&"17-23".parse().expect("boot"));
    stop_for_restart(
        expected,
        running(shepr_test_fixtures::other_build_id(), "17-24"),
        |_| panic!("replacement after install verification"),
    )
    .expect_err("replacement requires fresh consent");

    for status in [
        RemoteServerStatus::NotRunning,
        running(shepr_protocol::BUILD_ID, "17-23"),
    ] {
        stop_for_restart(expected, status, |_| panic!("nothing to stop")).expect("no stop needed");
    }

    let mut stopped = Vec::new();
    stop_for_restart(
        expected,
        running(shepr_test_fixtures::other_build_id(), "17-23"),
        |boot| {
            stopped.push(boot.to_string());
            Ok(StopOutcome::Stopped)
        },
    )
    .expect("the observed server stopped");
    assert_eq!(stopped, ["17-23"]);

    stop_for_restart(
        expected,
        running(shepr_test_fixtures::other_build_id(), "17-23"),
        |_| Ok(StopOutcome::NoServer),
    )
    .expect("a server already gone needs no stop");

    let error = stop_for_restart(
        expected,
        running(shepr_test_fixtures::other_build_id(), "17-23"),
        |_| Ok(StopOutcome::BootChanged),
    )
    .expect_err("a replaced server is left running");
    assert!(error.to_string().contains("left running"), "{error}");
}

#[test]
fn invalid_remote_status_json_error_does_not_echo_control_bytes() {
    let injected = "\x1b[2J";
    let parse_error = parse_remote_server_status_json(injected).expect_err("invalid JSON");
    assert!(!parse_error.to_string().contains('\x1b'));
}

#[test]
fn shared_remote_text_filter_keeps_printable_lines_and_rejects_controls() {
    assert_eq!(
        RemoteText::from_untrusted("Connection refused\n\x1b[2J").to_string(),
        "Connection refused\n?[2J"
    );
    assert_eq!(
        RemoteText::from_untrusted("Warning: added host\r\nbanner \u{9b}2J caf\u{e9}\ttab")
            .to_string(),
        "Warning: added host\nbanner ?2J caf\u{e9}\ttab"
    );
    for bad in [
        "",
        "bad\tvalue",
        "x\n",
        "\r",
        "\x1b",
        "\u{9b}",
        "\u{2028}",
        "\u{2029}",
    ] {
        assert_eq!(RemoteText::single_line(bad).to_string(), "unknown");
    }
}

#[test]
fn an_unresponsive_server_names_its_unicode_socket() {
    let path = "/run/bl\u{e5} mappe/shepr.sock";
    let status = status_json("unresponsive", false).replace("/run/shepr.sock", path);
    let error = parse_remote_server_status_json(&status).expect_err("unresponsive");
    assert!(error.to_string().contains(path), "{error}");
}

#[test]
fn server_status_skips_shell_noise_before_and_after_the_record() {
    let status = status_json("running", true);
    assert_eq!(
        parse_remote_server_status_json(&format!("banner\n{status}\ntrailer\n"))
            .expect("status record"),
        parse_remote_server_status_json(&status).expect("plain status"),
    );
}

#[test]
fn a_vanished_status_executable_uses_the_candidate_missing_evidence() {
    use shepr_test_support::fixture::{self, Step};
    let env = shepr_test_support::IsolatedEnv::new();
    let scratch = shepr_test_support::ScratchDir::new("status-candidate-missing");
    let _ssh = fixture::stand_in(
        scratch.path(),
        "ssh",
        &[
            // host-program-ok: the generated candidate guard is the subject, run as sshd runs it
            Step::Exec(vec!["/bin/sh".into(), "-s".into()]),
        ],
    );
    env.set("PATH", scratch.path());
    let paths = shepr_paths::AppPaths::rooted_at(scratch.socket_root(), Some(&scratch), None)
        .expect("scratch roots");
    let ssh = RemoteSsh::for_test(
        crate::machine::SshTarget::parse("build.example").expect("target"),
        &paths,
    )
    .expect("managed SSH");
    let remote = RemoteExecutable::parse(scratch.join("vanished").to_str().expect("path"))
        .expect("executable path");
    let error = remote_server_status(&ssh, &remote).expect_err("candidate vanished");
    assert!(error.to_string().contains("exit status 125"), "{error}");
    assert!(crate::failure::failure_evidence(&error).invalidates_executable());
}

#[test]
fn reserved_stop_codes_require_the_command_marker() {
    use std::os::unix::process::ExitStatusExt as _;

    for exit in [ServerStopExit::BootMismatch, ServerStopExit::NoServer] {
        let output = |reached_shell| crate::process::CommandOutput {
            status: std::process::ExitStatus::from_raw(exit.code() << 8),
            stdout: Vec::new(),
            stderr: Vec::new(),
            reached_shell,
        };
        assert!(stop_result(&output(false)).is_err());
        assert_eq!(
            stop_result(&output(true)).expect("marked stop"),
            (exit.outcome(), None)
        );
    }
}

#[test]
fn successful_stop_keeps_terminal_safe_notices() {
    use std::os::unix::process::ExitStatusExt as _;

    let output = crate::process::CommandOutput {
        status: std::process::ExitStatus::from_raw(0),
        stdout: Vec::new(),
        stderr: b"deploy continues\x1b[0m\n".to_vec(),
        reached_shell: true,
    };
    let (outcome, notice) = stop_result(&output).expect("successful stop");
    assert_eq!(outcome, StopOutcome::Stopped);
    assert_eq!(notice.expect("notice").to_string(), "deploy continues?[0m");
}
