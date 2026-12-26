//! Per-window drafts and scroll positions. The server owns every committed event.
mod markdown;
mod view;
use crate::{Desktop, limits};
use gpui::{Context, Keystroke, ScrollHandle};
use shepr_api::{
    client::ApiClient,
    schema::{
        Method, Request, ResponseResult,
        master::{Command, Event, Page, State},
    },
};
use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc;

#[derive(Default)]
struct Chat {
    id: String,
    events: Vec<Event>,
    stream: String,
    draft: String,
    caret: usize,
    pending: bool,
    scroll: ScrollHandle,
    expanded: HashSet<usize>,
    warning: String,
}

impl Chat {
    fn state(&self) -> State {
        if self.pending {
            State::Working
        } else {
            self.events.last().map_or(State::Idle, Event::state)
        }
    }
    fn page(&mut self, page: Page) {
        if self.events.is_empty()
            || self.scroll.max_offset().y + self.scroll.offset().y <= gpui::px(4.)
        {
            self.scroll.scroll_to_bottom();
        }
        self.events.extend(page.events);
        self.stream = page.draft;
    }
    fn insert(&mut self, text: &str) {
        self.draft.insert_str(self.caret, text);
        self.caret += text.len();
    }
}
pub(crate) struct Master {
    pub open: bool,
    chats: Vec<Chat>,
    active: usize,
    tabs: ScrollHandle,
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

fn poll(cursors: &HashMap<String, usize>, command: Option<Command>) -> Result<Vec<Page>, String> {
    let paths = shepr_paths::AppPaths::resolve().map_err(|e| e.to_string())?;
    let api = ApiClient::local(&paths);
    let server = api.ping().map_err(|e| e.to_string())?;
    if !server.build_id.is_this_build() || server.starting || server.stopping {
        return Err("Need a matching local server".into());
    }
    if let Some(command) = command {
        request(&api, command)?;
    }
    let ResponseResult::MasterList { conversations } = request(&api, Command::List)? else {
        return Err("Missing master list".into());
    };
    let mut pages = vec![];
    for c in conversations {
        let mut after = cursors.get(&c.id).copied().unwrap_or_default();
        if after == c.revision && c.state != State::Working {
            continue;
        }
        loop {
            let ResponseResult::MasterPage(page) = request(
                &api,
                Command::Read {
                    id: c.id.clone(),
                    after,
                },
            )?
            else {
                return Err("Missing master page".into());
            };
            after += page.events.len();
            let done = after >= page.conversation.revision;
            pages.push(page);
            if done {
                break;
            }
        }
    }
    Ok(pages)
}

impl Master {
    pub(super) fn new(cx: &mut Context<'_, Desktop>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Command>();
        cx.spawn(async move |this, cx| {
            let mut mutation = None;
            loop {
                let Ok((ready, cursors)) = this.read_with(cx, |d, _| {
                    (
                        !d.display.nav.machines.is_empty(),
                        d.master
                            .chats
                            .iter()
                            .map(|t| (t.id.clone(), t.events.len()))
                            .collect(),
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
                        .spawn(async move { poll(&cursors, command) })
                        .await;
                    let Ok(working) = this.update(cx, |d, cx| {
                        let m = &mut d.master;
                        if let Some(id) = sent
                            && let Some(t) = m.chats.iter_mut().find(|t| t.id == id)
                        {
                            t.pending = false;
                            if let Err(e) = &result {
                                t.warning = format!("Check history before sending again. {e}");
                            }
                            cx.notify();
                        }
                        match result {
                            Err(e) => {
                                if m.error != e {
                                    m.error = e;
                                    cx.notify();
                                }
                                return false;
                            }
                            Ok(pages) => {
                                if !pages.is_empty() || !m.error.is_empty() {
                                    cx.notify();
                                }
                                m.error.clear();
                                for page in pages {
                                    let id = &page.conversation.id;
                                    let index =
                                        m.chats.iter().position(|t| &t.id == id).unwrap_or_else(
                                            || {
                                                m.chats.push(Chat {
                                                    id: id.clone(),
                                                    ..Default::default()
                                                });
                                                m.chats.len() - 1
                                            },
                                        );
                                    m.chats[index].page(page);
                                }
                                if m.chats.is_empty() {
                                    m.add();
                                }
                            }
                        }
                        m.chats.iter().any(|c| c.state() == State::Working)
                    }) else {
                        break;
                    };
                    if !working {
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
            tabs: ScrollHandle::default(),
            error: String::new(),
        }
    }

    fn add(&mut self) {
        match shepr_platform::unpredictable_token() {
            Ok(id) => {
                self.active = self.chats.len();
                self.chats.push(Chat {
                    id: format!("gui-{id:016x}"),
                    ..Default::default()
                });
                self.tabs.scroll_to_item(self.active);
            }
            Err(e) => self.error = e.to_string(),
        }
    }

    // Dictation captures this id on press and inserts only on final text.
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

    fn send(&mut self) {
        let Some(chat) = self.chats.get_mut(self.active) else {
            return;
        };
        if chat.state() != State::Idle || chat.draft.trim().is_empty() || !self.error.is_empty() {
            return;
        }
        if chat.draft.len() > 16384 {
            chat.warning = "Shorten the message to 16384 bytes".into();
            return;
        }
        chat.pending = true;
        chat.warning.clear();
        chat.caret = 0;
        chat.scroll.scroll_to_bottom();
        let _result = self.tx.send(Command::Say {
            id: chat.id.clone(),
            revision: chat.events.len(),
            text: std::mem::take(&mut chat.draft),
        });
    }

    pub(super) fn key(&mut self, k: &Keystroke, repeat: bool, cx: &mut Context<'_, Desktop>) {
        let Some(chat) = self.chats.get_mut(self.active) else {
            return;
        };
        let m = k.modifiers;
        let prev = chat.draft[..chat.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(n, _)| n);
        let next = chat.caret
            + chat.draft[chat.caret..]
                .chars()
                .next()
                .map_or(0, char::len_utf8);
        match k.key.as_str() {
            "escape" => self.open = false,
            "enter" | "return" if m.shift => chat.insert("\n"),
            "enter" | "return" if !repeat => self.send(),
            "v" if m.control => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    chat.insert(&text);
                }
            }
            "left" => chat.caret = prev,
            "right" => chat.caret = next,
            "home" => chat.caret = 0,
            "end" => chat.caret = chat.draft.len(),
            "backspace" => {
                chat.draft.drain(prev..chat.caret);
                chat.caret = prev;
            }
            "delete" => {
                chat.draft.drain(chat.caret..next);
            }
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
        self.master.open = open;
        self.marked.clear();
        self.painted.replace(None);
        self.pressed = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            tabs: ScrollHandle::default(),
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
}
