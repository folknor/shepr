use crate::Desktop;
use gpui::{Bounds, ClipboardItem, Context, Div, Pixels, div, point, prelude::*, px, rgb, size};

impl Desktop {
    pub(crate) fn microphone_menu(&self, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        let mut inputs = div();
        if let Some(choices) = &v.picker {
            if choices.is_empty() {
                inputs = inputs.child("Looking for microphones...");
            } else if choices.len() == 1 {
                inputs = inputs.child("No other microphones found.");
            }
            for (index, device) in choices.iter().enumerate() {
                let selected = v.device.source == device.source;
                let choice = device.clone();
                let duplicate = choices
                    .iter()
                    .any(|other| other.label == device.label && other.source != device.source);
                inputs = inputs.child(
                    div()
                        .id(("input", index))
                        .role(gpui::Role::ListBoxOption)
                        .aria_selected(selected)
                        .aria_label(if duplicate {
                            format!("{} {}", device.label, device.source)
                        } else {
                            device.label.clone()
                        })
                        .cursor_pointer()
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .when(selected, |row| row.bg(rgb(0x334155)))
                        .hover(|row| row.bg(rgb(0x475569)))
                        .child(div().child(device.label.clone()))
                        .when(duplicate, |row| {
                            row.child(
                                div()
                                    .text_size(self.settings.ui(12.))
                                    .text_color(rgb(0xaec2d5))
                                    .child(device.source.clone()),
                            )
                        })
                        .on_click(cx.listener(move |d, _, _, cx| {
                            d.voice.dismiss();
                            d.choose_device(choice.clone(), cx);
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
                    .font_family(self.settings.body())
                    .text_size(self.settings.ui(14.))
                    .line_height(self.settings.ui(21.))
                    .p_2()
                    .child(
                        div()
                            .id("close-picker")
                            .role(gpui::Role::Button)
                            .aria_label("Close (Esc)")
                            .cursor_pointer()
                            .p_1()
                            .text_color(rgb(0x83cfed))
                            .child("Choose a microphone     Close (Esc)")
                            .on_click(cx.listener(|d, _, _, cx| d.microphones(cx))),
                    )
                    .child(inputs),
            )
    }

    pub(crate) fn dictation_feedback(
        &self,
        panes: Rect,
        metrics: &crate::Grid,
        cx: &Context<'_, Self>,
    ) -> Option<Div> {
        let v = &self.voice;
        if let Some(meter) = &v.meter {
            // A resize can leave too little room for the panel.
            meter.read(cx).clear();
        }
        let recording = v.latest().filter(|r| !r.hidden);
        if self.master.open && v.chat_notice().is_some() {
            return None;
        }
        if recording.is_none() && v.notice.is_none() && v.saved.is_empty() {
            return None;
        }
        let caret = self
            .display
            .surface
            .as_ref()
            .map(|s| metrics.caret(&s.frame));
        let area = if self.master.open {
            Bounds::new(point(px(0.), px(0.)), panes.size)
        } else {
            panes
        };
        let bounds = panel(area, caret.filter(|_| !self.master.open)).or_else(|| {
            // Even the smallest window must offer a way to rescue text.
            recording.is_none().then_some(area)
        })?;
        let width = bounds.size.width;
        let mut panel = div()
            .absolute()
            .top(bounds.top())
            .when_else(
                recording.is_none() && v.notice.is_some(),
                |d| {
                    d.right(
                        if self.master.open {
                            area.right()
                        } else {
                            self.live.viewport.width
                        } - bounds.right(),
                    )
                    .max_w(width)
                },
                |d| d.left(bounds.left()).w(width),
            )
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(rgb(0x192838))
            .border_1()
            .border_color(rgb(0x34485d))
            .shadow_md()
            .overflow_hidden()
            .text_color(rgb(0xb3c6dc))
            .text_size(self.settings.ui(12.))
            .line_height(self.settings.ui(18.));
        if let Some(r) = recording {
            panel = panel.child(self.listening(r, bounds, cx));
        }
        if let Some((message, _)) = &v.notice {
            panel = panel.child(div().px_2().py_1().child(message.clone()));
        } else if recording.is_none() {
            panel = panel.occlude().p_1().child(self.recovery(width, cx));
        }
        Some(panel)
    }

    // The last child of the conversation is the composer and its footer.
    // Measure it in this frame so a long draft, wrapped footer or resize
    // cannot leave the meter over the input, even for one frame.
    pub(crate) fn chat_feedback(&self, chat: Div, feedback: Option<Div>) -> Div {
        let Some(panel) = feedback else { return chat };
        let limit = std::rc::Rc::new(std::cell::Cell::new(None));
        let composer = std::rc::Rc::clone(&limit);
        let chat = chat.on_children_prepainted(move |children, _, _| {
            composer.set(children.last().map(Bounds::top));
        });
        let overlay = gpui::canvas(
            move |area, window, cx| {
                let bottom = limit.get().unwrap_or(area.bottom() - px(120.));
                let space = (bottom - area.top() - px(16.)).max(px(0.));
                let mut element = div()
                    .size_full()
                    .child(panel.max_h(space))
                    .into_any_element();
                element.prepaint_as_root(
                    area.origin,
                    area.size.map(gpui::AvailableSpace::Definite),
                    window,
                    cx,
                );
                element
            },
            |_, mut element, window, cx| element.paint(window, cx),
        )
        .absolute()
        .inset_0()
        .size_full();
        div()
            .relative()
            .size_full()
            .child(chat)
            .child(gpui::deferred(overlay).with_priority(1))
    }

    fn recovery(&self, width: Pixels, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        let bar = div()
            .w_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .text_color(rgb(0xb3c6dc))
            .text_size(self.settings.ui(12.))
            .line_height(self.settings.ui(20.));
        let Some(result) = v.saved.last() else {
            return bar;
        };
        let small =
            width < self.settings.ui(410.) || matches!(result.issue, super::Issue::Microphone(_));
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label)
                .flex_none()
                .cursor_pointer()
                .px(px(if small { 3. } else { 8. }))
                .rounded_sm()
                .hover(|s| s.bg(rgb(0x35485c)).text_color(rgb(0xffffff)))
        };
        let mut buttons = div().flex().items_center().flex_none();
        if !result.text.is_empty() {
            let words = std::sync::Arc::clone(result);
            buttons = buttons.child(button("copy", "Copy text").child("Copy text").on_click(
                move |_, _, cx| {
                    cx.write_clipboard(
                        gpui::ClipboardKind::Standard,
                        ClipboardItem::new_string(words.text.clone()),
                    );
                },
            ));
        }
        if let Some(error) = &result.problem {
            let error = error.clone();
            buttons = buttons.child(
                button("copy-error", "Copy error")
                    .child("Copy error")
                    .on_click(move |_, _, cx| {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(error.clone()),
                        );
                    }),
            );
        }
        if matches!(result.issue, super::Issue::Microphone(_)) {
            buttons = buttons.child(
                button("choose-mic", "Choose microphone")
                    .child("Choose microphone")
                    .on_click(cx.listener(|d, _, _, cx| d.microphones(cx))),
            );
        }
        let hint = if result.text.is_empty() {
            "Close error"
        } else {
            "Close and discard this recovery copy"
        };
        let displayed = std::sync::Arc::clone(result);
        buttons = buttons.child(
            button("voice-close", hint)
                .text_size(self.settings.ui(16.))
                .child("\u{00d7}")
                .tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(hint.into())).into())
                .on_click(cx.listener(move |d, _, _, cx| {
                    d.voice.discard(&displayed);
                    cx.notify();
                })),
        );
        let mut body: String = match (&result.problem, result.issue) {
            (Some(_), super::Issue::Microphone(message)) => {
                format!("{message} {}", result.text)
            }
            (Some(_), super::Issue::Models) => {
                "Dictation models unavailable. Copy the error for setup instructions.".into()
            }
            (Some(error), _) => format!("{error}  {}", result.text),
            (None, _) => format!("Text saved for recovery: {}", result.text),
        };
        let bytes = v.review_bytes();
        if bytes >= super::REVIEW_BYTES {
            body.insert_str(0, "Clear saved results to resume dictation. ");
        }
        body.push_str(&format!("  ({bytes} bytes saved in this window)"));
        // Wrapping depends on the shaped text. Repaint when layout
        // discovers overflow, including after resize or dismissal.
        let scroll = v.scroll.clone();
        let overflow = move || {
            let limit = scroll.max_offset();
            limit.x > px(0.) || limit.y > px(0.)
        };
        let more = overflow();
        let view = cx.weak_entity();
        let message = div()
            .on_children_prepainted(move |_, window, _| {
                if more != overflow() {
                    let view = view.clone();
                    window.on_next_frame(move |_, cx| {
                        drop(view.update(cx, |_, cx| cx.notify()));
                    });
                }
            })
            .id("voice-text")
            .overflow_y_scroll()
            .overflow_x_scroll()
            .track_scroll(&v.scroll)
            .px_1()
            .text_color(rgb(0xffcc80))
            .child(body);
        let hint = div().flex_none().px_1().child("Scroll for more");
        if small {
            bar.flex_col()
                .text_size(self.settings.ui(if width < px(240.) { 9. } else { 11. }))
                .line_height(self.settings.ui(14.))
                .child(message.w_full().max_h(self.settings.ui(42.)))
                .child(buttons.when(more, |buttons| buttons.child(hint)))
        } else {
            bar.child(message.flex_1().min_w_0().max_h(self.settings.ui(60.)))
                .when(more, |bar| bar.child(hint))
                .child(buttons)
        }
    }

    fn listening(&self, r: &super::Recording, bounds: Rect, cx: &Context<'_, Self>) -> Div {
        let target = match &r.target {
            super::Target::Pane(Some(dest), label) => {
                let verb = if (!r.ending || r.can_submit) && self.display.nav.prompt_agent(dest) {
                    "Send"
                } else {
                    "Paste"
                };
                format!("{verb} in {label}")
            }
            other => other.label(),
        };
        let target = if r.wake {
            format!("Wake word / {target}")
        } else {
            target
        };
        let hold = self.shortcut_label(if r.master_key {
            "speech_master"
        } else {
            "speech"
        });
        let toggle = self.shortcut_label(if r.master_key {
            "toggle_speech_master"
        } else {
            "toggle_speech"
        });
        let finish = if r.ending {
            "Transcribing...".to_owned()
        } else if r.held {
            if let Some(key) = &r.hold_key {
                format!("Release {key}")
            } else {
                "Release Alt".to_owned()
            }
        } else if let Some(key) = hold
            .split(" / ")
            .find(|k| matches!(*k, "alt" | "alt+shift"))
        {
            format!("Tap {key}")
        } else if let Some(key) = toggle.split(" / ").find(|k| !k.is_empty()) {
            format!("Press {key}")
        } else {
            "Stop via Commands".to_owned()
        };
        // No interactive elements or occluding hitboxes. Keep pointer events
        // on the underlying conversation, editor or terminal.
        let narrow = bounds.size.width < self.settings.ui(410.);
        div()
            .flex()
            .flex_col()
            .h(bounds.size.height)
            .p_2()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .children(self.voice.meter.as_ref().map(|m| m.read(cx).space())),
            )
            .when(r.wake, |d| {
                d.child(
                    div()
                        .text_size(self.settings.ui(12.))
                        .line_height(self.settings.ui(16.))
                        .text_color(rgb(0x9fd8ff))
                        .child(target.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(self.settings.ui(if narrow { 10. } else { 12. }))
                    .line_height(self.settings.ui(14.))
                    .when(!r.wake, |d| {
                        d.child(div().min_w_0().truncate().child(target))
                    })
                    .child(
                        div()
                            .flex_none()
                            .child(format!("Speaking {}", self.voice.language())),
                    )
                    .child(div().flex_none().child(finish)),
            )
    }
}

type Rect = Bounds<Pixels>;

// Coordinates of the terminal caret are relative to the pane surface.
// Keep the entire input row clear even when a new shell starts at the top.
fn panel(panes: Rect, caret: Option<Rect>) -> Option<Rect> {
    let margin = px(8.);
    let width = (panes.size.width - margin * 2.).min(px(460.));
    let mut top = margin;
    let mut height = if width < px(410.) { px(70.) } else { px(104.) };
    if let Some(row) = caret {
        if row.top() < top + height + margin {
            let below = row.bottom() + margin;
            if panes.size.height - below < height && row.top() > panes.size.height - below {
                height = row.top() - margin * 2.;
            } else {
                top = below;
            }
        }
        height = height.min(panes.size.height - top - row.size.height - margin);
    }
    height = height.min(panes.size.height - top - margin);
    (height >= px(40.) && width >= px(100.)).then(|| {
        Bounds::new(
            point(panes.right() - margin - width, panes.top() + top),
            size(width, height),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_stays_inside_content_and_clear_of_input() {
        for width in [390., 960.] {
            let panes = Bounds::new(point(px(60.), px(72.)), size(px(width), px(320.)));
            for y in 0..300u16 {
                let row = Bounds::new(point(px(0.), px(f32::from(y))), size(px(10.), px(20.)));
                let wave = panel(panes, Some(row)).expect("room above or below the row");
                assert_eq!(wave.intersect(&panes), wave);
                assert!(
                    wave.top() >= panes.top() + row.bottom()
                        || wave.bottom() <= panes.top() + row.top()
                );
            }
            let wave = panel(panes, None).expect("no prompt");
            assert_eq!(wave.top(), panes.top() + px(8.));
        }
    }
}
