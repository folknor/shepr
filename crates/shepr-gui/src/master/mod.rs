//! Window draft and scroll position. The server owns every committed event.
mod editor;
mod effort;
mod jump;
pub(crate) mod markdown;
mod navigation;
mod review;
pub(crate) mod selection;
mod session;
mod view;
use crate::{Desktop, limits};
use gpui::{Context, Keystroke, ScrollHandle};
use jump::Follow;
use shepr_api::{
    client::{ApiClientError, parse_response_value},
    schema::{
        ResponseResult,
        master::{Command, Conversation, Event, HOST, Page, Runtime, State},
    },
};
use shepr_termio::text_editor::repair_caret;
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;

/// Whether `mask` leaves all of `bounds` visible. Positions are fractions at
/// most window scales, so comparing an intersection for equality fails on
/// rounding alone. Half a pixel hides nothing the owner could miss.
fn shows_all(mask: gpui::Bounds<gpui::Pixels>, bounds: gpui::Bounds<gpui::Pixels>) -> bool {
    let slack = gpui::px(0.5);
    mask.left() <= bounds.left() + slack
        && mask.top() <= bounds.top() + slack
        && mask.right() + slack >= bounds.right()
        && mask.bottom() + slack >= bounds.bottom()
}

#[derive(Default)]
struct Chat {
    zone: view::DisplayZone,
    navigation: u64,
    follow: Option<Follow>,
    probe: Option<gpui::Task<()>>,
    id: String,
    events: Vec<Event>,
    times: Vec<Option<u64>>,
    selection: selection::Selection,
    summary: Option<Conversation>,
    end: usize,
    submitted: Option<Submission>,
    painted_review: std::rc::Rc<std::cell::Cell<Option<usize>>>,
    answers: std::cell::RefCell<HashMap<usize, markdown::Answer>>,
    stream: String,
    draft: String,
    decision_revision: Option<usize>,
    painted_session: std::rc::Rc<std::cell::Cell<Option<usize>>>,
    session_obscured: std::rc::Rc<std::cell::Cell<bool>>,
    review_page: std::cell::Cell<usize>,
    review_last: std::cell::Cell<usize>,
    painted_approval: std::rc::Rc<std::cell::Cell<Option<usize>>>,
    caret: usize,
    input: editor::Editor,
    pending: bool,
    nav: navigation::Navigation,
    editor: ScrollHandle,
    expanded: HashSet<usize>,
    private_output: Option<(usize, String)>,
    warning: String,
}

struct Submission {
    id: String,
    revision: usize,
    text: String,
    decision: bool,
}

impl Chat {
    fn submit_editor(&mut self, revision: usize, decision: bool) {
        self.submitted = Some(Submission {
            id: self.id.clone(),
            revision,
            text: std::mem::take(&mut self.draft),
            decision,
        });
        self.warning.clear();
        self.caret = 0;
        self.reset_editor();
    }

    fn state(&self) -> State {
        if self.pending {
            State::Working
        } else {
            self.summary.as_ref().map_or(State::Idle, |c| c.state)
        }
    }
    fn latest(&self) -> bool {
        self.end == self.summary.as_ref().map_or(0, |c| c.revision)
    }
    fn invalidate_choices(&mut self) {
        // Retire both canvas handles so an old frame cannot restore consent
        // after reopening chat or replacing a conversation at the same revision.
        self.painted_review = Default::default();
        self.painted_session = Default::default();
        self.session_obscured = Default::default();
        self.painted_approval = Default::default();
    }

    fn clear_page(&mut self) {
        self.private_output = None;
        self.invalidate_choices();
        self.nav = navigation::Navigation::default();
        self.events.clear();
        self.times.clear();
        self.selection = Default::default();
        self.end = 0;
        self.stream.clear();
        self.expanded.clear();
        self.answers.get_mut().clear();
    }
    fn recover(&mut self) {
        if let Some(saved) = self.submitted.take() {
            let revision = (saved.decision && saved.id == self.id).then_some(saved.revision);
            let text = saved.text;
            if !self.draft.is_empty() {
                self.draft.insert(0, '\n');
                self.caret += 1;
            }
            self.draft.insert_str(0, &text);
            self.caret = repair_caret(&self.draft, self.caret + text.len());
            self.reset_editor();
            self.decision_revision = revision;
        }
    }
    fn page(&mut self, end: usize, page: Page) -> bool {
        if page.conversation.revision != end {
            return false;
        }
        let start = end - page.events.len();
        if let Some(saved) = &self.submitted
            && saved.id == page.conversation.id
            && saved.revision
                .checked_sub(start)
                .and_then(|i| page.events.get(i))
                .is_some_and(|e| {
                    if saved.decision {
                        matches!(
                            (shepr_api::schema::master::decision(&saved.text), e),
                            (Some(true), Event::Running { .. }) | (Some(false), Event::Denied)
                        )
                    } else {
                        matches!(e, Event::Owner { text } | Event::Held { text } if text == &saved.text)
                    }
                })
        {
            self.submitted = None;
            self.warning.clear();
        }
        if self.end == end && self.stream == page.draft {
            return false;
        }
        if self.end != end {
            self.private_output = None;
            self.review_page.set(0);
            self.invalidate_choices();
            if self.end - self.events.len() != start {
                self.expanded.clear();
            }
            self.answers
                .get_mut()
                .retain(|i, _| *i >= start && *i < end);
            self.nav.covered(start..end);
            self.times = page.times;
            self.events = page.events;
            self.end = end;
        }
        self.stream = page.draft;
        true
    }
}
pub(crate) struct Master {
    pub open: bool,
    boot: Option<shepr_protocol::BootId>,
    runtime: Runtime,
    effort: Option<(String, String)>,
    show_folder: bool,
    chat: Chat,
    error: String,
    tx: mpsc::Sender<Command>,
}

/// A poll and every follow-on read stay on the same server boot and
/// connection. The window worker rejects a stale target before dispatch.
struct Route {
    actions: crate::session::Sender,
    target: shepr_client::WindowTarget,
    local: bool,
    executor: gpui::BackgroundExecutor,
}

impl Route {
    fn current(d: &Desktop, cx: &gpui::App) -> Option<Self> {
        let (target, local) = d.display.nav.master_target()?;
        Some(Self {
            actions: d.actions.clone(),
            target,
            local,
            executor: cx.background_executor().clone(),
        })
    }

    async fn send(&self, command: &Command) -> Result<ResponseResult, SendError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let body = serde_json::to_string(command).map_err(|_| SendError::NotSent)?;
        self.actions
            .send(crate::Action::Master(self.target.clone(), body, tx))
            .map_err(|_| SendError::NotSent)?;
        let reply = tokio::select! {
            r = rx => r.map_err(|_| ApiClientError::EmptyResponse)?,
            () = self.executor.timer(limits::MASTER_REPLY) => {
                let timeout = std::io::Error::from(std::io::ErrorKind::TimedOut);
                return Err(ApiClientError::from(timeout).into());
            }
        };
        let crate::session::MasterReply::Answer(text) = reply else {
            return Err(SendError::NotSent);
        };
        let value = serde_json::from_str(&text).map_err(ApiClientError::from)?;
        Ok(parse_response_value(value).map(|r| r.result)?)
    }

    async fn request(&self, command: Command) -> Result<ResponseResult, String> {
        self.send(&command).await.map_err(|e| e.to_string())
    }
}

/// Why a Master request has no result.
enum SendError {
    /// It never left this window.
    NotSent,
    Failed(ApiClientError),
}

impl From<ApiClientError> for SendError {
    fn from(error: ApiClientError) -> Self {
        Self::Failed(error)
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent => f.write_str("the connection is not ready. Nothing sent."),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

impl SendError {
    /// Whether the server may have acted on the request all the same.
    fn uncertain(&self) -> bool {
        match self {
            Self::NotSent => false,
            Self::Failed(ApiClientError::ErrorResponse(response)) => {
                response.error.stage != shepr_api::error::FailureStage::Refused
            }
            Self::Failed(_) => true,
        }
    }
}

#[derive(Default)]
struct Poll {
    boot: Option<shepr_protocol::BootId>,
    order: Option<usize>,
    runtime: Runtime,
    effort: Option<(String, String)>,
    sent: bool,
    uncertain: bool,
    summary: Option<Conversation>,
    page: Option<(usize, Page)>,
    turns: Vec<usize>,
    error: String,
}

struct Refresh {
    changed: bool,
    read_again: bool,
}

type Selection = (String, usize);

fn cursor(selected: Option<Selection>, c: &Conversation) -> Option<(String, usize, bool)> {
    let (id, end) = selected?;
    let end = if id == c.id { end } else { 0 };
    let until = c.revision;
    if until == end && c.state != State::Working {
        return None;
    }
    Some((c.id.clone(), until, end == until))
}

async fn poll(
    route: Option<Route>,
    selected: Option<Selection>,
    command: Option<Command>,
    out: &mut Poll,
) -> Result<(), String> {
    let route = route.ok_or_else(|| format!("Connect to {HOST} to use Master."))?;
    let boot = route.target.server_boot();
    out.boot = Some(boot.clone());
    if let Some(command) = command
        && command != Command::Status
    {
        let order = match &command {
            Command::Say {
                id, revision, text, ..
            } => Some((id, *revision, text)),
            _ => None,
        };
        match route.send(&command).await {
            Ok(reply) => {
                out.sent = true;
                if let (Some((id, revision, text)), ResponseResult::MasterPage(page)) =
                    (order, reply)
                {
                    out.order = jump::Link::acknowledged(id, revision, text, &page);
                }
            }
            Err(e) => {
                out.uncertain = e.uncertain();
                return Err(e.to_string());
            }
        }
    }
    let ResponseResult::MasterStatus {
        conversation,
        runtime,
    } = route.request(Command::Status).await?
    else {
        return Err("Missing master status".into());
    };
    if out.runtime != runtime {
        out.effort = if let Some(level) = &runtime.report.effort {
            Some((level.clone(), "Reported by Claude Code".into()))
        } else {
            let requested = runtime.requested_effort.as_deref();
            let local = route
                .local
                .then(|| effort::fallback(boot.process_id(), &runtime.report, requested));
            local.flatten().or_else(|| {
                requested.map(|level| (level.to_owned(), "Requested on the Master host".into()))
            })
        };
    }
    out.runtime = runtime;
    let mut after = selected
        .as_ref()
        .filter(|(id, _)| *id == conversation.id)
        .map_or(0, |(_, end)| *end);
    let next = cursor(selected, &conversation);
    out.summary = Some(conversation);
    if let Some((id, before, draft_only)) = next {
        while after < before {
            let until = shepr_api::schema::master::turn_end(after, before);
            let ResponseResult::MasterTurns { rows } = route
                .request(Command::Turns {
                    id: id.clone(),
                    after,
                    before: until,
                })
                .await?
            else {
                return Err("Missing Master turn index".into());
            };
            out.turns.extend(rows);
            after = until;
        }
        let cmd = if draft_only {
            Command::Read { id, after: before }
        } else {
            Command::Recent { id, before }
        };
        if let ResponseResult::MasterPage(page) = route.request(cmd).await?
            && page.conversation.revision >= before
            && (!draft_only || page.events.is_empty())
        {
            out.page = Some((before, page));
        }
    }
    Ok(())
}

impl Master {
    // Both the live check and the subsequent frame wait belong to one click.
    // A conversation id alone survives leaving and reopening Master.
    pub(super) fn navigate(&mut self) -> u64 {
        self.chat.probe = None;
        self.chat.follow = None;
        self.chat.navigation += 1;
        self.chat.navigation
    }

    pub(super) fn current_navigation(&self, navigation: u64) -> bool {
        self.open && self.chat.navigation == navigation
    }

    fn refresh(&mut self) {
        self.navigate();
        // Any queued request already wakes the poller.
        if self.tx.capacity() == self.tx.max_capacity() {
            let _result = self.tx.try_send(Command::Status);
        }
    }

    fn update(&mut self, sent: Option<&str>, out: Poll) -> Refresh {
        if !out.error.is_empty() || self.boot != out.boot {
            self.interrupt_jump();
        }
        self.boot = out.boot;
        let mut changed = self.error != out.error || sent.is_some();
        let t = &mut self.chat;
        if sent == Some(t.id.as_str()) {
            t.pending = false;
            if matches!(t.follow, Some(Follow::Sending)) {
                t.follow = out.order.map(Follow::Order);
            }
            if out.sent {
                t.warning.clear();
                t.submitted = None;
            } else if out.uncertain {
                t.warning =
                    "Delivery unknown. Do not resend. Check history before restoring a copy."
                        .into();
            } else {
                t.recover();
                t.warning = out.error.clone();
            }
        }
        self.error = out.error;
        if self.runtime != out.runtime {
            if self.runtime.expired != out.runtime.expired || self.runtime.held != out.runtime.held
            {
                t.painted_session.set(None);
            }
            self.runtime = out.runtime;
            self.effort = out.effort;
            changed = true;
        }
        if let Some(c) = out.summary
            && t.summary.as_ref() != Some(&c)
        {
            if t.id != c.id {
                t.probe = None;
                t.navigation += 1;
                t.follow = None;
                t.clear_page();
                t.reset_editor();
                t.id = c.id.clone();
                t.pending = false;
                if t.submitted.is_some() {
                    t.warning = "Conversation changed. Delivery unknown. Do not resend.".into();
                } else {
                    t.warning.clear();
                }
            }
            t.summary = Some(c);
            changed = true;
        }
        let mut read_again = false;
        if !self.open && t.follow.is_none() {
            t.clear_page();
        } else if let Some((end, page)) = out.page
            && page.conversation.id == t.id
        {
            if end != page.conversation.revision {
                // A fast action can advance the conversation between Status
                // and Recent. Keep the submission acknowledgement but wait
                // for a consistent page before considering a pane jump.
                read_again = true;
            } else {
                if end > t.end {
                    t.nav.turns.extend(out.turns);
                }
                changed |= t.page(end, page);
            }
        }
        // A page behind the summary cannot judge a jump already opening.
        // The read that follows at once brings the one that can.
        if !read_again {
            t.recheck_jump();
        }
        Refresh {
            changed,
            read_again,
        }
    }
    pub(super) fn new(cx: &mut Context<'_, Desktop>) -> Self {
        let (tx, mut rx) = mpsc::channel::<Command>(4);
        cx.spawn(async move |this, cx| {
            let mut mutation = None;
            loop {
                let Ok((ready, selected, runtime, route)) = this.read_with(cx, |d, cx| {
                    let m = &d.master;
                    (
                        m.open || !d.display.nav.machines.is_empty(),
                        (m.open || m.chat.follow.is_some())
                            .then(|| (m.chat.id.clone(), m.chat.end)),
                        m.runtime.clone(),
                        Route::current(d, cx),
                    )
                }) else {
                    break;
                };
                let mut delay = limits::MASTER_STREAM;
                if ready || mutation.is_some() {
                    let sent = match &mutation {
                        Some(
                            Command::Session { id, .. }
                            | Command::Say { id, .. }
                            | Command::Decide { id, .. },
                        ) => Some(id.clone()),
                        _ => None,
                    };
                    let interrupt = matches!(mutation, Some(Command::Interrupt { .. }));
                    let mut command = mutation.take();
                    if let Some(Command::Say { accounts, .. } | Command::Session { accounts, .. }) =
                        &mut command
                    {
                        let Ok(snapshot) = this.read_with(cx, |d, _| {
                            crate::usage::master_accounts(&d.display.accounts)
                        }) else {
                            break;
                        };
                        *accounts = snapshot;
                    }
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let mut out = Poll {
                                runtime,
                                ..Poll::default()
                            };
                            if let Err(e) = poll(route, selected, command, &mut out).await {
                                out.error = format!("Master on {HOST}: {e}");
                            }
                            out
                        })
                        .await;
                    let Ok(fast) = this.update(cx, |d, cx| {
                        if interrupt {
                            let message = if result.sent {
                                "Master interrupted".to_owned()
                            } else if result.uncertain {
                                "Master interrupt delivery unknown. Do not repeat it.".to_owned()
                            } else {
                                format!("Master interrupt refused. {}", result.error)
                            };
                            d.voice.notify_briefly(message, cx);
                            cx.notify();
                        }
                        let m = &mut d.master;
                        let refresh = m.update(sent.as_deref(), result);
                        if refresh.changed {
                            cx.notify();
                        }
                        if refresh.read_again {
                            return true;
                        }
                        d.follow_order(cx);
                        let m = &d.master;
                        (m.open || m.chat.follow.is_some())
                            && m.error.is_empty()
                            && (!m.chat.latest() || m.chat.state() == State::Working)
                    }) else {
                        break;
                    };
                    if !fast {
                        delay = limits::MASTER_IDLE;
                    }
                }
                tokio::select! {
                    cmd=rx.recv()=>{if cmd.is_none(){break} mutation=cmd;}
                    ()=cx.background_executor().timer(delay)=>{}
                }
            }
        })
        .detach();
        Self {
            tx,
            open: false,
            chat: Chat::default(),
            boot: None,
            runtime: Runtime::default(),
            effort: None,
            show_folder: false,
            error: format!("Connecting to Master on {HOST}..."),
        }
    }

    // A closed chat has a summary but no loaded page. Bind speech to
    // the summary revision on press, even when talking from a pane.
    pub(super) fn speech_target(&self) -> Option<(String, Option<usize>)> {
        let chat = &self.chat;
        chat.summary.as_ref()?;
        let ready = chat.draft.is_empty()
            && match chat.state() {
                State::Idle => true,
                State::Working => false,
                State::Blocked => {
                    self.open
                        && chat.painted_approval.get() == Some(chat.end)
                        && matches!(chat.events.last(), Some(Event::Approval { .. }))
                }
            }
            && chat.submitted.is_none()
            && self.error.is_empty()
            && (!self.open || chat.latest());
        Some((
            chat.id.clone(),
            ready.then(|| chat.summary.as_ref().map_or(0, |c| c.revision)),
        ))
    }

    pub(crate) fn has_draft(&self) -> bool {
        !self.chat.draft.is_empty()
    }
    pub(crate) fn idle_for_speech(&self) -> bool {
        self.chat.state() == State::Idle
    }
    pub(super) fn speech_with_original(
        &mut self,
        id: &str,
        revision: Option<usize>,
        text: &str,
        original: Option<&str>,
    ) -> bool {
        let mut send = revision.is_some()
            && self
                .speech_target()
                .is_some_and(|(current, rev)| current == id && rev == revision);
        // A project named yes or continue can consume its spoken trigger.
        // Only the recognizer's final words can authorize either action.
        let heard = original.unwrap_or(text);
        if send
            && self.open
            && self.runtime.expired
            && let Some(new) = session::choice(heard)
        {
            if self.choose_session(id, self.chat.end, new) {
                return true;
            }
            // The choice was not on screen. Keep the words in the draft.
            send = false;
        }
        // The draft becomes the decision, so it holds the words as heard.
        let (text, original) = if send && self.chat.state() == State::Blocked {
            (heard, None)
        } else {
            (text, original)
        };
        let empty = self.chat.draft.is_empty();
        if self.chat.id == id {
            let range = self.chat.range();
            // Separate appended words in both undo states. In the middle of
            // a draft the user controls the exact insertion or replacement.
            // Transcripts end in punctuation, so that separates too. Openers
            // and joiners such as ( or / keep the next word attached.
            let append = range.is_empty()
                && range.end == self.chat.draft.len()
                && self
                    .chat
                    .draft
                    .ends_with(|c: char| c.is_alphanumeric() || ".,;:!?)]}".contains(c));
            let separate = |words: &str| {
                if append && words.starts_with(char::is_alphanumeric) {
                    Some(format!(" {words}"))
                } else {
                    None
                }
            };
            let spaced = separate(text);
            let text = spaced.as_deref().unwrap_or(text);
            if let Some(original) = original {
                let spaced_original = separate(original);
                let original = spaced_original.as_deref().unwrap_or(original);
                // CRLF shrinks on insert and caret repair can cross a grapheme.
                let suffix = self.chat.draft.len() - range.end;
                self.chat.insert(original);
                if empty && !send {
                    self.chat.decision_revision = None;
                }
                self.chat
                    .replace(range.start..self.chat.draft.len() - suffix, text, false);
            } else {
                self.chat.insert(text);
            }
        }
        if empty && !send {
            self.chat.decision_revision = None;
        }
        send && self.send_at(revision)
    }

    pub(crate) fn working_revision(&self) -> Option<(String, usize)> {
        let summary = self.chat.summary.as_ref()?;
        (summary.state == State::Working
            && self.error.is_empty()
            && !self.chat.pending
            && (!self.open || self.chat.latest()))
        .then(|| (summary.id.clone(), summary.revision))
    }
    pub(crate) fn interrupt(&self, id: String, revision: usize) -> bool {
        self.tx
            .try_send(Command::Interrupt { id, revision })
            .is_ok()
    }
    pub(crate) fn active_id(&self) -> Option<String> {
        self.chat.summary.as_ref().map(|c| c.id.clone())
    }
    pub(super) fn commit(&mut self, text: &str) {
        self.chat.type_text(text);
    }
    pub(super) fn paste(&mut self, text: &str) {
        self.chat.insert(text);
    }
    fn decide(&mut self, id: &str, revision: usize, approve: bool) -> bool {
        let t = &mut self.chat;
        if !self.open
            || t.submitted.is_some()
            || t.id != id
            || !t.latest()
            || t.end != revision
            || t.painted_approval.get() != Some(revision)
            || t.state() != State::Blocked
            || !self.error.is_empty()
        {
            return false;
        }
        let Some(summary) = &t.summary else {
            return false;
        };
        t.pending = self.tx.try_send(summary.decide(approve)).is_ok();
        t.pending
    }

    fn send(&mut self) {
        self.send_at(None);
    }

    fn prepare(&self, speech: Option<usize>) -> Result<Option<bool>, String> {
        let chat = &self.chat;
        if chat.summary.is_none()
            || (speech.is_none() && !chat.latest())
            || chat.submitted.is_some()
            || chat.state() == State::Working
            || chat.draft.trim().is_empty()
            || !self.error.is_empty()
        {
            return Err(String::new());
        }
        if chat.state() == State::Blocked {
            let approve = shepr_api::schema::master::decision(&chat.draft)
                .ok_or(shepr_api::schema::master::DECISION_WARNING)?;
            if chat.decision_revision != Some(chat.end) {
                return Err("The proposal changed. Clear the draft and answer again.".into());
            }
            if !self.open || !chat.latest() || chat.painted_approval.get() != Some(chat.end) {
                return Err("Review the final page before answering.".into());
            }
            return Ok(Some(approve));
        }
        if self.runtime.held.is_some() {
            return Err("Choose a session for the waiting message first.".into());
        }
        if chat.draft.len() > shepr_api::MAX_MASTER_ORDER_BYTES {
            return Err(shepr_api::schema::master::order_warning());
        }
        Ok(None)
    }

    fn send_at(&mut self, speech: Option<usize>) -> bool {
        let decision = match self.prepare(speech) {
            Ok(decision) => decision,
            Err(reason) => {
                if !reason.is_empty() {
                    self.chat.warning = reason;
                }
                return false;
            }
        };
        let chat = &mut self.chat;
        if let Some(approve) = decision {
            let id = chat.id.clone();
            let revision = chat.end;
            if !self.decide(&id, revision, approve) {
                return false;
            }
            self.chat.submit_editor(revision, true);
            return true;
        }
        let revision = speech.unwrap_or(chat.end);
        if self
            .tx
            .try_send(Command::Say {
                accounts: vec![],
                id: chat.id.clone(),
                revision,
                text: chat.draft.clone(),
            })
            .is_err()
        {
            chat.warning = "Master unavailable. Draft kept.".into();
            return false;
        }
        chat.probe = None;
        chat.navigation += 1;
        chat.follow = Some(Follow::Sending);
        chat.pending = true;
        chat.nav.latest();
        chat.submit_editor(revision, false);
        true
    }

    fn session_shortcut(&mut self, new: bool) {
        let revision = self.chat.end;
        let obscured = self.chat.painted_session.get() != Some(revision);
        self.chat.session_obscured.set(obscured);
        if !obscured {
            let id = self.chat.id.clone();
            self.choose_session(&id, revision, new);
        }
    }

    pub(crate) fn session_hint(&self) -> Option<String> {
        (self.chat.session_obscured.get()
            && self.chat.painted_session.get().is_none()
            && self.runtime.expired
            && self.chat.latest())
        .then(|| "Show the full session choice first. Try enlarging the window.".into())
    }

    pub(super) fn key(&mut self, k: &Keystroke, repeat: bool, cx: &mut Context<'_, Desktop>) {
        let chat = &mut self.chat;
        chat.session_obscured.set(false);
        let m = k.modifiers;
        match k.key.as_str() {
            "1" | "2"
                if m.control
                    && !m.alt
                    && !m.shift
                    && !repeat
                    && self.runtime.expired
                    && chat.latest() =>
            {
                self.session_shortcut(k.key == "2");
            }
            "pageup" | "pagedown" if chat.state() == State::Blocked => {
                chat.turn_page(k.key == "pagedown");
            }
            "enter" | "return" if m.shift => chat.insert("\n"),
            "enter" | "return" if !repeat => self.send(),
            "c" | "x" if m.control && !m.alt && !m.shift => {
                let range = chat.range();
                if !range.is_empty() {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        gpui::ClipboardItem::new_string(chat.draft[range].to_owned()),
                    );
                    if k.key == "x" {
                        chat.edit("delete", false, false);
                    }
                } else if k.key == "c" && !chat.selection.text.is_empty() {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        gpui::ClipboardItem::new_string(chat.selection.text.clone()),
                    );
                }
            }
            _ if crate::input::paste_shortcut(k, true) => {
                if let Some(text) = cx
                    .read_clipboard(gpui::ClipboardKind::Standard)
                    .and_then(|i| i.text())
                {
                    chat.insert(&text);
                }
            }
            "z" | "y" if m.control && !m.alt && !m.platform => {
                chat.replay(m.shift || k.key == "y");
                chat.primary(cx);
            }
            key if !m.alt && !m.platform && chat.edit(key, m.control, m.shift) => chat.primary(cx),
            _ if !m.control && !m.alt && !m.platform => {
                if let Some(text) = &k.key_char {
                    chat.type_text(text);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

impl Desktop {
    pub(crate) fn show_master(&mut self, open: bool, cx: &mut Context<'_, Self>) {
        if open {
            self.voice.leave_pane();
            self.menus = Default::default();
        }
        self.master.chat.invalidate_choices();
        self.master.open = open;
        self.runs.close();
        self.master.refresh();
        self.marked.clear();
        self.painted.replace(None);
        self.pressed = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    impl Master {
        pub(super) fn speech(&mut self, id: &str, revision: Option<usize>, text: &str) -> bool {
            self.speech_with_original(id, revision, text, None)
        }
    }
    use super::*;

    #[test]
    fn a_whole_choice_counts_as_shown_at_every_scale() {
        use gpui::{Bounds, point, px, size};
        let mut rounded = false;
        for zoom in [0.5, 0.9, 1., 1.1, 1.3, 1.7, 2.] {
            let at = |y: f32, height: f32| {
                Bounds::new(
                    point(px(343. / zoom), px(y / zoom)),
                    size(px(857. / zoom), px(height / zoom)),
                )
            };
            let mask = at(0., 800.);
            for y in 0_u16..=738 {
                let choice = at(f32::from(y), 62.);
                rounded |= mask.intersect(&choice) != choice;
                assert!(shows_all(mask, choice), "{zoom} {y}");
            }
            assert!(!shows_all(mask, at(742., 62.)));
            assert!(!shows_all(mask, at(-4., 62.)));
        }
        assert!(rounded, "no position exercises the rounding");
    }

    pub(super) fn master() -> Master {
        let (tx, _rx) = mpsc::channel(4);
        Master {
            open: true,
            chat: Chat {
                id: "chat".into(),
                summary: Some(Conversation {
                    id: "chat".into(),
                    revision: 0,
                    state: State::Idle,
                }),
                ..Default::default()
            },
            boot: None,
            runtime: Runtime::default(),
            effort: None,
            show_folder: false,
            error: String::new(),
            tx,
        }
    }

    #[test]
    fn repeated_refreshes_leave_room_for_an_order() {
        let mut m = master();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        for _ in 0..20 {
            m.refresh();
        }
        m.commit("order");
        m.send();
        assert!(matches!(rx.try_recv(), Ok(Command::Status)));
        assert!(matches!(rx.try_recv(), Ok(Command::Say { .. })));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn missing_master_route_refuses_send_and_preserves_draft() {
        let mut m = master();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        m.commit("keep");
        m.send();
        let mut out = Poll::default();
        let order = rx.try_recv().expect("one order");
        out.error = poll(None, None, Some(order), &mut out)
            .await
            .expect_err("no owner");
        assert!(out.error.contains(HOST));
        assert!(!out.sent && !out.uncertain && out.boot.is_none());
        m.update(Some("chat"), out);
        assert_eq!(m.chat.draft, "keep");
        m.send();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn only_a_request_that_left_the_window_is_uncertain() {
        use shepr_api::error::{ApiError, ApiErrorCode};
        use shepr_api::schema::ErrorResponse;

        assert!(!SendError::NotSent.uncertain());
        let uncertain = |error: ApiError| {
            SendError::from(ApiClientError::ErrorResponse(ErrorResponse {
                id: None,
                error: error.into_body(),
            }))
            .uncertain()
        };
        let stopped = ApiError::new(ApiErrorCode::ServerUnavailable, "stopped");
        assert!(uncertain(stopped.clone()));
        assert!(!uncertain(stopped.refused()));
        assert!(uncertain(ApiError::new(
            ApiErrorCode::InvalidRequest,
            "no stage"
        )));
        assert!(!uncertain(ApiError::new(
            ApiErrorCode::EndpointBusy,
            "full"
        )));
        // A lost reply closes the channel, and the server may have acted.
        assert!(SendError::from(ApiClientError::EmptyResponse).uncertain());
        let timeout = std::io::Error::from(std::io::ErrorKind::TimedOut);
        assert!(SendError::from(ApiClientError::from(timeout)).uncertain());
    }

    #[test]
    fn offline_first_poll_keeps_typing_local_through_reconnect() {
        let mut m = master();
        m.chat = Chat::default();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        m.update(
            None,
            Poll {
                error: "offline".into(),
                ..Poll::default()
            },
        );
        m.commit("local");
        m.send();

        assert!(rx.try_recv().is_err());
        m.update(
            None,
            Poll {
                summary: Some(Conversation {
                    id: "remote".into(),
                    revision: 1,
                    state: State::Idle,
                }),
                ..Poll::default()
            },
        );
        assert_eq!(m.chat.draft, "local");
    }

    #[test]
    fn only_the_latest_navigation_in_this_visit_can_leave_chat() {
        let mut m = master();
        let slow = m.navigate();
        let fast = m.navigate();
        assert!(m.current_navigation(fast));
        assert!(!m.current_navigation(slow));

        m.open = false;
        m.refresh();
        m.open = true;
        m.refresh();
        assert!(!m.current_navigation(fast));
        let pending = m.navigate();
        m.refresh();
        assert!(!m.current_navigation(pending));
    }

    #[test]
    fn early_answer_waits_for_the_same_proposals_final_page() {
        let mut m = master();
        m.chat.summary.as_mut().expect("summary").state = State::Blocked;
        m.chat.painted_review.set(Some(0));
        m.commit("ja");
        assert_eq!(
            m.prepare(None),
            Err("Review the final page before answering.".into())
        );
        m.chat.painted_approval.set(Some(0));
        assert_eq!(m.prepare(None), Ok(Some(true)));
    }

    #[test]
    fn recovered_answers_keep_their_words_and_original_proposal() {
        for uncertain in [false, true] {
            let mut m = master();
            let (tx, _rx) = mpsc::channel(4);
            m.tx = tx;
            m.chat.summary.as_mut().expect("summary").state = State::Blocked;
            m.chat.painted_approval.set(Some(0));
            m.commit("Ja");
            assert!(m.send_at(None));
            m.commit("later");
            m.update(
                Some("chat"),
                Poll {
                    uncertain,
                    error: "failure".into(),
                    ..Poll::default()
                },
            );
            if uncertain {
                assert_eq!(m.chat.draft, "later");
                m.chat.recover();
            }
            assert_eq!(m.chat.draft, "Ja\nlater");
            assert_eq!(m.chat.decision_revision, Some(0));
        }
    }

    #[test]
    fn uncertain_refusal_needs_the_exact_decision_event() {
        let mut m = master();
        let t = &mut m.chat;
        t.draft = "nei".into();
        t.submit_editor(0, true);
        t.draft = "later".into();
        let mut page = Page {
            conversation: Conversation {
                id: t.id.clone(),
                revision: 2,
                state: State::Idle,
            },
            times: vec![None, None],
            events: vec![Event::Recovered, Event::Denied],
            draft: String::new(),
        };
        assert!(t.page(2, page.clone()));
        assert!(t.submitted.is_some());
        page.events[0] = Event::Running {
            action: shepr_api::schema::master::Action::List {
                show: false,
                machine: None,
            },
        };
        t.page(2, page.clone());
        assert!(t.submitted.is_some());
        page.events.swap(0, 1);
        t.page(2, page.clone());
        assert!(t.submitted.is_none());
        assert_eq!(t.draft, "later");

        t.draft = "yes".into();
        t.submit_editor(1, true);
        t.page(2, page);
        assert!(t.submitted.is_none());
    }

    #[test]
    fn refused_and_ambiguous_messages_keep_subsequent_typing() {
        for (sent, uncertain) in [(false, false), (false, true), (true, false)] {
            let mut m = master();
            let (tx, _rx) = mpsc::channel(4);
            m.tx = tx;
            m.commit("order");
            m.send();
            m.commit("later");
            m.update(
                Some("chat"),
                Poll {
                    sent,
                    uncertain,
                    error: "failure".into(),
                    ..Poll::default()
                },
            );
            let t = &mut m.chat;
            assert_eq!(
                t.draft,
                if sent || uncertain {
                    "later"
                } else {
                    "order\nlater"
                }
            );
            assert_eq!(t.submitted.is_some(), uncertain);
            if uncertain {
                let page = Page {
                    conversation: Conversation {
                        id: "chat".into(),
                        revision: 1,
                        state: State::Working,
                    },
                    times: vec![None],
                    events: vec![Event::Owner {
                        text: "order".into(),
                    }],
                    draft: String::new(),
                };
                assert!(t.page(1, page.clone()));
                assert!(!t.page(1, page));
                assert!(t.submitted.is_none());
                assert_eq!(t.draft, "later");
            }
        }
    }

    #[test]
    fn interrupt_pins_the_summary_even_when_the_chat_is_closed() {
        let mut m = master();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        assert!(m.working_revision().is_none());
        m.chat.summary = Some(Conversation {
            id: "chat".into(),
            revision: 7,
            state: State::Working,
        });
        assert!(m.working_revision().is_none());
        m.open = false;
        let (id, rev) = m.working_revision().expect("working");
        assert!(m.interrupt(id, rev));
        assert!(matches!(rx.try_recv(),Ok(Command::Interrupt{id,revision:7}) if id=="chat"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn corrected_speech_preserves_the_suffix_after_normalization() {
        let mut m = master();
        m.commit("æ");
        m.chat.caret = 0;
        m.chat.deselect();
        let id = m.chat.id.clone();
        assert!(!m.speech_with_original(&id, None, "new", Some("a\r\nb")));
        assert_eq!(m.chat.draft, "newæ");
        m.chat.replay(false);
        assert_eq!(m.chat.draft, "a\nbæ");
    }

    #[test]
    fn appended_speech_separates_words_in_both_undo_states() {
        let mut m = master();
        m.commit("check");
        assert!(!m.speech_with_original("chat", None, "lib.rs", Some("lib dot rs")));
        assert_eq!(m.chat.draft, "check lib.rs");
        m.chat.replay(false);
        assert_eq!(m.chat.draft, "check lib dot rs");
        m.chat.replay(false);
        assert_eq!(m.chat.draft, "check");
        assert!(!m.speech("chat", None, "again"));
        assert_eq!(m.chat.draft, "check again");
        assert!(!m.speech("chat", None, ". Done."));
        assert!(!m.speech("chat", None, "Next"));
        assert_eq!(m.chat.draft, "check again. Done. Next");
        m.commit(" src/");
        assert!(!m.speech("chat", None, "lib"));
        assert_eq!(m.chat.draft, "check again. Done. Next src/lib");
    }

    #[test]
    fn corrected_speech_is_one_undo_from_the_original() {
        let mut m = master();
        m.commit("open ");
        let (id, revision) = m.speech_target().expect("target");
        assert!(!m.speech_with_original(&id, revision, "lib.rs", Some("file lib dot rs")));
        assert_eq!(m.chat.draft, "open lib.rs");
        m.chat.replay(false);
        assert_eq!(m.chat.draft, "open file lib dot rs");
        m.chat.replay(false);
        assert_eq!(m.chat.draft, "open ");
    }

    #[test]
    fn speech_uses_the_closed_chat_revision_and_leaves_existing_text_for_review() {
        let mut m = master();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        m.open = false;
        m.chat.summary = Some(Conversation {
            id: "chat".into(),
            revision: 9,
            state: State::Idle,
        });
        let (id, revision) = m.speech_target().expect("chat");
        assert!(m.speech(&id, revision, "final"));
        assert!(
            matches!(rx.try_recv(),Ok(Command::Say {id, revision:9, text,..}) if id=="chat" && text=="final")
        );
        assert!(rx.try_recv().is_err());
        for before in [true, false] {
            let mut m = master();
            let (tx, mut rx) = mpsc::channel(4);
            m.tx = tx;
            if before {
                m.commit("typed ");
            }
            let (id, revision) = m.speech_target().expect("chat");
            if !before {
                m.commit("typed ");
            }
            assert!(!m.speech(&id, revision, "final"));
            assert_eq!(m.chat.draft, "typed final");
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn speech_cannot_cross_a_revision_change() {
        for state in [State::Idle, State::Working, State::Blocked] {
            let mut m = master();
            let (tx, mut rx) = mpsc::channel(4);
            m.tx = tx;
            let (id, revision) = m.speech_target().expect("chat");
            m.chat.summary = Some(Conversation {
                id: id.clone(),
                revision: 1,
                state,
            });
            m.chat.end = 1;
            assert!(!m.speech(&id, revision, "yes"));
            assert_eq!(m.chat.draft, "yes");
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn speech_answers_only_the_painted_proposal() {
        for (text, approve) in [("Yes.", true), ("ja", true), ("No!", false), ("nei", false)] {
            let mut m = master();
            let (tx, mut rx) = mpsc::channel(4);
            m.tx = tx;
            {
                let id = "chat";
                m.chat = Chat {
                    id: id.into(),
                    end: 5,
                    summary: Some(Conversation {
                        id: id.into(),
                        revision: 5,
                        state: State::Blocked,
                    }),
                    events: vec![Event::Approval {
                        action: shepr_api::schema::master::Action::List {
                            show: false,
                            machine: Some(id.into()),
                        },
                    }],
                    ..Default::default()
                };
            }
            assert!(m.speech_target().expect("unpainted").1.is_none());
            m.chat.painted_approval.set(Some(5));
            let (id, revision) = m.speech_target().expect("shown");
            m.open = false;
            assert!(m.speech_target().expect("hidden").1.is_none());
            m.open = true;
            let project = format!("project {text}");
            assert!(!m.speech_with_original(&id, revision, text, Some(&project)));
            assert!(rx.try_recv().is_err());
            assert_eq!(m.chat.draft, project);
            m.chat.draft.clear();
            m.chat.caret = 0;
            m.chat.reset_editor();
            let opposite = if approve { "no" } else { "yes" };
            assert!(m.speech_with_original(&id, revision, opposite, Some(text)));
            assert_eq!(
                rx.try_recv().expect("decision"),
                Command::Decide {
                    id: id.clone(),
                    revision: 5,
                    approve
                }
            );
            assert!(m.chat.draft.is_empty());
            assert!(!m.speech("stale", revision, text));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn clipped_session_shortcuts_explain_the_refusal_without_sending() {
        for new in [false, true] {
            let mut m = master();
            let (tx, mut rx) = mpsc::channel(4);
            m.tx = tx;
            m.runtime.expired = true;
            m.session_shortcut(new);
            assert!(m.session_hint().is_some());
            assert!(rx.try_recv().is_err());
            m.chat.painted_session.set(Some(0));
            assert!(m.session_hint().is_none());
            m.session_shortcut(new);
            assert!(
                matches!(rx.try_recv(), Ok(Command::Session { new: value, .. }) if value == new)
            );
        }
    }

    #[test]
    fn old_canvas_cannot_authorize_a_reopened_view() {
        let mut chat = Chat::default();
        let session = std::rc::Rc::clone(&chat.painted_session);
        let review = std::rc::Rc::clone(&chat.painted_approval);
        chat.invalidate_choices();
        session.set(Some(0));
        review.set(Some(0));
        assert_eq!(chat.painted_session.get(), None);
        assert_eq!(chat.painted_approval.get(), None);
    }

    #[test]
    fn send_readiness_requires_a_current_answer_and_visible_review() {
        let mut m = master();
        m.chat.summary.as_mut().expect("summary").state = State::Blocked;
        m.chat.painted_approval.set(Some(0));
        m.chat.insert("maybe");
        assert!(m.prepare(None).is_err());
        m.chat.draft = "ja".into();
        assert_eq!(m.prepare(None), Ok(Some(true)));
        m.chat.painted_approval.set(None);
        assert!(m.prepare(None).is_err());
        m.chat.painted_approval.set(Some(0));
        m.chat.decision_revision = Some(1);
        assert!(m.prepare(None).is_err());
        m.chat.summary.as_mut().expect("summary").state = State::Idle;
        m.chat.draft = "é".repeat(shepr_api::MAX_MASTER_ORDER_BYTES / 2);
        assert_eq!(m.prepare(None), Ok(None));
        m.chat.draft.push('x');
        assert!(m.prepare(None).is_err());
    }

    #[test]
    fn decision_needs_the_same_generation_and_current_revision() {
        let mut m = master();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        let chat = |id: &str| Chat {
            id: id.into(),
            end: 5,
            summary: Some(Conversation {
                id: id.into(),
                revision: 5,
                state: State::Blocked,
            }),
            ..Default::default()
        };
        m.chat = chat("second");
        m.chat.insert("ja");
        m.chat.decision_revision = Some(4);
        m.send();
        assert!(rx.try_recv().is_err());
        assert!(!m.decide("first", 5, true));
        assert!(!m.decide("second", 4, true));
        m.chat = chat("second");
        m.chat.painted_approval.set(Some(5));
        m.chat.insert("Nei.");
        m.chat.painted_approval.set(None);
        m.send();
        assert!(rx.try_recv().is_err());
        m.chat.painted_approval.set(Some(5));
        m.send();
        assert!(!m.decide("second", 5, true));
        assert_eq!(
            rx.try_recv().expect("decision"),
            Command::Decide {
                id: "second".into(),
                revision: 5,
                approve: false
            }
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn edits_preserve_clusters_across_lines_and_joins() {
        let mut chat = Chat::default();
        chat.insert("e\u{301}\n\u{1f469}\u{1f4bb}");
        chat.edit("left", false, false);
        chat.insert("\u{200d}");
        assert_eq!(chat.caret, chat.draft.len());
        chat.edit("backspace", false, false);
        assert_eq!(chat.draft, "e\u{301}\n");
        chat.edit("left", false, false);
        chat.edit("home", false, false);
        chat.edit("right", false, false);
        assert_eq!(chat.caret, "e\u{301}".len());
        chat.edit("home", false, false);
        chat.edit("delete", false, false);
        assert_eq!(chat.draft, "\n");
        chat.insert("a");
        chat.edit("right", false, false);
        chat.insert("\u{301}");
        chat.edit("left", false, false);
        chat.edit("backspace", false, false);
        assert_eq!(chat.caret, "a\u{301}".len());
    }
}

#[cfg(test)]
mod expiry_tests {
    use super::*;
    #[test]
    fn project_names_cannot_choose_a_session() {
        for words in ["continue", "new session"] {
            let mut m = super::tests::master();
            let (tx, mut rx) = mpsc::channel(4);
            m.tx = tx;
            m.runtime.expired = true;
            m.runtime.held = Some("waiting".into());
            let (id, rev) = m.speech_target().expect("target");
            let heard = format!("project {words}");
            assert!(!m.speech_with_original(&id, rev, words, Some(&heard)));
            assert!(rx.try_recv().is_err());
            assert_eq!(m.chat.draft, words);
        }
    }

    #[test]
    fn a_spoken_choice_that_was_not_on_screen_stays_in_the_draft() {
        let mut m = super::tests::master();
        let (tx, mut rx) = mpsc::channel(4);
        m.tx = tx;
        m.runtime.expired = true;
        let (id, rev) = m.speech_target().expect("target");
        assert!(!m.speech(&id, rev, "continue"));
        assert!(rx.try_recv().is_err());
        assert_eq!(m.chat.draft, "continue");
    }

    #[test]
    fn expiry_during_typing_or_speech_keeps_the_message_and_sends_one_choice() {
        for speech in [true, false] {
            let mut m = super::tests::master();
            let (tx, mut rx) = mpsc::channel(4);
            m.tx = tx;
            let (id, rev) = m.speech_target().expect("target");
            if !speech {
                m.commit("hello");
            }
            m.runtime.expired = true;
            if speech {
                assert!(m.speech(&id, rev, "hello"));
            } else {
                m.send();
            }
            assert!(matches!(rx.try_recv(),Ok(Command::Say{text,..}) if text=="hello"));
            m.chat.pending = false;
            m.chat.submitted = None;
            m.runtime.held = Some("hello".into());
            m.chat.painted_session.set(rev);
            assert!(m.speech_with_original(&id, rev, "new session", Some("Fortsett.")));
            assert!(!m.choose_session(&id, 0, false));
            assert!(matches!(
                rx.try_recv(),
                Ok(Command::Session { new: false, .. })
            ));
            assert!(rx.try_recv().is_err());
        }
    }
}
