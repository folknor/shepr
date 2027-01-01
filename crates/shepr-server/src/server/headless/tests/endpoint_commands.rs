use super::*;

#[tokio::test]
async fn client_shell_attach_seeds_workspace() {
    let mut server = test_headless_server();
    server.app.test_state_mut().test_set_workspaces(Vec::new());
    server.app.test_state_mut().seed_bookmark_index(None);
    let (writer, _control_rx, _render_rx) = test_client_writer();

    assert!(
        server.test_handle_server_event(ServerEvent::ShellConnected {
            client_id: ClientId::test_new(6),
            geometry: shepr_core::geometry::HostGeometry::new(
                shepr_core::geometry::GridSize::clamped(80, 23),
                shepr_core::geometry::HostCell::Unknown
            ),
            mouse_capture: false,
            surface_active: true,
            outbox: writer,
        })
    );

    assert_eq!(server.app.state().workspaces().len(), 1);
    // The connecting client is the automatic creation's trigger: the workspace
    // is sized for it and it controls it, and the client views it. No
    // navigation effect ran, so the session's bookmark is untouched.
    let created = server.app.state().ws(0).id();
    let client_id = ClientId::test_new(6);
    assert_eq!(
        server
            .app
            .state()
            .ws(0)
            .spawn_geometry()
            .map(|geometry| geometry.area),
        Some(Rect::new(0, 0, 80, 23))
    );
    assert_eq!(
        server.clients.geometry_controller(&created),
        Some(client_id)
    );
    assert_eq!(server.shell_target_for_client(client_id), Some(created));
    assert_eq!(server.app.state().workspaces().bookmark(), None);
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn client_shell_snapshot_presents_unknown_agent_as_idle() {
    let mut server = test_headless_server();
    let workspace = shepr_mux::workspace::Workspace::test_new("endpoint");
    let pane_id = workspace.tree().root();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![workspace]);
    server.app.test_state_mut().seed_bookmark_index(Some(0));
    server
        .app
        .test_state_mut()
        .terminal_mut(pane_id)
        .set_detected_state(
            Some(shepr_agent::Agent::Pi),
            shepr_agent::AgentState::Unknown,
        );

    let (writer, control_rx, _render_rx) = test_client_writer();
    server.test_handle_server_event(ServerEvent::ShellConnected {
        client_id: ClientId::test_new(78),
        geometry: shepr_core::geometry::HostGeometry::new(
            shepr_core::geometry::GridSize::clamped(80, 24),
            shepr_core::geometry::HostCell::Unknown,
        ),
        mouse_capture: false,
        surface_active: false,
        outbox: writer,
    });

    let snapshot = client_shell_snapshot(&control_rx);
    assert_eq!(
        snapshot.agents[0].agent_status,
        shepr_api::schema::AgentStatus::Idle
    );
    assert_eq!(
        snapshot.workspaces[0].agent_status,
        shepr_api::schema::AgentStatus::Idle
    );
    assert!(control_rx.try_recv().is_err());
}

#[tokio::test]
async fn client_shell_endpoint_request_uses_the_selected_connection() {
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("endpoint")]);
    server.app.test_state_mut().seed_bookmark_index(Some(0));
    let (writer, control_rx, _render_rx) = test_client_writer();
    let client_id = ClientId::test_new(41);
    assert!(
        server.test_handle_server_event(ServerEvent::ShellConnected {
            client_id,
            geometry: shepr_core::geometry::HostGeometry::new(
                shepr_core::geometry::GridSize::clamped(80, 23),
                shepr_core::geometry::HostCell::Unknown
            ),
            mouse_capture: false,
            surface_active: true,
            outbox: writer,
        })
    );
    let _initial_snapshot = client_shell_snapshot(&control_rx);
    let boot_id = server.client_shell_boot_id.clone();
    let workspace_id = server.app.state().ws(0).id();
    // A rename is a UI mutation, so each accepted request asks for a render.
    // The second arrives before the first was answered and simply runs
    // after it.
    let ids = [
        shepr_protocol::RequestId::allocate(),
        shepr_protocol::RequestId::allocate(),
    ];
    for (request_id, label) in ids.iter().cloned().zip(["first", "renamed"]) {
        let command = Box::new(EndpointCommand::WorkspaceRename(
            shepr_protocol::command::WorkspaceRenameParams {
                workspace_id,
                label: Some(label.into()),
            },
        ));
        assert!(
            server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
                client_id,
                boot_id: boot_id.clone(),
                request_id,
                command,
            })
        );
    }
    assert!(
        control_rx.recv_timeout(Duration::from_millis(50)).is_err(),
        "a reply waits for the render its command asked for"
    );

    // The loop's order: render, then flush the held replies.
    server.render_now();
    server.release_endpoint_replies(ReleaseMode::WithinBudget);

    let ServerMessage::EndpointSnapshot(snapshot) =
        read_server_message(control_rx.recv().expect("renamed projection"))
    else {
        panic!("the projection the commands changed goes out before their replies");
    };
    assert_eq!(snapshot.workspaces[0].label, "renamed");
    for expected in &ids {
        match read_server_message(control_rx.recv().expect("endpoint response")) {
            ServerMessage::ClientShellEndpointResponse {
                boot_id: response_boot_id,
                request_id,
                result,
            } => {
                assert_eq!(response_boot_id, boot_id);
                assert_eq!(&request_id, expected, "replies leave in command order");
                assert!(matches!(
                    result,
                    Ok(shepr_protocol::command::EndpointReply::WorkspaceInfo { .. })
                ));
            }
            other => panic!("expected client shell endpoint response, got {other:?}"),
        }
    }
    assert!(
        server
            .clients
            .iter()
            .all(|(_, client)| client.outbox.held_reply_count() == 0)
    );
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn immediate_endpoint_replies_stay_after_earlier_commands() {
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("ordered")]);
    server.app.test_state_mut().seed_bookmark_index(Some(0));
    let (control, _render) = connect_matching_test_shell(&mut server, 40);
    let _initial_snapshot = client_shell_snapshot(&control);
    let client_id = ClientId::test_new(40);
    let current_boot = server.client_shell_boot_id.clone();
    let workspace_id = server.app.state().ws(0).id();
    let [held, stale, deactivate, inactive, activate] =
        std::array::from_fn(|_| shepr_protocol::RequestId::allocate());

    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: current_boot.clone(),
        request_id: held.clone(),
        command: Box::new(EndpointCommand::WorkspaceRename(
            shepr_protocol::command::WorkspaceRenameParams {
                workspace_id,
                label: Some("updated".into()),
            },
        )),
    });
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: shepr_test_fixtures::fixed_boot_id(2),
        request_id: stale.clone(),
        command: Box::new(EndpointCommand::PaneClear(
            shepr_protocol::command::PaneTarget {
                pane_id: shepr_test_fixtures::id("w1:p1"),
            },
        )),
    });
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: current_boot.clone(),
        request_id: deactivate.clone(),
        command: Box::new(EndpointCommand::ClientShellSurfaceSet(
            shepr_protocol::command::ClientShellSurfaceSetParams { active: false },
        )),
    });
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: current_boot.clone(),
        request_id: inactive.clone(),
        command: Box::new(EndpointCommand::PaneClear(
            shepr_protocol::command::PaneTarget {
                pane_id: shepr_test_fixtures::id("w1:p1"),
            },
        )),
    });
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: current_boot.clone(),
        request_id: activate.clone(),
        command: Box::new(EndpointCommand::ClientShellSurfaceSet(
            shepr_protocol::command::ClientShellSurfaceSetParams { active: true },
        )),
    });

    server.render_now();
    server.release_endpoint_replies(ReleaseMode::WithinBudget);
    let mut replies = Vec::new();
    while replies.len() < 5 {
        if let ServerMessage::ClientShellEndpointResponse {
            request_id, result, ..
        } = read_server_message(
            control
                .recv_timeout(Duration::from_secs(1))
                .expect("ordered endpoint replies"),
        ) {
            replies.push((request_id, result));
        }
    }
    assert_eq!(
        replies.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>(),
        [held, stale, deactivate, inactive, activate]
    );
    assert!(matches!(
        &replies[1].1,
        Err(shepr_protocol::command::EndpointError::StaleBoot)
    ));
    assert!(matches!(
        &replies[2].1,
        Ok(shepr_protocol::command::EndpointReply::ClientShellSurfaceSet { active: false, .. })
    ));
    assert!(matches!(
        &replies[3].1,
        Err(shepr_protocol::command::EndpointError::SurfaceInactive)
    ));
    assert!(matches!(
        &replies[4].1,
        Ok(shepr_protocol::command::EndpointReply::ClientShellSurfaceSet { active: true, .. })
    ));
    assert!(
        server
            .clients
            .iter()
            .all(|(_, client)| client.outbox.held_reply_count() == 0)
    );
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn endpoint_requests_dirty_immediate_sources_for_view_changes_only() {
    let mut server = test_headless_server();
    let _input = install_focused_test_runtime(&mut server, b"BASE");
    server
        .app
        .test_state_mut()
        .test_push_workspace(shepr_mux::workspace::Workspace::test_new("second"));
    let (control, _render) = connect_matching_test_shell(&mut server, 45);
    let _initial_snapshot = client_shell_snapshot(&control);
    server.immediate_pty_sources_dirty = false;
    let boot_id = server.client_shell_boot_id.clone();
    let client_id = ClientId::test_new(45);

    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: boot_id.clone(),
        request_id: shepr_protocol::RequestId::allocate(),
        command: Box::new(EndpointCommand::PaneScroll(
            shepr_protocol::command::PaneScrollParams {
                pane_id: shepr_test_fixtures::id("w1:p1"),
                offset_from_bottom: 0,
            },
        )),
    });
    assert!(
        !server.immediate_pty_sources_dirty,
        "pane scrolling changes its surface but not the set of immediate PTY sources"
    );

    let second_workspace = server.app.state().ws(1).id();
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id,
        request_id: shepr_protocol::RequestId::allocate(),
        command: Box::new(EndpointCommand::WorkspaceFocus(
            shepr_protocol::command::WorkspaceTarget {
                workspace_id: second_workspace,
            },
        )),
    });
    assert!(
        server.immediate_pty_sources_dirty,
        "moving a client to another workspace changes the immediate PTY sources"
    );
    server.immediate_pty_sources_dirty = false;
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: server.client_shell_boot_id.clone(),
        request_id: shepr_protocol::RequestId::allocate(),
        command: Box::new(EndpointCommand::ClientShellSurfaceSet(
            shepr_protocol::command::ClientShellSurfaceSetParams { active: false },
        )),
    });
    assert!(
        server.immediate_pty_sources_dirty,
        "removing an active surface changes which client views contribute sources"
    );
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn an_endpoint_error_reply_is_held_until_the_flush() {
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("no-render")]);
    server.app.test_state_mut().seed_bookmark_index(Some(0));
    let (writer, control_rx, _render_rx) = test_client_writer();
    let client_id = ClientId::test_new(42);
    assert!(
        server.test_handle_server_event(ServerEvent::ShellConnected {
            client_id,
            geometry: shepr_core::geometry::HostGeometry::new(
                shepr_core::geometry::GridSize::clamped(80, 23),
                shepr_core::geometry::HostCell::Unknown
            ),
            mouse_capture: false,
            surface_active: true,
            outbox: writer,
        })
    );
    let _initial_snapshot = client_shell_snapshot(&control_rx);

    // Focusing a pane that does not exist fails; its error is held like
    // any other reply until the loop flushes.
    let missing_pane = shepr_protocol::RequestId::allocate();
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: server.client_shell_boot_id.clone(),
        request_id: missing_pane.clone(),
        command: Box::new(EndpointCommand::PaneFocus(
            shepr_protocol::command::PaneTarget {
                pane_id: shepr_test_fixtures::id("w999:p999"),
            },
        )),
    });
    assert_eq!(server.clients[&client_id].outbox.held_reply_count(), 1);
    server.release_endpoint_replies(ReleaseMode::WithinBudget);
    let ServerMessage::ClientShellEndpointResponse {
        request_id,
        result: Err(_),
        ..
    } = read_server_message(control_rx.recv().expect("error response"))
    else {
        panic!("expected an endpoint error response");
    };
    assert_eq!(request_id, missing_pane);
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn an_endpoint_reply_for_a_departed_client_is_dropped() {
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("departed")]);
    server.app.test_state_mut().seed_bookmark_index(Some(0));
    let (writer, control_rx, _render_rx) = test_client_writer();
    let client_id = ClientId::test_new(43);
    assert!(
        server.test_handle_server_event(ServerEvent::ShellConnected {
            client_id,
            geometry: shepr_core::geometry::HostGeometry::new(
                shepr_core::geometry::GridSize::clamped(80, 23),
                shepr_core::geometry::HostCell::Unknown
            ),
            mouse_capture: false,
            surface_active: true,
            outbox: writer,
        })
    );
    let _initial_snapshot = client_shell_snapshot(&control_rx);
    let workspace_id = server.app.state().ws(0).id();
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id,
        boot_id: server.client_shell_boot_id.clone(),
        request_id: shepr_protocol::RequestId::allocate(),
        command: Box::new(EndpointCommand::WorkspaceRename(
            shepr_protocol::command::WorkspaceRenameParams {
                workspace_id,
                label: Some("gone".into()),
            },
        )),
    });
    assert!(server.test_handle_server_event(ServerEvent::Detached { client_id }));
    server.release_endpoint_replies(ReleaseMode::WithinBudget);
    assert!(
        server
            .clients
            .iter()
            .all(|(_, client)| client.outbox.held_reply_count() == 0)
    );
    assert!(!server.clients.contains_key(&client_id));
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn interrupt_refuses_a_changed_focus_or_a_pane_waiting_for_resume() {
    use shepr_protocol::command::{EndpointReply, InterruptParams};
    let mut server = test_headless_server();
    let first = shepr_mux::workspace::Workspace::test_new("first");
    let second = shepr_mux::workspace::Workspace::test_new("second");
    let second_id = second.id();
    let root = first.tree().root();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![first, second]);
    server.app.test_state_mut().seed_bookmark_index(Some(0));
    server
        .app
        .test_state_mut()
        .terminal_mut(root)
        .plan_agent_resume(crate::test_support::test_codex_plan(
            "saved",
            vec![crate::app::exiting_test_command().into()],
        ));
    let pane_id = focused_test_pane(&server);
    let (control, _render) = connect_matching_test_shell(&mut server, 41);
    let _snapshot = client_shell_snapshot(&control);
    let client = ClientId::test_new(41);
    for (id, expected) in [(1, "resume"), (2, "focus")] {
        if id == 2 {
            assert!(server.place_test_client_on_workspace(client, &second_id));
        }
        let request_id = shepr_protocol::RequestId::allocate();
        server.handle_client_shell_endpoint_request(
            client,
            server.client_shell_boot_id.clone(),
            request_id.clone(),
            EndpointCommand::Interrupt(InterruptParams {
                id,
                pane_id,
                agent: shepr_agent::Agent::Claude,
                state_change_seq: shepr_agent::StateChangeSeq::NEVER,
            }),
        );
        server.release_endpoint_replies(ReleaseMode::WithinBudget);
        let ServerMessage::ClientShellEndpointResponse {
            request_id: returned,
            result: Ok(EndpointReply::Interrupt(answer)),
            ..
        } = read_server_message(control.recv_timeout(Duration::from_secs(1)).expect("reply"))
        else {
            panic!("interrupt reply")
        };
        assert_eq!(returned, request_id);
        assert_eq!(answer.id, id);
        assert!(!answer.sent);
        assert!(answer.reason.expect("reason").contains(expected));
    }
    shutdown_test_runtimes(&mut server);
}

/// The worker may have recorded the order before it went away, so the answer
/// must not read as proof that nothing was sent.
#[tokio::test]
async fn a_master_worker_that_vanishes_does_not_refuse_the_order() {
    use shepr_protocol::command::{EndpointReply, MasterMessage};
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("endpoint")]);
    let mut orders = server.app.test_vanishing_master();
    let (control, _render) = connect_matching_test_shell(&mut server, 41);
    let _snapshot = client_shell_snapshot(&control);
    let order = shepr_api::schema::master::Command::Say {
        id: "chat".into(),
        revision: 0,
        accounts: vec![],
        text: "order".into(),
    };
    server.handle_client_shell_endpoint_request(
        ClientId::test_new(41),
        server.client_shell_boot_id.clone(),
        shepr_protocol::RequestId::allocate(),
        EndpointCommand::Master(MasterMessage {
            id: 7,
            body: serde_json::to_string(&order).expect("order"),
        }),
    );
    drop(orders.try_recv().expect("the worker took the order"));
    let done = tokio::time::timeout(Duration::from_secs(5), server.completions.1.recv())
        .await
        .expect("completion deadline")
        .expect("completion");
    server.finish_completion(done);
    server.release_endpoint_replies(ReleaseMode::WithinBudget);
    let ServerMessage::ClientShellEndpointResponse {
        result: Ok(EndpointReply::Master(answer)),
        ..
    } = read_server_message(
        control
            .recv_timeout(Duration::from_secs(1))
            .expect("Master reply"),
    )
    else {
        panic!("expected a Master reply");
    };
    assert_eq!(answer.id, 7);
    let error: shepr_api::schema::ErrorResponse =
        serde_json::from_str(&answer.body).expect("an error answer");
    assert_eq!(
        error.error.code,
        shepr_api::error::ApiErrorCode::TransportError
    );
    assert_eq!(
        error.error.stage,
        shepr_api::error::FailureStage::Unconfirmed
    );
}

#[tokio::test]
async fn background_master_request_rejects_other_methods_without_selecting_a_pane() {
    use shepr_protocol::command::{EndpointReply, MasterMessage};
    let mut server = test_headless_server();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![shepr_mux::workspace::Workspace::test_new("endpoint")]);
    let (writer, control, _render) = test_client_writer();
    let client = ClientId::test_new(1);
    server.test_handle_server_event(ServerEvent::ShellConnected {
        client_id: client,
        geometry: shepr_core::geometry::HostGeometry::new(
            shepr_core::geometry::GridSize::clamped(80, 24),
            shepr_core::geometry::HostCell::Unknown,
        ),
        mouse_capture: false,
        surface_active: false,
        outbox: writer,
    });
    let _snapshot = client_shell_snapshot(&control);
    let id = shepr_protocol::RequestId::allocate();
    server.test_handle_server_event(ServerEvent::ShellEndpointRequest {
        client_id: client,
        boot_id: server.client_shell_boot_id.clone(),
        request_id: id.clone(),
        command: Box::new(EndpointCommand::Master(MasterMessage {
            id: 7,
            body: r#"{"method":"ping","id":"other"}"#.into(),
        })),
    });
    let done = tokio::time::timeout(Duration::from_secs(5), server.completions.1.recv())
        .await
        .expect("completion deadline")
        .expect("completion");
    server.finish_completion(done);
    server.release_endpoint_replies(ReleaseMode::WithinBudget);
    let ServerMessage::ClientShellEndpointResponse {
        request_id,
        result: Ok(EndpointReply::Master(answer)),
        ..
    } = read_server_message(
        control
            .recv_timeout(Duration::from_secs(1))
            .expect("Master reply"),
    )
    else {
        panic!("expected a Master reply");
    };
    assert_eq!(request_id, id);
    assert_eq!(answer.id, 7);
    let error: shepr_api::schema::ErrorResponse =
        serde_json::from_str(&answer.body).expect("method rejected");
    assert_eq!(
        error.error.code,
        shepr_api::error::ApiErrorCode::InvalidRequest
    );
    assert!(!server.clients[&client].shell_state().is_surface_active());
}
