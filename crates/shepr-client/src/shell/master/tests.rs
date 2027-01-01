use super::*;
use crate::shell::{
    ClientShellAction,
    navigation::location::Location,
    tests::{frame_rows, machine_named, press, snapshot, state_with_machines, state_with_remote},
};
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use shepr_api::{
    error::{ApiError, ApiErrorCode, encode_result},
    schema::master::Action,
};
use shepr_termio::input::raw_input::RawInputEvent;

#[test]
fn master_route_tracks_configuration_and_connection() {
    use crate::endpoint::EndpointFailureStatus;
    let (absent, _) = state_with_remote();
    assert_eq!(absent.master_status(), MasterStatus::Unconfigured);
    let (mut state, id) = state_with_machines(&[machine_named("Speilegg", "test.invalid")]);
    let guide = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/drive.md"),
    )
    .expect("read docs/drive.md");
    assert!(guide.contains(&format!("Master lives on {HOST}.")));
    assert_eq!(state.master_status(), MasterStatus::Unknown);
    assert!(state.handle_input_bytes(b"\x01m").requests.is_empty());
    assert!(state.master_open());
    assert!(!draw(&mut state).contains("Master offline"));
    state.set_endpoint_status(&id, EndpointFailureStatus::Reconnecting);
    assert_eq!(state.master_status(), MasterStatus::Offline);
    assert!(draw(&mut state).contains(&format!("Master offline. Check {HOST}")));
}

fn shell() -> ClientShellState {
    let (mut state, _) = state_with_machines(&[machine_named("Speilegg", "test.invalid")]);
    let opened = state.handle_input_bytes(b"\x01m");
    assert!(state.master_open() && opened.requests.is_empty());
    assert_eq!(step(&mut state), Some(Command::Status));
    state
}

fn step(state: &mut ClientShellState) -> Option<Command> {
    let mut sent = None;
    state.service_master(state.now, |target, message| {
        assert_eq!(target.boot, crate::tests::test_boot_id("remote-boot"));
        sent = Some(serde_json::from_str(&message.body).expect("Master command"));
        true
    });
    sent
}

fn pending_id(state: &ClientShellState) -> u64 {
    state
        .chat
        .as_ref()
        .expect("open Master")
        .pending
        .as_ref()
        .expect("waiting for Master")
        .id
}

fn reply(state: &mut ClientShellState, result: ResponseResult) -> Option<Command> {
    let id = pending_id(state);
    state.master.push(MasterMessage {
        id,
        body: encode_result("master".into(), Ok(result)),
    });
    step(state)
}

fn status(revision: usize, state: State) -> ResponseResult {
    ResponseResult::MasterStatus {
        conversation: Conversation {
            id: "thread".into(),
            revision,
            state,
        },
        runtime: Runtime::default(),
    }
}

fn page(revision: usize, state: State, events: Vec<Event>, draft: &str) -> ResponseResult {
    ResponseResult::MasterPage(Page {
        conversation: Conversation {
            id: "thread".into(),
            revision,
            state,
        },
        times: vec![None; events.len()],
        events,
        draft: draft.into(),
    })
}

fn draw(state: &mut ClientShellState) -> String {
    frame_rows(&state.compose(96, 24).expect("frame")).join("\n")
}

fn key(state: &mut ClientShellState, code: KeyCode) {
    let result = press(state, code, KeyModifiers::NONE);
    assert!(
        result.requests.is_empty(),
        "Master leaked a key to the pane"
    );
}

fn idle() -> ClientShellState {
    let mut state = shell();
    assert!(reply(&mut state, status(0, State::Idle)).is_none());
    assert!(draw(&mut state).contains("What needs doing?"));
    state
}

fn approval() -> Event {
    Event::Approval {
        action: Action::Prompt {
            agent: None,
            machine: "desk".into(),
            pane_id: "w1:p2".parse().expect("pane"),
            directory: "/project".into(),
            offer: "private".into(),
            text: "Review this\nthen stop".into(),
        },
    }
}

fn mouse(
    state: &mut ClientShellState,
    kind: MouseEventKind,
    (column, row): (u16, u16),
) -> crate::shell::ClientShellInput {
    let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })]);
    assert!(outcome.requests.is_empty(), "Master leaked a mouse event");
    outcome
}

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const DRAG: MouseEventKind = MouseEventKind::Drag(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

/// The remote machine's workspace row, with its location.
fn remote_workspace(state: &ClientShellState) -> ((u16, u16), Location) {
    let hit = state
        .drawn()
        .workspaces()
        .find(|hit| !hit.location.endpoint.is_local())
        .expect("remote workspace beside Master");
    ((hit.rect.x + 1, hit.rect.y), hit.location.clone())
}

#[test]
fn the_master_button_stays_above_the_machines_and_toggles_the_chat() {
    for collapsed in [false, true] {
        let (mut state, _) = state_with_machines(&[machine_named("Speilegg", "test.invalid")]);
        state.chrome.set_collapsed(collapsed);
        let before = draw(&mut state);
        let button = state.drawn().master_button();
        assert_eq!((button.y, button.height), (0, 1), "{before}");
        assert!(state.drawn().machines().all(|hit| hit.rect.y > 0));

        mouse(&mut state, DOWN, (button.x, 0));
        assert!(state.master_open());
        mouse(&mut state, UP, (button.x, 0));
        assert!(state.master_open(), "the opening click ends here");
        draw(&mut state);
        assert_eq!(state.drawn().master_button(), button);
        assert!(state.drawn().machines().next().is_some());
        assert!(state.pane_hits().is_empty());

        state.handle_input_bytes(b"keep");
        mouse(&mut state, DOWN, (button.x, 0));
        assert!(state.master_open());
        assert!(mouse(&mut state, UP, (button.x, 0)).actions.is_empty());
        assert!(!state.master_open());
        assert_eq!(draw(&mut state), before);
        state.handle_input_bytes(b"\x01m");
        assert!(draw(&mut state).contains("keep"));
    }
}

#[test]
fn a_sidebar_row_beside_master_navigates_on_a_completed_click_only() {
    let mut state = idle();
    let (_, remote) = remote_workspace(&state);
    crate::shell::tests::add_second_workspace(&mut state, &remote.endpoint);
    draw(&mut state);
    let (row, location) = remote_workspace(&state);

    // Dragging off the row cancels, even when the pointer returns to it.
    mouse(&mut state, DOWN, row);
    mouse(&mut state, DRAG, (row.0, 0));
    mouse(&mut state, DRAG, row);
    assert!(mouse(&mut state, UP, row).actions.is_empty());
    assert!(state.master_open());

    // So does losing the terminal's focus.
    mouse(&mut state, DOWN, row);
    state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
    assert!(mouse(&mut state, UP, row).actions.is_empty());
    assert!(state.master_open());

    assert!(mouse(&mut state, DOWN, row).actions.is_empty());
    assert!(state.master_open());
    let done = mouse(&mut state, UP, row);
    assert!(!state.master_open());
    assert!(
        matches!(done.actions.as_slice(), [ClientShellAction::ActivateEndpoint(to)]
        if *to == location)
    );
}

#[test]
fn a_reconnect_between_press_and_release_cancels_the_click() {
    let mut state = idle();
    let (row, location) = remote_workspace(&state);
    mouse(&mut state, DOWN, row);
    let same = state
        .endpoints
        .iter()
        .find(|e| e.endpoint_id == location.endpoint)
        .and_then(|e| e.snapshot())
        .expect("remote snapshot")
        .clone();
    state.connect_endpoint_with_snapshot(&location.endpoint, 2, Box::new(same));
    assert!(mouse(&mut state, UP, row).actions.is_empty());
    assert!(state.master_open());

    // The row on screen still shows the old connection, so a whole click on it is stale too.
    mouse(&mut state, DOWN, row);
    assert!(mouse(&mut state, UP, row).actions.is_empty());
    assert!(state.master_open());
    draw(&mut state);
    mouse(&mut state, DOWN, row);
    assert_eq!(mouse(&mut state, UP, row).actions.len(), 1);
}

#[test]
fn a_click_that_a_key_interrupts_never_reaches_the_pane_behind_master() {
    let mut state = shell();
    let generation = state.endpoints.active.generation().expect("local");
    let mut reporting = crate::shell::tests::surface();
    reporting.surface_revision = reporting.surface_revision.checked_next().expect("revision");
    reporting.panes[0].mouse_reporting = true;
    state.receive_pane_surface_from(reporting, generation);
    draw(&mut state);
    let (row, _) = remote_workspace(&state);
    mouse(&mut state, DOWN, row);
    key(&mut state, KeyCode::Esc);
    draw(&mut state);
    let pane = state.pane_hits()[0].content_rect;
    // The helper asserts that neither event sends the pane anything.
    assert!(mouse(&mut state, DRAG, (pane.x, pane.y)).actions.is_empty());
    assert!(mouse(&mut state, UP, (pane.x, pane.y)).actions.is_empty());
    // The next press is the pane's own.
    let press = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind: DOWN,
        column: pane.x,
        row: pane.y,
        modifiers: KeyModifiers::NONE,
    })]);
    assert!(!press.requests.is_empty());
}

#[test]
fn the_rest_of_the_sidebar_is_inert_and_a_narrow_terminal_gives_master_the_screen() {
    let mut state = idle();
    let (row, _) = remote_workspace(&state);
    let divider = state.drawn().sidebar_divider();
    let menu = state.drawn().global_launcher();
    let width = state.chrome.width();
    assert!(!mouse(&mut state, MouseEventKind::ScrollUp, row).repaint);
    for point in [(divider.x, divider.y + 4), (menu.x, menu.y)] {
        mouse(&mut state, DOWN, point);
        mouse(&mut state, DRAG, (point.0 + 3, point.1));
        assert!(!mouse(&mut state, UP, (point.0 + 3, point.1)).resize);
    }
    assert!(state.master_open() && state.overlay.is_none());
    assert_eq!(state.chrome.width(), width);

    let beside = width + crate::limits::MASTER_MIN_COLS;
    state.compose(beside, 24).expect("just wide enough");
    assert_eq!(state.drawn().sidebar_area().width, width);
    let frame = state.compose(beside - 1, 24).expect("too narrow");
    assert!(state.drawn().sidebar_area().is_empty());
    assert!(state.drawn().master_button().is_empty());
    assert!(frame_rows(&frame)[0].starts_with("  Master"));
    assert!(state.drawn().workspaces().next().is_none());
}

#[test]
fn closing_master_replaces_its_frame_while_the_panes_cannot_be_drawn() {
    let mut state = idle();
    let mut newer = state.endpoints.active.snapshot().expect("local").clone();
    newer.revision = shepr_test_fixtures::counter_at::<shepr_protocol::ProjectionRevision>(2);
    state.set_snapshot(Box::new(newer));
    assert!(!state.presentation.can_draw(true));
    assert!(draw(&mut state).contains("What needs doing?"));
    key(&mut state, KeyCode::Esc);
    let frame = draw(&mut state);
    assert!(!frame.contains("What needs doing?") && !frame.contains("LIVE"));
    assert!(frame.contains("machines"));
    // From here on the ordinary rule holds: the last frame stays until the pair exists.
    assert!(state.compose(96, 24).is_none());
}

#[test]
fn offline_master_keeps_draft_and_never_uses_the_selected_machine() {
    let (mut state, _) = state_with_remote();
    let before = draw(&mut state);
    assert!(before.contains("LIVE"));
    assert!(state.handle_input_bytes(b"\x01mkeep").requests.is_empty());
    assert!(step(&mut state).is_none());
    key(&mut state, KeyCode::Enter);
    assert!(step(&mut state).is_none());
    let frame = draw(&mut state);
    assert!(frame.contains(&format!("Configure {HOST} in client.toml")));
    assert!(frame.contains("keep"));
    assert!(!frame.contains("LIVE"));
    assert!(state.master_deadline().is_none());
    key(&mut state, KeyCode::Esc);
    assert_eq!(draw(&mut state), before);
    state.handle_input_bytes(b"\x01m");
    assert!(draw(&mut state).contains("keep"));
}

#[test]
fn one_submission_preserves_multiline_paste_and_edits_made_while_waiting() {
    let mut state = idle();
    let paste = state.handle_raw_events(vec![RawInputEvent::Paste("blåbær\r\nand tea".into())]);
    assert!(paste.requests.is_empty() && paste.actions.is_empty());
    assert!(step(&mut state).is_none());
    let frame = state.compose(80, 24).expect("multiline");
    let rows = frame_rows(&frame);
    assert!(rows[21].contains("blåbær") && rows[22].contains("and tea"));
    let left = state.drawn().sidebar_area().width;
    assert!(left > 0);
    assert_eq!(frame.cursor().map(|c| (c.x, c.y)), Some((left + 9, 22)));
    key(&mut state, KeyCode::Enter);
    assert!(
        matches!(step(&mut state), Some(Command::Say { id, revision: 0, text, .. })
        if id == "thread" && text == "blåbær\nand tea")
    );
    assert!(state.handle_input_bytes(b"next\r").requests.is_empty());
    assert!(step(&mut state).is_none());
    let sent = page(
        1,
        State::Working,
        vec![Event::Owner {
            text: "blåbær\nand tea".into(),
        }],
        "",
    );
    assert_eq!(reply(&mut state, sent), Some(Command::Status));
    assert!(draw(&mut state).contains("next"));
    assert!(matches!(
        reply(&mut state, status(1, State::Working)),
        Some(Command::Recent { before: 1, .. })
    ));
    reply(
        &mut state,
        page(
            1,
            State::Working,
            vec![Event::Owner {
                text: "order".into(),
            }],
            "A **partial** reply",
        ),
    );
    let stream = draw(&mut state);
    assert!(stream.contains("A partial reply") && !stream.contains("**partial**"));
    assert!(stream.contains("next"));
    state.now += MASTER_STREAM;
    assert_eq!(step(&mut state), Some(Command::Status));
    assert!(matches!(
        reply(&mut state, status(1, State::Working)),
        Some(Command::Read { after: 1, .. })
    ));
    reply(&mut state, page(1, State::Working, vec![], "New draft"));
    assert!(draw(&mut state).contains("New draft"));
    press(&mut state, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        step(&mut state),
        Some(Command::Interrupt {
            id: "thread".into(),
            revision: 1
        })
    );
    press(&mut state, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(step(&mut state).is_none());
}

#[test]
fn only_a_displayed_proposal_can_be_decided_and_enter_never_approves() {
    let mut state = shell();
    reply(&mut state, status(1, State::Blocked));
    let latest = page(2, State::Blocked, vec![approval()], "");
    assert_eq!(reply(&mut state, latest), Some(Command::Status));
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    reply(&mut state, status(2, State::Blocked));
    reply(&mut state, page(2, State::Blocked, vec![approval()], ""));
    let refused = state.compose_frame(96, 24).expect("uncommitted");
    assert!(frame_rows(&refused.frame).join("\n").contains("Approve"));
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    let frame = draw(&mut state);
    for text in ["desk", "/project", "Review this", "then stop"] {
        assert!(frame.contains(text), "{frame}");
    }
    assert!(!frame.contains("private"));
    state.handle_input_bytes(b"yes\r");
    assert!(step(&mut state).is_none());
    state.now += MASTER_IDLE;
    assert_eq!(step(&mut state), Some(Command::Status));
    reply(&mut state, status(3, State::Blocked));
    reply(&mut state, page(3, State::Blocked, vec![approval()], ""));
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    draw(&mut state);
    key(&mut state, KeyCode::F(3));
    assert_eq!(
        step(&mut state),
        Some(Command::Decide {
            id: "thread".into(),
            revision: 3,
            approve: false
        })
    );
    assert!(draw(&mut state).contains("yes"));
}

#[test]
fn a_held_order_is_released_only_by_a_displayed_session_choice() {
    let mut state = shell();
    let mut held = status(2, State::Idle);
    if let ResponseResult::MasterStatus { runtime, .. } = &mut held {
        runtime.expired = true;
        runtime.held = Some("held order".into());
    }
    reply(&mut state, held);
    reply(
        &mut state,
        page(
            2,
            State::Idle,
            vec![Event::Held {
                text: "held order".into(),
            }],
            "",
        ),
    );
    key(&mut state, KeyCode::F(4));
    assert!(step(&mut state).is_none());
    let frame = draw(&mut state);
    assert!(frame.contains("held order") && frame.contains("Continue"));
    state.handle_input_bytes(b"next\r");
    assert!(step(&mut state).is_none());
    key(&mut state, KeyCode::F(4));
    assert!(matches!(
        step(&mut state),
        Some(Command::Session {
            revision: 2,
            new: false,
            ..
        })
    ));
    assert!(draw(&mut state).contains("next"));
}

#[test]
fn lost_send_disables_resubmission_and_a_late_reply_cannot_clear_the_draft() {
    let mut state = idle();
    state.handle_input_bytes(b"one\r");
    assert!(matches!(step(&mut state), Some(Command::Say { .. })));
    let chat = state.chat.as_ref().expect("chat");
    let target = chat.target.as_ref().expect("target").endpoint.clone();
    let id = chat.pending.as_ref().expect("send").id;
    state.handle_input_bytes(b"two");
    state.mark_endpoint_disconnected(&target);
    assert!(step(&mut state).is_none());
    assert!(draw(&mut state).contains("Delivery unknown"));
    let mut replacement = snapshot();
    replacement.boot_id = crate::tests::test_boot_id("remote-boot");
    state.connect_endpoint_with_snapshot(&target, 2, Box::new(replacement));
    assert_eq!(step(&mut state), Some(Command::Status));
    state.master.push(MasterMessage {
        id,
        body: encode_result("master".into(), Ok(page(1, State::Working, vec![], ""))),
    });
    assert!(reply(&mut state, status(0, State::Idle)).is_none());
    let frame = draw(&mut state);
    assert!(frame.contains("one") && frame.contains("two") && frame.contains("F8"));
    key(&mut state, KeyCode::Enter);
    assert!(step(&mut state).is_none());
    key(&mut state, KeyCode::F(8));
    assert!(step(&mut state).is_none());
    key(&mut state, KeyCode::Enter);
    assert!(matches!(step(&mut state), Some(Command::Say { text, .. }) if text == "one\ntwo"));
}

#[test]
fn a_closed_chat_asks_for_its_state_only_and_never_touches_the_page() {
    let (mut state, _) = state_with_machines(&[machine_named("Speilegg", "test.invalid")]);
    let button = |state: &mut ClientShellState| draw(state).lines().next().unwrap_or("").to_owned();
    assert!(button(&mut state).contains("checking"));
    // Asked before the chat was ever opened, then at the interval.
    assert_eq!(step(&mut state), Some(Command::Status));
    assert!(reply(&mut state, status(3, State::Working)).is_none());
    assert!(button(&mut state).contains("working"));
    assert_eq!(state.master_deadline(), Some(state.now + MASTER_GLANCE));
    state.now += MASTER_GLANCE;
    assert_eq!(step(&mut state), Some(Command::Status));
    let late = pending_id(&state);
    let chat = state.chat.as_ref().expect("chat");
    assert!(chat.summary.is_none() && !chat.ready && !state.master_open());

    // Opening asks for itself, and the button's late answer changes nothing.
    state.handle_input_bytes(b"\x01m");
    state.master.push(MasterMessage {
        id: late,
        body: encode_result("master".into(), Ok(status(9, State::Blocked))),
    });
    assert_eq!(step(&mut state), Some(Command::Status));
    assert!(state.chat.as_ref().expect("chat").summary.is_none());

    // An unanswered question leaves no state behind and waits before the next.
    key(&mut state, KeyCode::Esc);
    assert_eq!(step(&mut state), Some(Command::Status));
    state.now += MASTER_REPLY;
    assert!(step(&mut state).is_none());
    assert!(button(&mut state).contains("checking"));
    assert_eq!(state.master_deadline(), Some(state.now + MASTER_GLANCE));
}

#[test]
fn an_approval_answered_as_the_chat_closes_leaves_the_button_at_once() {
    let mut state = shell();
    reply(&mut state, status(1, State::Blocked));
    reply(&mut state, page(1, State::Blocked, vec![approval()], ""));
    assert!(draw(&mut state).contains("approval"));
    key(&mut state, KeyCode::F(2));
    assert!(matches!(step(&mut state), Some(Command::Decide { .. })));
    key(&mut state, KeyCode::Esc);
    let button = |state: &mut ClientShellState| draw(state).lines().next().unwrap_or("").to_owned();
    assert!(button(&mut state).contains("checking"));
    // The decision stays in flight. Only its receipt is followed by a new question.
    assert!(step(&mut state).is_none());
    assert_eq!(
        reply(&mut state, page(2, State::Working, vec![], "")),
        Some(Command::Status)
    );
    assert!(button(&mut state).contains("working"));
    let target = state.chat.as_ref().and_then(|c| c.target.clone());
    state.mark_endpoint_disconnected(&target.expect("target").endpoint);
    assert!(button(&mut state).contains("offline"));
}

#[test]
fn a_known_rejection_restores_the_draft_and_leaving_master_only_glances() {
    let mut state = idle();
    state.handle_input_bytes(b"check\r");
    step(&mut state);
    let id = state
        .chat
        .as_ref()
        .expect("chat")
        .pending
        .as_ref()
        .expect("send")
        .id;
    state.master.push(MasterMessage {
        id,
        body: encode_result(
            "master".into(),
            Err(ApiError::new(ApiErrorCode::InvalidRequest, "stale conversation").refused()),
        ),
    });
    assert!(step(&mut state).is_none());
    let frame = draw(&mut state);
    assert!(frame.contains("stale conversation") && frame.contains("check"));
    assert!(!frame.contains("Delivery unknown"));
    key(&mut state, KeyCode::Esc);
    assert_eq!(step(&mut state), Some(Command::Status));
    assert!(reply(&mut state, status(0, State::Idle)).is_none());
    assert!(draw(&mut state).contains("LIVE"));
}

#[test]
fn history_is_read_only_and_copy_uses_the_shared_markdown_text() {
    let mut state = shell();
    reply(&mut state, status(4, State::Idle));
    let text = "# Summary\n\nA **bold** [source](https://example.org/)\n\n|Name|Count|\n|---|---|\n|Lit|2|";
    reply(
        &mut state,
        page(
            4,
            State::Idle,
            vec![Event::Answer { text: text.into() }],
            "",
        ),
    );
    let frame = draw(&mut state);
    assert!(frame.contains("A bold source (https://example.org/)"));
    assert!(frame.contains("Lit  | 2"));
    let copy = press(&mut state, KeyCode::F(7), KeyModifiers::NONE);
    assert!(
        matches!(copy.actions.as_slice(), [ClientShellAction::ClipboardWrite(answer)] if answer.as_str() == shepr_chat::parse(text).plain())
    );
    key(&mut state, KeyCode::PageUp);
    assert!(matches!(
        step(&mut state),
        Some(Command::Recent { before: 3, .. })
    ));
    reply(&mut state, page(4, State::Idle, vec![approval()], ""));
    assert!(draw(&mut state).contains("History"));
    state.handle_input_bytes(b"later\r");
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    press(&mut state, KeyCode::End, KeyModifiers::CONTROL);
    assert_eq!(step(&mut state), Some(Command::Status));
    assert!(matches!(
        reply(&mut state, status(4, State::Idle)),
        Some(Command::Recent { before: 4, .. })
    ));
}

#[test]
fn multiline_cursor_moves_in_display_cells_and_never_splits_clusters() {
    let mut state = idle();
    state.handle_raw_events(vec![RawInputEvent::Paste("a界bc\nab\ncafe\u{301}".into())]);
    let frame = state.compose(32, 12).expect("editor");
    assert_eq!(frame.cursor().map(|c| c.x), Some(6));
    key(&mut state, KeyCode::Up);
    key(&mut state, KeyCode::Up);
    key(&mut state, KeyCode::Char('!'));
    key(&mut state, KeyCode::Down);
    key(&mut state, KeyCode::Char('?'));
    let draft = &state.chat.as_ref().expect("chat").draft;
    assert_eq!(draft.as_str(), "a!界bc\nab?\ncafe\u{301}");
    let single = "01234567890123456789abc";
    state.chat.as_mut().expect("chat").draft.clear();
    state.handle_raw_events(vec![RawInputEvent::Paste(single.into())]);
    state.compose(24, 12).expect("wrapped");
    key(&mut state, KeyCode::Up);
    key(&mut state, KeyCode::Char('!'));
    assert_eq!(
        state.chat.as_ref().expect("chat").draft.as_str(),
        "012!34567890123456789abc"
    );
}

#[test]
fn a_pasted_tab_is_drawn_measured_and_sent() {
    let mut state = idle();
    let code = "if x {\n\t\ty\n}";
    state.handle_raw_events(vec![RawInputEvent::Paste(code.into())]);
    let rows = frame_rows(&state.compose(32, 12).expect("editor"));
    assert!(rows.iter().any(|row| row.starts_with("  if x {")));
    assert!(rows.iter().any(|row| row.starts_with("          y")));
    // Column one of the line above is inside its first tab.
    key(&mut state, KeyCode::Up);
    key(&mut state, KeyCode::Char('!'));
    assert_eq!(
        state.chat.as_ref().expect("chat").draft.as_str(),
        "if x {\n!\t\ty\n}"
    );
    key(&mut state, KeyCode::Backspace);
    key(&mut state, KeyCode::Enter);
    assert!(matches!(
        step(&mut state),
        Some(Command::Say { text, .. }) if text == code
    ));
    // A line of tabs wraps by the columns it is drawn with.
    let mut state = idle();
    state.handle_raw_events(vec![RawInputEvent::Paste("\t\t\t\t\t\tx".into())]);
    let frame = state.compose(24, 12).expect("wrapped");
    assert_eq!(frame.cursor().map(|c| c.x), Some(2 + 4 + 1));
}

fn pane_report(state: &mut ClientShellState, sender: bool, boot: &str) {
    let owner = Event::Owner {
        text: "Show my agent".into(),
    };
    if sender {
        state.handle_input_bytes(b"Show my agent\r");
        assert!(matches!(step(state), Some(Command::Say { .. })));
        assert_eq!(
            reply(state, page(1, State::Working, vec![owner.clone()], "")),
            Some(Command::Status)
        );
    }
    reply(state, status(3, State::Working));
    reply(
        state,
        page(
            3,
            State::Working,
            vec![
                owner,
                Event::Running {
                    action: Action::Show {
                        machine: "speilegg".into(),
                        pane_id: "w1:p1".parse().expect("pane"),
                    },
                },
                Event::Report {
                    started: None,
                    output: serde_json::json!({
                        "machine":"speilegg","boot_id":boot,"pane_id":"w1:p1","agent":"claude","origin":null,"outcome":"unknown"
                    }),
                },
            ],
            "",
        ),
    );
}

fn check_for_jump(
    state: &mut ClientShellState,
) -> Option<shepr_protocol::command::ObserverRequest> {
    let mut query = None;
    state.follow_master(state.now, |target, q| {
        assert_eq!(target.boot, crate::tests::test_boot_id("remote-boot"));
        query = Some(q);
        true
    });
    query
}

#[test]
fn open_requires_the_live_sender_and_a_successful_single_use_agent_check() {
    use shepr_protocol::command::{Observation, ObserverAction, ObserverReply};
    let boot = crate::tests::test_boot_id("remote-boot");
    let mut other = shell();
    pane_report(&mut other, false, boot.as_str());
    assert!(check_for_jump(&mut other).is_none());
    let mut stale = idle();
    pane_report(&mut stale, true, "an-earlier-boot");
    assert!(check_for_jump(&mut stale).is_none());
    assert!(draw(&mut stale).contains("Could not verify"));

    for result in [
        "live",
        "typed",
        "closed",
        "replaced",
        "reconnected",
        "new order",
    ] {
        let mut sender = idle();
        pane_report(&mut sender, true, boot.as_str());
        let query = check_for_jump(&mut sender).expect("live lookup");
        assert!(matches!(
            query.action,
            ObserverAction::Follow { agent: Some(_), .. }
        ));
        let answer = ObserverReply {
            id: query.id,
            result: if result == "replaced" {
                Err("Agent changed".into())
            } else {
                Ok(Observation::Text {
                    runtime: 1,
                    revision: Default::default(),
                    text: String::new(),
                })
            },
        };
        match result {
            "typed" => {
                key(&mut sender, KeyCode::Char('a'));
            }
            "closed" => {
                key(&mut sender, KeyCode::Esc);
            }
            "new order" => {
                let mut events = sender.chat.as_ref().expect("chat").log.events.clone();
                events.push(Event::Answer {
                    text: "Done".into(),
                });
                events.push(Event::Owner {
                    text: "A later order".into(),
                });
                sender.now += MASTER_STREAM;
                assert_eq!(step(&mut sender), Some(Command::Status));
                reply(&mut sender, status(5, State::Working));
                reply(&mut sender, page(5, State::Working, events, ""));
            }
            "reconnected" => {
                let target = sender
                    .chat
                    .as_ref()
                    .expect("chat")
                    .target
                    .as_ref()
                    .expect("target")
                    .endpoint
                    .clone();
                sender.connect_endpoint_with_snapshot(&target, 2, Box::new(snapshot()));
            }
            _ => {}
        }
        sender.observed.push(answer.clone());
        let jump = sender.follow_master(sender.now, |_, _| panic!("second lookup"));
        if result == "live" {
            let outcome = jump.expect("navigate");
            assert!(
                matches!(&outcome.actions[..], [ClientShellAction::ActivateEndpoint(location)] if location.pane_id() == Some(query.pane_id))
            );
            assert!(!sender.master_open());
        } else {
            assert!(jump.is_none_or(|v| v.actions.is_empty()));
        }
        sender.observed.push(answer);
        assert!(
            sender
                .follow_master(sender.now, |_, _| panic!("replay"))
                .is_none()
        );
    }
}

#[test]
fn timeout_never_replays_a_mutation_and_waits_for_a_fresh_display() {
    let mut state = idle();
    key(&mut state, KeyCode::F(5));
    assert!(matches!(
        step(&mut state),
        Some(Command::Session {
            new: true,
            revision: 0,
            ..
        })
    ));
    state.now += MASTER_REPLY;
    assert!(step(&mut state).is_none());
    assert!(draw(&mut state).contains("Delivery unknown"));
    key(&mut state, KeyCode::F(8));
    state.now = state.master_deadline().expect("refresh after timeout");
    assert_eq!(step(&mut state), Some(Command::Status));
    reply(&mut state, status(1, State::Idle));
    reply(
        &mut state,
        page(1, State::Idle, vec![Event::NewSession], ""),
    );
    key(&mut state, KeyCode::F(8));
    assert!(draw(&mut state).contains("Delivery unknown"));
    key(&mut state, KeyCode::F(8));
    assert!(!draw(&mut state).contains("Delivery unknown"));
    assert!(step(&mut state).is_none());
}

#[test]
fn a_long_proposal_requires_review_of_every_page_before_approval() {
    let mut state = shell();
    let mut event = approval();
    if let Event::Approval {
        action: Action::Prompt { text, .. },
    } = &mut event
    {
        *text = "Inspect the changes\n".repeat(45) + "Terminal line.";
    }
    reply(&mut state, status(9, State::Blocked));
    reply(&mut state, page(9, State::Blocked, vec![event], ""));
    let small = state.compose(19, 4).expect("too small");
    assert!(small.cursor().is_none());
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    assert!(draw(&mut state).contains("desk"));
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    // Both keys in one host batch. The middle never reached the screen.
    key(&mut state, KeyCode::PageDown);
    key(&mut state, KeyCode::PageDown);
    assert!(draw(&mut state).contains("Terminal line."));
    key(&mut state, KeyCode::F(2));
    assert!(step(&mut state).is_none());
    press(&mut state, KeyCode::End, KeyModifiers::CONTROL);
    assert_eq!(step(&mut state), Some(Command::Status));
    draw(&mut state);
    reply(&mut state, status(9, State::Blocked));
    assert!(draw(&mut state).contains("desk"));
    key(&mut state, KeyCode::PageDown);
    draw(&mut state);
    key(&mut state, KeyCode::PageDown);
    assert!(draw(&mut state).contains("F2  Approve"));
    key(&mut state, KeyCode::F(2));
    assert_eq!(
        step(&mut state),
        Some(Command::Decide {
            id: "thread".into(),
            revision: 9,
            approve: true
        })
    );
}

#[test]
fn a_different_order_in_a_send_reply_cannot_discard_the_submitted_draft() {
    let mut state = idle();
    state.handle_input_bytes(b"check this\r");
    step(&mut state);
    reply(
        &mut state,
        page(
            1,
            State::Working,
            vec![Event::Owner {
                text: "another order".into(),
            }],
            "",
        ),
    );
    let frame = draw(&mut state);
    assert!(frame.contains("Delivery unknown") && frame.contains("check this"));
    assert!(check_for_jump(&mut state).is_none());
}

#[test]
fn narrow_terminal_shows_both_choices_at_the_end_of_a_review() {
    let mut state = shell();
    reply(&mut state, status(1, State::Blocked));
    reply(&mut state, page(1, State::Blocked, vec![approval()], ""));
    let frame = state.compose(24, 10).expect("first page");
    assert!(frame_rows(&frame).join("\n").contains("PgDn"));
    key(&mut state, KeyCode::PageDown);
    let frame = state.compose(24, 10).expect("last page");
    let footer = frame_rows(&frame).pop().expect("footer");
    assert!(
        footer.contains("F2 Approve") && footer.contains("F3 Deny"),
        "{footer}"
    );
}

#[test]
fn an_off_page_order_requires_the_current_turn_index_before_opening_a_pane() {
    let boot = crate::tests::test_boot_id("remote-boot");
    for current in [true, false] {
        let mut sender = idle();
        pane_report(&mut sender, true, boot.as_str());
        let recent = sender.chat.as_ref().expect("chat").log.events[1..].to_vec();
        sender.now += MASTER_STREAM;
        assert_eq!(step(&mut sender), Some(Command::Status));
        let end = shepr_api::schema::master::turn_end(0, usize::MAX);
        reply(&mut sender, status(end + 1, State::Working));
        let command = reply(&mut sender, page(end + 1, State::Working, recent, ""));
        assert!(matches!(command, Some(Command::Turns { after: 0, before, .. }) if before == end));
        assert!(check_for_jump(&mut sender).is_none());
        let next = reply(&mut sender, ResponseResult::MasterTurns { rows: vec![0] });
        assert!(
            matches!(next, Some(Command::Turns { after, before, .. }) if after == end && before == end + 1)
        );
        assert!(check_for_jump(&mut sender).is_none());
        let rows = if current { vec![] } else { vec![end] };
        reply(&mut sender, ResponseResult::MasterTurns { rows });
        assert_eq!(check_for_jump(&mut sender).is_some(), current);
    }
}

#[test]
fn a_live_agent_check_can_finish_between_status_and_a_receipt() {
    use shepr_protocol::command::{Observation, ObserverReply};
    for change in ["same", "missing", "different"] {
        let boot = crate::tests::test_boot_id("remote-boot");
        let mut sender = idle();
        pane_report(&mut sender, true, boot.as_str());
        let query = check_for_jump(&mut sender).expect("one live check");
        sender.now += MASTER_STREAM;
        step(&mut sender);
        reply(&mut sender, status(4, State::Idle));
        sender.observed.push(ObserverReply {
            id: query.id,
            result: Ok(Observation::Text {
                runtime: 1,
                revision: Default::default(),
                text: String::new(),
            }),
        });
        assert!(
            sender
                .follow_master(sender.now, |_, _| panic!("second probe"))
                .is_none()
        );
        let mut events = sender.chat.as_ref().expect("chat").log.events.clone();
        match change {
            "missing" => events[2] = Event::Recovered,
            "different" => {
                let Event::Report { output, .. } = &mut events[2] else {
                    panic!("expected a report");
                };
                output["origin"] = serde_json::json!("another launch");
            }
            _ => {}
        }
        events.push(Event::Answer {
            text: "Opened".into(),
        });
        reply(&mut sender, page(4, State::Idle, events, ""));
        let outcome = sender
            .follow_master(sender.now, |_, _| panic!("second probe"))
            .expect("open or warn");
        if change == "same" {
            assert!(
                matches!(&outcome.actions[..], [ClientShellAction::ActivateEndpoint(location)] if location.pane_id() == Some(query.pane_id))
            );
            assert!(!sender.master_open());
        } else {
            assert!(outcome.actions.is_empty());
            assert!(sender.master_open());
        }
    }
}
