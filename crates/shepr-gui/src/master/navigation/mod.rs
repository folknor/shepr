//! The list is indexed by durable event number. Loading history never
//! replaces the live page used for submission, decisions and speech.
mod rail;

use super::selection::Document;
use super::{Chat, Command, Desktop, Event, Page, ResponseResult, Route};
use gpui::{
    Context, FollowMode, ListAlignment, ListState, MouseButton, div, list, prelude::*, px, rgb,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    rc::Rc,
};

use crate::limits::{MASTER_CACHE_PAGES, MASTER_ROW_HEIGHT as ROW_HEIGHT};

pub(super) struct Navigation {
    list: ListState,
    pub(super) turns: Vec<usize>,
    width: std::cell::Cell<gpui::Pixels>,
    rail: rail::Rail,
    pages: VecDeque<(usize, Page)>,
    step: Option<usize>,
    loading: Option<usize>,
    // Recent can trim to one event. Only the requested row is known to
    // have failed. Remember each until covered or retried so two visible
    // failures cannot force each other into an automatic retry loop.
    failed: BTreeMap<usize, String>,
}

impl Default for Navigation {
    fn default() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(160.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            list,
            turns: Vec::new(),
            width: Default::default(),
            rail: rail::Rail::default(),
            pages: VecDeque::new(),
            step: None,
            loading: None,
            failed: BTreeMap::new(),
        }
    }
}

impl Navigation {
    pub(super) fn covered(&mut self, rows: std::ops::Range<usize>) {
        if !self.failed.is_empty() {
            for row in rows {
                self.failed.remove(&row);
            }
        }
    }

    fn missing(&self, row: usize) -> String {
        match self.failed.get(&row) {
            Some(reason) => format!("History unavailable: {reason}"),
            None => "Loading...".into(),
        }
    }

    pub(super) fn resize(&self, end: usize) {
        let count = self.list.item_count();
        // One final row holds streaming output and the working indicator.
        let width = self.list.viewport_bounds().size.width;
        // List invalidates even uniform hints on its first layout and each
        // width change. Restore them after that layout, keeping the same row.
        if self.width.replace(width) != width || count == 0 || count == 1 && end > 0 {
            let offset = self.list.logical_scroll_top();
            let pinned = self.list.is_following_tail();
            self.list.reset_with_uniform_height(end + 1, px(ROW_HEIGHT));
            if !pinned {
                self.list.scroll_to(offset);
            }
        } else if end + 1 > count {
            self.list.splice(count..count, end + 1 - count);
            self.list.remeasure_items(count - 1..count);
        }
    }

    pub(super) fn following(&self) -> bool {
        self.list.is_following_tail()
    }

    pub(super) fn latest(&mut self) {
        self.step = None;
        self.list.set_follow_mode(FollowMode::Tail);
    }

    fn target(&self, action: &str) -> Option<usize> {
        // Several questions may fit in the final screen. Remember the
        // last key target even if GPUI had to backfill above it.
        if let Some(row) = self.step {
            let i = self.turns.partition_point(|r| *r < row);
            match action {
                "master_previous" => return i.checked_sub(1).map(|n| self.turns[n]),
                "master_next" => return self.turns.get(i + 1).copied(),
                _ => {}
            }
        }
        let top = self.list.logical_scroll_top();
        let i = self.turns.partition_point(|row| *row < top.item_ix);
        match action {
            "master_start" => Some(0),
            "master_previous" if self.list.is_following_tail() => self.turns.last().copied(),
            "master_previous"
                if top.offset_in_item > px(1.) && self.turns.get(i) == Some(&top.item_ix) =>
            {
                Some(top.item_ix)
            }
            "master_previous" => i.checked_sub(1).map(|n| self.turns[n]),
            "master_next" => self
                .turns
                .get(i + usize::from(self.turns.get(i) == Some(&top.item_ix)))
                .copied(),
            _ => None,
        }
    }
}

impl Chat {
    fn history(&self, row: usize) -> Option<(&Event, Option<u64>)> {
        let start = self.end - self.events.len();
        if row >= start {
            return self
                .events
                .get(row - start)
                .map(|event| (event, self.times.get(row - start).copied().flatten()));
        }
        self.nav.pages.iter().rev().find_map(|(first, page)| {
            let i = row.checked_sub(*first)?;
            Some((page.events.get(i)?, page.times.get(i).copied().flatten()))
        })
    }

    pub(super) fn event(&self, row: usize) -> Option<&Event> {
        self.history(row).map(|(e, _)| e)
    }

    pub(super) fn time(&self, row: usize) -> Option<u64> {
        self.history(row)?.1
    }

    fn needs_history(&self, row: usize) -> bool {
        self.nav.loading.is_none()
            && row < self.end
            && !self.nav.failed.contains_key(&row)
            && self.event(row).is_none()
    }

    // One outstanding request. On completion render again and request only
    // what is still missing at the current pointer or viewport.
    fn load(&mut self, row: usize, cx: &mut Context<'_, Desktop>) {
        if !self.needs_history(row) {
            return;
        }
        self.nav.loading = Some(row);
        let id = self.id.clone();
        let end = self.end;
        cx.spawn(async move |this, cx| {
            let Ok(route) = this.read_with(cx, Route::current) else {
                return;
            };
            let key = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move { fetch(route, &key, row, end).await })
                .await;
            let _result = this.update(cx, |d, cx| {
                let t = &mut d.master.chat;
                if t.id != id || t.nav.loading != Some(row) {
                    return;
                }
                t.finish_history(row, result);
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_history(&mut self, row: usize, result: Result<(usize, Page), String>) {
        self.nav.loading = None;
        let (start, page) = match result {
            Ok(page) => page,
            Err(reason) => {
                if self.event(row).is_none() {
                    self.nav.failed.insert(row, reason);
                }
                return;
            }
        };
        let loaded = start..(start + page.events.len()).min(self.end);
        self.nav.covered(loaded.clone());
        self.nav.pages.push_back((start, page));
        if self.nav.pages.len() > MASTER_CACHE_PAGES {
            self.nav.pages.pop_front();
            self.answers.get_mut().retain(|i, _| {
                *i >= self.end - self.events.len()
                    || self
                        .nav
                        .pages
                        .iter()
                        .any(|(first, p)| (*first..*first + p.events.len()).contains(i))
            });
        }
        self.nav.list.remeasure_items(loaded);
    }
}

async fn fetch(
    route: Option<Route>,
    id: &str,
    row: usize,
    end: usize,
) -> Result<(usize, Page), String> {
    let route = route.ok_or("Master unavailable")?;
    // Recent may trim the start for its byte budget or an action group.
    for before in [(row + 16).min(end), row + 1] {
        if let ResponseResult::MasterPage(page) = route
            .request(Command::Recent {
                id: id.to_owned(),
                before,
            })
            .await?
            && page.conversation.id == id
            && let Some(start) = before.checked_sub(page.events.len())
            && start <= row
        {
            return Ok((start, page));
        }
    }
    Err("Missing history page".into())
}

impl super::Master {
    pub(crate) fn reflow(&mut self) {
        self.chat.nav.width.set(px(-1.));
        self.chat.review_page.set(0);
        self.chat.invalidate_choices();
    }
    pub(crate) fn navigate_transcript(&mut self, action: &str, cx: &mut Context<'_, Desktop>) {
        let nav = &mut self.chat.nav;
        if let Some(row) = nav.target(action) {
            nav.step = (action != "master_start").then_some(row);
            nav.jump(row);
        } else if matches!(action, "master_end" | "master_next") {
            nav.latest();
        }
        nav.flash(cx);
        cx.notify();
    }
}
impl Desktop {
    pub(super) fn transcript(
        &self,
        t: &Chat,
        accessible: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let nav = &t.nav;
        nav.resize(t.end);
        let view = cx.entity();
        let weak = cx.weak_entity();
        let ready = weak.clone();
        nav.list.set_item_measurement_readiness(move |row, cx| {
            ready
                .read_with(cx, |d, _| {
                    let t = &d.master.chat;
                    row >= t.end || t.event(row).is_some()
                })
                .unwrap_or(false)
        });
        nav.list.set_scroll_handler(move |_, _, cx| {
            let _result = weak.update(cx, |d, cx| {
                d.master.chat.nav.step = None;
                d.master.chat.nav.flash(cx);
                cx.notify();
            });
        });
        let document = Rc::new(RefCell::new(Document::default()));
        let frame = Rc::clone(&document);
        let rows = list(nav.list.clone(), move |row, _, cx| {
            view.update(cx, |d, cx| {
                let t = &mut d.master.chat;
                let missing = row < t.end && t.event(row).is_none();
                if missing {
                    t.load(row, cx);
                }
                if let Some(preview) = t.nav.preview_row() {
                    t.load(preview, cx);
                }
                if missing {
                    return div()
                        .h(px(ROW_HEIGHT))
                        .px_5()
                        .truncate()
                        .child(t.nav.missing(row))
                        .into_any_element();
                }
                let mut doc = Document::new(accessible);
                let body = d.message_row(row, &mut doc, cx);
                div()
                    .id(("event", row))
                    .w_full()
                    .child(body)
                    .child(doc.register(Rc::clone(&frame)))
                    .into_any_element()
            })
        })
        .size_full();
        let root = div()
            .id("messages")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(|d, e: &gpui::MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left && d.master.chat.nav.press(e.position) {
                    d.master.chat.nav.step = None;
                    d.master.chat.nav.flash(cx);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(rows)
            .child(nav.overlay(t, &self.settings, accessible, cx))
            .when(!nav.failed.is_empty(), |d| {
                d.child(
                    div()
                        .id("history-retry")
                        .role(gpui::Role::Button)
                        .aria_label("Retry loading earlier messages")
                        .absolute()
                        .left(px(44.))
                        .top(px(8.))
                        .rounded_lg()
                        .px_3()
                        .py_1()
                        .bg(rgb(0x294461))
                        .cursor_pointer()
                        .child("Retry history")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.master.chat.nav.failed.clear();
                            cx.notify();
                        })),
                )
            })
            .when(!nav.list.is_following_tail(), |d| {
                d.child(
                    div()
                        .id("latest")
                        .role(gpui::Role::Button)
                        .aria_label("Back to latest")
                        .absolute()
                        .bottom(px(8.))
                        .right(px(24.))
                        .rounded_lg()
                        .px_3()
                        .py_1()
                        .bg(rgb(0x294461))
                        .cursor_pointer()
                        .child("Latest")
                        .on_click(cx.listener(|d, _, _, cx| {
                            d.master.chat.nav.latest();
                            cx.notify();
                        })),
                )
            });
        Document::bind(document, root, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_api::schema::master::{Conversation, State};

    #[test]
    fn stepping_uses_owner_rows_and_preserves_a_reader_on_append() {
        let mut nav = Navigation {
            turns: vec![0, 3, 8, 10_000],
            ..Navigation::default()
        };
        nav.resize(10_002);
        assert!(nav.list.is_following_tail());
        assert_eq!(nav.target("master_previous"), Some(10_000));
        nav.jump(8);
        assert_eq!(nav.target("master_previous"), Some(3));
        assert_eq!(nav.target("master_next"), Some(10_000));
        nav.jump(5);
        assert_eq!(nav.target("master_previous"), Some(3));
        assert_eq!(nav.target("master_next"), Some(8));
        nav.resize(10_004);
        assert_eq!(nav.list.logical_scroll_top().item_ix, 5);
        assert!(!nav.list.is_following_tail());
        nav.latest();
        assert!(nav.list.is_following_tail());
    }

    #[test]
    fn failed_hover_leaves_other_rows_loadable_until_a_page_covers_it() {
        let mut t = Chat {
            end: 500,
            ..Chat::default()
        };
        t.nav.resize(t.end);
        t.nav.loading = Some(40);
        t.finish_history(40, Err("disconnected".into()));
        assert!(!t.needs_history(40));
        assert!(t.nav.missing(40).contains("disconnected"));
        assert!(t.needs_history(400));
        t.finish_history(400, Err("timeout".into()));
        assert!(!t.needs_history(40));
        assert!(t.needs_history(39));
        let page = Page {
            conversation: Conversation {
                id: "one".into(),
                revision: 500,
                state: State::Idle,
            },
            events: vec![Event::Continued, Event::Continued],
            times: vec![None, None],
            draft: String::new(),
        };
        t.finish_history(39, Ok((39, page)));
        assert!(!t.nav.failed.contains_key(&40));
        assert!(!t.needs_history(400));
        t.nav.failed.clear();
        assert!(t.needs_history(400));
    }

    #[test]
    fn sparse_history_does_not_replace_live_decision_state() {
        let summary = Conversation {
            id: "one".into(),
            revision: 6000,
            state: State::Idle,
        };
        let mut t = Chat {
            id: summary.id.clone(),
            end: 6000,
            summary: Some(summary.clone()),
            events: vec![Event::Answer {
                text: "last".into(),
            }],
            times: vec![Some(90)],
            ..Chat::default()
        };
        t.nav.pages.push_back((
            10,
            Page {
                conversation: summary,
                events: vec![Event::Owner {
                    text: "earlier".into(),
                }],
                times: vec![Some(15)],
                draft: "stale".into(),
            },
        ));
        assert!(matches!(t.event(10), Some(Event::Owner { .. })));
        assert_eq!(t.time(10), Some(15));
        assert!(t.event(11).is_none());
        assert_eq!(t.time(5999), Some(90));
        assert!(t.latest());
        assert!(t.stream.is_empty());
        t.clear_page();
        assert!(t.event(10).is_none());
    }
}
