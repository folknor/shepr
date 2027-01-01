//! Draft editing. Adapted from Sheprd's multiline_input/history.rs,
//! text_editing.rs and words.rs (Apache-2.0, Copyright 2026 Fabien Penso).
//! Keep the approval revision in every snapshot. Use grapheme runs so code
//! punctuation is a separate stop and dots separate identifiers.
use super::{Chat, limits};
use gpui::{ClipboardItem, Context, Pixels, Point, TextLayout, point, px};
use shepr_termio::text_editor::{draft_chars, next_caret, previous_caret, repair_caret};
use std::{cell::RefCell, collections::VecDeque, ops::Range, rc::Rc, time::Instant};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Default)]
pub(super) struct Editor {
    anchor: usize,
    upstream: bool,
    column: Option<Pixels>,
    typing: Option<Instant>,
    undo: History,
    redo: History,
    layout: Rc<RefCell<Option<TextLayout>>>,
    drag: Option<Drag>,
}

struct Snapshot {
    text: String,
    anchor: usize,
    caret: usize,
    upstream: bool,
    revision: Option<usize>,
}

#[derive(Default)]
struct History {
    steps: VecDeque<Snapshot>,
    bytes: usize,
}

impl History {
    fn push(&mut self, state: Snapshot) {
        self.bytes += state.text.len();
        self.steps.push_back(state);
        while self.steps.len() > limits::DRAFT_HISTORY_STEPS
            || self.bytes > limits::DRAFT_HISTORY_BYTES
        {
            if let Some(old) = self.steps.pop_front() {
                self.bytes -= old.text.len();
            }
        }
    }

    fn pop(&mut self) -> Option<Snapshot> {
        let state = self.steps.pop_back()?;
        self.bytes -= state.text.len();
        Some(state)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Space,
    Identifier,
    Symbol,
}

fn class(cluster: &str) -> Class {
    match cluster.chars().next() {
        Some(c) if c.is_alphanumeric() || c == '_' => Class::Identifier,
        Some(c) if c.is_whitespace() => Class::Space,
        _ => Class::Symbol,
    }
}

fn word(text: &str, at: usize, back: bool) -> usize {
    let mut run = None;
    let mut take = |g: &str| {
        let kind = class(g);
        if kind != Class::Space && run.is_none() {
            run = Some(kind);
        }
        run.is_none_or(|c| c == kind)
    };
    if back {
        text[..at]
            .grapheme_indices(true)
            .rev()
            .take_while(|(_, g)| take(g))
            .last()
            .map_or(at, |(i, _)| i)
    } else {
        text[at..]
            .grapheme_indices(true)
            .find(|(_, g)| !take(g))
            .map_or(text.len(), |(i, _)| at + i)
    }
}

pub(super) fn grapheme_start(text: &str, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    text.grapheme_indices(true)
        .take_while(|(i, _)| *i <= at)
        .last()
        .map_or(0, |(i, _)| i)
}

pub(super) fn unit(text: &str, at: usize, line: bool) -> Range<usize> {
    if line {
        let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = text[at..].find('\n').map_or(text.len(), |i| at + i + 1);
        return start..end;
    }
    let Some(g) = text[at..].graphemes(true).next() else {
        return at..at;
    };
    let kind = class(g);
    let start = text[..at]
        .grapheme_indices(true)
        .rev()
        .take_while(|(_, s)| class(s) == kind)
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .grapheme_indices(true)
        .find(|(_, s)| class(s) != kind)
        .map_or(text.len(), |(i, _)| at + i);
    start..end
}

struct Drag {
    initial: Range<usize>,
    clicks: usize,
    pointer: Point<Pixels>,
}

impl Chat {
    pub(super) fn range(&self) -> Range<usize> {
        self.caret.min(self.input.anchor)..self.caret.max(self.input.anchor)
    }

    pub(super) fn primary(&self, cx: &mut Context<'_, crate::Desktop>) {
        let range = self.range();
        if !range.is_empty() {
            cx.write_clipboard(
                gpui::ClipboardKind::Primary,
                ClipboardItem::new_string(self.draft[range].to_owned()),
            );
        }
    }

    pub(super) fn deselect(&mut self) {
        self.input.anchor = self.caret;
        self.input.typing = None;
        self.input.drag = None;
        self.input.column = None;
    }

    pub(super) fn reset_editor(&mut self) {
        self.input = Editor::default();
        self.decision_revision = None;
        self.deselect();
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.draft.clone(),
            caret: self.caret,
            anchor: self.input.anchor,
            upstream: self.input.upstream,
            revision: self.decision_revision,
        }
    }

    pub(super) fn replay(&mut self, redo: bool) {
        self.input.typing = None;
        let state = if redo {
            self.input.redo.pop()
        } else {
            self.input.undo.pop()
        };
        let Some(state) = state else { return };
        let current = self.snapshot();
        if redo {
            self.input.undo.push(current);
        } else {
            self.input.redo.push(current);
        }
        self.draft = state.text;
        self.caret = state.caret;
        self.deselect();
        self.input.anchor = state.anchor;
        self.input.upstream = state.upstream;
        self.decision_revision = state.revision;
        self.changed();
    }

    fn changed(&mut self) {
        if self.draft.is_empty() || self.decision_revision.is_none() {
            self.interrupt_jump();
        }
        self.selection = Default::default();
        self.input.layout.replace(None);
    }

    pub(super) fn insert(&mut self, text: &str) {
        if !text.is_empty() {
            self.replace(self.range(), text, false);
        }
    }

    pub(super) fn type_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.replace(
                self.range(),
                text,
                !text.contains(['\n', '\r']) && text.graphemes(true).count() == 1,
            );
        }
    }

    pub(super) fn replace(&mut self, range: Range<usize>, text: &str, typing: bool) {
        if range.is_empty() && text.is_empty() {
            return;
        }
        // An explicit deletion has empty input. A paste filtered down to
        // nothing must leave the selection and undo history intact.
        let normalized;
        let text = if text.chars().any(char::is_control) {
            normalized = draft_chars(text).collect::<String>();
            if normalized.is_empty() {
                return;
            }
            normalized.as_str()
        } else {
            text
        };
        let now = Instant::now();
        if !typing
            || !range.is_empty()
            || !self
                .input
                .typing
                .is_some_and(|t| now.duration_since(t) < limits::TYPING_PAUSE)
        {
            self.input.undo.push(self.snapshot());
        }
        self.input.redo = History::default();
        if self.draft.is_empty() {
            // Typing can begin on any visible page. Sending still requires the last.
            let reviewed = self.painted_approval.get().or(self.painted_review.get());
            self.decision_revision = reviewed.filter(|&r| {
                r == self.end && self.latest() && self.state() == super::State::Blocked
            });
        }
        let end = range.start + text.len();
        self.draft.replace_range(range, text);
        self.caret = repair_caret(&self.draft, end);
        self.deselect();
        self.input.upstream = false;
        self.input.typing = typing.then_some(now);
        self.changed();
    }

    fn horizontal(&self, back: bool, ctrl: bool) -> usize {
        if ctrl {
            word(&self.draft, self.caret, back)
        } else if back {
            previous_caret(&self.draft, self.caret)
        } else {
            next_caret(&self.draft, self.caret)
        }
    }

    pub(super) fn edit(&mut self, key: &str, ctrl: bool, shift: bool) -> bool {
        let range = self.range();
        let mut upstream = false;
        let mut column = None;
        let at = match key {
            "a" if ctrl && !shift => {
                self.input.anchor = 0;
                self.draft.len()
            }
            "left" | "right" => {
                let back = key == "left";
                if !shift && !ctrl && !range.is_empty() {
                    if back { range.start } else { range.end }
                } else {
                    self.horizontal(back, ctrl)
                }
            }
            "home" | "end" | "up" | "down" => {
                let layout = self.input.layout.borrow();
                if let Some(layout) = layout.as_ref()
                    && let Some(pos) = position(layout, self.caret, self.input.upstream)
                {
                    let mut p = pos;
                    match key {
                        "home" => p.x = layout.bounds().left() - px(1.),
                        "end" => p.x = layout.bounds().right() + px(100.),
                        _ => {
                            p.x = self.input.column.unwrap_or(p.x);
                            column = Some(p.x);
                            p.y += if key == "up" {
                                -layout.line_height()
                            } else {
                                layout.line_height()
                            };
                        }
                    }
                    p.y += layout.line_height() * 0.5;
                    let hit = hit(layout, &self.draft, p, true);
                    upstream = hit.1;
                    hit.0
                } else if matches!(key, "home" | "up") {
                    self.draft[..self.caret].rfind('\n').map_or(0, |i| i + 1)
                } else {
                    self.draft[self.caret..]
                        .find('\n')
                        .map_or(self.draft.len(), |i| self.caret + i)
                }
            }
            "backspace" | "delete" => {
                let range = if !range.is_empty() {
                    range
                } else if key == "backspace" {
                    self.horizontal(true, ctrl)..self.caret
                } else {
                    self.caret..self.horizontal(false, ctrl)
                };
                self.replace(range, "", false);
                return true;
            }
            _ => return false,
        };
        self.selection = Default::default();
        self.input.typing = None;
        self.input.drag = None;
        self.input.column = column;
        self.input.upstream = upstream;
        self.caret = at;
        if !shift && key != "a" {
            self.input.anchor = at;
        }
        true
    }
}

// GPUI assigns a shared wrap offset to the preceding row. Home and clicks
// on the next row need the other visual position of the same byte.
fn position(layout: &TextLayout, at: usize, upstream: bool) -> Option<Point<Pixels>> {
    let mut p = layout.position_for_index(at)?;
    if !upstream && p.x > layout.bounds().left() {
        let next = point(
            layout.bounds().left() - px(1.),
            p.y + layout.line_height() * 1.5,
        );
        if next.y < layout.bounds().bottom() && layout.index_for_position(next) == Err(at) {
            p.x = layout.bounds().left();
            p.y += layout.line_height();
        }
    }
    Some(p)
}

fn hit(layout: &TextLayout, text: &str, p: Point<Pixels>, nearest: bool) -> (usize, bool) {
    let result = layout.index_for_position(p);
    let raw = result
        .unwrap_or_else(std::convert::identity)
        .min(text.len());
    let end = repair_caret(text, raw);
    let at = if end == raw {
        end
    } else {
        previous_caret(text, end)
    };
    let next = next_caret(text, at);
    if nearest
        && result.is_ok()
        && next > at
        && let (Some(a), Some(b)) = (position(layout, at, false), position(layout, next, true))
        && p.x > (a.x + b.x) * 0.5
    {
        return (next, true);
    }
    (at, result.is_err() && p.x > layout.bounds().left())
}

use crate::Desktop;
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, div, prelude::*, rgb};

impl Chat {
    fn press(&mut self, e: &MouseDownEvent) {
        let clicks = if e.modifiers.shift { 1 } else { e.click_count };
        let (at, upstream) = self
            .input
            .layout
            .borrow()
            .as_ref()
            .map_or((0, false), |l| hit(l, &self.draft, e.position, clicks == 1));
        self.selection = Default::default();
        self.input.column = None;
        self.input.typing = None;
        self.input.upstream = upstream;
        let initial = if clicks >= 2 {
            unit(&self.draft, at, clicks >= 3)
        } else if e.modifiers.shift {
            self.input.anchor..self.input.anchor
        } else {
            at..at
        };
        self.input.anchor = initial.start;
        self.caret = if clicks >= 2 { initial.end } else { at };
        self.input.drag = Some(Drag {
            initial,
            clicks,
            pointer: e.position,
        });
    }

    fn drag(&mut self, mut p: Point<Pixels>) -> bool {
        let Some(drag) = &mut self.input.drag else {
            return false;
        };
        drag.pointer = p;
        let layout = self.input.layout.borrow();
        let Some(layout) = layout.as_ref() else {
            return false;
        };
        let view = self.editor.bounds();
        let half = layout.line_height() * 0.5;
        if p.y < view.top() + px(4.) {
            p.y = view.top() - half;
        } else if p.y > view.bottom() - px(4.) {
            p.y = view.bottom() + half;
        }
        let (at, upstream) = hit(layout, &self.draft, p, drag.clicks == 1);
        let range = if drag.clicks >= 2 {
            unit(&self.draft, at, drag.clicks >= 3)
        } else {
            at..at
        };
        let (anchor, caret) = if range.start < drag.initial.start {
            (drag.initial.end, range.start)
        } else {
            (drag.initial.start, range.end)
        };
        let changed =
            (anchor, caret, upstream) != (self.input.anchor, self.caret, self.input.upstream);
        self.input.anchor = anchor;
        self.caret = caret;
        self.input.upstream = upstream;
        changed
    }
}

impl Desktop {
    pub(super) fn draft_box(
        &self,
        style: shepr_layout::Style,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let t = &self.master.chat;
        let entity = cx.entity();
        let focus = self.focus.clone();
        let empty = t.draft.is_empty() && self.marked.is_empty();
        let preview = self.voice.preview(&t.id).filter(|_| empty);
        let selection = t.range();
        let composing = !self.marked.is_empty();
        let caret = if composing {
            selection.start + self.marked.len()
        } else {
            t.caret
        };
        let value = if let Some(words) = preview {
            words.to_owned()
        } else if empty && self.reviewing() {
            "Reply yes or no".to_owned()
        } else if empty {
            "Message the master...".to_owned()
        } else if composing {
            format!(
                "{}{}{}",
                &t.draft[..selection.start],
                self.marked,
                &t.draft[selection.end..]
            )
        } else {
            t.draft.clone()
        };
        // A trailing space gives GPUI a final row after a newline.
        let mut text = gpui::StyledText::new(if empty {
            value.clone()
        } else {
            format!("{value} ")
        });
        if !composing && !selection.is_empty() {
            text = text.with_highlights([(
                selection,
                gpui::HighlightStyle {
                    background_color: Some(rgb(0x355e89).into()),
                    ..Default::default()
                },
            )]);
        }
        let layout = text.layout().clone();
        let cache = Rc::clone(&t.input.layout);
        let upstream = t.input.upstream;
        let scroll = t.editor.clone();
        let showing_preview = preview.is_some();
        let pointer = t.input.drag.as_ref().map(|d| d.pointer);
        let up = |this: &mut Desktop,
                  _: &MouseUpEvent,
                  _: &mut gpui::Window,
                  cx: &mut Context<'_, Desktop>| {
            let chat = &mut this.master.chat;
            if chat.input.drag.take().is_some() {
                chat.primary(cx);
                cx.notify();
            }
        };
        div()
            .id(if showing_preview { "preview" } else { "draft" })
            .role(gpui::Role::TextInput)
            .aria_label("Message")
            .aria_value(value)
            .when_else(
                showing_preview,
                |d| {
                    d.overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start()
                },
                |d| d.track_scroll(&scroll).overflow_y_scroll(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    if this.marked.is_empty() {
                        this.master.chat.press(e);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(up))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    if this.marked.is_empty()
                        && let Some(text) = cx
                            .read_clipboard(gpui::ClipboardKind::Primary)
                            .and_then(|i| i.text())
                    {
                        let chat = &mut this.master.chat;
                        chat.press(e);
                        chat.deselect();
                        chat.insert(&text);
                        cx.notify();
                    }
                }),
            )
            .cursor(gpui::CursorStyle::IBeam)
            .relative()
            .flex_1()
            .min_w_0()
            .max_h(self.settings.ui(if self.reviewing() { 44. } else { 132. }))
            .when(empty, |d| d.text_color(rgb(style.muted)))
            .child(text)
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        cache.replace((!composing && !empty).then(|| layout.clone()));
                        let mut input = bounds;
                        if !showing_preview && let Some(pos) = position(&layout, caret, upstream) {
                            input =
                                gpui::Bounds::new(pos, gpui::size(px(2.), layout.line_height()));
                            window.paint_quad(gpui::fill(input, rgb(0x89d7ff)));
                            let view = scroll.bounds();
                            let dy = (view.top() - input.top()).max(px(0.))
                                - (input.bottom() - view.bottom()).max(px(0.));
                            let offset = scroll.offset();
                            let y = (offset.y + dy).clamp(-scroll.max_offset().y, px(0.));
                            if y != offset.y && view.size.height >= input.size.height {
                                scroll.set_offset(point(offset.x, y));
                                window.on_next_frame(|w, _| w.refresh());
                            } else if let Some(p) = pointer
                                && (p.y < view.top() + px(4.) || p.y > view.bottom() - px(4.))
                            {
                                let handle = entity.downgrade();
                                window.on_next_frame(move |_, cx| {
                                    let _result = handle.update(cx, |d, cx| {
                                        let chat = &mut d.master.chat;
                                        if chat
                                            .input
                                            .drag
                                            .as_ref()
                                            .is_some_and(|drag| drag.pointer == p)
                                            && chat.drag(p)
                                        {
                                            cx.notify();
                                        }
                                    });
                                });
                            }
                        }
                        let handle = entity.downgrade();
                        window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                            if phase.capture() && e.dragging() {
                                let _result = handle.update(cx, |d, cx| {
                                    if d.master.chat.drag(e.position) {
                                        cx.notify();
                                    }
                                });
                            }
                        });
                        window.handle_input(
                            &focus,
                            gpui::ElementInputHandler::new(input, entity),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master::{Conversation, State, tests::master};

    #[test]
    fn draft_paste_matches_the_terminal_editor() {
        let mut m = master();
        let mut tui = shepr_termio::text_editor::TextEditor::multiline();
        let input = "\tcode\r\n\t\tmore\rend\x00\x1b\u{7f}\u{9b}";
        tui.insert(input);
        m.paste(input);
        assert_eq!(m.chat.draft, "\tcode\n\t\tmore\nend");
        assert_eq!(m.chat.draft, tui.as_str());
        assert_eq!(m.chat.caret, m.chat.draft.len());
        m.chat.replace(0..4, "\x07", false);
        assert_eq!(m.chat.draft, tui.as_str());
        m.chat.replay(false);
        assert!(m.chat.draft.is_empty());
    }

    #[test]
    fn typing_paste_and_speech_have_separate_steps() {
        let mut m = master();
        m.commit("a");
        m.commit("b");
        m.paste("c");
        assert!(!m.speech("chat", None, "d"));
        for expected in ["abc", "ab", ""] {
            m.chat.replay(false);
            assert_eq!(m.chat.draft, expected);
        }
        m.chat.replay(true);
        assert_eq!(m.chat.draft, "ab");
        m.chat.edit("left", false, true);
        m.commit("ø");
        m.chat.replay(true);
        assert_eq!(m.chat.draft, "aø");
        m.chat.replay(false);
        assert_eq!(&m.chat.draft[m.chat.range()], "b");
        assert_eq!(m.chat.caret, 1);
    }

    #[test]
    fn word_motion_and_selection_use_complete_clusters_and_identifiers() {
        let mut t = Chat::default();
        let name = "bla\u{30a}_bær42";
        t.insert(&format!("{name}::øya  \u{1f469}\u{200d}\u{1f4bb}"));
        assert_eq!(unit(&t.draft, 1, false), 0..name.len());
        t.edit("backspace", true, false);
        assert_eq!(t.draft, format!("{name}::øya  "));
        t.edit("left", true, true);
        assert_eq!(&t.draft[t.range()], "øya  ");
        t.insert("a");
        t.edit("home", false, false);
        t.edit("right", true, true);
        assert_eq!(&t.draft[t.range()], name);
        t.edit("right", true, true);
        assert_eq!(&t.draft[t.range()], format!("{name}::"));
        t.edit("left", false, false);
        t.edit("delete", true, false);
        assert_eq!(t.draft, "::a");
    }

    #[test]
    fn empty_ime_commit_preserves_selection_and_composed_text_replaces_it() {
        let mut m = master();
        m.paste("blå");
        m.chat.edit("left", false, true);
        m.commit("");
        assert_eq!(&m.chat.draft[m.chat.range()], "å");
        m.commit("a\u{30a}");
        m.chat.edit("backspace", false, false);
        assert_eq!(m.chat.draft, "bl");
        m.chat.replay(false);
        m.chat.replay(false);
        assert_eq!(&m.chat.draft[m.chat.range()], "å");
    }

    #[test]
    fn oversized_paste_can_be_shortened_and_sent() {
        let mut m = master();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        m.tx = tx;
        m.paste(&"ø".repeat(8193));
        m.send();
        assert!(rx.try_recv().is_err());
        m.chat.edit("backspace", false, false);
        assert_eq!(m.chat.draft.len(), shepr_api::MAX_MASTER_ORDER_BYTES);
        m.send();
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn revision_is_part_of_history_and_sending_forgets_both_stacks() {
        let mut m = master();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        m.tx = tx;
        let show = |t: &mut Chat, revision| {
            t.end = revision;
            t.summary = Some(Conversation {
                id: "chat".into(),
                revision,
                state: State::Blocked,
            });
            t.painted_approval.set(Some(revision));
        };
        show(&mut m.chat, 3);
        m.paste("ja");
        m.chat.edit("a", true, false);
        m.chat.edit("delete", false, false);
        show(&mut m.chat, 4);
        m.chat.replay(false);
        m.send();
        assert!(rx.try_recv().is_err());
        m.chat.replay(true);
        m.commit("nei");
        m.send();
        assert!(rx.try_recv().is_ok());
        m.chat.replay(false);
        assert!(m.chat.draft.is_empty());
        let mut m = master();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        m.tx = tx;
        m.commit("order");
        m.paste(" later");
        m.chat.replay(false);
        m.send();
        assert!(rx.try_recv().is_ok());
        m.chat.replay(true);
        m.chat.replay(false);
        assert!(m.chat.draft.is_empty());
    }
}
