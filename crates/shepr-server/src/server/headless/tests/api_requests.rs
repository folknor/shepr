use super::*;

#[tokio::test]
async fn report_completion_reconciles_the_watch_even_after_the_queue_spent_the_budget() {
    use shepr_api::schema::{Method, PaneReportAgentSessionParams, Request};
    let _env = IsolatedEnv::new();
    let mut server = test_headless_server();
    server
        .app
        .set_test_shell(shepr_test_support::fixture::idle_shell());
    let geometry = server.app.headless_spawn_geometry();
    assert_eq!(
        server.app.create_default_workspace(geometry),
        crate::app::DefaultWorkspace::Created
    );
    let pane = server.app.state().ws(0).tree().root();
    let public = server.app.state().pane(pane).expect("pane").public_id();
    let target = server
        .app
        .test_runtime(pane)
        .report_target()
        .expect("child");
    let paths = server.app.test_paths().clone();
    let (tx, mut rx) = mpsc::channel(1);
    server.api_server = Some(
        shepr_api::start_server(
            tx,
            Arc::clone(server.lifecycle.stop_signal()),
            &paths,
            server.client_shell_boot_id.clone(),
        )
        .expect("socket"),
    );
    server.open_client_protocol();
    // Settle the fixture launch before starting the real socket deadline.
    target
        .probe(None, false, Instant::now() + Duration::from_secs(5))
        .await;
    assert!(target.current().is_some(), "fixture launched");
    for expired in [false, true] {
        let client = shepr_api::client::ApiClient::local(&paths);
        let request = Request {
            id: "session".into(),
            method: Method::PaneReportAgentSession(PaneReportAgentSessionParams {
                pane_id: public.to_string(),
                source: "shepr:claude".into(),
                seq: None,
                agent_session_id: Some("session".into()),
                agent_session_path: None,
                session_start_source: None,
            }),
        };
        let answer = tokio::task::spawn_blocking(move || client.request(&request));
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("queued")
            .expect("request");
        if expired {
            tokio::time::sleep(Duration::from_millis(310)).await;
            // An independent scan published to the watch without delivering an event.
            target
                .probe(None, false, Instant::now() + Duration::from_secs(5))
                .await;
        }
        let before = target.current().map_or(0, |o| o.revision);
        server.handle_api_request_with_shutdown_check(msg);
        let done = tokio::time::timeout(Duration::from_secs(5), server.completions.1.recv())
            .await
            .expect("finished")
            .expect("completion");
        let published = target.current().expect("report observed ownership");
        if !expired {
            assert!(published.revision > before);
        }
        server.finish_completion(done);
        let applied = server
            .app
            .state()
            .terminal(pane)
            .expect("terminal")
            .owner_observation()
            .expect("applied");
        assert_eq!(published.runtime, applied.runtime);
        assert!(applied.revision >= published.revision);
        assert!(answer.await.expect("client").is_err());
    }
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn headless_api_reads_latest_title() {
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("one")]);
    let pane_id = server.app.state().ws(0).tree().root();
    server
        .app
        .test_state_mut()
        .terminal_mut(pane_id)
        .ownership_mut()
        .set_detected_agent_process_at(shepr_agent::Agent::Claude, std::time::Instant::now());
    let runtime = shepr_mux::pane::PaneRuntime::test_with_screen_bytes(80, 24, b"");
    runtime.test_process_pty_bytes(b"\x1b]0;\xe2\xa0\x8b task\x07");
    server.app.test_runtimes_mut().insert(pane_id, runtime);
    server.outputs.render().request_terminal_title(pane_id);

    let first = headless_agent_list(&mut server)
        .pop()
        .expect("test precondition");
    assert_eq!(first.terminal_title.as_deref(), Some("⠋ task"));
    assert_eq!(first.terminal_title_stripped.as_deref(), Some("task"));
    server
        .app
        .test_runtimes_mut()
        .get(&pane_id)
        .expect("test precondition")
        .test_process_pty_bytes(b"\x1b]2;\xe2\xa0\x99 task\x1b\\");
    server.outputs.render().request_terminal_title(pane_id);
    let second = headless_agent_list(&mut server)
        .pop()
        .expect("test precondition");
    assert_eq!(second.terminal_title.as_deref(), Some("⠙ task"));
    assert_eq!(second.terminal_title_stripped.as_deref(), Some("task"));
}

fn headless_agent_list(server: &mut HeadlessServer) -> Vec<crate::app::SnapshotAgent> {
    server.sync_pending_terminal_titles();
    server.app.projection_input().agents
}

#[tokio::test]
async fn a_closed_api_channel_requests_orderly_shutdown() {
    let mut server = test_headless_server();
    let (api_tx, api_request_rx) = mpsc::channel(1);
    drop(api_tx);
    server.api_request_rx = api_request_rx;

    for _ in 0..16 {
        server.next_loop_event(None).await;
        if !server.api_request_open {
            break;
        }
    }
    assert!(!server.api_request_open, "the closed channel was noticed");
    assert!(server.lifecycle.stop_requested());
    server.initiate_shutdown();
    assert_eq!(server.lifecycle.phase(), ShutdownPhase::Stopping);
    shutdown_test_runtimes(&mut server);
}

#[test]
fn server_event_drain_is_bounded_and_keeps_remaining_events_in_order() {
    let mut server = test_headless_server();
    let (writer, control_rx, _render_rx) = test_client_writer();
    server.insert_test_client(
        42,
        ClientConnection::new(
            (80, 24),
            shepr_core::geometry::HostCell::Unknown,
            42,
            writer,
        ),
    );

    let event_count = crate::limits::SERVER_EVENT_DRAIN_LIMIT + 2;
    let (server_event_tx, server_event_rx) =
        tokio::sync::mpsc::channel(crate::limits::SERVER_EVENT_DRAIN_LIMIT + 2);
    server.server_event_tx = server_event_tx;
    server.server_event_rx = server_event_rx;
    for index in 0..event_count {
        server
            .server_event_tx
            .try_send(ServerEvent::PasteRejected {
                client_id: ClientId::test_new(42),
                size: index + 1,
            })
            .expect("test precondition");
    }

    assert!(!server.test_drain_server_events());
    assert_eq!(server.server_event_rx.len(), 2);
    for expected_size in 1..=crate::limits::SERVER_EVENT_DRAIN_LIMIT {
        let ServerMessage::ClientShellError {
            kind: shepr_protocol::NoticeKind::LimitExceeded(error),
        } = read_server_message(
            control_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("first server event batch is reported"),
        )
        else {
            panic!("expected paste rejection notice");
        };
        assert_eq!(error.actual, expected_size);
        assert_eq!(error.limit.max(), shepr_protocol::MAX_INPUT_PAYLOAD);
    }

    assert!(!server.test_drain_server_events());
    for expected_size in (crate::limits::SERVER_EVENT_DRAIN_LIMIT + 1)..=event_count {
        let ServerMessage::ClientShellError {
            kind: shepr_protocol::NoticeKind::LimitExceeded(error),
        } = read_server_message(
            control_rx
                .recv_timeout(Duration::from_secs(1))
                .expect("remaining server events are reported on the next pass"),
        )
        else {
            panic!("expected paste rejection notice");
        };
        assert_eq!(error.actual, expected_size);
        assert_eq!(error.limit.max(), shepr_protocol::MAX_INPUT_PAYLOAD);
    }
    assert_eq!(server.server_event_rx.len(), 0);
    shutdown_test_runtimes(&mut server);
}

#[test]
fn headless_api_request_drains_all_pending_internal_events_before_reading_state() {
    let mut server = test_headless_server();
    for _ in 0..=crate::limits::APP_EVENT_DRAIN_LIMIT {
        server
            .outputs
            .event_sender()
            .try_send(AppEvent::GitStatusRefreshed {
                outcome: shepr_git::RefreshOutcome::empty(),
            })
            .expect("test precondition");
    }

    let (respond_to, response_rx) = std::sync::mpsc::channel();
    // An empty git refresh has no render impact, so the returned `changed` flag is
    // not asserted; this test only covers draining past the per-batch limit.
    server.handle_api_request_with_shutdown_check(shepr_api::ApiRequestMessage {
        probe: None,
        request: shepr_api::schema::AppRequest {
            id: "headless_capture_after_events".into(),
            method: shepr_api::schema::AppMethod::DetectCapture(shepr_api::schema::PaneTarget {
                pane_id: "w9:p9".into(),
            }),
        },
        respond_to,
    });
    let response = response_rx
        .recv_timeout(Duration::from_millis(100))
        .expect("test precondition");
    let response: serde_json::Value =
        serde_json::from_str(&crate::test_support::test_json(&response))
            .expect("test precondition");

    assert_eq!(response["error"]["code"], "pane_not_found");
    assert!(server.outputs.no_queued_events());
}

#[test]
fn api_request_drain_is_bounded_and_keeps_remaining_requests_in_order() {
    let mut server = test_headless_server();
    server.app.test_state_mut().test_set_workspaces(vec![
        shepr_mux::workspace::Workspace::test_new("bounded-api"),
    ]);
    let request_count = crate::limits::API_REQUEST_DRAIN_LIMIT + 2;
    let (api_tx, api_rx) = tokio::sync::mpsc::channel(request_count);
    server.api_request_rx = api_rx;
    let mut responses = Vec::with_capacity(request_count);
    for index in 0..request_count {
        let (respond_to, response_rx) = std::sync::mpsc::channel();
        assert!(
            api_tx
                .try_send(shepr_api::ApiRequestMessage {
                    probe: None,
                    request: shepr_api::schema::AppRequest {
                        id: format!("bounded-{index}"),
                        method: shepr_api::schema::AppMethod::DetectCapture(
                            shepr_api::schema::PaneTarget {
                                pane_id: format!("w999:p{index}"),
                            },
                        ),
                    },
                    respond_to,
                })
                .is_ok()
        );
        responses.push(response_rx);
    }

    server.drain_api_requests_with_shutdown_check();
    assert_eq!(
        server.api_request_rx.len(),
        request_count - crate::limits::API_REQUEST_DRAIN_LIMIT
    );
    for (index, response_rx) in responses
        .iter()
        .take(crate::limits::API_REQUEST_DRAIN_LIMIT)
        .enumerate()
    {
        let error = response_rx
            .try_recv()
            .expect("first API request batch is answered")
            .expect_err("test pane does not exist");
        assert_eq!(
            error.into_message(),
            format!("pane w999:p{index} not found")
        );
    }
    for response_rx in responses
        .iter()
        .skip(crate::limits::API_REQUEST_DRAIN_LIMIT)
    {
        assert!(response_rx.try_recv().is_err());
    }

    server.drain_api_requests_with_shutdown_check();
    for (index, response_rx) in responses
        .iter()
        .enumerate()
        .skip(crate::limits::API_REQUEST_DRAIN_LIMIT)
    {
        let error = response_rx
            .try_recv()
            .expect("remaining API request is answered on the next pass")
            .expect_err("test pane does not exist");
        assert_eq!(
            error.into_message(),
            format!("pane w999:p{index} not found")
        );
    }
    assert_eq!(server.api_request_rx.len(), 0);
    shutdown_test_runtimes(&mut server);
}
