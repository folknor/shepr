//! Turn positions and the expanding ticks follow t3code's TimelineMinimap (MIT).
//! Both controls read the GPUI list after it has measured this frame.
use super::{Desktop, Navigation};
use gpui::{
    Bounds, Context, ListOffset, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, canvas,
    div, fill, point, prelude::*, px, rgb, size,
};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Turns,
    Thumb(Pixels),
}

#[derive(Default)]
pub(super) struct Rail {
    drag: Option<Drag>,
    hover: Option<usize>,
    near: bool,
    shown: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Scale {
    top: Pixels,
    height: Pixels,
    last: usize,
}

impl Scale {
    fn new(bounds: Bounds<Pixels>, count: usize) -> Option<Self> {
        if count < 2 || bounds.size.width < px(920.) || bounds.size.height < px(100.) {
            return None;
        }
        let last = count - 1;
        let height = (bounds.size.height - px(64.)).min(px(8. * last as f32));
        Some(Self {
            top: bounds.center().y - height * 0.5,
            height,
            last,
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "rounded fraction is clamped to the turn range"
    )]
    fn index(self, y: Pixels) -> usize {
        (((y - self.top) / self.height).clamp(0., 1.) * self.last as f32).round() as usize
    }

    fn y(self, index: usize) -> Pixels {
        self.top + self.height * (index as f32 / self.last as f32)
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "positive viewport height in five pixel steps"
    )]
    fn marks(self) -> Self {
        Self {
            last: self.last.min((self.height / px(5.)).floor() as usize),
            ..self
        }
    }
}

struct Thumb {
    top: Pixels,
    height: Pixels,
    travel: Pixels,
    max: Pixels,
}

fn preview(text: &str) -> String {
    text.chars()
        .take(crate::limits::MASTER_PREVIEW_CHARS)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl super::Chat {
    // The final reply can be arbitrarily far from the question. Stop at
    // the first gap from the end: an earlier answer could be superseded.
    // Hover never walks the whole turn over the connection.
    fn reply_preview(&self, rows: std::ops::Range<usize>) -> String {
        use super::Event;
        for row in rows.rev() {
            match self.event(row) {
                Some(Event::Answer { text }) => {
                    return self
                        .answers
                        .borrow_mut()
                        .entry(row)
                        .or_insert_with(|| super::super::markdown::parse(text))
                        .preview();
                }
                Some(Event::Notice { text } | Event::DeployResult { text }) => {
                    return preview(text);
                }
                Some(_) => {}
                None if self.nav.failed.contains_key(&row) => return self.nav.missing(row),
                None => return "Reply preview not loaded".into(),
            }
        }
        String::new()
    }
}

impl Navigation {
    pub(super) fn preview_row(&self) -> Option<usize> {
        self.turns.get(self.rail.hover?).copied()
    }

    fn thumb(&self) -> Option<Thumb> {
        let bounds = self.list.viewport_bounds();
        let max = self.list.max_offset_for_scrollbar().y;
        let track = bounds.size.height;
        if max <= px(1.) || track <= px(32.) {
            return None;
        }
        let height = (track * (track / (track + max))).max(px(28.));
        let travel = track - height;
        let progress = -self.list.scroll_px_offset_for_scrollbar().y / max;
        Some(Thumb {
            top: bounds.top() + travel * progress.clamp(0., 1.),
            height,
            travel,
            max,
        })
    }

    fn scale(&self) -> Option<Scale> {
        Scale::new(self.list.viewport_bounds(), self.turns.len())
    }

    fn visible(&self) -> (usize, usize) {
        let top = self.list.logical_scroll_top().item_ix;
        let mut last = top;
        let bottom = self.list.viewport_bounds().bottom();
        while last + 1 < self.list.item_count()
            && self
                .list
                .bounds_for_item(last + 1)
                .is_some_and(|b| b.top() < bottom)
        {
            last += 1;
        }
        let turn = |row| self.turns.partition_point(|t| *t <= row).saturating_sub(1);
        (turn(top), turn(last))
    }

    pub(in crate::master) fn jump(&self, row: usize) {
        self.list.scroll_to(ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        });
    }

    fn release(&mut self) {
        if let Some(Drag::Thumb(_)) = self.rail.drag.take() {
            self.list.scrollbar_drag_ended();
        }
    }

    fn pointer(&mut self, pos: Point<Pixels>, press: bool) -> bool {
        let bounds = self.list.viewport_bounds();
        let inside = bounds.contains(&pos);
        let near = inside && pos.x >= bounds.right() - px(18.);
        let scale = self.scale();
        let hit = inside
            && pos.x < bounds.left() + px(36.)
            && scale.is_some_and(|s| pos.y >= s.top - px(6.) && pos.y <= s.top + s.height + px(6.));
        if press {
            if hit {
                self.rail.drag = Some(Drag::Turns);
            } else if near && let Some(thumb) = self.thumb() {
                let offset = pos.y - thumb.top;
                let grab = if (px(0.)..=thumb.height).contains(&offset) {
                    offset
                } else {
                    thumb.height * 0.5
                };
                self.list.scrollbar_drag_started();
                self.rail.drag = Some(Drag::Thumb(grab));
            }
        }
        let hover = scale
            .filter(|_| hit || matches!(self.rail.drag, Some(Drag::Turns)))
            .map(|s| s.index(pos.y));
        let changed = self.rail.hover != hover || self.rail.near != near;
        self.rail.hover = hover;
        self.rail.near = near;
        match self.rail.drag {
            Some(Drag::Turns) => {
                if let Some(i) = hover {
                    self.jump(self.turns[i]);
                }
            }
            Some(Drag::Thumb(grab)) => {
                if let Some(t) = self.thumb() {
                    let progress = ((pos.y - bounds.top() - grab) / t.travel).clamp(0., 1.);
                    self.list
                        .set_offset_from_scrollbar(point(px(0.), -t.max * progress));
                }
            }
            None => return changed,
        }
        true
    }

    pub(super) fn flash(&mut self, cx: &mut Context<'_, Desktop>) {
        if self.rail.shown.replace(Instant::now()).is_some() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(crate::limits::BLINK_STEP)
                    .await;
                let Ok(true) = this.update(cx, |d, cx| {
                    let rail = &mut d.master.chat.nav.rail;
                    if rail
                        .shown
                        .is_some_and(|at| at.elapsed() < crate::limits::MASTER_BAR_VISIBLE)
                    {
                        return true;
                    }
                    rail.shown = None;
                    cx.notify();
                    false
                }) else {
                    break;
                };
            }
        })
        .detach();
    }

    fn paint(&self, window: &mut gpui::Window, accent: u32) {
        let bounds = self.list.viewport_bounds();
        if let Some(scale) = self.scale() {
            let marks = scale.marks();
            let mark = |i| marks.index(scale.y(i));
            let active = self.rail.hover.map(mark);
            let (first, last) = self.visible();
            let visible = mark(first)..=mark(last);
            for i in 0..=marks.last {
                let distance = active.map_or(usize::MAX, |a| a.abs_diff(i));
                let width = match distance {
                    0 => 24.,
                    1 => 16.,
                    2 => 10.,
                    _ => 8.,
                };
                let color = if visible.contains(&i) {
                    rgb(accent)
                } else if distance == 0 {
                    rgb(0xd4e4f5)
                } else {
                    rgb(0x415064)
                };
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(bounds.left() + px(8.), marks.y(i) - px(1.)),
                            size(px(width), px(2.)),
                        ),
                        color,
                    )
                    .corner_radii(px(1.)),
                );
            }
        }
        let near = self.rail.near || self.list.is_scrollbar_dragging();
        if (near || self.rail.shown.is_some())
            && let Some(t) = self.thumb()
        {
            let width = px(if near { 7. } else { 4. });
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(bounds.right() - width - px(3.), t.top),
                        size(width, t.height),
                    ),
                    rgb(0x9eb6cf).opacity(if near { 0.85 } else { 0.55 }),
                )
                .corner_radii(px(4.)),
            );
        }
    }

    pub(super) fn overlay(
        &self,
        chat: &super::Chat,
        settings: &crate::settings::Settings,
        accessible: bool,
        cx: &Context<'_, Desktop>,
    ) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let mut layer = div().absolute().top_0().left_0().size_full().child(
            canvas(
                |_, _, _| (),
                move |_, (), window, cx| {
                    let _result = view.read_with(cx, |d, _| {
                        let nav = &d.master.chat.nav;
                        if nav.width.get() != nav.list.viewport_bounds().size.width {
                            window.on_next_frame(|w, _| w.refresh());
                        }
                        nav.paint(window, d.accent());
                    });
                    let handle = view.clone();
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let _result = handle.update(cx, |d, cx| {
                            let nav = &mut d.master.chat.nav;
                            let dragging = nav.rail.drag.is_some();
                            if !e.dragging() {
                                nav.release();
                            }
                            if (!e.dragging() || dragging) && nav.pointer(e.position, false)
                                || dragging
                            {
                                cx.notify();
                            }
                        });
                    });
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase.capture() && e.button == MouseButton::Left {
                            let _result = view.update(cx, |d, cx| {
                                let nav = &mut d.master.chat.nav;
                                if nav.rail.drag.is_some() {
                                    nav.release();
                                    nav.pointer(e.position, false);
                                    cx.notify();
                                }
                            });
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        );
        if accessible && let Some(scale) = self.scale() {
            let marks = scale.marks();
            let top = self.list.viewport_bounds().top();
            for i in 0..=marks.last {
                let turn = scale.index(marks.y(i));
                let row = self.turns[turn];
                let label = match chat.event(row) {
                    Some(super::Event::Owner { text }) => format!(
                        "Message {}  {}",
                        turn + 1,
                        text.chars()
                            .take(crate::limits::MASTER_PREVIEW_CHARS)
                            .collect::<String>()
                    ),
                    _ => format!("Message {}", turn + 1),
                };
                layer = layer.child(
                    div()
                        .id(("turn", row))
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .absolute()
                        .left(px(8.))
                        .top(marks.y(i) - top - px(2.))
                        .w(px(16.))
                        .h(px(4.)),
                );
            }
        }
        if let Some(scale) = self.scale()
            && let Some(i) = self.rail.hover
            && let Some(&row) = self.turns.get(i)
        {
            let date = chat
                .time(row)
                .map_or_else(|| format!("Message {}", i + 1), |when| chat.zone.full(when));
            let question = if let Some(super::Event::Owner { text }) = chat.event(row) {
                preview(text)
            } else {
                self.missing(row)
            };
            let end = self.turns.get(i + 1).copied().unwrap_or(chat.end);
            let reply = chat.reply_preview(row + 1..end);
            let bounds = self.list.viewport_bounds();
            let top =
                (scale.y(i) - bounds.top() - px(40.)).clamp(px(0.), bounds.size.height - px(96.));
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(40.))
                    .top(top)
                    .w(px(380.))
                    .bg(rgb(0x233242))
                    .rounded_lg()
                    .shadow_lg()
                    .p_3()
                    .text_size(settings.ui(13.))
                    .line_height(settings.ui(18.))
                    .child(div().text_color(rgb(0x9eb6cf)).child(date))
                    .child(div().truncate().child(question))
                    .child(div().truncate().text_color(rgb(0xb4c7d9)).child(reply)),
            );
        }
        layer
    }

    pub(super) fn press(&mut self, position: Point<Pixels>) -> bool {
        self.pointer(position, true);
        self.rail.drag.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_turn_uses_the_tail_and_never_skips_a_gap() {
        use super::super::{Chat, Event};
        let mut chat = Chat {
            end: 100,
            events: vec![Event::Notice {
                text: "done".into(),
            }],
            ..Chat::default()
        };
        assert_eq!(chat.reply_preview(1..100), "done");
        assert_eq!(chat.reply_preview(1..99), "Reply preview not loaded");
        chat.events = vec![Event::Continued];
        assert_eq!(chat.reply_preview(99..100), "");
        assert_eq!(chat.reply_preview(1..100), "Reply preview not loaded");
    }

    #[test]
    fn dense_turns_share_ticks_but_keep_their_positions() {
        let bounds = Bounds::new(point(px(100.), px(22.)), size(px(1000.), px(564.)));
        let scale = Scale::new(bounds, 5001).expect("wide chat");
        assert_eq!(scale.marks().last, 100);
        for i in 0..=5000 {
            assert_eq!(scale.index(scale.y(i)), i);
        }
        assert_eq!(scale.index(px(-1.)), 0);
        assert_eq!(scale.index(px(900.)), 5000);
        assert!(Scale::new(bounds, 1).is_none());
        assert!(Scale::new(Bounds::new(bounds.origin, size(px(840.), px(564.))), 2).is_none());
    }
}
