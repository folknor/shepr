use crate::Desktop;
use gpui::{ClipboardItem, Context, Div, Pixels, div, prelude::*, px, rgb};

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

    fn listening(&self, r: &super::Recording, width: Pixels, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        let narrow = width < px(520.);
        let key = match (r.held, r.master_key) {
            (true, _) => "Release Space",
            (false, true) => "Stop Ctrl+Alt+M",
            (false, false) => "Stop Ctrl+Shift+D",
        };
        let target = r.target.label();
        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .text_color(rgb(0xbad1e6))
            .child(div().min_w_0().truncate().child(target));
        let wave = || {
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(256.))
                .h(px(if narrow { 12. } else { 23. }))
                .when(!r.ending, |d| d.child(r.meter.read(cx).space()))
        };
        if !narrow {
            row = row.child(wave()).child(
                div()
                    .max_w(width * 0.2)
                    .truncate()
                    .child(v.device.label.clone()),
            );
        }
        row = row.child(if narrow {
            if v.english { "EN" } else { "NO" }
        } else {
            v.language()
        });
        if r.ending {
            row = row.child(if r.cancelled {
                "Cancelling"
            } else {
                "Transcribing..."
            });
        } else {
            row = row.child(
                div()
                    .id("finish")
                    .flex_none()
                    .cursor_pointer()
                    .rounded_sm()
                    .hover(|s| s.text_color(rgb(0xffffff)))
                    .child(key)
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.voice.stop(false);
                        cx.notify();
                    })),
            );
        }
        let root = div().size_full().flex().items_center().overflow_hidden();
        if narrow {
            root.flex_col()
                .justify_center()
                .text_size(px(10.))
                .line_height(px(14.))
                .child(wave().w_full().flex_none())
                .child(row.w_full().justify_between())
        } else {
            root.justify_end()
                .text_size(px(12.))
                .line_height(px(20.))
                .child(row.w_full().justify_end())
        }
    }
}
