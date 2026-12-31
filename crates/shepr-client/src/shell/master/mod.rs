//! The terminal owns its draft and scroll position. The one Master worker
//! owns the transcript, decisions, held order and active turn.
mod follow;
mod input;
mod pointer;
mod transcript;
mod view;

use super::{ClientShellState, WindowTarget};
use crate::limits::{MASTER_GLANCE, MASTER_IDLE, MASTER_REPLY, MASTER_STREAM};
use shepr_api::{
    client::{ApiClientError, parse_response_value},
    error::ApiErrorCode,
    schema::{
        ResponseResult,
        master::{Command, Conversation, Event, HOST, Page, Runtime, State},
    },
};
use shepr_protocol::command::MasterMessage;
use shepr_termio::text_editor::TextEditor;
use std::time::Instant;

pub(super) use pointer::Press;
pub(super) use shepr_api::schema::master::State as MasterState;
use transcript::Transcript;
pub(super) use view::Painted;

#[derive(Default)]
pub(super) struct Chat {
    open: bool,
    target: Option<WindowTarget>,
    serial: u64,
    pending: Option<Pending>,
    next: Option<Command>,
    poll: Option<Instant>,
    summary: Option<Conversation>,
    runtime: Runtime,
    ready: bool,
    log: Transcript,
    // Page ends on the way back to the latest page. Keep only one page
    // of events in memory, regardless of how far back the owner reads.
    newer: Vec<usize>,
    offset: usize,
    painted: Painted,
    draft: TextEditor,
    submitted: Option<TextEditor>,
    follow: Option<follow::Follow>,
    unknown: bool,
    unreachable: bool,
    warning: String,
    /// The state the button shows. Kept apart from `summary`, which must match the page a
    /// decision is made on.
    seen: Option<State>,
    /// The closed chat asked since the last event that could have changed the state, so
    /// its next question waits for the interval.
    asked: bool,
}

/// What the Master button says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum MasterStatus {
    /// Its host is not among the machines.
    Unconfigured,
    Offline,
    /// Connected, without an answer to trust.
    Unknown,
    Seen(State),
}

struct Pending {
    id: u64,
    deadline: Instant,
    request: Request,
}

#[derive(Clone, Copy)]
enum Request {
    /// A closed chat's question. Its answer reaches the button only.
    Glance,
    Status,
    Recent(usize),
    Stream(usize),
    Turns(usize, usize),
    Change,
}

impl ClientShellState {
    pub(in crate::shell) fn master_open(&self) -> bool {
        self.chat.as_ref().is_some_and(|c| c.open)
    }

    /// When Master next needs attention. A shell that has not looked for it yet does so
    /// before the client loop first waits.
    pub(crate) fn master_deadline(&self) -> Option<Instant> {
        let chat = self.chat.as_deref()?;
        chat.pending
            .as_ref()
            .map(|p| p.deadline)
            .or(chat.poll)
            .into_iter()
            .chain(chat.follow.as_ref().and_then(follow::Follow::deadline))
            .min()
    }

    pub(in crate::shell) fn master_status(&self) -> MasterStatus {
        let Some(endpoint) = self
            .window_endpoints()
            .find(|e| e.label.eq_ignore_ascii_case(HOST))
        else {
            return MasterStatus::Unconfigured;
        };
        if endpoint.target.is_none() {
            return MasterStatus::Offline;
        }
        self.chat
            .as_ref()
            // A new connection has not been asked yet.
            .filter(|chat| chat.target == endpoint.target)
            .and_then(|chat| chat.seen)
            .map_or(MasterStatus::Unknown, MasterStatus::Seen)
    }

    /// Exchanges messages with Master. Returns whether the frame has to be drawn again, for
    /// the open chat or for the button.
    pub(crate) fn service_master(
        &mut self,
        now: Instant,
        send: impl FnOnce(&WindowTarget, MasterMessage) -> bool,
    ) -> bool {
        let before = self.master_status();
        let chat = self.pump_master(now, send);
        chat || self.master_status() != before
    }

    /// The hub has already matched the endpoint, generation, boot and
    /// request. A new connection must earn a new displayed revision.
    fn pump_master(
        &mut self,
        now: Instant,
        send: impl FnOnce(&WindowTarget, MasterMessage) -> bool,
    ) -> bool {
        let target = self
            .window_endpoints()
            .find(|e| e.label.eq_ignore_ascii_case(HOST))
            .and_then(|e| e.target);
        if self.chat.is_none() && (self.config.native_window || target.is_none()) {
            return false;
        }
        let chat = self.chat.get_or_insert_with(Chat::closed);
        let mut changed = false;
        if target != chat.target {
            chat.reroute(target, now);
            changed = true;
        }
        for message in self.master.drain(..) {
            if chat.pending.as_ref().is_some_and(|p| p.id == message.id)
                && let Some(pending) = chat.pending.take()
            {
                changed |= chat.receive(pending.request, &message.body, now);
            }
        }
        if chat.pending.as_ref().is_some_and(|p| p.deadline <= now)
            && let Some(pending) = chat.pending.take()
        {
            chat.failed(pending.request, None, now);
            changed = true;
        }
        if !chat.open && chat.poll.is_none() && chat.pending.is_none() && chat.target.is_some() {
            let wait = if chat.asked {
                MASTER_GLANCE
            } else {
                std::time::Duration::ZERO
            };
            chat.poll = Some(now + wait);
        }
        if chat.pending.is_none()
            && let Some(target) = chat.target.as_ref()
            && let Some(command) = chat
                .next
                .take()
                .or_else(|| chat.poll.filter(|&at| at <= now).map(|_| Command::Status))
        {
            chat.poll = None;
            chat.serial += 1;
            let id = chat.serial;
            let request = match &command {
                Command::Status if !chat.open => Request::Glance,
                Command::Status => Request::Status,
                Command::Recent { before, .. } => Request::Recent(*before),
                Command::Read { after, .. } => Request::Stream(*after),
                Command::Turns { after, before, .. } => Request::Turns(*after, *before),
                _ => {
                    // The answer may be a different state from the one last seen.
                    chat.seen = None;
                    Request::Change
                }
            };
            if let Ok(body) = serde_json::to_string(&command)
                && send(target, MasterMessage { id, body })
            {
                chat.pending = Some(Pending {
                    id,
                    request,
                    deadline: now + MASTER_REPLY,
                });
            } else {
                chat.failed(request, Some("Could not reach Master.".into()), now);
                changed = true;
            }
        }
        changed && chat.open
    }
}

impl Chat {
    fn closed() -> Box<Self> {
        Box::new(Self {
            draft: TextEditor::multiline(),
            ..Self::default()
        })
    }

    fn writing(&self) -> bool {
        matches!(
            self.pending,
            Some(Pending {
                request: Request::Change,
                ..
            })
        ) || matches!(
            self.next,
            Some(
                Command::Say { .. }
                    | Command::Session { .. }
                    | Command::Decide { .. }
                    | Command::Interrupt { .. }
            )
        )
    }

    fn refresh(&mut self, now: Instant) {
        self.ready = false;
        self.painted.stamp = None;
        self.newer.clear();
        self.offset = 0;
        self.poll = (self.open && self.target.is_some()).then_some(now);
    }

    fn reroute(&mut self, target: Option<WindowTarget>, now: Instant) {
        self.follow = None;
        if self.writing() {
            self.unknown |= self.pending.is_some();
            self.recover();
        }
        self.target = target;
        self.next = None;
        self.pending = None;
        self.summary = None;
        self.runtime = Runtime::default();
        self.log = Transcript::default();
        self.seen = None;
        self.asked = false;
        self.refresh(now);
    }

    fn recover(&mut self) {
        if let Some(mut order) = self.submitted.take() {
            if !self.draft.is_empty() {
                let mut restored = TextEditor::multiline();
                restored.insert(&order);
                restored.insert("\n");
                restored.insert(&self.draft);
                order = restored;
            }
            self.draft = order;
        }
    }

    fn failed(&mut self, request: Request, reason: Option<String>, now: Instant) {
        self.seen = None;
        self.asked = !matches!(request, Request::Change);
        if matches!(request, Request::Glance) {
            return;
        }
        self.follow = None;
        if matches!(request, Request::Change) {
            self.unknown |= reason.is_none();
            self.recover();
        }
        self.unreachable = reason.is_none();
        self.warning = reason.unwrap_or_default();
        self.refresh(now + MASTER_IDLE);
    }

    fn receive(&mut self, request: Request, body: &str, now: Instant) -> bool {
        let response = serde_json::from_str(body)
            .map_err(ApiClientError::from)
            .and_then(parse_response_value);
        let result = match response {
            Ok(response) => response.result,
            Err(error) => {
                let reason = match error {
                    ApiClientError::ErrorResponse(r)
                        if r.error.code == ApiErrorCode::InvalidRequest =>
                    {
                        Some(r.error.message)
                    }
                    _ => None,
                };
                self.failed(request, reason, now);
                return true;
            }
        };
        match (request, result) {
            (Request::Glance, ResponseResult::MasterStatus { conversation, .. }) => {
                self.seen = Some(conversation.state);
                self.asked = true;
                false
            }
            (
                Request::Status,
                ResponseResult::MasterStatus {
                    conversation,
                    runtime,
                },
            ) => {
                self.seen = Some(conversation.state);
                let end = conversation.revision;
                let changed = self.summary.as_ref() != Some(&conversation) || self.log.end != end;
                let working = conversation.state == State::Working;
                let id = conversation.id.clone();
                let repaint = changed || !self.ready || self.runtime != runtime;
                if self
                    .summary
                    .as_ref()
                    .is_some_and(|c| c.id != id || c.revision > end)
                {
                    self.log = Transcript::default();
                    self.follow = None;
                }
                self.summary = Some(conversation);
                self.runtime = runtime;
                if changed {
                    self.ready = false;
                    self.painted.stamp = None;
                    self.offset = 0;
                }
                if end > 0 && changed {
                    self.next = Some(Command::Recent { id, before: end });
                } else if end > 0 && working {
                    self.next = Some(Command::Read { id, after: end });
                } else {
                    self.caught_up(now);
                }
                repaint
            }
            (Request::Recent(before), ResponseResult::MasterPage(page)) => {
                self.recent(before, page, now);
                true
            }
            (Request::Turns(after, before), ResponseResult::MasterTurns { rows }) => {
                if let Some(follow) = &self.follow
                    && if after == follow.order {
                        rows == [after]
                    } else {
                        rows.is_empty()
                    }
                {
                    if before < self.log.end {
                        self.check_turns(before);
                        return true;
                    }
                } else {
                    self.follow = None;
                }
                self.caught_up(now);
                true
            }
            (Request::Stream(after), ResponseResult::MasterPage(page)) => {
                if self.summary.as_ref() != Some(&page.conversation)
                    || !page.events.is_empty()
                    || self.log.end != after
                {
                    self.refresh(now);
                    return true;
                }
                let changed = self.log.set_stream(page.draft) || !self.ready;
                self.caught_up(now);
                changed
            }
            (Request::Change, ResponseResult::MasterPage(page))
                if self.summary.as_ref().is_some_and(|s| {
                    s.id == page.conversation.id && page.conversation.revision > s.revision
                }) =>
            {
                if let Some(submitted) = &self.submitted {
                    match page.events.first() {
                        Some(Event::Owner { text }) if text == submitted.as_str() => {}
                        Some(Event::Held { text }) if text == submitted.as_str() => {
                            if let Some(follow) = &mut self.follow {
                                follow.held();
                            }
                        }
                        _ => {
                            self.failed(request, None, now);
                            return true;
                        }
                    }
                    self.submitted = None;
                }
                self.warning.clear();
                self.seen = Some(page.conversation.state);
                self.asked = false;
                self.refresh(now);
                true
            }
            _ => {
                self.failed(request, None, now);
                true
            }
        }
    }

    fn recent(&mut self, before: usize, page: Page, now: Instant) {
        // A reply may land between Status and Recent. Never bind a newer
        // revision to an older page, even for a single frame.
        if self.summary.as_ref() != Some(&page.conversation) {
            self.refresh(now);
            return;
        }
        if page.events.is_empty() || page.events.len() > before {
            self.failed(Request::Recent(before), None, now);
            return;
        }
        self.log = Transcript::from_page(before, page);
        if self.newer.is_empty() {
            // A large listing can push the issuing order off this page.
            // Check the server's turn index before using any such report.
            if let Some(follow) = &self.follow
                && follow.order < self.log.start
            {
                self.check_turns(follow.order);
                return;
            }
            self.caught_up(now);
        }
    }

    // Only the first chunk may contain an owner, at the issuing order.
    fn check_turns(&mut self, after: usize) {
        if let Some(follow) = &self.follow {
            self.next = Some(Command::Turns {
                id: follow.id.clone(),
                after,
                before: shepr_api::schema::master::turn_end(after, self.log.end),
            });
        }
    }

    fn caught_up(&mut self, now: Instant) {
        self.ready = true;
        self.unreachable = false;
        let working = self
            .summary
            .as_ref()
            .is_some_and(|s| s.state == State::Working);
        self.poll = self
            .open
            .then_some(now + if working { MASTER_STREAM } else { MASTER_IDLE });
    }
}

#[cfg(test)]
mod tests;
