use crate::shell::config::ClientShellConfig;
use crate::shell::overlays::Overlay;
use crate::shell::state::{
    ClientShellAction, ClientShellInput, ClientShellMode, ClientShellRequest,
};
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;
use shepr_config::ClientConfig;
use shepr_protocol::command::{EndpointCommand, EndpointReply};
use shepr_protocol::{ClientMessage, ClientMousePosition, ClientPaneInputEvent};
use shepr_termio::input::raw_input::RawInputEvent;

use crate::shell::state::ClientShellState;
use shepr_protocol::{ClientShellWorkspace, FrameData};
use shepr_surface::ratatui_conversion::FrameDataExt as _;

use crossterm::event::MouseEvent;

use crate::shell::tests::copy_search_result;
use crate::shell::tests::{
    copy_shell, frame_cell, frame_rows, help_overlay, open_help, press, snapshot, surface,
};

use crate::tests::{test_pane_id, test_workspace_id};

/// Prefix tab cycles panes in snapshot order; in navigate mode tab is not one of
/// its keys and does nothing.
#[test]
fn cycle_pane_uses_snapshot_order_in_prefix_mode_and_is_ignored_in_navigate_mode() {
    for mode in [ClientShellMode::Prefix, ClientShellMode::Navigate] {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        let mut projection = snapshot();
        let mut second = projection.panes[0].clone();
        second.pane_id = test_pane_id("w1:p2");
        let mut third = second.clone();
        third.pane_id = test_pane_id("w1:p3");
        projection.panes.extend([second, third]);
        state.set_snapshot(Box::new(projection));

        // A pane surface can leave out panes the snapshot lists, as a zoomed
        // workspace's does; cycling still follows the snapshot.
        let mut pane_surface = surface();
        let mut third_surface_pane = pane_surface.panes[0].clone();
        third_surface_pane.pane_id = test_pane_id("w1:p3");
        pane_surface.panes.push(third_surface_pane);
        state.receive_pane_surface_from(
            pane_surface,
            state
                .endpoints
                .active
                .generation()
                .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
        );
        if mode == ClientShellMode::Navigate {
            crate::shell::tests::enter_navigation(&mut state);
        } else {
            let prefix = state.config.keybinds.prefix;
            press(&mut state, prefix.code, prefix.modifiers);
        }
        assert_eq!(state.mode.kind(), mode);

        let outcome = state.handle_input_bytes(b"\t");
        if mode == ClientShellMode::Navigate {
            assert!(outcome.actions.is_empty() && outcome.requests.is_empty());
            assert_eq!(state.mode.kind(), ClientShellMode::Navigate);
            continue;
        }
        let [ClientShellAction::Endpoint { request, .. }] = outcome.actions.as_slice() else {
            panic!("pane cycling should issue one focus request");
        };
        assert!(matches!(
            &request.command,
            shepr_protocol::command::EndpointCommand::PaneFocus(target)
                if target.pane_id == test_pane_id("w1:p2")
        ));
    }
}

#[test]
fn host_theme_updates_are_forwarded_to_the_server() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));

    let inferred = state.handle_raw_events(vec![RawInputEvent::HostDefaultColor {
        kind: shepr_term::host::DefaultColorKind::Background,
        color: shepr_term::host::RgbColor {
            r: 255,
            g: 255,
            b: 255,
        },
    }]);
    assert!(inferred.repaint);
    assert!(matches!(
        inferred.requests.as_slice(),
        [ClientShellRequest::HostTheme(
            shepr_protocol::ClientHostThemeUpdate::DefaultColor {
                kind: shepr_protocol::ClientHostDefaultColorKind::Background,
                ..
            },
        )]
    ));
    assert_eq!(
        state.host_theme.background,
        Some(shepr_term::host::RgbColor {
            r: 255,
            g: 255,
            b: 255,
        })
    );

    let explicit = state.handle_raw_events(vec![RawInputEvent::HostColorSchemeChanged(
        shepr_term::host::HostAppearance::Dark,
    )]);
    assert!(matches!(
        explicit.requests.as_slice(),
        [ClientShellRequest::HostTheme(
            shepr_protocol::ClientHostThemeUpdate::Appearance(
                shepr_protocol::ClientHostAppearance::Dark
            ),
        )]
    ));

    let repeated = state.handle_raw_events(vec![RawInputEvent::HostDefaultColor {
        kind: shepr_term::host::DefaultColorKind::Background,
        color: shepr_term::host::RgbColor {
            r: 255,
            g: 255,
            b: 255,
        },
    }]);
    assert!(!repeated.repaint);
    assert_eq!(repeated.requests.len(), 1);
}

#[test]
fn host_appearance_switch_requeries_the_host_theme() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    for appearance in [
        shepr_term::host::HostAppearance::Dark,
        shepr_term::host::HostAppearance::Light,
    ] {
        let outcome =
            state.handle_raw_events(vec![RawInputEvent::HostColorSchemeChanged(appearance)]);
        assert!(outcome.query_host_theme);
    }
    let unrelated = state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
    assert!(!unrelated.query_host_theme);
}

#[test]
fn passive_host_events_do_not_dismiss_endpoint_errors() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    let now = std::time::Instant::now();
    state.set_endpoint_error("action failed", now);
    let deadline = state.endpoint_error.deadline();

    for event in [
        RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::empty(),
        }),
        RawInputEvent::OuterFocusGained,
        RawInputEvent::HostDefaultColor {
            kind: shepr_term::host::DefaultColorKind::Background,
            color: shepr_term::host::RgbColor {
                r: 12,
                g: 34,
                b: 56,
            },
        },
    ] {
        state.handle_raw_events(vec![event]);
        assert_eq!(state.endpoint_error.message(), Some("action failed"));
        assert_eq!(state.endpoint_error.deadline(), deadline);
    }

    state.handle_raw_events(vec![RawInputEvent::Key(
        shepr_term::key::TerminalKey::new(KeyCode::Char('x'), KeyModifiers::empty())
            .with_kind(crossterm::event::KeyEventKind::Release),
    )]);
    assert_eq!(state.endpoint_error.message(), Some("action failed"));

    let key = state.handle_raw_events(vec![RawInputEvent::Key(shepr_term::key::TerminalKey::new(
        KeyCode::Char('x'),
        KeyModifiers::empty(),
    ))]);
    assert!(state.endpoint_error.message().is_none());
    assert!(key.repaint);
}

#[test]
fn focus_gained_forces_a_full_redraw() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    let outcome = state.handle_raw_events(vec![RawInputEvent::OuterFocusGained]);
    assert!(outcome.full_redraw);
    assert!(outcome.repaint);
}

#[test]
fn full_host_palette_response_is_sent_as_one_theme_update() {
    use std::fmt::Write as _;

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    let mut responses = String::new();
    for index in 0..=u8::MAX {
        write!(responses, "\x1b]4;{index};rgb:1111/2222/3333\x1b\\")
            .expect("test precondition: writing to a String cannot fail");
    }

    let outcome = state.handle_input_bytes(responses.as_bytes());

    let [
        ClientShellRequest::HostTheme(shepr_protocol::ClientHostThemeUpdate::PaletteColors(colors)),
    ] = outcome.requests.as_slice()
    else {
        panic!(
            "expected one batched palette update, got {} requests",
            outcome.requests.len()
        );
    };
    assert_eq!(colors.len(), 256);
    assert_eq!(
        colors.iter().map(|(index, _)| *index).collect::<Vec<_>>(),
        (0..=u8::MAX).collect::<Vec<_>>()
    );
}

#[test]
fn highlighted_search_match_copies_after_in_flight_repeat() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    pane_surface.panes[0].scroll = Some(shepr_protocol::PaneSurfaceScrollMetrics::new(
        0,
        20,
        2,
        shepr_term::AbsRow(0),
    ));
    state.receive_pane_surface_from(
        pane_surface,
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    state.compose(106, 20).expect("composed frame");
    let mut enter = ClientShellInput::default();
    state.record_binding(&shepr_termio::input::KeybindAction::CopyMode, &mut enter);
    let matches = vec![
        shepr_protocol::command::PaneTextRange {
            start: shepr_protocol::command::PaneTextPoint {
                row: shepr_term::AbsRow(5),
                col: 2,
            },
            end: shepr_protocol::command::PaneTextPoint {
                row: shepr_term::AbsRow(5),
                col: 7,
            },
        },
        shepr_protocol::command::PaneTextRange {
            start: shepr_protocol::command::PaneTextPoint {
                row: shepr_term::AbsRow(15),
                col: 1,
            },
            end: shepr_protocol::command::PaneTextPoint {
                row: shepr_term::AbsRow(15),
                col: 6,
            },
        },
    ];

    state.handle_raw_events(vec![RawInputEvent::Key(shepr_term::key::TerminalKey::new(
        KeyCode::Char('/'),
        KeyModifiers::empty(),
    ))]);
    state.handle_raw_events(vec![RawInputEvent::Paste("needle".into())]);
    let initial = state.handle_raw_events(vec![RawInputEvent::Key(
        shepr_term::key::TerminalKey::new(KeyCode::Enter, KeyModifiers::empty()),
    )]);
    let [ClientShellAction::Endpoint { request, .. }] = &initial.actions[..] else {
        panic!("initial search request");
    };
    state.handle_endpoint_result(
        &crate::tests::test_boot_id("boot-1"),
        &request.id,
        Ok(copy_search_result(matches.clone(), Some(0))),
    );
    let repeat = state.handle_raw_events(vec![RawInputEvent::Key(
        shepr_term::key::TerminalKey::new(KeyCode::Char('n'), KeyModifiers::empty()),
    )]);
    let [ClientShellAction::Endpoint { request, .. }] = &repeat.actions[..] else {
        panic!("repeat search request");
    };
    let repeat_id = request.id.clone();

    let early_copy = state.handle_raw_events(vec![RawInputEvent::Key(
        shepr_term::key::TerminalKey::new(KeyCode::Char('y'), KeyModifiers::empty()),
    )]);
    assert!(early_copy.actions.is_empty());
    assert_eq!(state.mode.kind(), ClientShellMode::Copy);

    let actions = state
        .handle_endpoint_result(
            &crate::tests::test_boot_id("boot-1"),
            &repeat_id,
            Ok(copy_search_result(matches, Some(1))),
        )
        .actions;
    assert_eq!(state.mode.kind(), ClientShellMode::Terminal);
    let selection_request_id = actions
        .iter()
        .find_map(|action| match action {
            ClientShellAction::Endpoint { request, .. }
                if matches!(request.command, EndpointCommand::PaneSelectionRead(_)) =>
            {
                Some(request.id.clone())
            }
            _ => None,
        })
        .expect("deferred selection read");
    let clipboard = state
        .handle_endpoint_result(
            &crate::tests::test_boot_id("boot-1"),
            &selection_request_id,
            Ok(EndpointReply::PaneSelection {
                screen_generation: 0,
                pane_id: shepr_test_fixtures::id("w1:p1"),
                text: "needle".into(),
            }),
        )
        .actions;
    assert!(matches!(
        &clipboard[..],
        [ClientShellAction::ClipboardWrite(bytes)] if bytes == b"needle"
    ));
}

#[test]
fn pixel_host_reports_use_cells_without_target_pixel_mode_and_release_outside() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    pane_surface.panes[0].mouse_reporting = true;
    state.receive_pane_surface_from(
        pane_surface,
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    state.compose(106, 20).expect("composed frame");
    let pane = state.pane_hits()[0].clone();
    let geometry = shepr_termio::input::mouse::HostPixelExtent::new(106, 20, 1060, 400)
        .expect("host geometry");
    let x = u32::from(pane.content_rect.x) * 10 + 21;
    let y = u32::from(pane.content_rect.y) * 20 + 21;

    let down = state.handle_pixel_mouse_bytes(format!("\x1b[<0;{x};{y}M").as_bytes(), geometry);
    assert!(matches!(
        &down.requests[..],
        [ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. })]
            if matches!(
                &events[..],
                [ClientPaneInputEvent::Mouse {
                    position: ClientMousePosition::Cell { column: 2, row: 1 },
                    ..
                }]
            )
    ));

    state.pane_hits_mut().clear();
    let release = state.handle_pixel_mouse_bytes(b"\x1b[<0;1;1m", geometry);
    assert!(matches!(
        &release.requests[..],
        [ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { pane_id, events })]
            if pane_id == &crate::tests::test_pane_id("w1:p1")
                && matches!(
                    &events[..],
                    [ClientPaneInputEvent::Mouse {
                        kind: shepr_protocol::ClientMouseKind::Up(
                            shepr_protocol::ClientMouseButton::Left
                        ),
                        position: ClientMousePosition::Cell { .. },
                        ..
                    }]
                )
    ));
    assert!(state.pointer.pane_mouse_gesture.is_none());
}

#[test]
fn shell_targets_unconsumed_input_and_keeps_prefix_local() {
    let config = ClientShellConfig::from_config(&ClientConfig::default());
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(snapshot()));

    let text = state.handle_input_bytes(b"hello");
    assert_eq!(text.requests.len(), 1);
    let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { pane_id, events }) =
        &text.requests[0]
    else {
        panic!("expected targeted pane input");
    };
    assert_eq!(pane_id.to_string(), "w1:p1");
    assert_eq!(events.len(), 5);
    assert!(matches!(
        &events[0],
        ClientPaneInputEvent::Key {
            code: shepr_protocol::ClientKeyCode::Char('h'),
            generated_text: Some(text),
            ..
        } if text == "h"
    ));

    let interrupt = state.handle_input_bytes(b"\x1b[99;5u");
    assert_eq!(interrupt.requests.len(), 1);
    let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. }) =
        &interrupt.requests[0]
    else {
        panic!("expected semantic interrupt");
    };
    assert!(matches!(
        &events[..],
        [ClientPaneInputEvent::Key {
            code: shepr_protocol::ClientKeyCode::Char('c'),
            modifiers,
            kind: shepr_protocol::ClientKeyKind::Press,
            ..
        }] if *modifiers == shepr_protocol::WireModifiers::CONTROL
    ));

    let alt = state.handle_input_bytes(b"\x1b[120;3u");
    let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. }) =
        &alt.requests[0]
    else {
        panic!("expected semantic alt key");
    };
    assert!(matches!(
        &events[..],
        [ClientPaneInputEvent::Key {
            code: shepr_protocol::ClientKeyCode::Char('x'),
            modifiers,
            ..
        }] if *modifiers == shepr_protocol::WireModifiers::ALT
    ));
    assert!(!state.handle_input_bytes(&[0x01]).detach);
    let detach = state.handle_input_bytes(b"q");
    assert!(detach.detach);
    assert!(detach.requests.is_empty());
}

#[test]
fn pane_key_release_keeps_the_press_target() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.host_keyboard_mode = shepr_termio::input::HostKeyboardInputMode {
        reports_event_types: true,
        reports_all_keys: false,
    };

    let press = state.handle_input_bytes(b"\x1b[99;5u");
    let release = state.handle_input_bytes(b"\x1b[99;5:3u");
    let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput {
        pane_id: press_target,
        ..
    }) = &press.requests[0]
    else {
        panic!("expected targeted press");
    };
    let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput {
        pane_id: release_target,
        events,
    }) = &release.requests[0]
    else {
        panic!("expected targeted release");
    };
    assert_eq!(release_target, press_target);
    assert!(matches!(
        &events[..],
        [ClientPaneInputEvent::Key {
            kind: shepr_protocol::ClientKeyKind::Release,
            ..
        }]
    ));
}

#[test]
fn text_key_release_follows_its_press_only_while_the_host_reports_all_keys() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    // `h` with its associated text, then its release, as kitty reports them.
    let press_bytes = b"\x1b[104;1;104u";
    let release_bytes = b"\x1b[104;1:3u";

    state.host_keyboard_mode = shepr_termio::input::HostKeyboardInputMode {
        reports_event_types: true,
        reports_all_keys: true,
    };
    let press = state.handle_input_bytes(press_bytes);
    assert!(matches!(
        &press.requests[..],
        [ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { pane_id, events })]
            if pane_id == &crate::tests::test_pane_id("w1:p1")
                && matches!(
                    &events[..],
                    [ClientPaneInputEvent::Key { generated_text: Some(text), .. }] if text == "h"
                )
    ));
    let release = state.handle_input_bytes(release_bytes);
    assert!(
        matches!(
            &release.requests[..],
            [ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { pane_id, events })]
                if pane_id == &crate::tests::test_pane_id("w1:p1")
                    && matches!(
                        &events[..],
                        [ClientPaneInputEvent::Key {
                            kind: shepr_protocol::ClientKeyKind::Release,
                            ..
                        }]
                    )
        ),
        "the leased release goes to the pane that got the press"
    );

    state.host_keyboard_mode = shepr_termio::input::HostKeyboardInputMode {
        reports_event_types: true,
        reports_all_keys: false,
    };
    let _ = state.handle_input_bytes(press_bytes);
    let release = state.handle_input_bytes(release_bytes);
    assert!(
        release.requests.is_empty(),
        "without report-all a text press holds no lease to release"
    );
}

#[test]
fn focus_loss_only_synthesizes_releases_promised_by_the_input_mode() {
    use crossterm::event::{KeyCode, KeyModifiers};
    use shepr_term::key::TerminalKey;
    use shepr_termio::input::raw_input::RawInputEvent;

    let cases = [
        (
            TerminalKey::new(KeyCode::Left, KeyModifiers::empty()),
            shepr_termio::input::HostKeyboardInputMode::default(),
            false,
        ),
        (
            TerminalKey::new(KeyCode::Enter, KeyModifiers::empty()),
            shepr_termio::input::HostKeyboardInputMode {
                reports_event_types: true,
                reports_all_keys: false,
            },
            false,
        ),
        (
            TerminalKey::new(KeyCode::Left, KeyModifiers::empty()),
            shepr_termio::input::HostKeyboardInputMode {
                reports_event_types: true,
                reports_all_keys: false,
            },
            true,
        ),
        (
            TerminalKey::new(KeyCode::Enter, KeyModifiers::empty()),
            shepr_termio::input::HostKeyboardInputMode {
                reports_event_types: true,
                reports_all_keys: true,
            },
            true,
        ),
    ];

    for (key, keyboard_mode, expects_synthetic_release) in cases {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        state.set_snapshot(Box::new(snapshot()));
        let press = state.handle_host_input(
            vec![crate::events::ParsedHostInput {
                event: RawInputEvent::Key(key),
                pixel_mouse: None,
                keyboard_mode,
            }],
            std::time::Instant::now(),
        );
        assert!(matches!(
            press.requests.as_slice(),
            [ClientShellRequest::Shown(
                ClientMessage::ClientShellPaneInput { .. }
            )]
        ));

        let lost = state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
        let has_release = lost.requests.iter().any(|request| {
            matches!(
                request,
                ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. })
                    if events.iter().any(|event| matches!(
                        event,
                        ClientPaneInputEvent::Key {
                            kind: shepr_protocol::ClientKeyKind::Release,
                            ..
                        }
                    ))
            )
        });
        assert_eq!(has_release, expects_synthetic_release);
    }
}

#[test]
fn queued_keys_use_their_captured_mode_after_report_all_changes() {
    use crossterm::event::{KeyCode, KeyModifiers};
    use shepr_term::key::TerminalKey;
    use shepr_termio::input::raw_input::RawInputEvent;

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    // The loop may have since enabled report-all, but these bytes were read
    // before that mode write and carry the earlier event-types-only snapshot.
    state.host_keyboard_mode = shepr_termio::input::HostKeyboardInputMode {
        reports_event_types: true,
        reports_all_keys: true,
    };
    let press = state.handle_host_input(
        vec![crate::events::ParsedHostInput {
            event: RawInputEvent::Key(
                TerminalKey::new(KeyCode::Char('h'), KeyModifiers::empty())
                    .with_generated_text(Some("h".to_owned())),
            ),
            pixel_mouse: None,
            keyboard_mode: shepr_termio::input::HostKeyboardInputMode {
                reports_event_types: true,
                reports_all_keys: false,
            },
        }],
        std::time::Instant::now(),
    );
    assert!(matches!(
        press.requests.as_slice(),
        [ClientShellRequest::Shown(
            ClientMessage::ClientShellPaneInput { .. }
        )]
    ));

    let lost = state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
    assert!(lost.requests.iter().all(|request| !matches!(
        request,
        ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. })
            if events.iter().any(|event| matches!(
                event,
                ClientPaneInputEvent::Key {
                    kind: shepr_protocol::ClientKeyKind::Release,
                    ..
                }
            ))
    )));
}

#[test]
fn help_overlay_uses_live_keymap_and_owns_filter_state() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.receive_pane_surface_from(
        surface(),
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    let mut open = ClientShellInput::default();
    state.record_binding(&shepr_termio::input::KeybindAction::Help, &mut open);
    let initial = state.compose(106, 30).expect("help overlay");
    let text = initial
        .cells()
        .chunks(initial.width() as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("keybinds"));
    assert!(text.contains("prefix mode"));

    assert!(state.handle_input_bytes(b"/").actions.is_empty());
    assert!(state.handle_input_bytes(b"workspace").actions.is_empty());
    let filtered = state.compose(106, 30).expect("filtered help");
    let text = filtered
        .cells()
        .chunks(filtered.width() as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("workspace navigation"));
    assert!(!text.contains("prefix mode"));
    assert!(filtered.cursor().is_some_and(|cursor| cursor.visible));

    assert!(state.handle_input_bytes(b"\x1b").repaint);
    assert!(matches!(state.overlay, Some(Overlay::Help(_))));
    assert!(state.handle_input_bytes(b"\x1b").repaint);
    assert!(state.overlay.is_none());
}

#[test]
fn overlay_that_does_not_fit_still_presents_the_frame() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.receive_pane_surface_from(
        surface(),
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    let mut open = ClientShellInput::default();
    state.record_binding(&shepr_termio::input::KeybindAction::Help, &mut open);
    // Help needs at least 10 rows; this terminal has 8.
    let frame = state
        .compose(106, 8)
        .expect("a frame is presented even though help does not fit");
    let text = frame
        .cells()
        .chunks(frame.width() as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("window too small"));
    assert!(state.drawn().help_popup().is_empty());
    assert!(matches!(state.overlay, Some(Overlay::Help(_))));

    // Once the terminal is large enough the overlay is drawn again.
    let frame = state.compose(106, 30).expect("help overlay");
    assert!(!state.drawn().help_popup().is_empty());
    assert_eq!(frame.height(), 30);
}

#[test]
fn collapsed_sidebar_scrolls_to_workspaces_past_its_height() {
    let mut many = snapshot();
    let template = many.workspaces[0].clone();
    many.workspaces = (1..=30)
        .map(|number| ClientShellWorkspace {
            workspace_id: test_workspace_id(&format!("w{number}")),
            ..template.clone()
        })
        .collect();
    many.focused_workspace_id = Some(test_workspace_id("w30"));
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.chrome.set_collapsed(true);
    state.set_snapshot(Box::new(many));
    state.receive_pane_surface_from(
        surface(),
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    state.compose(106, 20).expect("collapsed frame");
    // The focused workspace is revealed, so it is on screen and clickable.
    assert!(
        state
            .drawn()
            .workspaces()
            .any(|hit| hit.location.workspace_id() == Some(crate::tests::test_workspace_id("w30")))
    );
    assert!(
        !state
            .drawn()
            .workspaces()
            .any(|hit| hit.location.workspace_id() == Some(crate::tests::test_workspace_id("w1")))
    );

    // The wheel scrolls the list back up.
    let body = state.drawn().workspace_body();
    for _ in 0..30 {
        state.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: body.x,
                row: body.y,
                modifiers: KeyModifiers::NONE,
            },
            std::time::Instant::now(),
            &mut ClientShellInput::default(),
        );
    }
    state.compose(106, 20).expect("scrolled frame");
    assert!(
        state
            .drawn()
            .workspaces()
            .any(|hit| hit.location.workspace_id() == Some(crate::tests::test_workspace_id("w1")))
    );
}

#[test]
fn hit_maps_stay_live_until_the_matching_surface_is_composed() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.receive_pane_surface_from(
        surface(),
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    let mut open = ClientShellInput::default();
    state.record_binding(&shepr_termio::input::KeybindAction::Help, &mut open);
    state.compose(106, 30).expect("help overlay");
    let popup = state.drawn().help_popup();
    assert!(!popup.is_empty());

    // A newer snapshot arrives; its surface has not. The old frame is still on screen.
    let mut next = snapshot();
    next.revision = next.revision.checked_next().expect("test precondition");
    state.set_snapshot(Box::new(next));
    assert!(!state.pane_hits().is_empty());
    assert_eq!(state.drawn().help_popup(), popup);

    // A click inside the visible popup must not close it.
    let mut outcome = ClientShellInput::default();
    state.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: popup.x + popup.width / 2,
            row: popup.y + popup.height / 2,
            modifiers: KeyModifiers::NONE,
        },
        std::time::Instant::now(),
        &mut outcome,
    );
    assert!(matches!(state.overlay, Some(Overlay::Help(_))));

    // Parking the next revision's surface leaves the visible pair, and its hits, alone.
    let mut parked = surface();
    parked.projection_revision =
        shepr_test_fixtures::counter_at::<shepr_protocol::ProjectionRevision>(3);
    state.receive_pane_surface_from(
        parked,
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    assert!(state.presentation.surfaces.waiting_baseline().is_some());
    assert!(!state.pane_hits().is_empty());
    assert_eq!(state.drawn().help_popup(), popup);
}

#[test]
fn rename_pane_empty_value_is_sent_as_a_clear_request() {
    let mut snapshot = snapshot();
    snapshot.panes[0].label = Some("build".into());
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot));
    let mut open = ClientShellInput::default();
    state.record_binding(&shepr_termio::input::KeybindAction::RenamePane, &mut open);
    assert!(state.handle_input_bytes(&[0x15]).actions.is_empty());
    let save = state.handle_input_bytes(b"\r");
    let [ClientShellAction::Endpoint { request, .. }] = &save.actions[..] else {
        panic!("pane rename should use endpoint API");
    };
    assert!(matches!(
        &request.command,
        EndpointCommand::PaneRename(params)
            if params.pane_id == crate::tests::test_pane_id("w1:p1") && params.label.is_none()
    ));
}

#[test]
fn styled_client_composition_preserves_pane_hyperlinks() {
    // Copy-on-select would copy and release the selection on mouse release.
    let mut config = ClientConfig::default();
    config.ui.copy_on_select = false;
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    let linked = Buffer::with_lines(["LIVE", "PANE"]);
    pane_surface.frame = FrameData::from_ratatui_buffer_with_hyperlinks(
        &linked,
        None,
        &[((0, 0), "L".into(), "https://example.test".into())],
    )
    .expect("test buffer is a valid frame");
    state.receive_pane_surface_from(
        pane_surface,
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    // Select the linked cell and the one after it with the mouse.
    state.compose(106, 20).expect("unselected frame");
    let pane = state.pane_hits()[0].content_rect;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), pane.x),
        (MouseEventKind::Drag(MouseButton::Left), pane.x + 1),
        (MouseEventKind::Up(MouseButton::Left), pane.x + 1),
    ] {
        state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
            kind,
            column,
            row: pane.y,
            modifiers: KeyModifiers::empty(),
        })]);
    }
    assert!(
        state
            .mouse_selection
            .selection
            .as_ref()
            .is_some_and(shepr_term::selection::Selection::is_finalized)
    );
    let frame = state.compose(106, 20).expect("composed frame");
    let hit = &state.pane_hits()[0];
    let index = usize::from(hit.content_rect.y) * usize::from(frame.width())
        + usize::from(hit.content_rect.x);
    let link = frame.cells()[index].hyperlink.expect("linked cell") as usize;
    assert_eq!(frame.hyperlinks()[link], "https://example.test");
}

fn last_row_text(frame: &FrameData) -> String {
    frame_rows(frame).pop().expect("frame has rows")
}

#[test]
fn overlay_that_gives_up_commits_nothing_but_the_hint_row() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.receive_pane_surface_from(
        surface(),
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    let before = state.compose(106, 8).expect("frame without overlay");
    open_help(&mut state);
    let after = state.compose(106, 8).expect("frame with the overlay open");
    let body = usize::from(before.width()) * usize::from(before.height() - 1);
    // Help needs at least 10 rows: nothing it drew may reach the frame, not even its
    // backdrop dimming; only the last row carries the hint.
    assert_eq!(after.cells()[..body], before.cells()[..body]);
    assert!(last_row_text(&after).contains("window too small"));
    assert!(after.cursor().is_none());
}

#[test]
fn overlay_backdrop_dims_the_frame_and_panels_are_opaque() {
    use shepr_protocol::WireStyleFlags;

    let mut state = ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
    state.set_snapshot(Box::new(snapshot()));
    let mut pane_surface = surface();
    for cell in pane_surface.frame.cells_mut() {
        cell.style.flags = WireStyleFlags::BOLD;
        cell.style.underline = shepr_term::UnderlineStyle::Curly;
    }
    state.receive_pane_surface_from(
        pane_surface,
        state
            .endpoints
            .active
            .generation()
            .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
    );
    let plain = state.compose(106, 30).expect("frame without overlay");
    let hit = state.pane_hits()[0].clone();
    let pane_origin = (hit.content_rect.x, hit.content_rect.y);
    assert!(
        !frame_cell(&plain, pane_origin)
            .style
            .flags
            .contains(WireStyleFlags::DIM)
    );

    open_help(&mut state);
    let frame = state.compose(106, 30).expect("help frame");
    let popup = state.drawn().help_popup();
    assert!(!popup.is_empty());
    // Outside the popup the backdrop adds DIM and keeps everything else, shapes included.
    let dimmed = frame_cell(&frame, pane_origin);
    assert!(dimmed.style.flags.contains(WireStyleFlags::DIM));
    assert!(dimmed.style.flags.contains(WireStyleFlags::BOLD));
    assert_eq!(dimmed.style.underline, shepr_term::UnderlineStyle::Curly);
    assert_eq!(dimmed.symbol, frame_cell(&plain, pane_origin).symbol);
    // Inside it every cell is the popup's own: no DIM and no pane underline.
    for y in popup.y..popup.bottom() {
        for x in popup.x..popup.right() {
            let cell = frame_cell(&frame, (x, y));
            assert!(
                !cell.style.flags.contains(WireStyleFlags::DIM),
                "({x}, {y})"
            );
            assert_eq!(cell.style.underline, shepr_term::UnderlineStyle::None);
            assert_eq!(cell.hyperlink, None);
        }
    }
}

#[test]
fn mode_bar_is_drawn_only_while_no_overlay_is_open() {
    let mut state = copy_shell();
    let frame = state.compose(106, 30).expect("frame with the mode bar");
    assert!(frame_rows(&frame).iter().any(|row| row.contains(" COPY ")));

    // Help opened with the prefix returns to copy mode, whose bar it then covers. An
    // overlay that fits replaces the bar's row content; one that does not fit still
    // counts as open, so the bar's tail must not show beside the hint either.
    let prefix = state.config.keybinds.prefix;
    press(&mut state, prefix.code, prefix.modifiers);
    state.handle_input_bytes(b"?");
    assert!(help_overlay(&state).is_some());
    assert_eq!(state.mode.kind(), ClientShellMode::Copy);
    let frame = state.compose(106, 30).expect("help frame");
    assert!(!frame_rows(&frame).iter().any(|row| row.contains(" COPY ")));
    let frame = state
        .compose(106, 8)
        .expect("frame with a help that does not fit");
    assert!(last_row_text(&frame).contains("window too small"));
    assert!(
        !frame_rows(&frame)
            .iter()
            .any(|row| row.contains("keybinds"))
    );
    assert!(!frame_rows(&frame).iter().any(|row| row.contains(" COPY ")));
}
