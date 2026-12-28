use super::*;
use crate::limits::MOUSE_WHEEL_SCROLL_LINES;
use crate::shell::{ClientShellAction, ClientShellInput};
use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use shepr_term::key::TerminalKey;

impl ClientShellState {
    pub(in crate::shell) fn open_master(&mut self, outcome: &mut ClientShellInput) {
        self.release_input_leases(outcome, &mut Default::default());
        self.pointer.reset_for_projection();
        self.mouse_selection.clear();
        let chat = self.chat.get_or_insert_with(|| {
            Box::new(Chat {
                draft: TextEditor::multiline(),
                ..Default::default()
            })
        });
        chat.open = true;
        chat.refresh(self.now);
        outcome.repaint = true;
    }

    pub(in crate::shell) fn master_paste(&mut self, text: &str) -> bool {
        let Some(chat) = self.chat.as_mut().filter(|chat| chat.open) else {
            return false;
        };
        chat.follow = None;
        chat.draft.insert(text);
        true
    }

    pub(in crate::shell) fn master_mouse(
        &mut self,
        mouse: MouseEvent,
        outcome: &mut ClientShellInput,
    ) {
        let Some(chat) = self.chat.as_mut() else {
            return;
        };
        let up = match mouse.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => return,
        };
        chat.scroll(up, usize::from(MOUSE_WHEEL_SCROLL_LINES));
        outcome.repaint = true;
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
            if key.kind == KeyEventKind::Press {
                chat.leave();
                outcome.repaint = true;
            }
            return;
        }
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let step = chat.painted.height.saturating_sub(1).max(1);
        outcome.repaint = true;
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
                chat.draft.insert("\n");
            }
            KeyCode::Char('j') if ctrl => {
                chat.draft.insert("\n");
            }
            KeyCode::F(6) if plain && key.kind == KeyEventKind::Press => {
                chat.log.toggle_details();
            }
            KeyCode::F(7) if plain && key.kind == KeyEventKind::Press => {
                if let Some(text) = chat.log.copy_answer() {
                    outcome
                        .actions
                        .push(ClientShellAction::ClipboardWrite(text.into_bytes()));
                    chat.warning = "Copied the last reply on this page.".into();
                }
            }
            KeyCode::F(8)
                if plain
                    && key.kind == KeyEventKind::Press
                    && chat.unknown
                    && chat.ready
                    && chat.painted.stamp.is_some() =>
            {
                chat.unknown = false;
                chat.warning.clear();
            }
            KeyCode::F(2..=5) | KeyCode::Enter if plain && key.kind == KeyEventKind::Press => {
                chat.submit(key.code, accounts, targets);
            }
            KeyCode::Char('c' | 'C') if ctrl && key.kind == KeyEventKind::Press => {
                chat.submit(KeyCode::Char('c'), accounts, targets);
            }
            _ => {
                if chat.draft.handle_key(key).changed() {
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
        self.painted = Painted::default();
        if !self.writing() {
            self.pending = None;
            self.next = None;
        }
    }

    fn scroll(&mut self, up: bool, step: usize) {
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
                if self.draft.len() > 16384 {
                    self.warning = "Shorten the message to 16384 bytes.".into();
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
