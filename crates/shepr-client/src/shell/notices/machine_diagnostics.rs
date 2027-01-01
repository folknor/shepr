//! Machine status diagnostics. The badge handler sees every raw input event
//! first; input content must stay out of logs and error messages here.

use crossterm::event::MouseButton;
use crossterm::event::MouseEventKind;
use ratatui::style::Modifier;

use crate::endpoint::ClientEndpointId;
use crate::shell::endpoints::ClientShellEndpoint;
use crate::shell::input::hit_test::contains;
use crate::shell::notices::NoticeCause;
use crate::shell::palette::Palette;
use crate::shell::state::{ClientShellInput, ClientShellState};
use ratatui::style::Style;
use std::collections::HashMap;

use crate::limits::MAX_MACHINE_DIAGNOSTIC_CHARS;
use shepr_termio::input::raw_input::RawInputEvent;

#[derive(Default)]
pub(in crate::shell) struct MachineDiagnostics {
    errors: HashMap<ClientEndpointId, MachineDiagnostic>,
    hover: Option<ClientEndpointId>,
}

/// A machine's last failure: sanitized display text plus what its typed cause
/// says about authentication, so the text is never re-parsed.
struct MachineDiagnostic {
    message: String,
    requires_authentication: bool,
}

impl MachineDiagnostics {
    pub(in crate::shell) fn badge_style(
        &self,
        endpoint: &ClientShellEndpoint,
        palette: &Palette,
        style: Style,
    ) -> Style {
        if self.hover.as_ref() == Some(&endpoint.endpoint_id)
            && self.errors.contains_key(&endpoint.endpoint_id)
        {
            style
                .bg(palette.active_row_bg)
                .add_modifier(Modifier::REVERSED)
        } else {
            style
        }
    }
}

impl ClientShellState {
    pub(crate) fn set_machine_diagnostic(
        &mut self,
        id: &ClientEndpointId,
        failure: &shepr_launch::EndpointFailure,
    ) {
        self.insert_machine_diagnostic(id, failure.message(), failure.requires_authentication());
    }

    fn insert_machine_diagnostic(
        &mut self,
        id: &ClientEndpointId,
        message: &shepr_launch::RemoteText,
        requires_authentication: bool,
    ) {
        if !id.is_local() {
            // Only the terminal has a scrollable detail card. Keep the native
            // sidebar preview bounded, marking the cut within its character cap.
            let mut chars = message.chars().map(|ch| if ch == '\t' { ' ' } else { ch });
            let message = if self.config.native_window {
                let mut preview: String =
                    chars.by_ref().take(MAX_MACHINE_DIAGNOSTIC_CHARS).collect();
                if chars.next().is_some() {
                    for _ in 0..3 {
                        preview.pop();
                    }
                    preview.push_str("...");
                }
                preview
            } else {
                chars.collect()
            };
            self.machine_diagnostics.errors.insert(
                id.clone(),
                MachineDiagnostic {
                    message,
                    requires_authentication,
                },
            );
        }
    }

    pub(in crate::shell) fn clear_machine_diagnostic(&mut self, id: &ClientEndpointId) {
        self.machine_diagnostics.errors.remove(id);
    }

    pub(in crate::shell) fn handle_machine_badge_event(
        &mut self,
        event: &RawInputEvent,
        outcome: &mut ClientShellInput,
    ) -> bool {
        let RawInputEvent::Mouse(mouse) = event else {
            return false;
        };
        if self.overlay.is_some()
            || contains(
                self.presentation.shown().notification_toast(),
                (mouse.column, mouse.row),
            )
        {
            return false;
        }
        let hit = self
            .presentation
            .shown()
            .machines()
            .find(|hit| {
                contains(hit.status_badge, (mouse.column, mouse.row))
                    && self
                        .machine_diagnostics
                        .errors
                        .contains_key(&hit.location.endpoint)
            })
            .map(|hit| hit.location.endpoint.clone());
        if mouse.kind == MouseEventKind::Moved {
            if self.machine_diagnostics.hover != hit {
                self.machine_diagnostics.hover = hit;
                outcome.repaint = true;
            }
            return false;
        }
        // A badge owns its press, but releases belong to the mouse router:
        // they may finish a pane gesture or a selection that began elsewhere.
        if mouse.kind == MouseEventKind::Up(MouseButton::Left) {
            return false;
        }
        let Some(id) = hit else {
            return false;
        };
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return false;
        }
        let Some(diagnostic) = self.machine_diagnostics.errors.get(&id) else {
            return true;
        };
        let ClientEndpointId::Ssh(_) = &id else {
            return true;
        };
        let opened = self.notices.push(
            NoticeCause::Diagnostic(id.clone()),
            // The TUI never prompts: machines connect in BatchMode and
            // interactive authentication runs only at startup, before the TUI
            // takes the terminal. Restarting the client is the way to
            // authenticate on purpose: the servers keep running headless, so
            // every pane and agent is still there when it reattaches, and an
            // in-TUI prompt would need the terminal suspended and resumed
            // around a foreground ssh for no gain.
            if diagnostic.requires_authentication {
                format!(
                    "{}: restart shepr to authenticate",
                    id.display_label(&self.config.local_label)
                )
            } else {
                id.display_label(&self.config.local_label).to_owned()
            },
            diagnostic.message.clone(),
        );
        outcome.repaint |= opened;
        true
    }
}

impl MachineDiagnostics {
    pub(in crate::shell) fn message(&self, id: &ClientEndpointId) -> Option<&str> {
        self.errors
            .get(id)
            .map(|diagnostic| diagnostic.message.as_str())
    }

    /// Whether `id` has a diagnostic to show.
    pub(in crate::shell) fn has(&self, id: &ClientEndpointId) -> bool {
        self.errors.contains_key(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::EndpointFailureStatus;
    use crate::shell::tests::{frame_rows, state_with_remote};
    use crossterm::event::{KeyModifiers, MouseEvent};

    #[test]
    fn native_preview_marks_only_an_actual_cut() {
        let (mut state, id) = state_with_remote();
        state.config.native_window = true;
        for extra in [0, 1] {
            let message = "x".repeat(MAX_MACHINE_DIAGNOSTIC_CHARS + extra);
            state
                .set_machine_diagnostic(&id, &shepr_launch::EndpointFailure::unclassified(message));
            let preview = state.machine_diagnostics.message(&id).expect("preview");
            assert_eq!(preview.chars().count(), MAX_MACHINE_DIAGNOSTIC_CHARS);
            assert_eq!(preview.ends_with("..."), extra == 1);
        }
    }

    #[test]
    fn the_badge_reaches_the_final_cause_beyond_the_preview() {
        let (mut state, id) = state_with_remote();
        state.set_endpoint_status(&id, EndpointFailureStatus::Attention);
        let message = format!(
            "{}\nfinal cause",
            "x".repeat(MAX_MACHINE_DIAGNOSTIC_CHARS + 1)
        );
        state.set_machine_diagnostic(&id, &shepr_launch::EndpointFailure::unclassified(message));
        state.compose(120, 40).expect("badge");
        let badge = state
            .drawn()
            .machines()
            .find(|hit| hit.location.endpoint == id)
            .expect("machine")
            .status_badge;
        let mouse = |rect: ratatui::layout::Rect, kind| {
            RawInputEvent::Mouse(MouseEvent {
                kind,
                column: rect.x,
                row: rect.y,
                modifiers: KeyModifiers::NONE,
            })
        };
        state.handle_raw_events(vec![mouse(badge, MouseEventKind::Down(MouseButton::Left))]);
        let first = state.compose(120, 40).expect("first page");
        assert!(
            frame_rows(&first)
                .iter()
                .any(|line| line.contains("v more"))
        );
        let rect = state.drawn().notification_toast();
        for _ in 0..4 {
            state.handle_raw_events(vec![mouse(rect, MouseEventKind::ScrollDown)]);
            let frame = state.compose(120, 40).expect("next page");
            if frame_rows(&frame)
                .iter()
                .any(|line| line.contains("final cause"))
            {
                assert!(
                    state
                        .handle_raw_events(vec![mouse(rect, MouseEventKind::ScrollUp)])
                        .repaint
                );
                return;
            }
        }
        panic!("last line was not reachable");
    }
}
