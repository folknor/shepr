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
pub(super) type Links = Vec<(Range<usize>, String)>;

#[derive(Default)]
pub(super) struct Selection {
    span: Option<(Position, Position)>,
    dragging: bool,
    pub text: String,
}

struct Target {
    key: Key,
    layout: TextLayout,
    visible: Option<Rc<std::cell::Cell<bool>>>,
    text: String,
    separator: &'static str,
}

#[derive(Default)]
pub(super) struct Document {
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
        links: Links,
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
        let styled =
            StyledText::new(text.clone()).with_highlights(highlights(text.len(), runs, range));
        let target = Target {
            key,
            layout: styled.layout().clone(),
            visible: None,
            text,
            separator,
        };
        let body = div().min_w_0().cursor_text();
        if links.is_empty() {
            self.targets.push(target);
            return body.child(styled);
        }
        let nodes = self.accessible.then(|| {
            let labels = links
                .iter()
                .map(|(r, _)| (r.clone(), target.text[r.clone()].to_owned()))
                .collect();
            link_nodes(key, styled.layout().clone(), labels)
        });
        self.targets.push(target);
        let ranges = links.iter().map(|(r, _)| r.clone()).collect();
        let destinations: Vec<_> = links.iter().map(|(_, url)| url.clone()).collect();
        body.relative()
            .child(
                InteractiveText::new(("link", self.targets.len()), styled)
                    .on_click(ranges, move |i, _, cx| {
                        if let Some(url) = destinations.get(i) {
                            cx.open_url(url);
                        }
                    })
                    .tooltip(move |i, _, cx| {
                        let (_, url) = links.iter().find(|(r, _)| r.contains(&i))?;
                        Some(cx.new(|_| crate::sidebar::Hint(url.clone())).into())
                    }),
            )
            .children(nodes)
    }

    pub(super) fn plain(&mut self, event: usize, text: String, selection: &Selection) -> Div {
        self.text(event, text, vec![], vec![], "\n", selection)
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
                cx.write_to_primary(ClipboardItem::new_string(selection.text.clone()));
            }
        };
        root.on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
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
                        unit(&t.text, i, e.click_count >= 3)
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
            let s = &mut this.master.chat.selection;
            let doc = doc.borrow();
            if s.dragging
                && e.pressed_button == Some(MouseButton::Left)
                && let Some((anchor, _)) = s.span
                && let Some(t) = doc.nearest(e.position)
            {
                s.set(anchor, (t.key, t.caret(e.position)), &doc.targets);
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
    labels: Vec<(Range<usize>, String)>,
) -> impl IntoElement {
    gpui::canvas(
        move |_, window, cx| {
            let mut nodes = Vec::new();
            // InteractiveText owns clicks and selection. Give each link
            // its own hit location on the first line of its label.
            for (range, label) in labels {
                let Some(start) = layout.position_for_index(range.start) else {
                    continue;
                };
                let Some(end) = layout.position_for_index(range.end) else {
                    continue;
                };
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
                return (offset + i).min(self.text.len());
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
    fn set(&mut self, a: Position, b: Position, targets: &[Target]) {
        self.span = Some((a, b));
        self.text.clear();
        let mut prev = None;
        for t in targets {
            let r = self.range(t.key, &t.text);
            if !r.is_empty() {
                if let Some(event) = prev {
                    self.text.push_str(if event == t.key.0 {
                        t.separator
                    } else {
                        "\n\n"
                    });
                }
                self.text.push_str(&t.text[r]);
                prev = Some(t.key.0);
            }
        }
    }
}

fn unit(text: &str, i: usize, line: bool) -> Range<usize> {
    let i = text.floor_char_boundary(i);
    let class = |c: char| {
        if line {
            u8::from(c == '\n')
        } else if c.is_alphanumeric() || c == '_' {
            0
        } else if c.is_whitespace() {
            1
        } else {
            2
        }
    };
    let Some(ch) = text[i..].chars().next() else {
        return i..i;
    };
    let other = |c: char| class(c) != class(ch);
    let start = text[..i]
        .rmatch_indices(other)
        .next()
        .map_or(0, |(p, c)| p + c.len());
    let end = i + text[i..].find(other).unwrap_or(text.len() - i);
    start..end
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
        let text = "one\nblå himmel\nend";
        assert_eq!(&text[unit(text, 6, false)], "blå");
        assert_eq!(&text[unit(text, 6, true)], "blå himmel");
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
