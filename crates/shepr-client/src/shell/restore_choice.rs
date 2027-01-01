use super::state::{ClientShellInput, ClientShellRequest, ClientShellState};
use shepr_protocol::{
    ClientKeyKind, ClientMessage, ClientMouseButton, ClientMouseKind, ClientMousePosition,
    ClientPaneInputEvent as Event, WireModifiers,
    command::{EndpointCommand, PaneTarget},
};
use shepr_surface::restore::RestoreChoice;

impl ClientShellState {
    /// Bind clicks to the card that was painted. No input for that card
    /// may reach a shell another viewer has just started.
    ///
    /// This filter is the one gate for keys, text, paste and clicks, because
    /// every request passes it on the way out. It runs after input became wire
    /// events, so a held key can still leave a lease behind, and its release
    /// may reach the shell that replaced the card. Accepted: a lone release
    /// types nothing in a fresh shell. A click takes no lease at all (the
    /// pointer code ends it on press), since a button release could report.
    pub(crate) fn route_restore_choices(&mut self, outcome: &mut ClientShellInput) {
        if outcome.requests.is_empty()
            || !(self
                .pane_hits()
                .iter()
                .any(|hit| hit.restore_buttons.is_some())
                || self.pane_surface().is_some_and(|surface| {
                    surface
                        .panes
                        .iter()
                        .any(|pane| pane.restore_buttons.is_some())
                }))
        {
            return;
        }
        // A restore choice replaces the request in place, including between two commands.
        for (actions, request) in outcome.take_runs() {
            outcome.actions.extend(actions);
            let Some(request) = request else { break };
            if let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput {
                pane_id,
                events,
            }) = &request
            {
                let painted = self.pane_hits().iter().find(|hit| hit.pane_id == *pane_id);
                let current = self
                    .pane_surface()
                    .and_then(|surface| surface.panes.iter().find(|pane| pane.pane_id == *pane_id));
                if painted.is_none_or(|hit| hit.restore_buttons.is_none())
                    && current.is_none_or(|pane| pane.restore_buttons.is_none())
                {
                    outcome.push_request(request);
                    continue;
                }
                let Some(pane) = painted else {
                    continue;
                };
                let Some(buttons) = pane.restore_buttons else {
                    continue;
                };
                if !current.is_some_and(|live| {
                    live.restore_buttons == Some(buttons) && live.focused == pane.focused
                }) {
                    continue;
                }
                let target = PaneTarget { pane_id: *pane_id };
                for event in events {
                    let choice = match event {
                        Event::Key {
                            code,
                            kind: ClientKeyKind::Press,
                            modifiers,
                            ..
                        } if pane.focused => RestoreChoice::key(code, *modifiers),
                        Event::Mouse {
                            kind: ClientMouseKind::Down(ClientMouseButton::Left),
                            position: ClientMousePosition::Cell { column, row },
                            modifiers: WireModifiers::NONE,
                            ..
                        } => {
                            let Some(choice) = RestoreChoice::click(buttons, *column, *row) else {
                                continue;
                            };
                            Some(choice)
                        }
                        Event::Mouse { .. }
                        | Event::Key {
                            kind: ClientKeyKind::Release,
                            ..
                        } => continue,
                        _ => None,
                    };
                    let command = match choice {
                        Some(RestoreChoice::Resume) => EndpointCommand::PaneRestore(target),
                        Some(RestoreChoice::Close) => EndpointCommand::PaneDiscard(target),
                        None => {
                            self.set_endpoint_error(
                                "Input refused. This pane is waiting for a restore choice.",
                                self.now,
                            );
                            outcome.repaint = true;
                            break;
                        }
                    };
                    self.push_endpoint_command(command, outcome);
                    break;
                }
            } else {
                outcome.push_request(request);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::config::ClientShellConfig;
    use crate::shell::{
        state::ClientShellAction,
        tests::{snapshot, surface},
    };
    use ratatui::{buffer::Buffer, layout::Rect};
    use shepr_protocol::{FrameData, SurfaceRect};
    use shepr_surface::{ratatui_conversion::FrameDataExt as _, restore::RestoreRow};

    fn card(width: u16, unknown: bool) -> ClientShellState {
        let mut state = ClientShellState::new(ClientShellConfig::from_config(
            &shepr_config::ClientConfig::default(),
        ));
        state.set_snapshot(Box::new(snapshot()));
        let mut frame = surface();
        let area = Rect::new(0, 0, width, 2);
        let mut buffer = Buffer::empty(area);
        let buttons = RestoreRow::new(area, unknown);
        buttons.draw(&mut buffer);
        frame.frame =
            FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]).expect("card frame");
        frame.panes[0].rect = SurfaceRect::new(0, 0, width, 2);
        frame.panes[0].content_rect = frame.panes[0].rect;
        frame.panes[0].restore_buttons = Some(buttons.hits);
        frame.panes[0].mouse_reporting = true;
        state.receive_pane_surface_from(
            frame,
            state
                .endpoints
                .active
                .generation()
                .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
        );
        state.compose(106, 20).expect("compose");
        state
    }

    #[test]
    fn uncommitted_replacements_cannot_redirect_input() {
        let mut state = card(48, false);
        for waiting in [false, true] {
            let mut frame = surface();
            frame.surface_revision = state
                .pane_surface()
                .expect("paired")
                .surface_revision
                .checked_next()
                .expect("revision");
            if waiting {
                frame.panes[0].restore_buttons =
                    Some(RestoreRow::new(Rect::new(0, 0, 4, 2), true).hits);
            }
            state.receive_pane_surface_from(
                frame,
                state
                    .endpoints
                    .active
                    .generation()
                    .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
            );
            let pending = state.compose_frame(106, 20).expect("pending frame");
            for bytes in [b"\r".as_slice(), b"\x1b[3;5~", b"\x1b[200~paste\x1b[201~"] {
                let mut input = state.handle_input_bytes(bytes);
                state.route_restore_choices(&mut input);
                assert!(input.requests.is_empty() && input.actions.is_empty());
            }
            state.commit_frame(pending.commit);
        }
    }

    #[test]
    fn only_explicit_choices_become_commands_and_nothing_goes_to_the_pty() {
        for (width, unknown, resume, close) in [
            (48, false, "Resume (Enter)", "Close pane (Ctrl+Del)"),
            (48, true, "New shell (Enter)", "Close pane (Ctrl+Del)"),
            (18, false, "Resume", "Close"),
            (18, true, "Shell", "Close"),
            (11, false, "Enter", "Close"),
        ] {
            for (label, key, discard) in [(resume, "\r", false), (close, "\x1b[3;5~", true)] {
                for click in [false, true] {
                    let mut state = card(width, unknown);
                    let frame = &state.pane_surface().expect("card").frame;
                    let line = &crate::shell::tests::frame_rows(frame)[1];
                    let column = u16::try_from(line.find(label).expect("painted label"))
                        .expect("short ASCII row");
                    let pane = state.pane_hits()[0].content_rect;
                    let mouse = format!("\x1b[<0;{};{}M", pane.x + column + 1, pane.y + 2);
                    let bytes = if click {
                        mouse.as_bytes()
                    } else {
                        key.as_bytes()
                    };
                    let mut input = state.handle_input_bytes(bytes);
                    state.route_restore_choices(&mut input);
                    assert!(input.requests.is_empty());
                    let commands = input
                        .actions
                        .iter()
                        .map(|action| match action {
                            ClientShellAction::Endpoint { request, .. } => &request.command,
                            _ => panic!("expected only commands for {label}"),
                        })
                        .collect::<Vec<_>>();
                    // A click also focuses its pane, before the choice.
                    let choice = match commands[..] {
                        [EndpointCommand::PaneFocus(_), choice] if click => choice,
                        [choice] if !click => choice,
                        _ => panic!("expected one choice for {label} at width {width}"),
                    };
                    assert!(matches!(
                        (choice, discard),
                        (EndpointCommand::PaneRestore(_), false)
                            | (EndpointCommand::PaneDiscard(_), true)
                    ));
                }
            }
        }
        let mut state = card(48, false);
        for bytes in [b"x".as_slice(), b"\x1b[200~hello\r\x1b[201~"] {
            let mut input = state.handle_input_bytes(bytes);
            state.route_restore_choices(&mut input);
            assert!(input.requests.is_empty() && input.actions.is_empty());
        }
    }
}
