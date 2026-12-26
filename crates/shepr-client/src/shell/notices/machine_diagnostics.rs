//! Machine status diagnostics. The badge handler sees every raw input event
//! first; input content must stay out of logs and error messages here.

use crate::shell::notices::ClientEndpointNoticeKind;
use crossterm::event::MouseButton;
use crossterm::event::MouseEventKind;
use ratatui::style::Modifier;

use crate::endpoint::ClientEndpointId;
use crate::shell::endpoints::ClientShellEndpoint;
use crate::shell::input::hit_test::contains;
use crate::shell::notices::{ClientEndpointNoticeKey, ClientVisibleEndpointNotice};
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
            self.machine_diagnostics.errors.insert(
                id.clone(),
                MachineDiagnostic {
                    // RemoteText keeps tabs readable in logs, but the card renderer has no
                    // stable tab-stop origin. Replace them before drawing and preserve lines.
                    message: message
                        .chars()
                        .take(MAX_MACHINE_DIAGNOSTIC_CHARS)
                        .map(|character| if character == '\t' { ' ' } else { character })
                        .collect(),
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
        // An explicit click can reopen its diagnostic, but must not replace another notice.
        let opened = self.notices.open_diagnostic(ClientVisibleEndpointNotice {
            key: ClientEndpointNoticeKey {
                endpoint_id: Some(id.clone()),
                boot_id: None,
                kind: ClientEndpointNoticeKind::Unavailable,
                code: crate::shell::notices::NoticeCode::MachineDiagnostic,
            },
            // The TUI never prompts: machines connect in BatchMode and
            // interactive authentication runs only at startup, before the TUI
            // takes the terminal. Restarting the client is the way to
            // authenticate on purpose: the servers keep running headless, so
            // every pane and agent is still there when it reattaches, and an
            // in-TUI prompt would need the terminal suspended and resumed
            // around a foreground ssh for no gain.
            title: if diagnostic.requires_authentication {
                format!(
                    "{}: restart shepr to authenticate",
                    id.display_label(&self.config.local_label)
                )
            } else {
                id.display_label(&self.config.local_label).to_owned()
            },
            body: diagnostic.message.clone(),
        });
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
