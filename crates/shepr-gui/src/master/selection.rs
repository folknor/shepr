//! Like Sheprd's GPUI chat selection, keep logical text separate from the
//! shaped layouts for this frame. Only painted rows register selection targets.
use crate::Desktop;
use gpui::{
    ClipboardItem, Context, Div, HighlightStyle, InteractiveText, MouseButton, Pixels, Point,
    StyledText, TextLayout, div, prelude::*, rgb,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

type Key = (usize, usize);
type Position = (Key, usize);
pub(super) type Runs = Vec<(Range<usize>, HighlightStyle)>;
pub(super) type Strikes = Vec<(Range<usize>, &'static str)>;
pub(super) type Links = Vec<(Range<usize>, shepr_chat::Link)>;

#[derive(Default)]
pub(crate) struct Selection {
    span: Option<(Position, Position)>,
    dragging: bool,
    pub text: String,
}

// Reserve inline space in the shaped string only. The button sticks
// to its label and has no bytes in the logical selection.
const SLOT: &str = "\u{a0}\u{a0}";

struct Target {
    key: Key,
    layout: TextLayout,
    strikes: Strikes,
    slots: Vec<usize>,
    visible: Option<Rc<std::cell::Cell<bool>>>,
    text: String,
    separator: &'static str,
}

#[derive(Default)]
pub(crate) struct Document {
    targets: Vec<Target>,
    accessible: bool,
}

impl Document {
    pub(super) fn new(accessible: bool) -> Self {
        Self {
            accessible,
            targets: Vec::new(),
        }
    }

    pub(super) fn text(
        &mut self,
        event: usize,
        text: String,
        runs: Runs,
        (mut links, strikes): (Links, Strikes),
        separator: &'static str,
        selection: &Selection,
    ) -> Div {
        let part = self
            .targets
            .last()
            .filter(|t| t.key.0 == event)
            .map_or(0, |t| t.key.1 + 1);
        let key = (event, part);
        let range = selection.range(key, &text);
        let mut runs = highlights(text.len(), runs, range);
        let mut display = String::new();
        let mut slots = Vec::new();
        let mut pos = 0;
        for (r, _) in &mut runs {
            let shift = links.partition_point(|(link, _)| link.end <= r.start) * SLOT.len();
            r.start += shift;
            r.end += shift;
        }
        for (r, _) in &mut links {
            let shift = slots.len() * SLOT.len();
            display.push_str(&text[pos..r.end]);
            pos = r.end;
            slots.push(display.len());
            display.push_str(SLOT);
            r.start += shift;
            r.end += shift;
        }
        display.push_str(&text[pos..]);
        let styled = StyledText::new(display).with_highlights(runs);
        let target = Target {
            key,
            layout: styled.layout().clone(),
            strikes,
            slots,
            visible: None,
            text,
            separator,
        };
        let body = div().min_w_0().cursor_text();
        if links.is_empty() {
            self.targets.push(target);
            return body.child(styled);
        }
        let labels = links
            .iter()
            .enumerate()
            .map(|(i, (r, link))| {
                let shift = i * SLOT.len();
                let label = self
                    .accessible
                    .then(|| target.text[r.start - shift..r.end - shift].to_owned());
                (r.clone(), label, link.target.clone())
            })
            .collect();
        let nodes = link_nodes(key, styled.layout().clone(), labels);
        self.targets.push(target);
        links.retain(|(_, link)| link.web);
        let ranges = links.iter().map(|(r, _)| r.clone()).collect();
        let destinations: Vec<_> = links.iter().map(|(_, l)| l.target.clone()).collect();
        body.relative()
            .child(
                InteractiveText::new(("link", self.targets.len()), styled)
                    .on_click(ranges, move |i, _, cx| {
                        if let Some(url) = destinations.get(i) {
                            cx.open_url(url);
                        }
                    })
                    .tooltip(move |i, _, cx| {
                        let (_, link) = links.iter().find(|(r, _)| r.contains(&i))?;
                        Some(cx.new(|_| crate::sidebar::Hint(link.target.clone())).into())
                    }),
            )
            .child(nodes)
    }

    pub(super) fn plain(&mut self, event: usize, text: String, selection: &Selection) -> Div {
        self.text(event, text, vec![], Default::default(), "\n", selection)
    }

    pub(super) fn code(&mut self, event: usize, code: &str, selection: &Selection) -> Div {
        // The newline before the closing fence terminates the final line.
        // Shape only visible lines, but keep the terminator for copying.
        let visible = code.strip_suffix('\n').unwrap_or(code);
        let body = self.plain(event, visible.to_owned(), selection);
        if let Some(target) = self.targets.last_mut() {
            target.text.push_str(&code[visible.len()..]);
        }
        body
    }

    pub(super) fn fixed_lines(
        &mut self,
        height: Pixels,
        build: impl FnOnce(&mut Self) -> Div,
    ) -> Div {
        // Preserve logical text for copying. Only shape the part of a
        // fixed-height code block or table that touches the viewport.
        let first = self.targets.len();
        let body = build(self);
        let visible = Rc::new(std::cell::Cell::new(false));
        for target in &mut self.targets[first..] {
            target.visible = Some(Rc::clone(&visible));
        }
        div().w_full().h(height).flex_none().child(
            gpui::canvas(
                move |bounds, window, cx| {
                    if !window.content_mask().bounds.intersects(&bounds) {
                        return None;
                    }
                    visible.set(true);
                    let mut child = body.into_any_element();
                    child.prepaint_as_root(
                        bounds.origin,
                        bounds.size.map(gpui::AvailableSpace::Definite),
                        window,
                        cx,
                    );
                    Some(child)
                },
                |_, child, window, cx| {
                    if let Some(mut child) = child {
                        child.paint(window, cx);
                    }
                },
            )
            .size_full(),
        )
    }

    fn nearest(&self, p: Point<Pixels>) -> Option<&Target> {
        self.targets
            .iter()
            .filter(|t| t.visible.as_ref().is_none_or(|v| v.get()))
            .min_by(|a, b| {
                let distance = |t: &Target| {
                    let r = t.layout.bounds();
                    let dx = p.x - p.x.clamp(r.left(), r.right());
                    let dy = p.y - p.y.clamp(r.top(), r.bottom());
                    f32::from(dx).hypot(f32::from(dy))
                };
                distance(a).total_cmp(&distance(b))
            })
    }

    pub(super) fn register(self, frame: Rc<RefCell<Document>>) -> impl IntoElement {
        // GPUI measures overdraw and may visit rows in reverse. Only paint
        // runs once per visible row in document order.
        gpui::canvas(
            |_, _, _| (),
            move |_, (), _, _| {
                frame.borrow_mut().targets.extend(self.targets);
            },
        )
        .absolute()
    }

    pub(super) fn bind(
        doc: Rc<RefCell<Self>>,
        root: gpui::Stateful<Div>,
        cx: &Context<'_, Desktop>,
    ) -> gpui::Stateful<Div> {
        let down = Rc::clone(&doc);
        let up = |this: &mut Desktop,
                  _: &gpui::MouseUpEvent,
                  _: &mut gpui::Window,
                  cx: &mut Context<'_, Desktop>| {
            let selection = &mut this.master.chat.selection;
            if std::mem::take(&mut selection.dragging) && !selection.text.is_empty() {
                cx.write_clipboard(
                    gpui::ClipboardKind::Primary,
                    ClipboardItem::new_string(selection.text.clone()),
                );
            }
        };
        root.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                this.master.chat.deselect();
                let s = &mut this.master.chat.selection;
                let down = down.borrow();
                *s = Selection::default();
                if let Some(t) = down.nearest(e.position)
                    && t.layout.bounds().contains(&e.position)
                {
                    let range = if e.click_count >= 2 {
                        let i = t
                            .layout
                            .index_for_position(e.position)
                            .unwrap_or_else(|i| i);
                        let at = super::editor::grapheme_start(&t.text, t.logical(i));
                        super::editor::unit(&t.text, at, e.click_count >= 3)
                    } else {
                        let i = t.caret(e.position);
                        i..i
                    };
                    s.set((t.key, range.start), (t.key, range.end), &down.targets);
                    s.dragging = true;
                }
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, cx| {
            let s = &this.master.chat.selection;
            let doc = doc.borrow();
            if s.dragging
                && e.pressed_button == Some(MouseButton::Left)
                && let Some((anchor, _)) = s.span
                && let Some(t) = doc.nearest(e.position)
            {
                let end = (t.key, t.caret(e.position));
                // A painted event registers all its parts together.
                if (anchor.0).0 == (end.0).0 {
                    this.master.chat.selection.set(anchor, end, &doc.targets);
                    cx.notify();
                    return;
                }
                let mut selection = Selection::default();
                selection.set_rows(anchor, end, |row| {
                    let chat = &this.master.chat;
                    if row > chat.end || (row < chat.end && chat.event(row).is_none()) {
                        return None;
                    }
                    // Use the same parts and separators as paint, including
                    // hidden code terminators and expanded reports.
                    let mut logical = Document::default();
                    drop(this.message_row(row, &mut logical, cx));
                    Some(logical.targets)
                });
                this.master.chat.selection = selection;
                cx.notify();
            }
        }))
        .on_mouse_up(MouseButton::Left, cx.listener(up))
        .on_mouse_up_out(MouseButton::Left, cx.listener(up))
    }
}

fn link_nodes(
    (event, part): Key,
    layout: TextLayout,
    labels: Vec<(Range<usize>, Option<String>, String)>,
) -> impl IntoElement {
    gpui::canvas(
        move |_, window, cx| {
            let mut nodes = Vec::new();
            // InteractiveText owns clicks and selection. Give each link
            // its own hit location on the first line of its label.
            for (range, label, url) in labels {
                let Some(start) = layout.position_for_index(range.start) else {
                    continue;
                };
                let Some(end) = layout.position_for_index(range.end) else {
                    continue;
                };
                let mut button = div()
                    .id(format!("copy-link-{event}-{part}-{}", range.start))
                    .role(gpui::Role::Button)
                    .aria_label(format!("Copy link {url}"))
                    .cursor_pointer()
                    .w(gpui::px(16.))
                    .h(layout.line_height())
                    .flex()
                    .justify_center()
                    .items_center()
                    .opacity(0.7)
                    .hover(|d| d.opacity(1.))
                    .child(
                        div()
                            .size(gpui::px(9.))
                            .border_1()
                            .border_color(rgb(0xa6bfd9))
                            .child(
                                div()
                                    .ml(gpui::px(2.))
                                    .mt(gpui::px(2.))
                                    .size(gpui::px(9.))
                                    .border_1()
                                    .border_color(rgb(0xa6bfd9))
                                    .bg(rgb(0x111820)),
                            ),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(url.clone()),
                        );
                    })
                    .into_any_element();
                button.prepaint_as_root(
                    end,
                    layout.bounds().size.map(gpui::AvailableSpace::Definite),
                    window,
                    cx,
                );
                nodes.push(button);
                let Some(label) = label else { continue };
                let right = if start.y == end.y {
                    end.x
                } else {
                    layout.bounds().right()
                };
                if right <= start.x {
                    continue;
                }
                let mut node = div()
                    .id(format!("link-{event}-{part}-{}", range.start))
                    .role(gpui::Role::Link)
                    .aria_label(label)
                    .w(right - start.x)
                    .h(layout.line_height())
                    .into_any_element();
                node.prepaint_as_root(
                    start,
                    layout.bounds().size.map(gpui::AvailableSpace::Definite),
                    window,
                    cx,
                );
                nodes.push(node);
            }
            nodes
        },
        |_, nodes, window, cx| {
            for mut node in nodes {
                node.paint(window, cx);
            }
        },
    )
    .absolute()
    .size_full()
}

impl Target {
    fn logical(&self, index: usize) -> usize {
        let count = self.slots.partition_point(|&start| start < index);
        if count == 0 {
            return index;
        }
        index.max(self.slots[count - 1] + SLOT.len()) - count * SLOT.len()
    }

    fn caret(&self, p: Point<Pixels>) -> usize {
        let mut origin = self.layout.bounds().origin;
        if p.y < origin.y {
            return 0;
        }
        let mut offset = 0;
        let height = self.layout.line_height();
        for line in self.layout.line_layouts() {
            let end = origin.y + line.size(height).height;
            if p.y < end {
                let i = line
                    .closest_index_for_position(p - origin, height)
                    .unwrap_or_else(|i| i);
                return super::editor::grapheme_start(&self.text, self.logical(offset + i));
            }
            offset += line.len() + 1;
            origin.y = end;
        }
        self.text.len()
    }
}

impl Selection {
    fn range(&self, key: Key, text: &str) -> Range<usize> {
        let Some((a, b)) = self.span else {
            return 0..0;
        };
        let (start, end) = (a.min(b), a.max(b));
        if key < start.0 || key > end.0 {
            return 0..0;
        }
        let from = if key == start.0 { start.1 } else { 0 };
        let to = if key == end.0 { end.1 } else { text.len() };
        text.floor_char_boundary(from)..text.floor_char_boundary(to)
    }
    fn set_rows(
        &mut self,
        a: Position,
        b: Position,
        mut row: impl FnMut(usize) -> Option<Vec<Target>>,
    ) {
        self.span = Some((a, b));
        self.dragging = true;
        self.text.clear();
        let mut prev = None;
        let (first, last) = (a.0.min(b.0), a.0.max(b.0));
        for event in first.0..=last.0 {
            let Some(targets) = row(event) else {
                *self = Self::default();
                return;
            };
            for (key, offset) in [a, b] {
                if key.0 == event
                    && targets
                        .get(key.1)
                        .is_none_or(|t| !t.text.is_char_boundary(offset))
                {
                    *self = Self::default();
                    return;
                }
            }
            self.append(&targets, &mut prev);
        }
    }

    fn set(&mut self, a: Position, b: Position, targets: &[Target]) {
        self.span = Some((a, b));
        self.text.clear();
        self.append(targets, &mut None);
    }

    fn append(&mut self, targets: &[Target], prev: &mut Option<usize>) {
        for t in targets {
            let r = self.range(t.key, &t.text);
            if !r.is_empty() {
                if let Some(event) = *prev {
                    self.text.push_str(if event == t.key.0 {
                        t.separator
                    } else {
                        "\n\n"
                    });
                }
                // Preserve the delimiters formerly visible in the reply
                // when copying a whole strike, including mixed styles.
                let mut start = r.start;
                for (span, marker) in &t.strikes {
                    if start <= span.start && span.end <= r.end {
                        self.text.push_str(&t.text[start..span.start]);
                        self.text.push_str(marker);
                        self.text.push_str(&t.text[span.clone()]);
                        self.text.push_str(marker);
                        start = span.end;
                    }
                }
                self.text.push_str(&t.text[start..r.end]);
                *prev = Some(t.key.0);
            }
        }
    }
}

fn highlights(len: usize, mut runs: Runs, selected: Range<usize>) -> Runs {
    if selected.is_empty() {
        return runs;
    }
    let mut out = Vec::new();
    let mut pos = 0;
    runs.push((len..len, HighlightStyle::default()));
    for (r, style) in runs {
        for (range, mut style) in [
            (pos..r.start, HighlightStyle::default()),
            (r.clone(), style),
        ] {
            if range.is_empty() {
                continue;
            }
            let a = selected.start.clamp(range.start, range.end);
            let b = selected.end.clamp(range.start, range.end);
            if range.start < a {
                out.push((range.start..a, style));
            }
            if b < range.end && b == a {
                out.push((b..range.end, style));
            }
            if a < b {
                let original = style;
                style.background_color = Some(rgb(0x355e89).into());
                out.push((a..b, style));
                if b < range.end {
                    out.push((b..range.end, original));
                }
            }
        }
        pos = r.end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_and_line_use_written_boundaries() {
        use super::super::editor::{grapheme_start, unit};
        for cluster in ["a\u{301}", "\u{1f468}\u{200d}\u{1f469}"] {
            assert_eq!(grapheme_start(cluster, cluster.len() - 1), 0);
            assert_eq!(unit(cluster, 0, false), 0..cluster.len());
        }
        let text = "one\nblå himmel\nend";
        assert_eq!(&text[unit(text, 6, false)], "blå");
        assert_eq!(&text[unit(text, 6, true)], "blå himmel\n");
    }
    #[test]
    fn markdown_keeps_strike_markers_and_code_terminator_for_copy() {
        let mut doc = Document::default();
        let mut s = Selection::default();
        let answer = super::super::markdown::parse("~~blå~~ and ~~green~~\n\n```\nlast\n\n```");
        drop(super::super::markdown::answer(
            &crate::settings::Settings::test_new(),
            &answer,
            0,
            &mut doc,
            0,
            &s,
        ));
        assert_eq!(doc.targets[0].text, "blå and green");
        s.set(((0, 0), 0), ((0, 1), 6), &doc.targets);
        assert_eq!(s.text, "~~blå~~ and ~~green~~\nlast\n\n");
        s.set(((0, 0), 1), ((0, 0), 4), &doc.targets);
        assert_eq!(s.text, "lå");
    }

    #[test]
    fn link_buttons_do_not_enter_selections() {
        let mut doc = Document::default();
        let mut s = Selection::default();
        let answer = super::super::markdown::parse("[blå](file:///a) and https://example.org end");
        drop(super::super::markdown::answer(
            &crate::settings::Settings::test_new(),
            &answer,
            0,
            &mut doc,
            0,
            &s,
        ));
        let target = &doc.targets[0];
        assert_eq!(target.slots.len(), 2);
        let end = target.logical(target.text.len() + SLOT.len() * 2);
        s.set(((0, 0), 0), ((0, 0), end), &doc.targets);
        assert_eq!(s.text, "blå and https://example.org end");
    }

    #[test]
    fn drag_across_unpainted_rows_requires_complete_history() {
        let mut s = Selection::default();
        let anchor = ((2, 0), 1);
        let end = ((4, 0), 1);
        let row = |i: usize| {
            let mut doc = Document::default();
            drop(doc.plain(i, format!("r{i}"), &Selection::default()));
            Some(doc.targets)
        };
        s.set_rows(anchor, end, row);
        assert_eq!(s.text, "2\n\nr3\n\nr");
        s.set_rows(end, anchor, |i| if i == 3 { None } else { row(i) });
        assert!(s.text.is_empty());
        assert!(s.span.is_none());
    }

    #[test]
    fn reverse_drag_uses_event_keys_and_written_separators() {
        let mut s = Selection::default();
        let mut doc = Document::default();
        for (id, text) in [(4, "short"), (4, "second"), (5, "a reply")] {
            drop(doc.plain(id, text.into(), &s));
        }
        s.set(((5, 0), 3), ((4, 0), 2), &doc.targets);
        assert_eq!(s.text, "ort\nsecond\n\na r");
        assert_eq!(s.range((5, 0), "a reply in progress"), 0..3);
        assert_eq!(s.range((6, 0), "new"), 0..0);
    }
}
