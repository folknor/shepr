//! Mode routing and protocol encoding for input to the pane's child: how a
//! wheel event is routed and how keys and mouse events are encoded under the
//! modes the child negotiated. These read only the terminal model, so they
//! live with it; the runtime's input policy (`pane/runtime/input.rs`) calls
//! them and adds the gates that need a live PTY. Keeping them here keeps the
//! terminal model free of any dependency on the runtime that owns it.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelRouting {
    HostScroll,
    MouseReport,
    AlternateScroll,
}

impl PaneTerminal {
    pub(crate) fn wheel_routing(&self) -> Option<WheelRouting> {
        self.input_modes().map(Self::wheel_routing_for_modes)
    }

    pub(crate) fn wheel_routing_for_modes(modes: shepr_vt::InputModes) -> WheelRouting {
        if modes.mouse_tracking_enabled() {
            WheelRouting::MouseReport
        } else if modes.alternate_screen_active() && modes.mouse_alternate_scroll_enabled() {
            WheelRouting::AlternateScroll
        } else {
            WheelRouting::HostScroll
        }
    }

    pub(crate) fn key_encode_modes(modes: shepr_vt::InputModes) -> shepr_term::key::KeyEncodeModes {
        shepr_term::key::KeyEncodeModes {
            kitty_flags: modes.kitty_keyboard_flags(),
            modify_other_keys: modes.modify_other_keys_level(),
            application_cursor: modes.application_cursor_keys_enabled(),
        }
    }

    pub(crate) fn encode_mouse_button_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        use crossterm::event::MouseEventKind;
        if !matches!(
            kind,
            MouseEventKind::Down(_) | MouseEventKind::Up(_) | MouseEventKind::Drag(_)
        ) {
            return None;
        }
        self.encode_mouse_event_with_modes(modes, kind, position, modifiers)
    }

    pub(crate) fn encode_mouse_motion_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        if kind != crossterm::event::MouseEventKind::Moved {
            return None;
        }
        self.encode_mouse_event_with_modes(modes, kind, position, modifiers)
    }

    pub(crate) fn encode_mouse_wheel_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        use crossterm::event::MouseEventKind;
        if !matches!(
            kind,
            MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight
        ) {
            return None;
        }
        self.encode_mouse_event_with_modes(modes, kind, position, modifiers)
    }

    fn encode_mouse_event_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        shepr_term::mouse::encode_pane_mouse_report(
            kind,
            position,
            modifiers,
            modes.mouse_protocol()?,
            modes.pixel_mouse(),
        )
    }
}

#[cfg(test)]
impl PaneTerminal {
    pub(crate) fn encode_terminal_key(&self, key: shepr_term::key::TerminalKey) -> Vec<u8> {
        use shepr_term::key::{KeyEncoding, encode_terminal_key};

        let modes = Self::key_encode_modes(self.input_modes().expect("readable test pane"));
        match encode_terminal_key(key, modes) {
            KeyEncoding::Bytes(bytes) => bytes,
            KeyEncoding::SuppressedRelease => Vec::new(),
            KeyEncoding::Unsupported => panic!("expected a supported key"),
        }
    }
}
