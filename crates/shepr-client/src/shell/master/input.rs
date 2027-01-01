use super::*;
use crate::shell::{ClientShellAction, ClientShellInput};
use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
use shepr_term::key::TerminalKey;

impl ClientShellState {
    pub(in crate::shell) fn open_master(&mut self, outcome: &mut ClientShellInput) {
        self.release_input_leases(outcome, &mut Default::default());
        self.pointer.reset_for_projection();
        self.mouse_selection.clear();
        // Master can close before the next snapshot reprojects keyboard Copy.
        // A session parked in another pane shows no selection.
        let focused = self.focused_pane_id();
        if let Some(session) = &self.copy
            && session.pane_is_focused(focused.as_ref())
        {
            crate::shell::copy::project_selection(session, &mut self.mouse_selection);
        }
        let chat = self.chat.get_or_insert_with(Chat::closed);
        // The chat asks for itself. A late answer to the button has another serial.
        if matches!(
            chat.pending,
            Some(Pending {
                request: Request::Glance,
                ..
            })
        ) {
            chat.pending = None;
        }
        chat.open = true;
        chat.refresh(self.now);
        outcome.repaint = true;
    }

    /// Bytes in the open chat's draft.
    pub(in crate::shell) fn master_draft_len(&self) -> Option<usize> {
        let chat = self.chat.as_ref().filter(|chat| chat.open)?;
        Some(chat.draft.len())
    }

    /// Shows `message` in the open chat, which covers the notice cards.
    pub(in crate::shell) fn warn_in_master(&mut self, message: &str) -> bool {
        let Some(chat) = self.chat.as_mut().filter(|chat| chat.open) else {
            return false;
        };
        message.clone_into(&mut chat.warning);
        true
    }

    pub(in crate::shell) fn master_paste(&mut self, text: &str) -> bool {
        let Some(chat) = self.chat.as_mut().filter(|chat| chat.open) else {
            return false;
        };
        chat.follow = None;
        chat.draft.insert(text);
        true
    }

    pub(in crate::shell) fn master_key(
        &mut self,
        key: &TerminalKey,
        outcome: &mut ClientShellInput,
    ) {
        let account_key = matches!(key.code, KeyCode::Enter | KeyCode::F(4 | 5));
        let mut targets = Vec::new();
        let accounts = if account_key {
            let rows = crate::usage::merge(self.window_endpoints().filter_map(|e| {
                targets.push(e.target?);
                Some((e.label, e.snapshot?.usage.as_slice()))
            }));
            crate::usage::master_accounts(&rows)
        } else {
            vec![]
        };
        let Some(chat) = self.chat.as_mut() else {
            return;
        };
        if !matches!(key.code, KeyCode::F(2..=5) | KeyCode::Modifier(_)) {
            chat.follow = None;
        }
        let toggle = self.config.keybinds.keybinds.master.matches_direct_key(key);
        if key.code == KeyCode::Esc || toggle {
            if key.kind() == KeyEventKind::Press {
                chat.leave();
                outcome.repaint = true;
            }
            return;
        }
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let step = chat.painted.height.saturating_sub(1).max(1);
        outcome.repaint = true;
        let limit = shepr_api::MAX_MASTER_ORDER_BYTES;
        match key.code {
            KeyCode::PageUp => chat.scroll(true, step),
            KeyCode::PageDown => chat.scroll(false, step),
            KeyCode::Up | KeyCode::Down if plain => chat.move_draft(key.code == KeyCode::Up),
            KeyCode::Home if ctrl => chat.offset = chat.painted.max,
            KeyCode::End if ctrl => {
                if !chat.writing() {
                    chat.pending = None;
                    chat.next = None;
                    chat.refresh(self.now);
                }
            }
            KeyCode::Enter
                if key
                    .modifiers
                    .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
            {
                if chat.draft.try_insert("\n", limit)
                    == shepr_termio::text_editor::EditOutcome::Full
                {
                    self.editor_full(outcome);
                }
            }
            KeyCode::Char('j') if ctrl => {
                if chat.draft.try_insert("\n", limit)
                    == shepr_termio::text_editor::EditOutcome::Full
                {
                    self.editor_full(outcome);
                }
            }
            KeyCode::F(6) if plain && key.kind() == KeyEventKind::Press => {
                chat.log.toggle_details();
            }
            KeyCode::F(7) if plain && key.kind() == KeyEventKind::Press => {
                if let Some(text) = chat.log.copy_answer() {
                    outcome
                        .actions
                        .push(ClientShellAction::ClipboardWrite(text.into()));
                    chat.warning = "Queued the last reply for copying.".into();
                }
            }
            KeyCode::F(8)
                if plain
                    && key.kind() == KeyEventKind::Press
                    && chat.unknown
                    && chat.ready
                    && chat.painted.stamp.is_some() =>
            {
                chat.unknown = false;
                chat.warning.clear();
            }
            KeyCode::F(2..=5) | KeyCode::Enter if plain && key.kind() == KeyEventKind::Press => {
                chat.submit(key.code, accounts, targets);
            }
            KeyCode::Char('c' | 'C') if ctrl && key.kind() == KeyEventKind::Press => {
                chat.submit(KeyCode::Char('c'), accounts, targets);
            }
            _ => {
                let edit = chat.draft.handle_key_with_limit(key, limit);
                if edit == shepr_termio::text_editor::EditOutcome::Full {
                    self.editor_full(outcome);
                } else if edit.changed() {
                    chat.warning.clear();
                }
            }
        }
    }
}

impl Chat {
    pub(super) fn leave(&mut self) {
        self.open = false;
        self.follow = None;
        self.poll = None;
        // Leaving drops a question in flight, so the button asks at once.
        self.asked = false;
        self.painted = Painted::default();
        if !self.writing() {
            self.pending = None;
            self.next = None;
        }
    }

    pub(super) fn scroll(&mut self, up: bool, step: usize) {
        self.follow = None;
        if self.writing()
            || self.next.is_some()
            || self
                .pending
                .as_ref()
                .is_some_and(|p| matches!(p.request, Request::Recent(_)))
        {
            return;
        }
        let Some(summary) = self.summary.as_ref() else {
            return;
        };
        let step = step.min(self.painted.height.max(1));
        let max = self.painted.max;
        let before = if up && self.offset == max && self.log.start > 0 {
            self.newer.push(self.log.end);
            self.log.start
        } else if !up && self.offset == 0 && !self.newer.is_empty() {
            self.newer.pop().unwrap_or_default()
        } else {
            self.offset = if up {
                self.offset.saturating_add(step).min(max)
            } else {
                self.offset.saturating_sub(step)
            };
            return;
        };
        self.ready = false;
        self.painted.stamp = None;
        self.offset = if up { 0 } else { usize::MAX };
        self.poll = None;
        self.pending = None;
        self.next = Some(Command::Recent {
            id: summary.id.clone(),
            before,
        });
    }

    fn submit(
        &mut self,
        key: KeyCode,
        accounts: Vec<shepr_api::schema::master::Account>,
        targets: Vec<WindowTarget>,
    ) {
        if self.writing() || self.unknown || !self.ready || self.offset != 0 {
            return;
        }
        // Do not interpret an old screen using a newer poll, including a
        // change of session expiry without a new transcript event.
        let Some(stamp) = self
            .painted
            .stamp
            .as_ref()
            .filter(|s| self.current().as_ref() == Some(s))
        else {
            return;
        };
        let conversation = &stamp.conversation;
        let revision = conversation.revision;
        let id = conversation.id.clone();
        let cmd = match (key, conversation.state) {
            (KeyCode::Enter, State::Idle) if !stamp.held && !self.draft.trim().is_empty() => {
                if self.draft.len() > shepr_api::MAX_MASTER_ORDER_BYTES {
                    self.warning = shepr_api::schema::master::order_warning();
                    return;
                }
                let draft = std::mem::replace(&mut self.draft, TextEditor::multiline());
                let text = draft.to_string();
                self.submitted = Some(draft);
                self.follow = Some(follow::Follow::new(id.clone(), revision, targets));
                Command::Say {
                    id,
                    revision,
                    text,
                    accounts,
                }
            }
            (KeyCode::F(2 | 3), State::Blocked) if self.painted.can_decide() => {
                conversation.decide(key == KeyCode::F(2))
            }
            (KeyCode::F(4 | 5), State::Idle) if key == KeyCode::F(5) || stamp.expired => {
                Command::Session {
                    id,
                    revision,
                    new: key == KeyCode::F(5),
                    accounts,
                }
            }
            (KeyCode::Char('c'), State::Working) => Command::Interrupt { id, revision },
            _ => return,
        };
        // A pending read can finish late. The hub and our serial discard
        // its answer. No new mutation can supersede one awaiting a reply.
        self.pending = None;
        self.poll = None;
        self.ready = false;
        self.painted.stamp = None;
        self.warning.clear();
        self.next = Some(cmd);
    }
}
