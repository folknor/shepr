//! The startup step before the TUI takes the terminal. The TUI connects with
//! `BatchMode=yes`, so two things that need the operator happen here first:
//!
//! - machines that need an SSH prompt get it, one at a time, and are checked
//!   again afterwards;
//! - a running local server of another build is offered a restart, after the
//!   last authentication prompt, so prompts and questions never interleave.
//!
//! A configured machine's server of another build gets no question here: the
//! client never starts or restarts a server on another host by itself, and
//! shows such a machine with a Restart entry the operator can choose.
//!
//! The machine mechanism lives in `shepr_remote::preflight` and the restart
//! offer in `shepr_launch::restart`; this module supplies the config, the
//! terminal and the local server, and `words` the operator text, the hints for
//! a failed machine check included.

use std::io::{self, IsTerminal};
use std::os::fd::{AsFd as _, AsRawFd as _};
use std::os::unix::fs::MetadataExt as _;

use shepr_config::MachineConfig;
use shepr_launch::restart::{RestartDecision, RestartResult};
use shepr_launch::status::RuntimeStatus;

mod words;
use words::{local_notice, local_offer, prompt_notice, result_notices};

/// Admission may create managed configs. Keep those owners through the
/// prompt pass and return them to the client, including on a headless launch.
pub(crate) fn run(
    config: &shepr_config::ValidatedClientConfig,
) -> io::Result<Vec<shepr_remote::MachineSshConnector>> {
    admit_then_prompt(config, |connectors| prompt(connectors, config.paths()))
}

fn admit_then_prompt(
    config: &shepr_config::ValidatedClientConfig,
    prompt: impl FnOnce(&mut [shepr_remote::MachineSshConnector]),
) -> io::Result<Vec<shepr_remote::MachineSshConnector>> {
    let mut connectors = shepr_client::admitted_connectors(config)?;
    prompt(&mut connectors);
    Ok(connectors)
}

/// SSH asks on the controlling terminal. Only offer prompts when we are
/// in its foreground and the question and answer use the same device node.
/// Reject aliases conservatively if we cannot establish that identity.
fn prompt_terminal() -> Option<()> {
    let input = io::stdin();
    let output = io::stderr();
    if !input.is_terminal() || !output.is_terminal() {
        return None;
    }
    let pid = shepr_platform::Pid::new(std::process::id())?;
    let stat = shepr_platform::ProcStat::read(pid).ok()?;
    if stat.foreground_group != Some(stat.process_group) {
        return None;
    }
    let identity = |fd: std::os::fd::BorrowedFd<'_>| {
        let file = std::fs::File::from(fd.try_clone_to_owned().ok()?);
        let metadata = file.metadata().ok()?;
        Some((metadata.dev(), metadata.ino(), metadata.rdev()))
    };
    let stdin = identity(input.as_fd())?;
    let stderr = identity(output.as_fd())?;
    shared_terminal(stat.tty_nr, stdin, stderr).then_some(())
}

fn shared_terminal(tty: i32, input: (u64, u64, u64), output: (u64, u64, u64)) -> bool {
    // Linux reports the controlling device number as a signed field.
    tty != 0 && input == output && input.2 == u64::from(tty.cast_unsigned())
}

/// Authenticates the machines that need it, then offers to restart a running
/// local server of another build. Every question needs a terminal; without one
/// nothing is asked and nothing is stopped.
///
/// Unreachable machines are not an error here: the client shows them offline
/// and keeps retrying. Host keys are never accepted; a machine whose key is
/// unknown or changed is named so the operator can fix it. A local server left
/// running is reported by the launch that follows.
fn prompt(connectors: &mut [shepr_remote::MachineSshConnector], paths: &shepr_paths::AppPaths) {
    let can_prompt = prompt_terminal().is_some();
    let mut before_authentication = |machine: &MachineConfig| {
        crate::cli::print_notice(&prompt_notice(machine));
    };
    let authentication_prompt: Option<&mut dyn FnMut(&MachineConfig)> = if can_prompt {
        Some(&mut before_authentication)
    } else {
        None
    };
    let outcomes = shepr_remote::run_machine_preflight(connectors, authentication_prompt);

    let mut decide_local = |status: &RuntimeStatus| {
        match confirm(&local_offer(status)) {
            Ok(RestartDecision::Restart) => {
                crate::cli::print_notice(&"shepr: stopping the local server.");
                RestartDecision::Restart
            }
            Ok(RestartDecision::Keep) => RestartDecision::Keep,
            Err(error) => {
                // The restart owner only needs consent. Report the failure
                // here before mapping it to the safe decision.
                crate::cli::print_notice(&format_args!(
                    "shepr: restart prompt failed: {error}. Keeping the local server."
                ));
                RestartDecision::Keep
            }
        }
    };
    let local_decision: Option<&mut dyn FnMut(&RuntimeStatus) -> RestartDecision> = if can_prompt {
        Some(&mut decide_local)
    } else {
        None
    };
    let local = shepr_client::offer_local_restart(
        paths,
        |notice| crate::cli::print_notice(&notice),
        local_decision,
    );
    if matches!(local, RestartResult::NoTerminal) {
        crate::cli::print_notice(
            &"shepr: no shared foreground terminal for restart. Keeping the local server.",
        );
    }
    for notice in local_notice(&local)
        .into_iter()
        .chain(result_notices(&outcomes, can_prompt))
    {
        crate::cli::print_notice(&notice);
    }
}

fn confirm(question: &str) -> io::Result<RestartDecision> {
    crate::cli::write_output(io::stderr().lock(), format_args!("{question}"))?;
    let stdin = io::stdin();
    read_answer_line(|byte| shepr_platform::read_fd(stdin.as_raw_fd(), byte))
}

/// Single-byte reads leave type-ahead for the client's raw-fd input loop.
/// Drain an oversized line through its newline, never accepting a prefix.
/// EOF cannot complete consent, even if the bytes so far spell "yes".
fn read_answer_line(
    mut read: impl FnMut(&mut [u8]) -> io::Result<usize>,
) -> io::Result<RestartDecision> {
    let mut answer = [0_u8; shepr_launch::limits::RESTART_ANSWER_BYTES];
    let mut len = 0;
    let mut byte = [0_u8; 1];
    loop {
        match read(&mut byte) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => {
                if let Some(slot) = answer.get_mut(len) {
                    *slot = byte[0];
                    len += 1;
                } else {
                    len = answer.len() + 1;
                }
            }
        }
    }
    let line = answer
        .get(..len)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "restart answer too long"))?;
    let line = std::str::from_utf8(line).map_err(io::Error::other)?;
    Ok(if is_yes(line) {
        RestartDecision::Restart
    } else {
        RestartDecision::Keep
    })
}

fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use super::words::*;
    use super::*;
    use shepr_config::SshTarget;
    use shepr_launch::{EndpointFailure, SshFailureClass};
    use shepr_remote::machine::MachineLabel;
    use shepr_remote::{MachineCheck, PreflightOutcome};
    use shepr_test_fixtures::ValidatedClientConfigFixture;

    fn machine(label: &str) -> MachineConfig {
        MachineConfig {
            label: MachineLabel::parse(label).expect("test precondition"),
            ssh: shepr_config::SshTarget::parse(format!("{label}.example"))
                .expect("test precondition"),
            palette: shepr_config::DEFAULT_LOCAL_HUE,
        }
    }

    #[test]
    fn an_impossible_control_socket_path_refuses_launch_before_any_prompt() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;

        let _env = crate::test_support::IsolatedEnv::new();
        let scratch = crate::test_support::ScratchDir::new("preflight-connector-admission");
        let scratch = scratch.socket_root();
        // The server socket fits at the longest permitted Linux socket path, but SSH's
        // control socket staging path needs more room below the runtime directory.
        let server_socket_tail = "/runtime/shepr.sock";
        let scratch_len = scratch.as_os_str().as_bytes().len();
        let root_len = shepr_core::socket_path::UNIX_SOCKET_PATH_MAX - server_socket_tail.len();
        let padding = root_len
            .checked_sub(scratch_len + 1)
            .filter(|padding| *padding > 0)
            .expect("scratch directory leaves room for a root component");
        let root = scratch.join("x".repeat(padding));
        std::fs::create_dir_all(root.join("runtime")).expect("test runtime directory");
        for directory in [root.clone(), root.join("runtime")] {
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
                .expect("test private runtime directory");
        }
        let paths = shepr_paths::AppPaths::rooted_at(&root, None, None)
            .expect("the server socket path fits");
        let config = shepr_config::ValidatedClientConfig::test_from_config_with_paths(
            shepr_config::ClientConfig {
                machines: vec![machine("remote")],
                ..Default::default()
            },
            None,
            paths.clone(),
        );

        let Err(error) = admit_then_prompt(&config, |_| {
            panic!("neither authentication nor local restart may be offered");
        }) else {
            panic!("the SSH control socket path cannot fit");
        };
        assert!(
            error.to_string().contains("shorten XDG_RUNTIME_DIR"),
            "{error}"
        );
    }

    fn outcome(
        machine: &MachineConfig,
        check: MachineCheck,
        authentication: Option<Result<(), shepr_remote::AuthenticationError>>,
    ) -> PreflightOutcome {
        PreflightOutcome {
            machine: machine.clone(),
            check,
            authentication,
        }
    }

    fn ssh_failure(class: SshFailureClass, message: &str) -> EndpointFailure {
        EndpointFailure::ssh(class, message)
    }

    #[test]
    fn the_prompt_notice_names_the_machine_and_its_target() {
        let notice = prompt_notice(&machine("build"));
        assert!(notice.contains("build"), "{notice}");
        assert!(notice.contains("build.example"), "{notice}");
    }

    #[test]
    fn only_what_the_operator_can_act_on_is_reported() {
        let machines = [
            machine("ready"),
            machine("offline"),
            machine("authenticated"),
            machine("refused"),
            machine("hostkey"),
            machine("incompatible"),
        ];
        let outcomes = [
            outcome(&machines[0], MachineCheck::Ready, None),
            outcome(
                &machines[1],
                MachineCheck::Offline(ssh_failure(SshFailureClass::Link, "Connection refused")),
                None,
            ),
            // The check that followed the prompt found the machine fine.
            outcome(&machines[2], MachineCheck::Ready, Some(Ok(()))),
            outcome(
                &machines[3],
                MachineCheck::NeedsAuthentication(ssh_failure(
                    SshFailureClass::AuthenticationPending,
                    "SSH command timed out",
                )),
                Some(Err(shepr_remote::AuthenticationError::Exited(
                    std::os::unix::process::ExitStatusExt::from_raw(255 << 8),
                ))),
            ),
            outcome(
                &machines[4],
                MachineCheck::HostKey(ssh_failure(
                    SshFailureClass::HostKey,
                    "Host key verification failed.",
                )),
                None,
            ),
            outcome(
                &machines[5],
                MachineCheck::Incompatible(EndpointFailure::incompatible("another build")),
                None,
            ),
        ];
        let notices = result_notices(&outcomes, true);
        assert_eq!(notices.len(), 3, "{notices:?}");
        assert!(notices[0].contains("refused") && notices[0].contains("failed"));
        assert!(notices[0].contains("will not retry it automatically"));
        assert!(notices[1].contains("hostkey") && notices[1].contains("known_hosts"));
        assert!(
            notices[2].contains("incompatible") && notices[2].contains("another build"),
            "a machine of another build is no longer attached to in silence: {notices:?}"
        );
    }

    #[test]
    fn ssh_process_failures_are_reported_with_configuration_guidance() {
        let machines = [machine("config"), machine("closed")];
        let outcomes = [
            outcome(
                &machines[0],
                MachineCheck::Failed(ssh_failure(
                    SshFailureClass::Configuration,
                    "/home/u/.ssh/config: line 12: Bad configuration option: hostkeyalgorithms",
                )),
                None,
            ),
            outcome(
                &machines[1],
                MachineCheck::Failed(ssh_failure(
                    SshFailureClass::RemoteRejected,
                    "Connection closed by host port 22",
                )),
                None,
            ),
        ];

        let notices = result_notices(&outcomes, true);
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(
            notices[0].contains("Bad configuration option"),
            "{notices:?}"
        );
        assert!(
            notices[0].contains("local SSH configuration"),
            "{notices:?}"
        );
        assert!(notices[0].contains("needs attention"), "{notices:?}");
        assert!(
            notices[1].contains("Connection closed by host"),
            "{notices:?}"
        );
        assert!(notices[1].contains("needs attention"), "{notices:?}");
    }

    #[test]
    fn hints_follow_the_typed_cause_and_name_the_configured_target() {
        let target = SshTarget::parse("host name").expect("test precondition");
        for message in [
            "Host key verification failed.",
            "REMOTE HOST IDENTIFICATION HAS CHANGED!",
        ] {
            let hints =
                machine_failure_hints(&ssh_failure(SshFailureClass::HostKey, message), &target);
            assert_eq!(hints.len(), 1, "{message}");
            assert!(hints[0].contains("known_hosts"), "{hints:?}");
        }

        for message in [
            "remote platform detection failed: user@host: Permission denied (publickey).",
            "remote server status failed: user@host: Permission denied (keyboard-interactive).",
            "SIGN_AND_SEND_PUBKEY: SIGNING FAILED for ED25519 from agent: agent refused operation",
        ] {
            let hints = machine_failure_hints(
                &ssh_failure(SshFailureClass::Authentication, message),
                &target,
            );
            assert_eq!(hints.len(), 2, "{message}");
            assert!(
                hints[0].contains("`ssh 'host name'`"),
                "the target is quoted: {hints:?}"
            );
            assert!(hints[1].contains("ssh-add"), "{hints:?}");
        }

        let configuration = machine_failure_hints(
            &ssh_failure(
                SshFailureClass::Configuration,
                "Bad owner or permissions on /home/u/.ssh/config",
            ),
            &target,
        );
        assert!(
            configuration[0].contains("local SSH configuration"),
            "{configuration:?}"
        );

        // A host-key refusal named alongside a denied key is a host-key failure.
        let both = machine_failure_hints(
            &ssh_failure(
                SshFailureClass::HostKey,
                "Permission denied (publickey). Host key verification failed.",
            ),
            &target,
        );
        assert!(
            both.iter().all(|hint| !hint.contains("ssh-add")),
            "{both:?}"
        );

        for failure in [
            EndpointFailure::unclassified("server closed connection"),
            EndpointFailure::incompatible("remote platform detection failed: unsupported platform"),
            EndpointFailure::from_error(&io::Error::from(io::ErrorKind::TimedOut)),
        ] {
            assert!(
                machine_failure_hints(&failure, &target).is_empty(),
                "{failure}"
            );
        }
    }

    #[test]
    fn a_machine_still_refused_after_authenticating_is_named() {
        let machines = [machine("build")];
        let outcomes = [outcome(
            &machines[0],
            MachineCheck::NeedsAuthentication(ssh_failure(
                SshFailureClass::Authentication,
                "Permission denied (publickey)",
            )),
            Some(Ok(())),
        )];
        let notices = result_notices(&outcomes, true);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("still refuses"), "{notices:?}");
    }

    #[test]
    fn a_machine_needing_authentication_without_a_terminal_is_named() {
        let machines = [machine("build")];
        let outcomes = [outcome(
            &machines[0],
            MachineCheck::NeedsAuthentication(ssh_failure(
                SshFailureClass::Authentication,
                "Permission denied (publickey)",
            )),
            None,
        )];
        assert!(result_notices(&outcomes, true).is_empty());
        let notices = result_notices(&outcomes, false);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("no terminal"), "{notices:?}");
    }

    #[test]
    fn local_restart_identity_controls_are_rejected_before_the_offer() {
        for (build_id, boot_id) in [
            ("build\u{1b}[2J", "17-23"),
            ("0123456789abcdef", "boot\nforged"),
        ] {
            let value = serde_json::json!({
                "id": "status",
                "result": {
                    "type": "pong", "version": "1.0", "build_id": build_id,
                    "boot_id": boot_id, "starting": false, "stopping": false,
                },
            });
            assert!(serde_json::from_value::<shepr_api::schema::SuccessResponse>(value).is_err());
        }
    }

    #[test]
    fn prompts_require_the_same_node_and_a_controlling_device() {
        let terminal = (2, 3, 34817);
        assert!(shared_terminal(34817, terminal, terminal));
        assert!(!shared_terminal(0, terminal, terminal));
        assert!(!shared_terminal(34818, terminal, terminal));
        assert!(!shared_terminal(34817, terminal, (4, 3, 34817)));
    }

    #[test]
    fn consent_reads_only_through_the_answer_newline() {
        use std::io::Read as _;

        let mut input = io::Cursor::new(b"yes\nkeys typed ahead".as_slice());
        let mut interrupted = false;
        let answer = read_answer_line(|buffer| {
            if input.position() == 1 && !interrupted {
                interrupted = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            input.read(buffer)
        })
        .expect("reading resumes after interruption");

        assert!(interrupted);
        assert_eq!(answer, RestartDecision::Restart);
        assert_eq!(input.position(), 4, "bytes after the answer stay unread");
    }

    #[test]
    fn an_oversized_yes_is_drained_without_consuming_type_ahead() {
        use std::io::Read as _;

        let line = format!("yes{}\nkeys", " ".repeat(8192));
        let mut input = line.as_bytes();
        let error = read_answer_line(|buffer| input.read(buffer)).expect_err("too long");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(input, b"keys");
    }

    #[test]
    fn a_failed_or_incomplete_answer_is_distinct_from_no() {
        use std::io::Read as _;

        let mut input = b"no\nyes".as_slice();
        assert_eq!(
            read_answer_line(|buffer| input.read(buffer)).expect("complete answer"),
            RestartDecision::Keep
        );
        let eof = read_answer_line(|buffer| input.read(buffer)).expect_err("partial answer");
        assert_eq!(eof.kind(), io::ErrorKind::UnexpectedEof);
        let error = read_answer_line(|_| Err(io::ErrorKind::BrokenPipe.into()))
            .expect_err("read error");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn only_an_explicit_yes_consents() {
        for yes in ["y", "Y", "yes", " YES \n"] {
            assert!(is_yes(yes), "{yes:?}");
        }
        for no in ["", "\n", "n", "no", "yep", "ok", "y n"] {
            assert!(!is_yes(no), "{no:?}");
        }
    }
}
