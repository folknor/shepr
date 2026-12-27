use crate::Desktop;
use gpui::{
    Bounds, ClipboardItem, Context, Div, Pixels, canvas, div, point, prelude::*, px, rgb, size,
};

impl Desktop {
    pub(super) fn microphone_menu(&self, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        let mut inputs = div();
        if let Some(choices) = &v.picker {
            if choices.is_empty() {
                inputs = inputs.child("Looking for microphones...");
            } else if choices.len() == 1 {
                inputs = inputs.child("No named inputs found. Check PipeWire and ALSA.");
            }
            for (index, device) in choices.iter().enumerate() {
                let selected = v.device.pcm == device.pcm;
                let choice = device.clone();
                inputs = inputs.child(
                    div()
                        .id(("input", index))
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .when(selected, |row| row.bg(rgb(0x334155)))
                        .hover(|row| row.bg(rgb(0x475569)))
                        .child(div().child(device.label.clone()))
                        .when(device.pcm.starts_with("pipewire:"), |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0xaec2d5))
                                    .child(device.pcm.clone()),
                            )
                        })
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.voice.device = choice.clone();
                            d.voice.dismiss();
                            cx.notify();
                        })),
                );
            }
        }

        div()
            .absolute()
            .top_0()
            .right_0()
            .w(px(420.))
            .max_w_full()
            .child(
                div()
                    .id("microphones")
                    .occlude()
                    .max_h(self.live.viewport.height * 0.8)
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .bg(rgb(0x182331))
                    .text_color(rgb(0xe5edf5))
                    .text_size(px(14.))
                    .line_height(px(21.))
                    .p_2()
                    .child(
                        div()
                            .id("close-picker")
                            .cursor_pointer()
                            .p_1()
                            .text_color(rgb(0x83cfed))
                            .child("Choose a microphone     Close [Esc]")
                            .on_click(cx.listener(|d, _, _, cx| d.microphones(cx))),
                    )
                    .child(inputs),
            )
    }

    pub(crate) fn voice_bar(&self, width: Pixels, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        if let Some(r) = &v.recording {
            return self.listening(r, width, cx);
        }
        let idle = v.idle();
        let small = width < px(680.);
        let tiny = width < px(340.);
        let color = 0xffcc80;
        let button = |id: &'static str| {
            div()
                .id(id)
                .flex_none()
                .cursor_pointer()
                .px(px(if small { 4. } else { 8. }))
                .rounded_sm()
                .hover(|s| s.bg(rgb(0x35485c)).text_color(rgb(0xffffff)))
        };
        let mut bar = div()
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .text_color(rgb(0xb3c6dc))
            .text_size(px(12.))
            .line_height(px(20.));
        let mut second_line = None;
        if let Some(result) = v.saved.last() {
            let (label, body) = match &result.problem {
                Some(error) => ("Error", format!("{error}  {}", result.text)),
                None => ("Review draft", result.text.clone()),
            };
            let message = div()
                .id("voice-text")
                .overflow_y_scroll()
                .overflow_x_scroll()
                .track_scroll(&v.scroll)
                .text_color(rgb(0xf2f5fb))
                .child(body);
            bar = bar.border_l_2().border_color(rgb(color)).child(
                div()
                    .when(small, |d| d.flex_1().min_w_0())
                    .max_w(px(240.))
                    .truncate()
                    .px_1()
                    .text_color(rgb(color))
                    .child(label.to_owned()),
            );
            if small {
                second_line = Some(message.w_full().h(px(14.)).px_1());
                bar = bar.h(px(14.));
            } else {
                bar = bar.child(message.flex_1().min_w_0().h(px(20.)));
            }
            if v.saved.len() > 1 {
                bar = bar.child(format!("+{}", v.saved.len() - 1));
            }
            if !result.text.is_empty() {
                bar = bar.child(button("copy").child("Copy").on_click(cx.listener(
                    |d, _, _, cx| {
                        if let Some(last) = d.voice.saved.last() {
                            cx.write_to_clipboard(ClipboardItem::new_string(last.text.clone()));
                        }
                    },
                )));
            }
            if result.problem.is_some() {
                bar = bar.child(
                    button("copy-status")
                        .child(if small { "Copy err" } else { "Copy status" })
                        .on_click(cx.listener(|d, _, _, cx| {
                            if let Some(error) =
                                d.voice.saved.last().and_then(|r| r.problem.clone())
                            {
                                cx.write_to_clipboard(ClipboardItem::new_string(error));
                            }
                        })),
                );
            }
            bar = bar.child(
                button("voice-close")
                    .child(if small { "Esc" } else { "Dismiss" })
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.voice.dismiss();
                        cx.notify();
                    })),
            );
        } else {
            bar = bar.child(div().flex_1());
        }
        let language = if small && !idle {
            if v.english { "EN" } else { "NO" }
        } else {
            v.language()
        };
        let mic = format!("Mic  {}", v.device.label);
        let bar =
            if tiny && !idle {
                bar
            } else {
                bar.child(button("language").child(language).on_click(cx.listener(
                    |d, _, _, cx| {
                        d.voice.english = !d.voice.english;
                        cx.notify();
                    },
                )))
                .child(
                    button("mic")
                        .max_w(width * if idle { 0.72 } else { 0.2 })
                        .truncate()
                        .child(mic)
                        .on_click(cx.listener(|d, _, _, cx| d.microphones(cx))),
                )
            };
        if let Some(message) = second_line {
            div()
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .text_size(px(11.))
                .line_height(px(14.))
                .child(bar.text_size(px(11.)).line_height(px(14.)))
                .child(message)
        } else {
            bar
        }
    }

    // A zero-basis spacer after the last tab gets only unused space.
    // Its clipped bounds account for scrolling, font sizes and button widths.
    pub(crate) fn tab_gap(&self, cx: &Context<'_, Self>) -> Option<Div> {
        let r = self.voice.recording.as_ref()?;
        if r.ending
            || crate::layout::present(&self.layout.root, &|w| w == shepr_layout::Widget::Voice)
        {
            return None;
        }
        let gap = std::rc::Rc::clone(&r.meter.read(cx).gap);
        Some(
            div().flex_1().min_w_0().h_full().child(
                canvas(
                    move |bounds, window, _| {
                        gap.set(Some(bounds.intersect(&window.content_mask().bounds)));
                    },
                    |_, (), _, _| (),
                )
                .size_full(),
            ),
        )
    }

    fn listening(&self, r: &super::Recording, width: Pixels, cx: &Context<'_, Self>) -> Div {
        let meter = r.meter.read(cx);
        let gap = std::rc::Rc::clone(&meter.gap);
        gap.set(None);
        let key = match (r.held, r.master_key) {
            (true, _) => "Release Space",
            (false, true) => "Stop Ctrl+Alt+M",
            (false, false) => "Stop Ctrl+Shift+D",
        };
        let target = r.target.label();
        let language = self.voice.language();
        let short = if self.voice.english { "EN" } else { "NO" };
        let ending = r.ending;
        let finish = if ending {
            div()
                .child(if r.cancelled {
                    "Cancelling"
                } else {
                    "Transcribing..."
                })
                .into_any_element()
        } else {
            div()
                .id("finish")
                .flex_none()
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(0xffffff)))
                .child(key)
                .on_click(cx.listener(|d, _, _, cx| {
                    d.voice.stop(false);
                    cx.notify();
                }))
                .into_any_element()
        };
        let wave = meter.space();
        // Wait for both rows to have real bounds before choosing a shape.
        // Neither form participates in sizing the tabs or the title bar.
        div().size_full().child(gpui::deferred(
            canvas(
                move |bar, window, cx| {
                    let bounds = recording_bounds(bar, gap.get());
                    let stacked = bounds.size.height >= px(50.) || width < px(520.);
                    let mut line = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_1()
                        .child(div().min_w_0().truncate().child(target));
                    let wave = div().flex_1().min_w_0().when(!ending, |d| d.child(wave));
                    let root = div()
                        .size_full()
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .font_family(crate::terminal::FAMILY)
                        .text_color(rgb(0x9cb0c6));
                    let view = if stacked {
                        line = line
                            .child(if bounds.size.width < px(270.) {
                                short
                            } else {
                                language
                            })
                            .child(finish);
                        root.flex_col()
                            .text_size(px(11.))
                            .line_height(px(14.))
                            .child(wave.w_full().mt(px(2.)))
                            .child(line.w_full().justify_between().flex_none())
                    } else {
                        root.justify_end()
                            .text_size(px(12.))
                            .line_height(px(20.))
                            .child(
                                line.w_full()
                                    .justify_end()
                                    .child(wave.max_w(px(256.)).h_full())
                                    .child(language)
                                    .child(finish)
                                    .h_full(),
                            )
                    };
                    let mut element = view.into_any_element();
                    element.prepaint_as_root(
                        bounds.origin,
                        bounds.size.map(gpui::AvailableSpace::Definite),
                        window,
                        cx,
                    );
                    element
                },
                |_, mut element, window, cx| element.paint(window, cx),
            )
            .size_full(),
        ))
    }
}

type Rect = Bounds<Pixels>;

fn recording_bounds(bar: Rect, gap: Option<Rect>) -> Rect {
    let Some(gap) = gap else { return bar };
    let right = bar.right().min(gap.right()) - px(8.);
    let width = (right - bar.left().max(gap.left()) - px(8.)).min(px(384.));
    let height = gap.bottom() - bar.top();
    if width < px(244.) || height < px(54.) || (gap.top() - bar.bottom()).abs() > px(3.) {
        return bar;
    }
    Bounds::new(point(right - width, bar.top()), size(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_uses_only_adjacent_free_space_in_both_rows() {
        let bar = Bounds::new(point(px(72.), px(6.)), size(px(780.), px(28.)));
        let mut gap = Bounds::new(point(px(438.), px(36.)), size(px(450.), px(34.)));
        let tall = recording_bounds(bar, Some(gap));
        assert_eq!(tall.top(), bar.top());
        assert_eq!(tall.bottom(), gap.bottom());
        assert!(tall.left() > gap.left() && tall.right() < bar.right());
        assert_eq!(recording_bounds(bar, None), bar);
        gap.origin.y += px(38.);
        assert_eq!(recording_bounds(bar, Some(gap)), bar);
        gap.origin.y -= px(38.);
        gap.size.width = px(160.);
        assert_eq!(recording_bounds(bar, Some(gap)), bar);
    }
}
