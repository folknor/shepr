use super::*;

#[tokio::test]
async fn only_one_client_can_start_a_waiting_pane() {
    let mut server = test_headless_server();
    // Keep a shell reading its PTY so the resume command cannot race the
    // default test shell, which exits at once, before the input is queued.
    server
        .app
        .set_test_shell(shepr_test_support::fixture::idle_shell());
    let workspace = shepr_mux::workspace::Workspace::test_new("restored");
    let pane_id = workspace.tree().root();
    server
        .app
        .test_state_mut()
        .test_set_workspaces(vec![workspace]);
    server
        .app
        .test_state_mut()
        .terminal_mut(pane_id)
        .plan_agent_resume(crate::test_support::test_codex_plan(
            "codex-session",
            vec![crate::app::exiting_test_command().into()],
        ));

    server.render_now();
    assert_eq!(
        server
            .app
            .state()
            .ws(0)
            .spawn_geometry()
            .map(|geometry| geometry.area),
        Some(server.app.state().settings().headless_rect())
    );

    let now = Instant::now();
    assert!(!server.handle_scheduled_tasks_headless(now));
    assert!(server.app.test_runtimes_mut().get(&pane_id).is_none());
    let public_id = server.app.state().pane(pane_id).expect("pane").public_id();
    server
        .app
        .start_restored_pane(public_id)
        .expect("choose resume");
    assert!(server.app.start_restored_pane(public_id).is_err());
    settle_resume_launch(&mut server, pane_id).await;
    shutdown_test_runtimes(&mut server);
}

async fn settle_resume_launch(server: &mut HeadlessServer, pane_id: shepr_core::layout::PaneId) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while server
        .app
        .state()
        .terminal(pane_id)
        .expect("the pane is in the state")
        .agent_resume()
        .is_pending()
    {
        let event = tokio::time::timeout_at(deadline, server.outputs.next_event())
            .await
            .expect("the resume launch settles");
        server.app.handle_internal_event(event);
    }
}
