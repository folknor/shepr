//! Full discovery of a configured machine's remote executable, resumed across attempts.

use super::*;
use crate::failure::{
    FailureEvidence, REMAPPED_REMOTE_255_EXIT_CODE, SSH_OWN_FAILURE_EXIT_CODE,
    SshFailureDiagnostic, attempt_deadline_passed,
};
use shepr_launch::{EndpointFailure, SshFailureClass};
use std::sync::OnceLock;

fn is_remote_candidate_mismatch(error: &io::Error) -> bool {
    failure_evidence(error) == FailureEvidence::CandidateMismatch
}

fn path_lookup_result(output: &Output) -> io::Result<Option<RemoteExecutable>> {
    let mut rejected_candidate = None;
    path_lookup_result_with_rejected_candidate(output, &mut rejected_candidate)
}

fn remote_executables_from_path_discovery(stdout: &str) -> Vec<RemoteExecutable> {
    let mut rejected_candidate = None;
    remote_executables_from_path_discovery_with_rejected_candidate(stdout, &mut rejected_candidate)
}

fn remote_executable_from_path_discovery(stdout: &str) -> Option<RemoteExecutable> {
    let mut rejected_candidate = None;
    remote_executable_from_path_discovery_with_rejected_candidate(stdout, &mut rejected_candidate)
}

fn executable(path: &'static str) -> RemoteExecutable {
    RemoteExecutable::parse(path).expect("test precondition")
}

fn build_target() -> &'static SshTarget {
    static TARGET: OnceLock<SshTarget> = OnceLock::new();
    TARGET.get_or_init(|| SshTarget::parse("build").expect("test precondition"))
}

/// A remote host reached through fake round trips. `fail_at` names the call (counted
/// from zero over this fake's whole life) that times out, as an attempt deadline would.
struct FakeHost {
    account_shell: Option<&'static str>,
    known: Vec<&'static str>,
    matching: &'static str,
    calls: Vec<String>,
    fail_at: Vec<usize>,
    /// Calls that fail with an error other than a link failure.
    fail_other_at: Vec<usize>,
    fail_authentication_wait_at: Vec<usize>,
    fail_host_key_at: Vec<usize>,
}

impl FakeHost {
    fn new(
        account_shell: Option<&'static str>,
        known: Vec<&'static str>,
        matching: &'static str,
    ) -> Self {
        Self {
            account_shell,
            known,
            matching,
            calls: Vec::new(),
            fail_at: Vec::new(),
            fail_other_at: Vec::new(),
            fail_authentication_wait_at: Vec::new(),
            fail_host_key_at: Vec::new(),
        }
    }

    fn call(&mut self, name: String) -> io::Result<()> {
        let index = self.calls.len();
        self.calls.push(name);
        if self.fail_at.contains(&index) {
            return Err(attempt_deadline_passed());
        }
        if self.fail_authentication_wait_at.contains(&index) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                SshFailureDiagnostic::authentication_wait_timeout(),
            ));
        }
        if self.fail_host_key_at.contains(&index) {
            return Err(io::Error::other(SshFailureDiagnostic::from_ssh_output(
                Some(SSH_OWN_FAILURE_EXIT_CODE),
                "Host key verification failed",
            )));
        }
        if self.fail_other_at.contains(&index) {
            return Err(io::Error::other(
                "remote binary discovery failed: exit status: 1",
            ));
        }
        Ok(())
    }
}

impl DiscoverySteps for FakeHost {
    fn path_via_account_shell(&mut self) -> io::Result<Option<RemoteExecutable>> {
        self.call("account-shell".into())?;
        Ok(self.account_shell.map(executable))
    }

    fn known_locations(&mut self) -> io::Result<Vec<RemoteExecutable>> {
        self.call("known".into())?;
        Ok(self.known.iter().map(|path| executable(path)).collect())
    }

    fn matches(&mut self, candidate: &RemoteExecutable) -> io::Result<bool> {
        self.call(format!("probe {}", candidate.as_str()))?;
        Ok(candidate.as_str() == self.matching)
    }

    fn target(&self) -> &SshTarget {
        build_target()
    }
}

#[test]
fn uninterrupted_discovery_runs_each_round_trip_once() {
    let mut host = FakeHost::new(
        Some("/usr/bin/shepr"),
        vec!["/home/u/.cargo/bin/shepr", "/usr/bin/shepr"],
        "/home/u/.cargo/bin/shepr",
    );
    let found = DiscoveryProgress::default()
        .advance(&mut host)
        .expect("a matching candidate is found");
    assert_eq!(found.as_str(), "/home/u/.cargo/bin/shepr");
    // The account-shell environment supplied the path, and its duplicate from
    // the known locations is probed once.
    assert_eq!(
        host.calls,
        [
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr"
        ]
    );
}

#[test]
fn a_timed_out_attempt_resumes_at_the_round_trip_it_did_not_finish() {
    let mut host = FakeHost::new(
        None,
        vec!["/home/u/.cargo/bin/shepr", "/home/u/.local/bin/shepr"],
        "/home/u/.local/bin/shepr",
    );
    // The first candidate probe runs out of time and resumes without repeating
    // the completed PATH and known-location round trips.
    host.fail_at = vec![2];
    let mut progress = DiscoveryProgress::default();
    let mut attempts = 0;
    let found = loop {
        attempts += 1;
        assert!(attempts <= 4, "discovery must finish: {:?}", host.calls);
        match progress.advance(&mut host) {
            Ok(found) => break found,
            Err(error) => {
                assert_eq!(error.kind(), io::ErrorKind::TimedOut);
                assert!(progress.has_progress());
            }
        }
    };
    assert_eq!(found.as_str(), "/home/u/.local/bin/shepr");
    // Nothing that completed ran again; only the interrupted round trip repeats.
    assert_eq!(
        host.calls,
        [
            "account-shell",
            "known",
            "probe /home/u/.cargo/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
            "probe /home/u/.local/bin/shepr",
        ]
    );
}

#[test]
fn a_first_round_trip_that_times_out_leaves_no_progress() {
    let mut host = FakeHost::new(Some("/usr/bin/shepr"), Vec::new(), "/usr/bin/shepr");
    host.fail_at = vec![0];
    let mut progress = DiscoveryProgress::default();
    assert!(progress.advance(&mut host).is_err());
    assert!(!progress.has_progress());
    assert_eq!(
        progress
            .advance(&mut host)
            .expect("second attempt")
            .as_str(),
        "/usr/bin/shepr"
    );
}

#[test]
fn progress_survives_retryable_failures_and_restarts_for_untrusted_targets() {
    let host = || {
        FakeHost::new(
            Some("/usr/bin/shepr"),
            vec!["/home/u/.cargo/bin/shepr"],
            "/home/u/.cargo/bin/shepr",
        )
    };

    // The second probe times out: the next attempt resumes at that probe.
    let mut timed_out = host();
    timed_out.fail_at = vec![3];
    let mut progress = DiscoveryProgress::default();
    let error = progress
        .advance(&mut timed_out)
        .expect_err("probe times out");
    assert!(failure_evidence(&error).preserves_discovery());
    assert!(progress.has_progress());
    assert!(progress.advance(&mut timed_out).is_ok());
    assert_eq!(
        timed_out.calls,
        [
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
        ]
    );

    // A full round-trip timeout may be waiting for interactive authentication.
    // It has no remote result, so completed discovery steps remain useful.
    let mut authentication_wait = host();
    authentication_wait.fail_authentication_wait_at = vec![3];
    let mut progress = DiscoveryProgress::default();
    let error = progress
        .advance(&mut authentication_wait)
        .expect_err("authentication wait times out");
    assert_eq!(
        SshFailureDiagnostic::from_error(&error).ssh_class(),
        Some(SshFailureClass::AuthenticationPending)
    );
    assert!(progress.has_progress());
    assert!(progress.advance(&mut authentication_wait).is_ok());
    assert_eq!(
        authentication_wait.calls,
        [
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
        ]
    );

    // The same probe fails some other way: the next attempt starts over.
    let mut failed = host();
    failed.fail_other_at = vec![3];
    let mut progress = DiscoveryProgress::default();
    let error = progress.advance(&mut failed).expect_err("probe fails");
    assert!(!failure_evidence(&error).preserves_discovery());
    assert!(!progress.has_progress());
    assert!(progress.advance(&mut failed).is_ok());
    assert_eq!(
        failed.calls,
        [
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
        ]
    );

    // SSH did not trust the target's host key, so completed candidate data may
    // belong to another machine. Authentication refusals retain progress once
    // the target identity is trusted; this one starts discovery over.
    let mut host_key_changed = host();
    host_key_changed.fail_host_key_at = vec![3];
    let mut progress = DiscoveryProgress::default();
    let error = progress
        .advance(&mut host_key_changed)
        .expect_err("host-key rejection");
    assert_eq!(
        SshFailureDiagnostic::from_error(&error).ssh_class(),
        Some(SshFailureClass::HostKey)
    );
    assert!(!progress.has_progress());
    assert!(progress.advance(&mut host_key_changed).is_ok());
    assert_eq!(
        host_key_changed.calls,
        [
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
            "account-shell",
            "known",
            "probe /usr/bin/shepr",
            "probe /home/u/.cargo/bin/shepr",
        ]
    );
}

fn ssh_output(code: i32, stderr: &str) -> Output {
    use std::os::unix::process::ExitStatusExt as _;
    Output {
        reached_shell: false,
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: Vec::new(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

#[test]
fn ssh_exit_255_from_a_discovery_command_has_no_remote_result() {
    let lost = command_failed(
        "remote SSH connection failed",
        &ssh_output(255, "Connection reset by peer"),
    );
    assert!(failure_evidence(&lost).preserves_discovery());
    assert_eq!(
        lost.to_string(),
        "remote SSH connection failed (exit status 255): Connection reset by peer"
    );
    let remote = command_failed("remote binary discovery failed", &ssh_output(1, "boom"));
    assert!(!failure_evidence(&remote).preserves_discovery());
    assert_eq!(
        remote.to_string(),
        "remote binary discovery failed (exit status 1): boom"
    );
    // A `command -v` lookup whose ssh failed is not "no shepr on PATH".
    assert!(path_lookup_result(&ssh_output(1, "")).is_ok_and(|path| path.is_none()));
    let error = path_lookup_result(&ssh_output(255, "Connection timed out"))
        .expect_err("ssh failure is not a lookup result");
    assert!(failure_evidence(&error).preserves_discovery());

    // And discovery keeps its progress across it.
    struct LinkDrop(FakeHost);
    impl DiscoverySteps for LinkDrop {
        fn path_via_account_shell(&mut self) -> io::Result<Option<RemoteExecutable>> {
            self.0.path_via_account_shell()
        }
        fn known_locations(&mut self) -> io::Result<Vec<RemoteExecutable>> {
            self.0.known_locations()
        }
        fn matches(&mut self, candidate: &RemoteExecutable) -> io::Result<bool> {
            if self.0.calls.len() == 2 {
                self.0.calls.push("dropped".into());
                return Err(command_failed(
                    "remote SSH connection failed",
                    &ssh_output(255, "Broken pipe"),
                ));
            }
            self.0.matches(candidate)
        }
        fn target(&self) -> &SshTarget {
            self.0.target()
        }
    }
    let mut host = LinkDrop(FakeHost::new(
        Some("/usr/bin/shepr"),
        Vec::new(),
        "/usr/bin/shepr",
    ));
    let mut progress = DiscoveryProgress::default();
    assert!(progress.advance(&mut host).is_err());
    assert!(progress.has_progress());
    assert!(progress.advance(&mut host).is_ok());
    assert_eq!(
        host.0.calls,
        ["account-shell", "known", "dropped", "probe /usr/bin/shepr"]
    );
}

#[test]
fn status_probe_diagnostic_distinguishes_ssh_failure_from_remote_failure() {
    let ssh_failure = remote_client_status_failure(&ssh_output(255, "Connection refused"));
    assert_eq!(
        ssh_failure.to_string(),
        "remote SSH connection failed (exit status 255): Connection refused"
    );

    let remote_failure = remote_client_status_failure(&ssh_output(2, "status command failed"));
    assert_eq!(
        remote_failure.to_string(),
        "remote client status probe failed (exit status 2): status command failed"
    );
}

#[test]
fn command_remote_stderr_is_filtered_before_error_output() {
    let error = command_failed(
        "remote binary discovery failed",
        &ssh_output(1, "Connection refused\x1b[2J"),
    );
    assert!(!error.to_string().contains('\x1b'));
    assert!(error.to_string().contains("Connection refused?[2J"));

    let authentication = command_failed(
        "remote SSH connection failed",
        &ssh_output(255, "Permission denied (publickey)\x1b[2J"),
    );
    assert_eq!(
        SshFailureDiagnostic::from_error(&authentication).ssh_class(),
        Some(SshFailureClass::Authentication)
    );
    assert!(!authentication.to_string().contains('\x1b'));
}

#[test]
fn exhausted_discovery_reports_not_ready_and_starts_over_next_time() {
    let mut host = FakeHost::new(Some("/usr/bin/shepr"), Vec::new(), "/nowhere");
    let mut progress = DiscoveryProgress::default();
    let error = progress
        .advance(&mut host)
        .expect_err("no candidate matches");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(!progress.has_progress());
    // The install may have changed; the next attempt looks again from the start.
    host.matching = "/usr/bin/shepr";
    host.calls.clear();
    assert!(progress.advance(&mut host).is_ok());
    assert_eq!(
        host.calls,
        ["account-shell", "known", "probe /usr/bin/shepr"]
    );
}

#[test]
fn remote_client_status_requires_an_exact_build_id() {
    let matching = CandidateStatus {
        identity: shepr_protocol::BuildVersion {
            version: "old-version".into(),
            build_id: shepr_protocol::BuildIdentity::for_this_build(),
        },
        server: None,
    };
    assert!(ensure_remote_client_build(build_target(), &matching).is_ok());

    let other_build = shepr_test_fixtures::other_build_id();
    let mismatched = CandidateStatus {
        identity: shepr_protocol::BuildVersion {
            version: shepr_protocol::PACKAGE_VERSION.into(),
            build_id: other_build.parse().expect("build identity"),
        },
        server: None,
    };
    let error =
        ensure_remote_client_build(build_target(), &mismatched).expect_err("build mismatch");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains(other_build));
}

#[test]
fn client_build_mismatch_filters_remote_text_with_the_shared_rule() {
    let mismatched = CandidateStatus {
        identity: shepr_protocol::BuildVersion {
            version: "1.0\x1b[2J".into(),
            build_id: shepr_protocol::BuildIdentity::Unidentifiable,
        },
        server: None,
    };
    let error =
        ensure_remote_client_build(build_target(), &mismatched).expect_err("build mismatch");
    assert!(
        error
            .to_string()
            .contains("found version unknown+unidentifiable--")
    );
    assert!(!error.to_string().contains('\x1b'));
}

fn client_status_with_sibling(
    server: Option<shepr_api::schema::SiblingServerJson>,
) -> CandidateStatus {
    CandidateStatus {
        identity: shepr_protocol::BuildVersion {
            version: shepr_protocol::PACKAGE_VERSION.into(),
            build_id: shepr_protocol::BuildIdentity::for_this_build(),
        },
        server,
    }
}

fn sibling(build_id: Option<&str>, error: Option<&str>) -> shepr_api::schema::SiblingServerJson {
    shepr_api::schema::SiblingServerJson {
        binary: Some("/home/u/.cargo/bin/shepr-server".into()),
        identity: match (build_id, error) {
            (Some(build), None) => Ok(shepr_protocol::BuildVersion {
                version: "1.0".into(),
                build_id: build.parse().expect("build identity"),
            }),
            (None, Some(error)) => Err(error.to_owned()),
            _ => panic!("test requires exactly an identity or an error"),
        },
    }
}

#[test]
fn the_remote_pair_check_requires_a_sibling_of_this_build() {
    let matching = client_status_with_sibling(Some(sibling(Some(shepr_protocol::BUILD_ID), None)));
    let host = SshTarget::parse("host").expect("test precondition");
    assert!(ensure_remote_sibling_build(&host, &matching).is_ok());

    let other_build = shepr_test_fixtures::other_build_id();
    let stale = client_status_with_sibling(Some(sibling(Some(other_build), None)));
    let error = ensure_remote_sibling_build(&host, &stale).expect_err("stale sibling");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains(other_build), "{error}");
    assert!(error.to_string().contains("shepr-server"), "{error}");
}

#[test]
fn a_missing_or_unreported_remote_sibling_is_an_install_error() {
    let host = SshTarget::parse("host").expect("test precondition");
    let unreported = client_status_with_sibling(None);
    let error = ensure_remote_sibling_build(&host, &unreported).expect_err("no report");
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert!(error.to_string().contains("did not report"), "{error}");

    let missing = client_status_with_sibling(Some(sibling(
        None,
        Some("shepr-server was not found at /home/u/.cargo/bin/shepr-server"),
    )));
    let error = ensure_remote_sibling_build(&host, &missing).expect_err("missing sibling");
    assert!(error.to_string().contains("was not found"), "{error}");
    assert!(
        error
            .to_string()
            .contains("/home/u/.cargo/bin/shepr-server"),
        "{error}"
    );
}

#[test]
fn remote_sibling_text_is_filtered_before_local_output() {
    let host = SshTarget::parse("host").expect("test precondition");
    let broken = client_status_with_sibling(Some(shepr_api::schema::SiblingServerJson {
        binary: Some("/bin/bl\u{e5} mappe/shepr-server".into()),
        identity: Err("line one\nline two\t\x1b".into()),
    }));
    let error = ensure_remote_sibling_build(&host, &broken).expect_err("broken sibling");
    assert!(
        error
            .to_string()
            .contains("/bin/bl\u{e5} mappe/shepr-server")
    );
    assert!(error.to_string().contains("line one\nline two\t?"));

    let hostile = client_status_with_sibling(Some(shepr_api::schema::SiblingServerJson {
        binary: Some("/bin/\x1b[2Jshepr-server".into()),
        identity: Err("boom\x1b[2J".into()),
    }));
    let error = ensure_remote_sibling_build(&host, &hostile).expect_err("hostile report");
    assert!(!error.to_string().contains('\x1b'), "{error}");

    let hostile = client_status_with_sibling(Some(shepr_api::schema::SiblingServerJson {
        binary: None,
        identity: Ok(shepr_protocol::BuildVersion {
            version: "1.0\x1b[2J".into(),
            build_id: shepr_protocol::BuildIdentity::Unidentifiable,
        }),
    }));
    let error = ensure_remote_sibling_build(&host, &hostile).expect_err("hostile report");
    assert!(!error.to_string().contains('\x1b'), "{error}");
}

#[test]
fn both_searches_keep_quoting_evidence_and_prefer_a_usable_install() {
    struct QuotedInstall(Option<RejectedCandidate>, Vec<RemoteExecutable>);
    impl DiscoverySteps for QuotedInstall {
        fn path_via_account_shell(&mut self) -> io::Result<Option<RemoteExecutable>> {
            Ok(
                remote_executable_from_path_discovery_with_rejected_candidate(
                    "/home/a b/bin/shepr\n",
                    &mut self.0,
                ),
            )
        }
        fn known_locations(&mut self) -> io::Result<Vec<RemoteExecutable>> {
            Ok(std::mem::take(&mut self.1))
        }
        fn matches(&mut self, candidate: &RemoteExecutable) -> io::Result<bool> {
            Ok(candidate.as_str() == "/bin/shepr")
        }
        fn target(&self) -> &SshTarget {
            build_target()
        }
        fn take_rejected_candidate(&mut self) -> Option<RejectedCandidate> {
            self.0.take()
        }
    }

    for fleet in [false, true] {
        let search = |mut host: QuotedInstall| {
            if fleet {
                fleet_search(&mut host, |_| Ok(())).map(|(candidate, ())| candidate)
            } else {
                DiscoveryProgress::default().advance(&mut host)
            }
        };
        let error = search(QuotedInstall(None, Vec::new()))
            .expect_err("the only install needs quoting");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        let message = error.to_string();
        assert!(message.contains("\"/home/a b/bin/shepr\""), "{message}");
        assert!(message.contains("shell-safe"), "{message}");
        let found = search(QuotedInstall(None, vec![executable("/bin/shepr")]))
            .expect("the known location works");
        assert_eq!(found.as_str(), "/bin/shepr");
    }
}

#[test]
fn fleet_keeps_the_first_answer_and_stops_on_link_failure() {
    let host = || FakeHost::new(Some("/a/shepr"), vec!["/b/shepr"], "");
    let (chosen, answer) = fleet_search(&mut host(), |candidate| {
        if candidate.as_str() == "/a/shepr" {
            Err(remote_compatibility_error("an old shepr"))
        } else {
            Ok(7)
        }
    })
    .expect("the second answers");
    assert_eq!(chosen.as_str(), "/b/shepr");
    assert_eq!(answer, 7);

    let mut asked = 0;
    let error = fleet_search(&mut host(), |_| -> io::Result<()> {
        asked += 1;
        Err(io::Error::from(io::ErrorKind::TimedOut))
    })
    .expect_err("the link failed");
    assert_eq!(asked, 1);
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);

    let error = fleet_search(&mut FakeHost::new(None, Vec::new(), ""), |_| Ok(()))
        .expect_err("nothing installed");
    assert!(error.to_string().contains("no shepr is installed on build"));
}

#[test]
fn relative_and_oversized_records_are_rejected() {
    let mut rejected = None;
    assert!(
        remote_executable_from_path_discovery_with_rejected_candidate("bin/shepr\n", &mut rejected)
            .is_none()
    );
    assert_eq!(
        rejected.expect("relative path").reason,
        RemoteExecutableError::NotAbsolute
    );
    let oversized = "x".repeat(MAX_REMOTE_EXECUTABLE_BYTES + 1);
    let mut rejected = None;
    assert!(remote_executable_from_path_recording_rejection(&oversized, &mut rejected).is_none());
    assert_eq!(
        rejected.expect("oversized relative path").path,
        format!("<{} bytes>", oversized.len())
    );
    for path in [
        "/bin/shepr ",
        " /bin/shepr",
        "/bin/shepr\r",
        "/bin/shepr\n/other\n",
    ] {
        assert!(remote_executable_from_path_discovery(path).is_none());
    }
}

#[test]
fn remote_path_discovery_uses_path_binary() {
    let remote_shepr =
        remote_executable_from_path_discovery("/usr/bin/shepr\n").expect("path binary");

    assert_eq!(
        remote_shepr
            .bridge_command(crate::host::BridgeMode::Attach)
            .as_str(),
        format!(
            "/bin/sh -c 'echo; echo shepr-remote-output-ready; if ( /usr/bin/shepr remote-client-bridge ); then exit 0; else shepr_exit_status=$?; fi; if [ $shepr_exit_status -eq {SSH_OWN_FAILURE_EXIT_CODE} ]; then exit {REMAPPED_REMOTE_255_EXIT_CODE}; fi; exit $shepr_exit_status'"
        )
    );
}

#[test]
fn remote_path_discovery_ignores_binaries_that_need_quoting() {
    // The bridge script must reach the account shell as one quoted word
    // with no quote inside, so a path needing quotes cannot be used.
    for discovered in ["/opt/shepr bin/shepr\n", "/opt/shepr's/bin/shepr\n"] {
        assert!(
            remote_executable_from_path_discovery(discovered).is_none(),
            "{discovered:?}"
        );
    }
}

#[test]
fn remote_path_discovery_reads_multiple_absolute_paths() {
    let candidates =
        remote_executables_from_path_discovery("/usr/bin/shepr\nbin/shepr\n/opt/shepr-bin/shepr\n");

    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].as_str(), "/usr/bin/shepr");
    assert_eq!(candidates[1].as_str(), "/opt/shepr-bin/shepr");
}

#[test]
fn remote_path_discovery_keeps_mise_shims_for_build_probe() {
    let candidates = remote_executables_from_path_discovery(
        "/home/can/.local/share/mise/shims/shepr\n/home/can/.local/share/mise/installs/shepr/0.7.1/bin/shepr\n",
    );

    assert_eq!(candidates.len(), 2);
    assert_eq!(
        candidates[0].as_str(),
        "/home/can/.local/share/mise/shims/shepr"
    );
    assert_eq!(
        candidates[1].as_str(),
        "/home/can/.local/share/mise/installs/shepr/0.7.1/bin/shepr"
    );
}

#[test]
fn remote_path_discovery_only_accepts_cacheable_executables() {
    let too_long = format!("/{}/shepr", "a".repeat(4090));
    let output = format!("/opt/shepr\u{1}\n{too_long}\n/usr/bin/shepr\n");
    let candidates = remote_executables_from_path_discovery(&output);

    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].as_str(), "/usr/bin/shepr");
}

#[test]
fn known_remote_binary_candidate_script_includes_cargo_home_and_local_bin() {
    let script = known_remote_binary_candidate_script();

    assert!(script.contains("cargo_home=${CARGO_HOME:-}"));
    assert!(script.contains("cargo_home=\"$home/.cargo\""));
    assert!(script.contains(&format!("emit \"$cargo_home/bin/{REMOTE_INSTALL_NAME}\"")));
    assert!(script.contains(&format!("emit \"$home/.local/bin/{REMOTE_INSTALL_NAME}\"")));
}

#[test]
fn remote_path_discovery_ignores_relative_paths() {
    let remote_shepr = remote_executable_from_path_discovery("bin/shepr\n");

    assert!(remote_shepr.is_none());
}

#[test]
fn remote_path_discovery_ignores_empty_output() {
    let remote_shepr = remote_executable_from_path_discovery("\n");

    assert!(remote_shepr.is_none());
}

#[test]
fn parse_client_status_json_reads_single_json_record() {
    let status = parse_client_status_json(
        "wrapper output\n{\"version\":\"0.8.0\",\"build_id\":\"0123456789abcdef\"}\n{\"wrapper\":true}\n",
    )
    .expect("test precondition");
    assert_eq!(status.identity.version, "0.8.0");
    assert_eq!(status.identity.build_id.to_string(), "0123456789abcdef");
    assert!(parse_client_status_json(r#"{"binary":"shepr"}"#).is_none());
}

struct RejectingHost {
    probes: Vec<String>,
    matches: &'static str,
    /// The first candidate's probe fails outright instead of reporting a
    /// different build.
    probe_fails: bool,
}

impl DiscoverySteps for RejectingHost {
    fn path_via_account_shell(&mut self) -> io::Result<Option<RemoteExecutable>> {
        Ok(Some(executable("/usr/bin/shepr")))
    }

    fn known_locations(&mut self) -> io::Result<Vec<RemoteExecutable>> {
        Ok(vec![executable("/home/user/.cargo/bin/shepr")])
    }

    fn matches(&mut self, candidate: &RemoteExecutable) -> io::Result<bool> {
        self.probes.push(candidate.as_str().to_owned());
        if candidate.as_str() == "/usr/bin/shepr" {
            if self.probe_fails {
                return Err(io::Error::other(
                    "remote client status probe failed (exit status 2)",
                ));
            }
            return Err(remote_candidate_mismatch(
                "remote Shepr compatibility error: different build".into(),
            ));
        }
        Ok(candidate.as_str() == self.matches)
    }

    fn target(&self) -> &SshTarget {
        build_target()
    }
}

#[test]
fn an_incompatible_candidate_does_not_hide_a_later_match() {
    let mut host = RejectingHost {
        probes: Vec::new(),
        matches: "/home/user/.cargo/bin/shepr",
        probe_fails: false,
    };
    let found = DiscoveryProgress::default()
        .advance(&mut host)
        .expect("the later compatible candidate should be found");
    assert_eq!(found.as_str(), "/home/user/.cargo/bin/shepr");
    assert_eq!(
        host.probes,
        vec![
            "/usr/bin/shepr".to_owned(),
            "/home/user/.cargo/bin/shepr".to_owned()
        ]
    );
}

#[test]
fn a_failing_status_probe_does_not_hide_a_later_match_or_its_diagnostic() {
    let mut host = RejectingHost {
        probes: Vec::new(),
        matches: "/home/user/.cargo/bin/shepr",
        probe_fails: true,
    };
    let found = DiscoveryProgress::default()
        .advance(&mut host)
        .expect("the later candidate should still be probed");
    assert_eq!(found.as_str(), "/home/user/.cargo/bin/shepr");

    let mut host = RejectingHost {
        probes: Vec::new(),
        matches: "/another/path/shepr",
        probe_fails: true,
    };
    let error = DiscoveryProgress::default()
        .advance(&mut host)
        .expect_err("no candidate matches");
    assert!(error.to_string().contains("status probe failed"), "{error}");
}

#[test]
fn the_first_candidate_mismatch_is_returned_when_none_match() {
    let mut host = RejectingHost {
        probes: Vec::new(),
        matches: "/another/path/shepr",
        probe_fails: false,
    };
    let error = DiscoveryProgress::default()
        .advance(&mut host)
        .expect_err("the incompatible candidate explains why discovery failed");
    assert!(error.to_string().contains("different build"));
    assert!(!error.to_string().contains("is not ready on"));
    assert_eq!(host.probes.len(), 2);
}

#[test]
fn candidate_mismatch_class_excludes_other_remote_compatibility_errors() {
    let mismatch = remote_candidate_mismatch("remote candidate has a different build".into());
    assert!(is_remote_candidate_mismatch(&mismatch));
    assert_eq!(
        EndpointFailure::from_error(&mismatch).disposition(),
        shepr_launch::FailureDisposition::Incompatible
    );
    assert_eq!(
        failure_evidence(&mismatch),
        FailureEvidence::CandidateMismatch
    );

    for message in [
        "matching Shepr is not ready on build",
        "remote Shepr server compatibility error on build",
    ] {
        let error = remote_compatibility_error(message);
        assert_eq!(
            EndpointFailure::from_error(&error).disposition(),
            shepr_launch::FailureDisposition::Incompatible,
            "{message}"
        );
        assert!(!is_remote_candidate_mismatch(&error), "{message}");
    }
}

#[test]
fn candidate_order_prefers_path_and_deduplicates_known_locations() {
    let mut host = FakeHost::new(Some("/path/shepr"), vec!["/cargo/shepr", "/path/shepr"], "");
    let mut progress = DiscoveryProgress::default();
    progress.enumerate(&mut host).expect("searches");
    assert_eq!(
        progress.candidates,
        [executable("/path/shepr"), executable("/cargo/shepr")]
    );
}

#[test]
fn parsing_stops_after_the_known_locations_are_full() {
    let mut stdout = "/first\n/first\n".to_owned();
    for index in 0..10_000 {
        stdout.push_str(&format!("/{index}\n"));
    }
    stdout.push_str("invalid\n");
    let mut rejected = None;
    let candidates =
        remote_executables_from_path_discovery_with_rejected_candidate(&stdout, &mut rejected);
    assert_eq!(candidates.len(), KNOWN_LOCATIONS.len());
    assert_eq!(candidates[0], executable("/first"));
    assert_eq!(candidates[1], executable("/0"));
    assert!(rejected.is_none(), "no records examined after capacity");
}

#[test]
fn operator_budget_covers_cached_probe_and_every_distinct_emission() {
    let mut host = FakeHost::new(
        Some("/path/shepr"),
        vec!["/cargo/bin/shepr", "/home/.local/bin/shepr"],
        "/home/.local/bin/shepr",
    );
    assert!(!host.matches(&executable("/cached/shepr")).expect("cached"));
    let found = DiscoveryProgress::default()
        .advance(&mut host)
        .expect("last");
    assert_eq!(found, executable("/home/.local/bin/shepr"));
    assert_eq!(
        host.calls.len(),
        usize::try_from(crate::limits::SSH_OPERATOR_MAX_RESOLUTION_COMMANDS).expect("budget")
    );
}

#[test]
fn only_two_records_of_the_expected_type_are_ambiguous() {
    let stdout = "banner\n[1]\nnoise\n[2]\ntrailer\n";
    assert_eq!(single_json_record::<Vec<u32>>(stdout), None);
    assert_eq!(
        single_json_record::<Vec<u32>>("{\"note\":1}\n[1]\n[2"),
        Some(vec![1])
    );
    assert_eq!(
        single_json_record::<Vec<u32>>("banner\n[1]\nnoise"),
        Some(vec![1])
    );
    assert_eq!(single_json_record::<Vec<u32>>("noise"), None);
}
