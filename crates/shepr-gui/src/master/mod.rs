//! Per-window drafts and scroll positions. The server owns every committed event.
mod markdown;
mod review;
mod view;
use crate::{Desktop, limits};
use gpui::{Context, Keystroke, ScrollHandle};
use shepr_api::{
    client::{ApiClient, ApiClientError},
    schema::{
        Method, Request, ResponseResult,
        master::{Command, Conversation, Event, Page, Runtime, State},
    },
};
use shepr_termio::text_editor::{next_caret, previous_caret, repair_caret};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;

#[derive(Default)]
struct Chat {
    id: String,
    events: Vec<Event>,
    summary: Option<Conversation>,
    end: usize,
    before: Option<usize>,
    submitted: Option<(usize, String)>,
    answers: std::cell::RefCell<HashMap<usize, markdown::Answer>>,
    label: String,
    stream: String,
    draft: String,
    decision_revision: Option<usize>,
    review_page: usize,
    review_last: std::cell::Cell<usize>,
    painted_approval: std::rc::Rc<std::cell::Cell<Option<usize>>>,
    caret: usize,
    pending: bool,
    scroll: ScrollHandle,
    editor: ScrollHandle,
    expanded: HashSet<usize>,
    private_output: Option<(usize, String)>,
    warning: String,
}

impl Chat {
    fn state(&self) -> State {
        if self.pending {
            State::Working
        } else {
            self.summary.as_ref().map_or(State::Idle, |c| c.state)
        }
    }
    fn latest(&self) -> bool {
        self.before.is_none() && self.end == self.summary.as_ref().map_or(0, |c| c.revision)
    }
    fn clear_page(&mut self) {
        self.private_output = None;
        self.painted_approval.set(None);
        self.events.clear();
        self.end = 0;
        self.stream.clear();
        self.expanded.clear();
        self.answers.get_mut().clear();
    }
    fn recover(&mut self) {
        if let Some((_, text)) = self.submitted.take() {
            if !self.draft.is_empty() {
                self.draft.insert(0, '\n');
                self.caret += 1;
            }
            self.draft.insert_str(0, &text);
            self.caret = repair_caret(&self.draft, self.caret + text.len());
        }
    }
    fn page(&mut self, end: usize, page: Page) -> bool {
        if self.before.unwrap_or(page.conversation.revision) != end {
            return false;
        }
        let start = end - page.events.len();
        if let Some((revision, text)) = &self.submitted
            && revision
                .checked_sub(start)
                .and_then(|i| page.events.get(i))
                .is_some_and(|e| matches!(e,Event::Owner{text:t} if t==text))
        {
            self.submitted = None;
            self.warning.clear();
        }
        if self.end == end && self.stream == page.draft {
            return false;
        }
        if self.events.is_empty()
            || self.scroll.max_offset().y + self.scroll.offset().y <= gpui::px(4.)
        {
            self.scroll.scroll_to_bottom();
        }
        if self.end != end {
            self.private_output = None;
            self.review_page = 0;
            self.painted_approval.set(None);
            if self.end - self.events.len() != start {
                self.expanded.clear();
            }
            self.answers
                .get_mut()
                .retain(|i, _| *i >= start && *i < end);
            if self.label.is_empty()
                && let Some(Event::Owner { text }) = page
                    .events
                    .iter()
                    .find(|e| matches!(e, Event::Owner { .. }))
            {
                self.label = text
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(limits::MASTER_LABEL)
                    .collect();
            }
            self.events = page.events;
            self.end = end;
        }
        self.stream = page.draft;
        true
    }
    fn edit(&mut self, key: &str) -> bool {
        match key {
            "left" => self.caret = previous_caret(&self.draft, self.caret),
            "right" => self.caret = next_caret(&self.draft, self.caret),
            "home" => self.caret = 0,
            "end" => self.caret = self.draft.len(),
            "backspace" | "delete" => {
                let range = if key == "backspace" {
                    previous_caret(&self.draft, self.caret)..self.caret
                } else {
                    self.caret..next_caret(&self.draft, self.caret)
                };
                let start = range.start;
                self.draft.drain(range);
                self.caret = repair_caret(&self.draft, start);
            }
            _ => return false,
        }
        true
    }
    fn insert(&mut self, text: &str) {
        if self.draft.is_empty() {
            self.decision_revision =
                (self.latest() && self.state() == State::Blocked).then_some(self.end);
        }
        self.draft.insert_str(self.caret, text);
        self.caret = repair_caret(&self.draft, self.caret + text.len());
    }
}
pub(crate) struct Master {
    pub open: bool,
    navigation: u64,
    runtime: Runtime,
    show_folder: bool,
    chats: Vec<Chat>,
    active: usize,
    tabs: ScrollHandle,
    shown_tab: std::cell::Cell<Option<(usize, gpui::Pixels, bool)>>,
    error: String,
    tx: mpsc::UnboundedSender<Command>,
}

fn request(api: &ApiClient, command: Command) -> Result<ResponseResult, String> {
    api.request(&Request {
        id: "master".into(),
        method: Method::Master(command),
    })
    .map(|r| r.result)
    .map_err(|e| e.to_string())
}

#[derive(Default)]
struct Poll {
    runtime: Runtime,
    sent: bool,
    uncertain: bool,
    summaries: Vec<Conversation>,
    page: Option<(usize, Page)>,
    error: String,
}

type Selection = (String, usize, Option<usize>);

fn cursor(
    selected: Option<Selection>,
    summaries: &[Conversation],
) -> Option<(String, usize, bool)> {
    let (id, end, before) = selected?;
    let c = summaries.iter().find(|c| c.id == id)?;
    let until = before.unwrap_or(c.revision);
    if until == end && (before.is_some() || c.state != State::Working) {
        return None;
    }
    Some((id, until, end == until))
}

fn poll(
    selected: Option<Selection>,
    command: Option<Command>,
    out: &mut Poll,
) -> Result<(), String> {
    let paths = shepr_paths::AppPaths::resolve().map_err(|e| e.to_string())?;
    let api = ApiClient::local(&paths);
    let server = api.ping().map_err(|e| e.to_string())?;
    if !server.build_id.is_this_build() || server.starting || server.stopping {
        return Err("Need a matching local server".into());
    }
    if let Some(command) = command
        && command != Command::List
    {
        match api.request(&Request {
            id: "master".into(),
            method: Method::Master(command),
        }) {
            Ok(_) => out.sent = true,
            Err(e) => {
                out.uncertain = !matches!(e,ApiClientError::ErrorResponse(ref r) if r.error.code==shepr_api::error::ApiErrorCode::InvalidRequest);
                return Err(e.to_string());
            }
        }
    }
    let ResponseResult::MasterList {
        conversations,
        runtime,
    } = request(&api, Command::List)?
    else {
        return Err("Missing master list".into());
    };
    out.runtime = runtime;
    out.summaries = conversations;
    if let Some((id, before, draft_only)) = cursor(selected, &out.summaries) {
        let cmd = if draft_only {
            Command::Read { id, after: before }
        } else {
            Command::Recent { id, before }
        };
        if let ResponseResult::MasterPage(page) = request(&api, cmd)?
            && page.conversation.revision >= before
            && (!draft_only || page.events.is_empty())
        {
            out.page = Some((before, page));
        }
    }
    Ok(())
}

impl Master {
    // Both the drive read and the subsequent frame wait belong to one click.
    // A conversation id alone survives leaving and reopening the same tab.
    pub(super) fn navigate(&mut self) -> u64 {
        self.navigation += 1;
        self.navigation
    }

    pub(super) fn current_navigation(&self, navigation: u64) -> bool {
        self.open && self.navigation == navigation
    }

    fn select(&mut self, index: usize) {
        self.navigate();
        if self.active != index
            && let Some(t) = self.chats.get_mut(self.active)
        {
            t.clear_page();
        }
        self.active = index;
        let _result = self.tx.send(Command::List);
    }
    fn update(&mut self, sent: Option<String>, out: Poll) -> bool {
        let mut changed = self.error != out.error || sent.is_some();
        if let Some(id) = sent
            && let Some(t) = self.chats.iter_mut().find(|t| t.id == id)
        {
            t.pending = false;
            if out.sent {
                t.submitted = None;
            } else if out.uncertain {
                t.warning = "Delivery unknown. Check history before restoring this message.".into();
            } else {
                t.recover();
                t.warning = out.error.clone();
            }
        }
        self.error = out.error;
        if self.runtime != out.runtime {
            self.runtime = out.runtime;
            changed = true;
        }
        let mut indices: HashMap<_, _> = self
            .chats
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.clone(), i))
            .collect();
        for c in out.summaries {
            let i = *indices.entry(c.id.clone()).or_insert_with(|| {
                self.chats.push(Chat {
                    id: c.id.clone(),
                    ..Default::default()
                });
                self.chats.len() - 1
            });
            let t = &mut self.chats[i];
            if t.summary.as_ref() != Some(&c) {
                t.summary = Some(c);
                changed = true;
            }
        }
        if self.chats.is_empty() {
            self.add();
            changed = true;
        }
        if let Some(t) = self.chats.get_mut(self.active) {
            if !self.open {
                t.clear_page();
            } else if let Some((end, page)) = out.page
                && page.conversation.id == t.id
            {
                changed |= t.page(end, page);
            }
        }
        changed
    }
    pub(super) fn new(cx: &mut Context<'_, Desktop>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Command>();
        cx.spawn(async move |this, cx| {
            let mut mutation = None;
            loop {
                let Ok((ready, selected)) = this.read_with(cx, |d, _| {
                    let m = &d.master;
                    (
                        m.open || !d.display.nav.machines.is_empty(),
                        m.chats
                            .get(m.active)
                            .filter(|_| m.open)
                            .map(|t| (t.id.clone(), t.end, t.before)),
                    )
                }) else {
                    break;
                };
                let mut delay = limits::MASTER_STREAM;
                if ready || mutation.is_some() {
                    let sent = match &mutation {
                        Some(Command::Say { id, .. } | Command::Decide { id, .. }) => {
                            Some(id.clone())
                        }
                        _ => None,
                    };
                    let command = mutation.take();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let mut out = Poll::default();
                            if let Err(e) = poll(selected, command, &mut out) {
                                out.error = e;
                            }
                            out
                        })
                        .await;
                    let Ok(fast) = this.update(cx, |d, cx| {
                        let m = &mut d.master;
                        if m.update(sent, result) {
                            cx.notify();
                        }
                        m.open
                            && m.error.is_empty()
                            && m.chats.get(m.active).is_some_and(|t| {
                                t.before.is_none() && (!t.latest() || t.state() == State::Working)
                            })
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
            chats: vec![],
            active: 0,
            navigation: 0,
            runtime: Runtime::default(),
            show_folder: false,
            tabs: ScrollHandle::default(),
            shown_tab: Default::default(),
            error: String::new(),
        }
    }

    // A poll or keystroke must not undo a manual scroll through the tabs.
    // While Lua catches up to a resize the fallback row can have the same
    // outer width as the shared row but no Commands button.
    fn tab_to_reveal(&self, width: gpui::Pixels, commands: bool) -> Option<usize> {
        let shown = Some((self.active, width, commands));
        (self.shown_tab.replace(shown) != shown).then_some(self.active)
    }

    fn add(&mut self) {
        match shepr_platform::unpredictable_token() {
            Ok(id) => {
                self.select(self.chats.len());
                self.chats.push(Chat {
                    id: format!("gui-{id:016x}"),
                    ..Default::default()
                });
            }
            Err(e) => self.error = e.to_string(),
        }
    }

    // A closed chat has a summary but no loaded page. Bind speech to
    // the summary revision on press, even when talking from a pane.
    pub(super) fn speech_target(&self) -> Option<(String, Option<usize>)> {
        let chat = self.chats.get(self.active)?;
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

    pub(super) fn speech(&mut self, id: &str, revision: Option<usize>, text: &str) -> bool {
        let send = revision.is_some()
            && self
                .speech_target()
                .is_some_and(|(current, rev)| current == id && rev == revision);
        self.insert(id, text);
        send && self.send_at(revision)
    }

    pub(crate) fn insert(&mut self, id: &str, text: &str) {
        if let Some(chat) = self.chats.iter_mut().find(|t| t.id == id) {
            chat.insert(text);
        }
    }
    pub(crate) fn active_id(&self) -> Option<String> {
        self.chats.get(self.active).map(|t| t.id.clone())
    }
    pub(super) fn commit(&mut self, text: &str) {
        if let Some(id) = self.active_id() {
            self.insert(&id, text);
        }
    }

    fn decide(&mut self, id: &str, revision: usize, approve: bool) -> bool {
        let Some(t) = self.chats.get_mut(self.active) else {
            return false;
        };
        if t.id != id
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
        t.pending = self.tx.send(summary.decide(approve)).is_ok();
        t.pending
    }

    fn send(&mut self) {
        self.send_at(None);
    }

    fn send_at(&mut self, speech: Option<usize>) -> bool {
        let Some(chat) = self.chats.get_mut(self.active) else {
            return false;
        };
        if (speech.is_none() && !chat.latest())
            || chat.submitted.is_some()
            || chat.state() == State::Working
            || chat.draft.trim().is_empty()
            || !self.error.is_empty()
        {
            return false;
        }
        if chat.state() == State::Blocked {
            let Some(approve) = shepr_api::schema::master::decision(&chat.draft) else {
                chat.warning = "Answer yes, ja, no or nei.".into();
                return false;
            };
            if chat.decision_revision != Some(chat.end) {
                chat.warning = "The proposal changed. Clear the draft and answer again.".into();
                return false;
            }
            let id = chat.id.clone();
            let revision = chat.end;
            if !self.decide(&id, revision, approve) {
                return false;
            }
            let chat = &mut self.chats[self.active];
            chat.draft.clear();
            chat.warning.clear();
            chat.caret = 0;
            return true;
        }
        if chat.draft.len() > 16384 {
            chat.warning = "Shorten the message to 16384 bytes".into();
            return false;
        }
        let revision = speech.unwrap_or(chat.end);
        if self
            .tx
            .send(Command::Say {
                id: chat.id.clone(),
                revision,
                text: chat.draft.clone(),
            })
            .is_err()
        {
            chat.warning = "Master unavailable. Draft kept.".into();
            return false;
        }
        chat.pending = true;
        chat.warning.clear();
        chat.caret = 0;
        chat.scroll.scroll_to_bottom();
        chat.submitted = Some((revision, std::mem::take(&mut chat.draft)));
        true
    }

    pub(super) fn key(&mut self, k: &Keystroke, repeat: bool, cx: &mut Context<'_, Desktop>) {
        let Some(chat) = self.chats.get_mut(self.active) else {
            return;
        };
        let m = k.modifiers;
        match k.key.as_str() {
            "pageup" | "pagedown" if chat.state() == State::Blocked => {
                chat.turn_page(k.key == "pagedown");
            }
            "enter" | "return" if m.shift => chat.insert("\n"),
            "enter" | "return" if !repeat => self.send(),
            "v" if m.control => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    chat.insert(&text);
                }
            }
            key if chat.edit(key) => {}
            _ if !m.control && !m.alt && !m.platform => {
                if let Some(text) = &k.key_char {
                    chat.insert(text);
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
            // The first poll can still be in flight. Bind typing to a local
            // conversation before a later list can select a different one.
            if self.master.chats.is_empty() {
                self.master.error = "Connecting to the local server...".into();
                self.master.add();
            }
            self.menus = Default::default();
        }
        self.master.open = open;
        self.master.select(self.master.active);
        self.marked.clear();
        self.painted.replace(None);
        self.pressed = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn master() -> Master {
        let (tx, _rx) = mpsc::unbounded_channel();
        Master {
            open: true,
            chats: vec![Chat {
                id: "chat".into(),
                ..Default::default()
            }],
            active: 0,
            navigation: 0,
            runtime: Runtime::default(),
            show_folder: false,
            tabs: ScrollHandle::default(),
            shown_tab: Default::default(),
            error: String::new(),
            tx,
        }
    }

    #[test]
    fn reveal_chat_on_resize_or_selection_but_leave_manual_scroll_alone() {
        let mut m = master();
        m.chats.resize_with(8, Chat::default);
        m.select(7);
        assert_eq!(m.tab_to_reveal(gpui::px(960.), true), Some(7));
        assert_eq!(m.tab_to_reveal(gpui::px(700.), true), Some(7));
        assert_eq!(m.tab_to_reveal(gpui::px(390.), false), Some(7));
        assert_eq!(m.tab_to_reveal(gpui::px(390.), true), Some(7));
        assert_eq!(m.tab_to_reveal(gpui::px(390.), true), None);
        m.select(3);
        assert_eq!(m.tab_to_reveal(gpui::px(390.), true), Some(3));
    }

    #[test]
    fn offline_first_poll_keeps_typing_local_through_reconnect() {
        let mut m = master();
        m.chats.clear();
        let (tx, mut rx) = mpsc::unbounded_channel();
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
        assert_eq!(rx.try_recv().expect("poll"), Command::List);
        assert!(rx.try_recv().is_err());
        m.update(
            None,
            Poll {
                summaries: vec![Conversation {
                    id: "remote".into(),
                    revision: 1,
                    state: State::Idle,
                }],
                ..Poll::default()
            },
        );
        assert_eq!(m.chats[m.active].draft, "local");
        assert!(m.chats[1].draft.is_empty());
    }

    #[test]
    fn only_the_latest_navigation_in_this_visit_can_leave_chat() {
        let mut m = master();
        let slow = m.navigate();
        let fast = m.navigate();
        assert!(m.current_navigation(fast));
        assert!(!m.current_navigation(slow));

        m.open = false;
        m.select(0);
        m.open = true;
        m.select(0);
        assert!(!m.current_navigation(fast));
        let pending = m.navigate();
        m.add();
        m.select(0);
        assert!(!m.current_navigation(pending));
    }

    #[test]
    fn refused_and_ambiguous_messages_keep_subsequent_typing() {
        for (sent, uncertain) in [(false, false), (false, true), (true, false)] {
            let mut m = master();
            let (tx, _rx) = mpsc::unbounded_channel();
            m.tx = tx;
            m.commit("order");
            m.send();
            m.commit("later");
            m.update(
                Some("chat".into()),
                Poll {
                    sent,
                    uncertain,
                    error: "failure".into(),
                    ..Poll::default()
                },
            );
            let t = &mut m.chats[0];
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
    fn closed_chats_need_no_pages_and_failed_reads_keep_badges() {
        let mut m = master();
        let summaries: Vec<_> = (0..500)
            .map(|i| Conversation {
                id: i.to_string(),
                revision: 999,
                state: State::Blocked,
            })
            .collect();
        assert!(cursor(None, &summaries).is_none());
        assert_eq!(
            cursor(Some(("12".into(), 0, None)), &summaries),
            Some(("12".into(), 999, false))
        );
        m.update(
            None,
            Poll {
                summaries,
                error: "page failed".into(),
                ..Poll::default()
            },
        );
        assert_eq!(m.chats[13].state(), State::Blocked);
        assert!(m.chats.iter().all(|t| t.events.is_empty()));
    }
    #[test]
    fn speech_uses_the_closed_chat_revision_and_leaves_existing_text_for_review() {
        let mut m = master();
        let (tx, mut rx) = mpsc::unbounded_channel();
        m.tx = tx;
        m.open = false;
        m.chats[0].summary = Some(Conversation {
            id: "chat".into(),
            revision: 9,
            state: State::Idle,
        });
        let (id, revision) = m.speech_target().expect("chat");
        assert!(m.speech(&id, revision, "final"));
        assert!(
            matches!(rx.try_recv(),Ok(Command::Say {id, revision:9, text}) if id=="chat" && text=="final")
        );
        assert!(rx.try_recv().is_err());
        for before in [true, false] {
            let mut m = master();
            let (tx, mut rx) = mpsc::unbounded_channel();
            m.tx = tx;
            if before {
                m.commit("typed ");
            }
            let (id, revision) = m.speech_target().expect("chat");
            if !before {
                m.commit("typed ");
            }
            assert!(!m.speech(&id, revision, "final"));
            assert_eq!(m.chats[0].draft, "typed final");
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn speech_cannot_cross_a_revision_change() {
        for state in [State::Idle, State::Working, State::Blocked] {
            let mut m = master();
            let (tx, mut rx) = mpsc::unbounded_channel();
            m.tx = tx;
            let (id, revision) = m.speech_target().expect("chat");
            m.chats[0].summary = Some(Conversation {
                id: id.clone(),
                revision: 1,
                state,
            });
            m.chats[0].end = 1;
            assert!(!m.speech(&id, revision, "yes"));
            assert_eq!(m.chats[0].draft, "yes");
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn a_late_insert_stays_with_the_original_draft() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut master = Master {
            open: false,
            chats: vec![
                Chat {
                    id: "first".into(),
                    ..Default::default()
                },
                Chat {
                    id: "second".into(),
                    ..Default::default()
                },
            ],
            active: 0,
            navigation: 0,
            runtime: Runtime::default(),
            show_folder: false,
            tabs: ScrollHandle::default(),
            shown_tab: Default::default(),
            error: String::new(),
            tx,
        };
        master.commit("ø!");
        master.chats[0].caret = "ø".len();
        let id = master.active_id().expect("selected");
        master.active = 1;
        master.insert(&id, " test");
        assert_eq!(master.chats[0].draft, "ø test!");
        assert!(master.chats[1].draft.is_empty());
    }

    #[test]
    fn speech_answers_only_the_painted_proposal() {
        for (text, approve) in [("Yes.", true), ("ja", true), ("No!", false), ("nei", false)] {
            let mut m = master();
            let (tx, mut rx) = mpsc::unbounded_channel();
            m.tx = tx;
            for id in ["first", "second"] {
                m.chats.push(Chat {
                    id: id.into(),
                    end: 5,
                    summary: Some(Conversation {
                        id: id.into(),
                        revision: 5,
                        state: State::Blocked,
                    }),
                    events: vec![Event::Approval {
                        action: shepr_api::schema::master::Action::List {
                            machine: Some(id.into()),
                        },
                    }],
                    ..Default::default()
                });
            }
            m.active = 2;
            assert!(m.speech_target().expect("unpainted").1.is_none());
            m.chats[2].painted_approval.set(Some(5));
            let (id, revision) = m.speech_target().expect("shown");
            m.open = false;
            assert!(m.speech_target().expect("hidden").1.is_none());
            m.open = true;
            assert!(m.speech(&id, revision, text));
            assert_eq!(
                rx.try_recv().expect("decision"),
                Command::Decide {
                    id: id.clone(),
                    revision: 5,
                    approve
                }
            );
            assert!(m.chats[2].draft.is_empty());
            m.active = 1;
            m.chats[1].painted_approval.set(Some(5));
            assert!(!m.speech(&id, revision, text));
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn decision_needs_the_same_tab_and_current_revision() {
        let mut m = master();
        let (tx, mut rx) = mpsc::unbounded_channel();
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
        m.chats = vec![chat("first"), chat("second")];
        m.active = 1;
        m.insert("second", "ja");
        m.chats[1].decision_revision = Some(4);
        m.send();
        assert!(rx.try_recv().is_err());
        assert!(!m.decide("first", 5, true));
        assert!(!m.decide("second", 4, true));
        m.chats[1] = chat("second");
        m.insert("second", "Nei.");
        m.send();
        assert!(rx.try_recv().is_err());
        m.chats[1].painted_approval.set(Some(5));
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
        chat.edit("left");
        chat.insert("\u{200d}");
        assert_eq!(chat.caret, chat.draft.len());
        chat.edit("backspace");
        assert_eq!(chat.draft, "e\u{301}\n");
        chat.edit("home");
        chat.edit("right");
        assert_eq!(chat.caret, "e\u{301}".len());
        chat.edit("home");
        chat.edit("delete");
        assert_eq!(chat.draft, "\n");
        chat.insert("a");
        chat.edit("end");
        chat.insert("\u{301}");
        chat.edit("left");
        chat.edit("backspace");
        assert_eq!(chat.caret, "a\u{301}".len());
    }
}
