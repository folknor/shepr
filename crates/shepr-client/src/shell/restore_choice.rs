use super::state::{ClientShellInput, ClientShellRequest, ClientShellState};
use shepr_protocol::{
    ClientKeyCode, ClientKeyKind, ClientMessage, ClientMouseButton, ClientMouseKind,
    ClientMousePosition, ClientPaneInputEvent as Event, SurfaceRect, WireModifiers,
    command::{EndpointCommand, PaneTarget},
};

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
                    let command = match event {
                        Event::Key {
                            code: ClientKeyCode::Enter,
                            kind: ClientKeyKind::Press,
                            modifiers: WireModifiers::NONE,
                            ..
                        } if pane.focused => EndpointCommand::PaneRestore(target),
                        Event::Key {
                            code: ClientKeyCode::Delete,
                            kind: ClientKeyKind::Press,
                            modifiers: WireModifiers::CONTROL,
                            ..
                        } if pane.focused => EndpointCommand::PaneDiscard(target),
                        Event::Mouse {
                            kind: ClientMouseKind::Down(ClientMouseButton::Left),
                            position: ClientMousePosition::Cell { column, row },
                            modifiers: WireModifiers::NONE,
                            ..
                        } => {
                            let hit = |rect: SurfaceRect| {
                                (rect.x..rect.x.saturating_add(rect.width)).contains(column)
                                    && (rect.y..rect.y.saturating_add(rect.height)).contains(row)
                            };
                            if hit(buttons[0]) {
                                EndpointCommand::PaneRestore(target)
                            } else if hit(buttons[1]) {
                                EndpointCommand::PaneDiscard(target)
                            } else {
                                continue;
                            }
                        }
                        Event::Mouse { .. }
                        | Event::Key {
                            kind: ClientKeyKind::Release,
                            ..
                        } => continue,
                        _ => {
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

    fn card() -> ClientShellState {
        let mut state = ClientShellState::new(ClientShellConfig::from_config(
            &shepr_config::ClientConfig::default(),
        ));
        state.set_snapshot(Box::new(snapshot()));
        let mut frame = surface();
        frame.panes[0].restore_buttons =
            Some([SurfaceRect::new(0, 1, 1, 1), SurfaceRect::new(2, 1, 2, 1)]);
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
        let mut state = card();
        for waiting in [false, true] {
            let mut frame = surface();
            frame.surface_revision = state
                .pane_surface()
                .expect("paired")
                .surface_revision
                .checked_next()
                .expect("revision");
            if waiting {
                frame.panes[0].restore_buttons = Some([SurfaceRect::new(0, 1, 1, 1); 2]);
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
        for (bytes, close) in [(b"\r".as_slice(), false), (b"\x1b[3;5~", true)] {
            let mut state = card();
            let mut input = state.handle_input_bytes(bytes);
            state.route_restore_choices(&mut input);
            assert!(input.requests.is_empty());
            let [ClientShellAction::Endpoint { request, .. }] = &input.actions[..] else {
                panic!("expected one choice")
            };
            assert_eq!(
                matches!(request.command, EndpointCommand::PaneDiscard(_)),
                close
            );
        }
        let mut state = card();
        for bytes in [b"x".as_slice(), b"\x1b[200~hello\r\x1b[201~"] {
            let mut input = state.handle_input_bytes(bytes);
            state.route_restore_choices(&mut input);
            assert!(input.requests.is_empty() && input.actions.is_empty());
        }
    }
}
