//! Shared admission and local restart policy. The host owns prompts and
//! notices. Remote authentication uses shepr_remote's startup preflight.
use shepr_launch::local_server::LaunchError;
use shepr_launch::restart::{RestartDecision, RestartResult, StopOutcome};
use shepr_launch::status::RuntimeStatus;
use shepr_launch::stop::ServerStopError;
use std::io;

/// Checks deterministic SSH connector setup before startup preflight can prompt for
/// authentication or offer to stop the local server. `MachineSshConnector` keeps transient
/// setup failures retryable; only its launch-fatal classification refuses this launch.
/// Windows can attach with these connectors directly. The TUI discards them
/// before prompting, then attaches with the probes retained by SSH preflight.
pub fn admitted_connectors(
    config: &shepr_config::ValidatedClientConfig,
) -> io::Result<Vec<shepr_remote::MachineSshConnector>> {
    let connectors =
        crate::endpoint::EndpointSupervisors::fresh_connectors(config.paths(), config.machines());
    for connector in &connectors {
        if let Some(error) = connector.launch_fatal_setup_error() {
            return Err(error);
        }
    }
    Ok(connectors)
}

/// After authentication, ask about a different local build before ensure_local.
/// No decision callback means no consent. Every stop names the observed boot.
pub fn offer_local_restart(
    paths: &shepr_paths::AppPaths,
    mut notice: impl FnMut(&str),
    decide: Option<&mut dyn FnMut(&RuntimeStatus) -> RestartDecision>,
) -> RestartResult {
    restart_local(
        || local_server_status(paths, &mut notice),
        |boot_id| shepr_launch::stop::stop_for_startup_restart(paths, boot_id),
        decide,
    )
}

/// The status of a running local server of any build, when this client can
/// start its replacement. A socket override names an existing server but is
/// not an address this client can launch for, so it gets no restart offer. A
/// server that cannot be read is an error, which the host reports from the
/// offer's result.
fn local_server_status(
    paths: &shepr_paths::AppPaths,
    notice: &mut impl FnMut(&str),
) -> Result<Option<RuntimeStatus>, LaunchError> {
    if !paths.server_address().is_runtime_address() {
        return Ok(None);
    }
    let announce_wait = || {
        notice("shepr: the local server is starting; waiting for it to be ready.");
    };
    shepr_launch::local_server::running_server_status(paths, announce_wait).inspect_err(|error| {
        shepr_platform::structured_log!(WARN, event = launch.restart_offer, outcome = Unavailable, socket = %paths.server_address().socket().display(), error_kind = ?error.kind(), %error, "no restart offer: cannot read the local server");
    })
}

/// Offers to restart the local server when it is a different build.
///
/// `probe` reads the running server's status (`Ok(None)` when nothing answers),
/// `stop` stops the instance with the given boot identity and no other, and
/// `decide` is the operator's consent when present. A stop that
/// finds a different boot has met a new occupant: the server is probed again,
/// and a still-different one is offered again, up to the local offer limit.
fn restart_local(
    mut probe: impl FnMut() -> Result<Option<RuntimeStatus>, LaunchError>,
    mut stop: impl FnMut(&shepr_protocol::BootId) -> Result<(), ServerStopError>,
    decide: Option<&mut dyn FnMut(&RuntimeStatus) -> RestartDecision>,
) -> RestartResult {
    RestartResult::offer(
        decide,
        &mut probe,
        |status| !status.build_id.is_this_build(),
        |status| match stop(&status.boot_id) {
            Ok(()) => Ok(StopOutcome::Stopped),
            Err(ServerStopError::NotRunning { .. }) => Ok(StopOutcome::NoServer),
            Err(error) if error.is_boot_mismatch() => Ok(StopOutcome::BootChanged),
            Err(error) => Err(error),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_launch::guidance::{local_notice, local_offer};
    #[test]
    fn the_local_offer_says_what_a_restart_ends_and_what_is_restored() {
        let offer = local_offer(&status("ffffffffffffffff", "17-23"));
        assert!(offer.contains("different build"), "{offer}");
        assert!(offer.contains("ends every pane process"), "{offer}");
        assert!(offer.contains("saved layout is restored"), "{offer}");
        for choice in ["fresh shells", "Resume", "New shell", "Close pane"] {
            assert!(offer.contains(choice), "{offer}");
        }
        assert!(offer.contains("[y/N]"), "the default is to keep: {offer}");
    }

    #[test]
    fn local_restart_probe_waits_for_a_starting_server_to_become_running() {
        use shepr_test_support::IsolatedEnv;
        use std::io::{BufRead as _, Write as _};
        use std::os::unix::net::UnixListener;

        let _env = IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve().expect("isolated paths resolve");
        shepr_platform::create_private_runtime_directory(paths.runtime_dir())
            .expect("runtime directory");
        let socket = paths.server_address().socket().to_path_buf();
        let listener = UnixListener::bind(&socket).expect("bind server socket");
        let expected_build = other_build().to_owned();
        let server = std::thread::spawn(move || {
            for starting in [true, false] {
                loop {
                    let (mut stream, _) = listener.accept().expect("accept probe");
                    let mut line = String::new();
                    let mut reader =
                        std::io::BufReader::new(stream.try_clone().expect("clone status stream"));
                    reader.read_line(&mut line).expect("read status request");
                    // The liveness check connects and closes before the ping.
                    if line.is_empty() {
                        continue;
                    }
                    let request: serde_json::Value =
                        serde_json::from_str(&line).expect("status request JSON");
                    let response = serde_json::json!({
                        "id": request["id"],
                        "result": {
                            "type": "pong",
                            "version": "0.1.0-test",
                            "build_id": expected_build.as_str(),
                            "boot_id": "17-23",
                            "stopping": false,
                            "starting": starting,
                        },
                    });
                    writeln!(stream, "{response}").expect("write status response");
                    break;
                }
            }
        });

        let status = local_server_status(&paths, &mut |_| {})
            .expect("the probe succeeds")
            .expect("starting server settles to a running status");
        server.join().expect("fake server thread");
        assert_eq!(status.build_id.to_string(), other_build());
        assert_eq!(
            status.lifecycle,
            shepr_launch::status::RuntimeLifecycle::Running
        );
    }

    fn status(build_id: &str, boot_id: &str) -> RuntimeStatus {
        RuntimeStatus {
            version: "0.0.0-test".into(),
            build_id: build_id.parse().expect("build identity"),
            boot_id: boot_id.parse().expect("boot identity"),
            lifecycle: shepr_launch::status::RuntimeLifecycle::Running,
        }
    }

    use shepr_test_fixtures::other_build_id as other_build;

    fn boot_mismatch() -> ServerStopError {
        ServerStopError::BootMismatch {
            expected_boot_id: "1-1".parse().expect("boot identity"),
            detail: "it is boot 2-2".into(),
        }
    }

    /// Drives `restart_local` with a scripted sequence of probe answers and stop
    /// results, recording every question and stop.
    struct LocalScript {
        probes: Vec<Option<RuntimeStatus>>,
        stops: Vec<Result<(), ServerStopError>>,
        answers: Vec<bool>,
        asked: Vec<String>,
        stopped: Vec<String>,
    }

    impl LocalScript {
        fn new(
            probes: Vec<Option<RuntimeStatus>>,
            stops: Vec<Result<(), ServerStopError>>,
            answers: Vec<bool>,
        ) -> Self {
            Self {
                probes,
                stops,
                answers,
                asked: Vec::new(),
                stopped: Vec::new(),
            }
        }

        fn run(&mut self, can_prompt: bool) -> RestartResult {
            let probes = std::cell::RefCell::new(std::mem::take(&mut self.probes));
            let stops = std::cell::RefCell::new(std::mem::take(&mut self.stops));
            let answers = std::cell::RefCell::new(std::mem::take(&mut self.answers));
            let asked = std::cell::RefCell::new(Vec::new());
            let stopped = std::cell::RefCell::new(Vec::new());
            let result = {
                let mut decide = |status: &RuntimeStatus| {
                    asked.borrow_mut().push(status.boot_id.to_string());
                    if answers.borrow_mut().remove(0) {
                        RestartDecision::Restart
                    } else {
                        RestartDecision::Keep
                    }
                };
                let prompt: Option<&mut dyn FnMut(&RuntimeStatus) -> RestartDecision> =
                    if can_prompt { Some(&mut decide) } else { None };
                restart_local(
                    || {
                        let mut probes = probes.borrow_mut();
                        Ok(if probes.is_empty() {
                            None
                        } else {
                            probes.remove(0)
                        })
                    },
                    |boot| {
                        stopped.borrow_mut().push(boot.to_string());
                        stops.borrow_mut().remove(0)
                    },
                    prompt,
                )
            };
            self.asked = asked.into_inner();
            self.stopped = stopped.into_inner();
            result
        }
    }

    #[test]
    fn a_local_server_of_this_build_or_none_needs_no_restart() {
        for probe in [None, Some(status(shepr_protocol::BUILD_ID, "1-1"))] {
            let mut script = LocalScript::new(vec![probe], vec![], vec![]);
            assert!(matches!(script.run(true), RestartResult::NotNeeded));
            assert!(script.asked.is_empty());
        }
    }

    #[test]
    fn a_local_different_build_is_restarted_with_consent() {
        let mut script = LocalScript::new(
            vec![Some(status(other_build(), "1-1"))],
            vec![Ok(())],
            vec![true],
        );
        assert!(matches!(script.run(true), RestartResult::Stopped));
        assert_eq!(script.asked, ["1-1"]);
        // The stop names the boot that was observed.
        assert_eq!(script.stopped, ["1-1"]);
    }

    #[test]
    fn a_refused_local_offer_stops_nothing() {
        let mut script = LocalScript::new(
            vec![Some(status(other_build(), "1-1"))],
            vec![],
            vec![false],
        );
        assert!(matches!(script.run(true), RestartResult::Declined));
        assert!(script.stopped.is_empty());
    }

    #[test]
    fn without_a_terminal_the_local_server_is_left_alone_unasked() {
        let mut script = LocalScript::new(vec![Some(status(other_build(), "1-1"))], vec![], vec![]);
        assert!(matches!(script.run(false), RestartResult::NoTerminal));
        assert!(script.asked.is_empty());
        assert!(script.stopped.is_empty());
    }

    #[test]
    fn a_replaced_local_occupant_is_rediscovered_and_offered_again() {
        let mut script = LocalScript::new(
            vec![
                Some(status(other_build(), "1-1")),
                Some(status(other_build(), "2-2")),
            ],
            vec![Err(boot_mismatch()), Ok(())],
            vec![true, true],
        );
        assert!(matches!(script.run(true), RestartResult::Stopped));
        assert_eq!(script.asked, ["1-1", "2-2"]);
        assert_eq!(script.stopped, ["1-1", "2-2"]);
    }

    #[test]
    fn a_local_occupant_that_no_longer_needs_a_restart_ends_the_offer() {
        for after in [None, Some(status(shepr_protocol::BUILD_ID, "2-2"))] {
            let expected = if after.is_none() {
                RestartResult::NoServer
            } else {
                RestartResult::OccupantChanged
            };
            let mut script = LocalScript::new(
                vec![Some(status(other_build(), "1-1")), after],
                vec![Err(boot_mismatch())],
                vec![true],
            );
            assert_eq!(
                std::mem::discriminant(&script.run(true)),
                std::mem::discriminant(&expected)
            );
            assert_eq!(script.stopped, ["1-1"]);
        }
    }

    #[test]
    fn a_probe_error_after_a_boot_change_claims_neither_a_stop_nor_a_start() {
        let mut probes = vec![
            Err(LaunchError::Unresponsive {
                message: "the server does not answer".into(),
            }),
            Ok(Some(status(other_build(), "1-1"))),
        ];
        let result = restart_local(
            || probes.pop().expect("two probes"),
            |_| Err(boot_mismatch()),
            Some(&mut |_| RestartDecision::Restart),
        );
        assert!(matches!(
            result,
            RestartResult::ObservationFailed(LaunchError::Unresponsive { .. })
        ));
        let notice = local_notice(&result).expect("a notice");
        assert!(notice.contains("could not check"), "{notice}");
        assert!(notice.contains("the server does not answer"), "{notice}");
        assert!(!notice.contains("stopped"), "{notice}");
        assert!(!notice.contains("starts now"), "{notice}");
        assert!(probes.is_empty());
    }

    #[test]
    fn a_local_server_that_keeps_changing_is_offered_a_bounded_number_of_times() {
        let mut script = LocalScript::new(
            vec![
                Some(status(other_build(), "1-1")),
                Some(status(other_build(), "2-2")),
                Some(status(other_build(), "3-3")),
            ],
            vec![Err(boot_mismatch()), Err(boot_mismatch())],
            vec![true, true],
        );
        assert!(matches!(script.run(true), RestartResult::OccupantChanged));
        assert_eq!(script.asked.len(), shepr_launch::limits::MAX_RESTART_OFFERS);
    }

    #[test]
    fn a_local_server_gone_before_its_stop_is_no_server_not_a_new_occupant() {
        let mut script = LocalScript::new(
            vec![Some(status(other_build(), "1-1"))],
            vec![Err(ServerStopError::NotRunning {
                path: "/run/shepr/server.sock".into(),
                source: std::io::Error::from(std::io::ErrorKind::NotFound),
            })],
            vec![true],
        );
        assert!(matches!(script.run(true), RestartResult::NoServer));
        assert_eq!(script.stopped, ["1-1"]);
        let notice = local_notice(&RestartResult::NoServer).expect("a notice");
        assert!(notice.contains("already stopped"), "{notice}");
    }

    #[test]
    fn a_failed_local_stop_is_reported_with_its_reason() {
        let mut script = LocalScript::new(
            vec![Some(status(other_build(), "1-1"))],
            vec![Err(ServerStopError::Protocol("refused".into()))],
            vec![true],
        );
        assert!(
            matches!(script.run(true), RestartResult::Failed(ServerStopError::Protocol(detail)) if detail == "refused")
        );
        let notice = local_notice(&RestartResult::Failed(ServerStopError::Protocol(
            "refused".into(),
        )))
        .expect("a notice");
        assert!(notice.contains("refused"), "{notice}");
    }

    /// A stop whose server reported a failed final save, and was then
    /// replaced, is a failure the operator must hear about (the observed
    /// boot's layout may be unsaved), not a new occupant to offer again.
    #[test]
    fn a_failed_final_save_before_a_new_occupant_fails_the_offer() {
        let mut script = LocalScript::new(
            vec![
                Some(status(other_build(), "1-1")),
                Some(status(other_build(), "2-2")),
            ],
            vec![Err(ServerStopError::FinalSaveFailed {
                message: "data directory is read-only".into(),
                stop_error: Some(Box::new(boot_mismatch())),
            })],
            vec![true, true],
        );
        let result = script.run(true);
        assert!(
            matches!(
                result,
                RestartResult::Failed(ServerStopError::FinalSaveFailed { .. })
            ),
            "{:?}",
            local_notice(&result)
        );
        assert_eq!(script.asked, ["1-1"], "the new occupant is not offered");
        assert_eq!(script.stopped, ["1-1"]);
        let notice = local_notice(&result).expect("a notice");
        assert!(notice.contains("data directory is read-only"), "{notice}");
    }

    #[test]
    fn the_local_notices_leave_kept_servers_to_the_launch() {
        for kept in [
            RestartResult::NotNeeded,
            RestartResult::NoTerminal,
            RestartResult::Declined,
        ] {
            assert_eq!(local_notice(&kept), None);
        }
        assert!(local_notice(&RestartResult::Stopped).is_some());
        assert!(local_notice(&RestartResult::OccupantChanged).is_some());
    }
}
