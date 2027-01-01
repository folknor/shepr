//! Runtime input policy: what reaches the child's PTY and when (bracketed
//! paste, focus reports, the wheel routing gate). The mode routing and the
//! mode projection for the shepr-term encoders live with the terminal model in
//! `pane/terminal/input.rs`. They are not defined here, next to the policy:
//! the terminal model must not depend on the runtime layer that owns it.

use super::*;
use shepr_term::key::{KeyEncoding, TerminalKey};

impl PaneRuntime {
    pub fn keyboard_protocol(&self) -> shepr_term::key::KeyboardProtocol {
        // Legacy only when the terminal core is unreadable (a poisoned lock).
        self.terminal
            .keyboard_protocol(shepr_term::key::KeyboardProtocol::legacy())
    }

    pub fn modify_other_keys_level(&self) -> shepr_vt::ModifyOtherKeysLevel {
        self.terminal.modify_other_keys_level()
    }

    /// Reuse the snapshot that routed this event. An unreadable core selects
    /// legacy defaults once, without another lock attempt during encoding.
    pub fn encode_terminal_key(
        key: TerminalKey,
        modes: Option<shepr_vt::InputModes>,
    ) -> KeyEncoding {
        let modes = modes.map_or_else(Default::default, PaneTerminal::key_encode_modes);
        shepr_term::key::encode_terminal_key(key, modes)
    }

    pub fn try_send_bytes(&self, bytes: Bytes) -> Result<(), shepr_pty::ChildIoSendError> {
        self.admit_input(bytes, None)
    }

    /// A mouse report puts no text in a prompt. Counting it as input would cost
    /// dictation its Enter after every click on an agent that stays quiet.
    pub fn try_send_mouse_report(&self, bytes: Bytes) -> Result<(), shepr_pty::ChildIoSendError> {
        self.io.try_write_user_input(bytes)
    }

    /// Queues `with_enter` instead of `payload` while the screen can vouch for
    /// the prompt. Decided under the lock that records the admission, so no
    /// other input slips in between.
    fn admit_input(
        &self,
        payload: Bytes,
        with_enter: Option<Bytes>,
    ) -> Result<(), shepr_pty::ChildIoSendError> {
        let mut evidence = shepr_core::locks::lock_auxiliary(&self.terminal.prompt_evidence);
        let bytes = with_enter
            .filter(|_| evidence.is_current())
            .unwrap_or(payload);
        let nonempty = !bytes.is_empty();
        self.io.try_write_user_input(bytes)?;
        if nonempty {
            evidence.input_admitted();
        }
        Ok(())
    }

    pub fn try_send_paste(&self, text: String) -> Result<(), shepr_pty::ChildIoSendError> {
        self.try_send_bytes(self.paste_payload(text))
    }

    /// Holds the screen still while `admit` queues a key that `revision`
    /// authorized, and tells it whether that screen is still current. PTY
    /// parsing runs concurrently with the server, so a check outside the hold
    /// could be overtaken by a redraw.
    fn with_screen_held<T>(&self, revision: ContentRevision, admit: impl FnOnce(bool) -> T) -> T {
        let core = self.terminal.core.lock();
        admit(core.as_ref().is_ok_and(|c| c.unchanged_prompt(revision)))
    }

    /// Queues Escape while the screen that authorized it is still current.
    /// Unlike dictation this needs no prompt evidence: input queued earlier
    /// can leave a draft, which Escape does not submit.
    pub fn try_send_interrupt(
        &self,
        revision: ContentRevision,
    ) -> Result<bool, shepr_pty::ChildIoSendError> {
        let escape = TerminalKey::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        );
        let KeyEncoding::Bytes(bytes) =
            Self::encode_terminal_key(escape, self.read().input_modes())
        else {
            return Ok(false);
        };
        self.with_screen_held(revision, |current| {
            if !current {
                return Ok(false);
            }
            self.try_send_bytes(bytes.into())?;
            Ok(true)
        })
    }

    /// One queue admission, with Enter outside the bracketed paste.
    pub fn try_send_dictation(
        &self,
        text: String,
        submit: Option<ContentRevision>,
    ) -> Result<(), shepr_pty::ChildIoSendError> {
        let payload = self.paste_payload(text);
        let Some(revision) = submit else {
            return self.try_send_bytes(payload);
        };
        let enter = TerminalKey::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        );
        let KeyEncoding::Bytes(suffix) =
            Self::encode_terminal_key(enter, self.read().input_modes())
        else {
            return self.try_send_bytes(payload);
        };
        let mut bytes = payload.to_vec();
        bytes.extend(suffix);
        // A redraw during recognition of the prompt revokes Enter, even for
        // the same agent.
        self.with_screen_held(revision, |current| {
            self.admit_input(payload, current.then(|| bytes.into()))
        })
    }

    pub(super) fn paste_payload(&self, text: String) -> Bytes {
        let bracketed = self.read().bracketed_paste_enabled();
        let payload = if bracketed {
            // Clipboard controls must not change how a child interprets the
            // bracketed wrapper. Preserve ordinary pasted whitespace only.
            let safe: String = text
                .replace("\x1b[201~", "")
                .replace("\x1b[200~", "")
                .chars()
                .filter(|ch| !ch.is_control() || matches!(*ch, '\t' | '\r' | '\n'))
                .collect();
            format!("\x1b[200~{safe}\x1b[201~")
        } else {
            text
        };
        Bytes::from(payload)
    }

    /// Tells the pane it gained or lost terminal focus. The focus is recorded
    /// even when the child has focus reporting off, so a child that turns it
    /// on later while the pane holds focus is told focus-in then.
    ///
    /// The report is queued as a terminal reply, under the reply-order lock a
    /// PTY read holds while it parses and queues its replies. A read that
    /// turns reporting on in a focused pane queues the focus-in it owes; were
    /// this report queued outside that lock, a focus-out recorded after that
    /// parse could reach the child ahead of the read's focus-in and leave the
    /// child believing it holds focus. Under the lock the child hears the
    /// reports in the order the focus was recorded.
    pub fn try_send_focus_event(&self, event: shepr_vt::FocusEvent) {
        write_terminal_response(self.io.as_ref(), || {
            self.terminal
                .note_pane_focus(event)
                .then(|| Bytes::from_static(shepr_vt::encode_focus(event)))
        });
    }

    pub fn wheel_routing(&self) -> Option<WheelRouting> {
        self.terminal.wheel_routing()
    }

    /// Choose input routing from one captured set of terminal modes.
    pub fn wheel_routing_for_modes(modes: shepr_vt::InputModes) -> WheelRouting {
        PaneTerminal::wheel_routing_for_modes(modes)
    }

    pub fn encode_mouse_button_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        self.terminal
            .encode_mouse_button_with_modes(modes, kind, position, modifiers)
    }

    pub fn encode_mouse_motion_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        self.terminal
            .encode_mouse_motion_with_modes(modes, kind, position, modifiers)
    }

    pub fn encode_mouse_wheel_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
        position: shepr_term::mouse::Position,
        modifiers: crossterm::event::KeyModifiers,
    ) -> Option<Vec<u8>> {
        if PaneTerminal::wheel_routing_for_modes(modes) != WheelRouting::MouseReport {
            return None;
        }
        self.terminal
            .encode_mouse_wheel_with_modes(modes, kind, position, modifiers)
    }

    pub fn encode_alternate_scroll_with_modes(
        &self,
        modes: shepr_vt::InputModes,
        kind: crossterm::event::MouseEventKind,
    ) -> Option<Vec<u8>> {
        if PaneTerminal::wheel_routing_for_modes(modes) != WheelRouting::AlternateScroll {
            return None;
        }
        let key = match kind {
            crossterm::event::MouseEventKind::ScrollUp => crossterm::event::KeyCode::Up,
            crossterm::event::MouseEventKind::ScrollDown => crossterm::event::KeyCode::Down,
            _ => return None,
        };
        let key = TerminalKey::new(key, crossterm::event::KeyModifiers::empty());
        match Self::encode_terminal_key(key, Some(modes)) {
            KeyEncoding::Bytes(bytes) => Some(bytes),
            KeyEncoding::SuppressedRelease | KeyEncoding::Unsupported => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::limits::PROMPT_EVIDENCE_SETTLE;
    use crate::pane::terminal::PromptEvidence;
    use std::time::Duration;

    #[test]
    fn missing_snapshot_uses_legacy_modes_and_distinguishes_unsent_keys() {
        use super::{KeyEncoding, PaneRuntime, TerminalKey};
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

        let key = TerminalKey::new(KeyCode::Backspace, KeyModifiers::CONTROL);
        assert_eq!(
            PaneRuntime::encode_terminal_key(key.clone(), None),
            KeyEncoding::Bytes(vec![8])
        );
        assert_eq!(
            PaneRuntime::encode_terminal_key(key.with_kind(KeyEventKind::Release), None),
            KeyEncoding::SuppressedRelease
        );
        let unsupported = TerminalKey::new(KeyCode::F(13), KeyModifiers::ALT);
        assert_eq!(
            PaneRuntime::encode_terminal_key(unsupported, None),
            KeyEncoding::Unsupported
        );
    }

    #[test]
    fn output_vouches_for_the_prompt_only_a_while_after_the_queue_drained() {
        let start = std::time::Instant::now();
        let mut evidence = PromptEvidence::default();
        evidence.output_read(false, start);
        assert!(evidence.is_current());

        evidence.input_admitted();
        evidence.output_read(true, start);
        // A frame already in flight, then the spinner of an agent that may
        // not have read the input yet.
        let drained = start + PROMPT_EVIDENCE_SETTLE * 2;
        evidence.output_read(false, drained);
        assert!(!evidence.is_current());
        evidence.output_read(false, drained + Duration::from_millis(100));
        assert!(!evidence.is_current());

        // More input starts over.
        evidence.input_admitted();
        let drained = drained + PROMPT_EVIDENCE_SETTLE;
        evidence.output_read(false, drained);
        assert!(!evidence.is_current());
        evidence.output_read(false, drained + PROMPT_EVIDENCE_SETTLE);
        assert!(evidence.is_current());
    }
}
