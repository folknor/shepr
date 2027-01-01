use super::*;
use shepr_api::schema::{
    Acceptance, AppMethod, DrivePrompt, DriveStart, DriveStatus, Method, Request, ResponseResult,
};
use shepr_core::env::EnvVar;
use std::os::unix::fs::PermissionsExt;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

fn setup(env: &IsolatedEnv) -> HeadlessServer {
    for name in ["claude", "codex", "wrapper"] {
        let path = env.path().join(name);
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/server/headless/tests/pane_owner.py"
            ),
            &path,
        )
        .expect("hook driver");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("executable");
    }
    env.set(EnvVar::Path, env.path());
    let mut server = test_headless_server();
    server.app.use_test_daemon();
    let (tx, rx) = mpsc::channel(8);
    server.api_request_rx = rx;
    server.api_server = Some(
        shepr_api::start_server(
            tx,
            Arc::clone(server.lifecycle.stop_signal()),
            server.app.test_paths(),
            server.client_shell_boot_id.clone(),
        )
        .expect("listener"),
    );
    server.open_client_protocol();
    server
}

async fn drive(server: &mut HeadlessServer, method: Method) -> DriveStatus {
    let client = shepr_api::client::ApiClient::local(server.app.test_paths());
    let answer = tokio::task::spawn_blocking(move || {
        client.request(&Request {
            id: "drive".into(),
            method,
        })
    });
    let msg = timeout(WAIT, server.api_request_rx.recv())
        .await
        .expect("drive timeout")
        .expect("drive");
    assert_eq!(msg.request.id, "drive");
    server.handle_api_request_with_shutdown_check(msg);
    let ResponseResult::Drive(status) =
        answer.await.expect("client").expect("drive request").result
    else {
        panic!("drive response")
    };
    status
}

// Inspect each response before forwarding it. The embedded Stop command
// exits quietly on any refusal, including missing evidence.
async fn report(server: &mut HeadlessServer, env: &IsolatedEnv, expected: &str) {
    for attempt in 0..3 {
        let mut msg = timeout(WAIT, server.api_request_rx.recv())
            .await
            .expect("hook timeout")
            .expect("hook");
        let kind = match &msg.request.method {
            AppMethod::PaneReportAgentSession(p)
                if p.agent_session_id.as_deref() == Some("nested") =>
            {
                "resume"
            }
            AppMethod::PaneReportAgentSession(_) => "start",
            AppMethod::PaneReportAgent(p) if p.source == "shepr:codex" => "working",
            AppMethod::PaneReportAgent(_) => "state",
            AppMethod::DriveObserve(p) => {
                let ResponseResult::Drive(status) =
                    server.app.drive_read(&p.pane_id).expect("read")
                else {
                    panic!("status")
                };
                let text = if expected == "second" {
                    "follow up"
                } else {
                    "initial"
                };
                assert_eq!(
                    p.receipt,
                    Some(format!(
                        "[shepr {}] {text}",
                        status.submission.expect("pending")
                    ))
                );
                p.reply.as_deref().expect("reply")
            }
            _ => panic!("unexpected request"),
        };
        assert_eq!(kind, expected);
        let (tx, rx) = std::sync::mpsc::channel();
        let reply = std::mem::replace(&mut msg.respond_to, tx);
        let id = msg.request.id.clone();
        server.handle_api_request_with_shutdown_check(msg);
        let done = timeout(WAIT, server.completions.1.recv())
            .await
            .expect("probe timeout")
            .expect("completion");
        server.finish_completion(done);
        let result = rx.try_recv().expect("answer");
        let error = result
            .as_ref()
            .err()
            .cloned()
            .map(shepr_api::error::ApiError::into_message);
        let nested = matches!(expected, "resume" | "state");
        let refused = error.as_deref() == Some("hook reporter is not the current pane owner");
        if nested || refused {
            assert!(refused, "unexpected hook answer {error:?}");
            // A timeout and an ineligible peer have the same wire error.
            // Probe the still-connected driver before allowing a retry.
            let pane = server.app.state().ws(0).tree().root();
            let target = server
                .app
                .test_runtime(pane)
                .report_target()
                .expect("target");
            let peer = shepr_platform::ProcessHandle::open(
                shepr_platform::Pid::new(id.parse().expect("pid")).expect("pid"),
            )
            .expect("live");
            let evidence = target
                .probe(Some(peer), false, Instant::now() + WAIT)
                .await
                .expect("peer");
            use shepr_detect::pane_owner::Peer;
            if nested {
                assert_eq!(evidence.peer, Peer::Nested);
            } else {
                assert!(
                    matches!(evidence.peer,Peer::Sole(agent) if Some(agent)==evidence.observation.owner)
                );
            }
        }
        if !nested && (refused || error.as_deref() == Some("missing drive evidence")) {
            assert!(attempt < 2, "no attribution");
            std::fs::write(env.path().join("retry"), "").expect("request another report");
            reply.send(result).expect("reply");
            continue;
        }
        if expected == "nested" {
            assert_eq!(error.as_deref(), Some("unattributed drive report"));
        } else if !nested {
            assert_eq!(error, None);
        }
        reply.send(result).expect("reply");
        return;
    }
    panic!("no attribution");
}

#[tokio::test]
async fn nested_stops_cannot_claim_the_launch_or_receive_the_followup() {
    let env = IsolatedEnv::new();
    let mut server = setup(&env);
    let start = drive(
        &mut server,
        Method::DriveStart(DriveStart {
            profile: None,
            expected_profile: None,
            agent: Default::default(),
            project: env.path().display().to_string(),
            text: "initial".into(),
        }),
    )
    .await;
    let pane = server.app.state().ws(0).tree().root();
    let public = start.pane_id.to_string();
    report(&mut server, &env, "start").await;
    let session = |server: &HeadlessServer| {
        server
            .app
            .state()
            .terminal(pane)
            .expect("pane")
            .ownership()
            .reported_session()
            .expect("session")
    };
    let original = session(&server);
    for _ in 0..2 {
        for kind in ["resume", "state", "nested"] {
            report(&mut server, &env, kind).await;
        }
        assert_eq!(session(&server), original);
        let ResponseResult::Drive(status) = server.app.drive_read(&public).expect("read") else {
            panic!("status")
        };
        assert_eq!(status.acceptance, Acceptance::Unknown);
        assert!(status.offer.is_none() && status.last_reply.is_none());
    }
    report(&mut server, &env, "first").await;
    let offer = timeout(WAIT, async {
        loop {
            server.drain_all_internal_events_with_forwarding();
            if let ResponseResult::Drive(status) = server.app.drive_read(&public).expect("read")
                && let Some(offer) = status.offer
            {
                assert_eq!(status.acceptance, Acceptance::Accepted);
                assert_eq!(status.submission, start.submission);
                assert_eq!(status.last_reply.as_deref(), Some("first"));
                break offer;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("idle Stop offer");
    let sent = drive(
        &mut server,
        Method::DrivePrompt(DrivePrompt {
            pane_id: public.clone(),
            offer,
            text: "follow up".into(),
        }),
    )
    .await;
    assert_ne!(sent.submission, start.submission);
    assert_eq!(sent.acceptance, Acceptance::Unknown);
    report(&mut server, &env, "second").await;
    let status = drive(
        &mut server,
        Method::DriveRead(shepr_api::schema::PaneTarget { pane_id: public }),
    )
    .await;
    assert_eq!(status.submission, sent.submission);
    assert_eq!(status.acceptance, Acceptance::Accepted);
    assert_eq!(status.last_reply.as_deref(), Some("second"));
    assert_eq!(session(&server), original);
    server.app.shutdown_pane_runtime(pane);
    assert!(server.app.shut_down_pane_runtimes(WAIT).is_empty());
}

#[tokio::test]
async fn live_owner_state_reaches_arbitration() {
    let env = IsolatedEnv::new();
    let mut server = setup(&env);
    server.app.set_test_shell(env.path().join("codex"));
    let geometry = server.app.headless_spawn_geometry();
    assert_eq!(
        server.app.create_default_workspace(geometry),
        crate::app::DefaultWorkspace::Created
    );
    report(&mut server, &env, "working").await;
    let pane = server.app.state().ws(0).tree().root();
    let owner = server.app.state().terminal(pane).expect("pane").ownership();
    assert_eq!(owner.effective_agent(), Some(shepr_agent::Agent::Codex));
    assert_eq!(owner.state(), shepr_agent::AgentState::Working);
    server.app.shutdown_pane_runtime(pane);
    assert!(server.app.shut_down_pane_runtimes(WAIT).is_empty());
}

#[tokio::test]
async fn claude_limits_bind_a_scrubbed_reporter_to_the_actual_exec_login() {
    let env = IsolatedEnv::new();
    env.set(EnvVar::ClaudeOauthToken, "fixture-owner");
    env.remove(EnvVar::AnthropicApiKey);
    let mut server = setup(&env);
    server.app.set_test_shell(env.path().join("claude"));
    let geometry = server.app.headless_spawn_geometry();
    assert_eq!(
        server.app.create_default_workspace(geometry),
        crate::app::DefaultWorkspace::Created
    );
    let pane = server.app.state().ws(0).tree().root();
    let target = server
        .app
        .test_runtime(pane)
        .report_target()
        .expect("target");
    for expected in [true, false, false] {
        let msg = timeout(WAIT, server.api_request_rx.recv())
            .await
            .expect("report")
            .expect("request");
        assert!(matches!(msg.request.method, AppMethod::PaneClaudeLimits(_)));
        let (proof, login) = msg
            .probe
            .expect("peer")
            .run(|peer, session, _| {
                target.probe_with(
                    peer,
                    session,
                    Instant::now() + WAIT,
                    crate::claude::pane_login,
                )
            })
            .await
            .expect("probe");
        assert_eq!(
            login,
            expected.then(|| shepr_usage::Generation::external_claude(b"fixture-owner")),
            "{proof:?}"
        );
        msg.respond_to
            .send(Ok(ResponseResult::Ok {}))
            .expect("reply");
    }
    server.app.shutdown_pane_runtime(pane);
    assert!(server.app.shut_down_pane_runtimes(WAIT).is_empty());
}
