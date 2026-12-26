//! Window-local dictation. A single press owns its destination, control
//! and update channel. Only a complete, uncancelled result can leave here.
mod devices;
mod worker;
use devices::Device;

use crate::{Action, Desktop};
use gpui::{ClipboardItem, Context, Div, Keystroke, div, prelude::*, px, rgb};
use shepr_client::{WindowAction, WindowDestination, WindowInput};
use shepr_protocol::ClientKeyKind as Kind;
use shepr_voice::{Control, Language, Outcome, Progress};
use std::sync::Arc;
use worker::{Update, Worker};

enum Target {
    Master((String, Option<usize>)),
    Pane(Option<WindowDestination>, String),
}

impl Target {
    fn label(&self) -> String {
        match self {
            Self::Master((_, Some(_))) => "Master   Finish to send".into(),
            Self::Master(_) => "Master   Draft only".into(),
            Self::Pane(_, label) => format!("Pane on {label}"),
        }
    }
}

struct Recording {
    target: Target,
    control: Arc<Control>,
    held: bool,
    ending: bool,
    cancelled: bool,
}

impl Recording {
    fn stop(&mut self, cancel: bool) {
        self.ending = true;
        if cancel {
            self.cancelled = true;
            self.control.cancel();
        } else {
            self.control.finish();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    Hold(bool),
    Toggle(bool),
    Language,
    Microphone,
    Dismiss,
}

fn shortcut(k: &Keystroke) -> Option<Shortcut> {
    let m = k.modifiers;
    if m.platform {
        return None;
    }
    match (m.control, m.shift, m.alt, k.key.as_str()) {
        (true, true, false, "space") => Some(Shortcut::Hold(false)),
        (true, false, true, "space") => Some(Shortcut::Hold(true)),
        (true, true, false, "d") => Some(Shortcut::Toggle(false)),
        (true, false, true, "m") => Some(Shortcut::Toggle(true)),
        (true, true, false, "g") => Some(Shortcut::Language),
        (true, true, false, "i") => Some(Shortcut::Microphone),
        (_, _, _, "escape") => Some(Shortcut::Dismiss),
        _ => None,
    }
}

fn transcript(result: Result<Outcome, String>, heard: String) -> (String, Option<String>) {
    let reason = match result {
        Ok(Outcome::Text(text)) => {
            let text = single_line(&text);
            if !text.is_empty() {
                return (text, None);
            }
            "Empty transcript".into()
        }
        Ok(Outcome::NoSpeech) => "No speech".into(),
        Ok(Outcome::Cancelled) => return (String::new(), Some("Cancelled".into())),
        Err(error) => format!("Recognition stopped: {error}"),
    };
    (heard, Some(reason))
}

// Paste must never encode Enter, escape sequences or another terminal key.
fn single_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) struct Dictation {
    worker: Worker,
    device: Device,
    picker: Option<Vec<Device>>,
    scan: Option<gpui::Task<()>>,
    recording: Option<Recording>,
    english: bool,
    status: String,
    text: String,
    // Keep undismissed results if a later recording takes over the panel.
    saved: Vec<(String, String)>,
    // Suppress repeats and the matching key-up even if modifiers lift first.
    pressed: std::collections::HashMap<String, bool>,
}

impl Dictation {
    pub(super) fn new() -> Self {
        Self {
            worker: Worker::new(),
            device: Device::default(),
            picker: None,
            scan: None,
            recording: None,
            english: false,
            status: String::new(),
            text: String::new(),
            saved: vec![],
            pressed: Default::default(),
        }
    }

    pub(super) fn cancel(&mut self) {
        self.stop(true);
    }

    // Final decoding can outlive both opening and closing an overlay.
    // Preserve the transcript for Copy, but revoke its paste destination.
    pub(super) fn leave_pane(&mut self) {
        if let Some(Recording {
            target: Target::Pane(destination, _),
            ..
        }) = &mut self.recording
        {
            *destination = None;
        }
    }

    pub(super) fn interrupted(&mut self) {
        self.leave_pane();
        self.pressed.clear();
        if let Some(r) = &mut self.recording
            && !r.ending
        {
            if let Target::Master((_, revision)) = &mut r.target {
                *revision = None;
            }
            self.stop(false);
        }
    }

    fn stop(&mut self, cancel: bool) {
        if let Some(r) = &mut self.recording {
            r.stop(cancel);
            self.status = if cancel {
                "Cancelling".into()
            } else {
                format!("Finishing   {}", r.target.label())
            };
        }
    }

    fn dismiss(&mut self) {
        if self.picker.take().is_some() {
            self.scan = None;
        } else if self.recording.is_some() {
            self.stop(true);
        } else {
            (self.status, self.text) = self.saved.pop().unwrap_or_default();
        }
    }

    fn language(&self) -> &'static str {
        if self.english { "English" } else { "Norsk" }
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.stop(true);
    }
}

impl Desktop {
    fn microphones(&mut self, cx: &mut Context<'_, Self>) {
        if self.voice.recording.is_some() {
            return;
        }
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        } else {
            self.voice.picker = Some(vec![]);
            let selected = self.voice.device.pcm.clone();
            self.voice.scan = Some(cx.spawn(async move |this, cx| {
                let choices = cx
                    .background_executor()
                    .spawn(async move { devices::list(&selected) })
                    .await;
                let _result = this.update(cx, |d, cx| {
                    d.voice.picker = Some(choices);
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    fn voice_key(
        &mut self,
        k: &Keystroke,
        kind: Kind,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if let Some(released) = self.voice.pressed.get_mut(&k.key) {
            // X11 can split the synthetic release/press pair for auto-repeat
            // across event batches. A repeat before paint rescinds release.
            *released = kind == Kind::Release;
            if *released {
                let key = k.key.clone();
                cx.on_next_frame(window, move |d, _, cx| {
                    if d.voice.pressed.get(&key) != Some(&true) {
                        return;
                    }
                    d.voice.pressed.remove(&key);
                    if key == "space"
                        && d.voice
                            .recording
                            .as_ref()
                            .is_some_and(|r| r.held && !r.ending)
                    {
                        d.voice.stop(false);
                        cx.notify();
                    }
                });
                cx.notify();
            }
            return true;
        }
        if self.usage_detail.is_some() && self.voice.recording.is_none() {
            return false;
        }
        let Some(action) = shortcut(k) else {
            return false;
        };
        if action == Shortcut::Dismiss && self.menus.open() && self.voice.recording.is_none() {
            return false;
        }
        if action == Shortcut::Dismiss
            && self.voice.status.is_empty()
            && self.voice.picker.is_none()
        {
            return false;
        }
        if kind != Kind::Press {
            return true;
        }
        self.voice.pressed.insert(k.key.clone(), false);
        match action {
            Shortcut::Microphone => self.microphones(cx),
            Shortcut::Dismiss => self.voice.dismiss(),
            Shortcut::Language => {
                if self.voice.recording.is_none() {
                    self.voice.english = !self.voice.english;
                    if self.voice.text.is_empty() {
                        self.voice.status = "Dictation language".into();
                    }
                }
            }
            Shortcut::Hold(master) | Shortcut::Toggle(master) => {
                let held = matches!(action, Shortcut::Hold(_));
                if self.voice.recording.is_none() {
                    self.start_voice(master || self.master.open, held, cx);
                } else if !held
                    && self
                        .voice
                        .recording
                        .as_ref()
                        .is_some_and(|r| !r.held && !r.ending)
                {
                    self.voice.stop(false);
                }
            }
        }
        cx.notify();
        true
    }

    // WindowDestination pins pane, endpoint, boot and connection generation.
    // The session checks the destination again when it handles the action.
    fn pane_destination(&self) -> Option<WindowDestination> {
        if !self.pane_input() {
            return None;
        }
        let painted = self.painted.borrow();
        let shown = painted.as_ref()?;
        let latest = self.display.surface.as_ref()?;
        (!shown.modal_paste
            && !latest.modal_paste
            && shown.destination == latest.destination
            && self.display.nav.focused(&shown.destination))
        .then(|| shown.destination.clone())
    }

    fn start_voice(&mut self, master: bool, held: bool, cx: &mut Context<'_, Self>) {
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        }
        let target = if master {
            self.master.speech_target().map(Target::Master)
        } else {
            let pane = self.pane_destination();
            let machine = self
                .display
                .nav
                .machines
                .iter()
                .find(|m| m.selected && m.target.is_some());
            pane.zip(machine)
                .map(|(destination, m)| Target::Pane(Some(destination), m.label.clone()))
        };
        let Some(target) = target else {
            worker::failure(
                &self.voice.device.pcm,
                "select target",
                "No draft or pane available",
            );
            self.voice.status = "No draft or pane available".into();
            return;
        };
        let control = Arc::new(Control::default());
        let language = if self.voice.english {
            Language::ENGLISH
        } else {
            Language::NORWEGIAN
        };
        let device = self.voice.device.pcm.clone();
        let mut rx = self
            .voice
            .worker
            .start(Arc::clone(&control), device.clone(), language);
        if !self.voice.text.is_empty() {
            self.voice.saved.push((
                std::mem::take(&mut self.voice.status),
                std::mem::take(&mut self.voice.text),
            ));
        }
        self.voice.status = format!("Starting   {}", target.label());
        self.voice.recording = Some(Recording {
            target,
            control,
            held,
            ending: false,
            cancelled: false,
        });
        cx.spawn(async move |this, cx| {
            loop {
                let update = if rx.changed().await.is_ok() {
                    rx.borrow_and_update().clone()
                } else {
                    worker::failure(&device, "receive result", "Voice worker stopped");
                    Update::Done(Err("Voice worker stopped".into()), String::new())
                };
                let done = matches!(update, Update::Done(..));
                if this
                    .update(cx, |d, cx| {
                        d.voice_update(update);
                        cx.notify();
                    })
                    .is_err()
                    || done
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn voice_update(&mut self, update: Update) {
        let current = if matches!(update, Update::Done(Ok(Outcome::Text(_)), _)) {
            self.pane_destination()
        } else {
            None
        };
        let v = &mut self.voice;
        let Some(r) = &v.recording else {
            return;
        };
        match update {
            Update::Starting => {}
            Update::Live(_) if r.ending => {}
            Update::Live(Progress::Recording) => {
                v.status = format!("Recording   {}", r.target.label());
            }
            Update::Live(Progress::Finalizing) => v.stop(false),
            Update::Live(Progress::Preview {
                committed,
                tentative,
            }) => {
                v.status = format!("Recording   {}", r.target.label());
                v.text = single_line(&format!("{committed} {tentative}"));
            }
            Update::Done(result, heard) => {
                let Some(r) = v.recording.take() else {
                    return;
                };
                if r.cancelled || matches!(result, Ok(Outcome::Cancelled)) {
                    v.text.clear();
                    v.dismiss();
                    return;
                }
                if let Target::Master((id, revision)) = r.target {
                    let (text, reason) = transcript(
                        result,
                        if heard.is_empty() {
                            std::mem::take(&mut v.text)
                        } else {
                            heard
                        },
                    );
                    v.text = text;
                    v.status = if v.text.is_empty() {
                        format!("{}   Nothing sent", reason.unwrap_or_default())
                    } else if self.master.speech(
                        &id,
                        revision.filter(|_| {
                            r.ending && reason.is_none() && self.display.dialog.is_none()
                        }),
                        &v.text,
                    ) {
                        "Master   Queued".into()
                    } else {
                        format!(
                            "{}   Master draft kept. Review and send with Enter.",
                            reason.unwrap_or_default()
                        )
                    };
                    return;
                }
                v.text.clear();
                match result {
                    Ok(Outcome::Cancelled) => v.dismiss(),
                    Ok(Outcome::NoSpeech) => v.status = "No speech".into(),
                    Err(error) => v.status = error,
                    Ok(Outcome::Text(text)) => {
                        v.text = single_line(&text);
                        if v.text.is_empty() {
                            v.dismiss();
                            return;
                        }
                        v.status = match r.target {
                            Target::Master(_) => unreachable!("handled above"),
                            Target::Pane(destination, label) => {
                                // A queued paste has no receipt. Never infer delivery
                                // from the local channel accepting the action.
                                if let Some(destination) = destination
                                    && current.as_ref() == Some(&destination)
                                    && self.display.nav.machines.iter().any(|m| {
                                        m.selected && m.label == label && m.target.is_some()
                                    })
                                    && self
                                        .actions
                                        .send(Action::Dispatch(WindowAction::Host(
                                            destination,
                                            WindowInput::Paste(v.text.clone()),
                                        )))
                                        .is_ok()
                                {
                                    format!("Pane on {label}   Check paste before sending")
                                } else {
                                    worker::failure(
                                        &v.device.pcm,
                                        "paste",
                                        "Pane changed or unavailable",
                                    );
                                    "Pane changed or unavailable   Copy to recover".into()
                                }
                            }
                        };
                    }
                }
            }
        }
    }

    pub(super) fn with_voice(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        let root = root
            .capture_key_down(cx.listener(|d, e: &gpui::KeyDownEvent, window, cx| {
                let kind = if e.is_held { Kind::Repeat } else { Kind::Press };
                if d.voice_key(&e.keystroke, kind, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_up(cx.listener(|d, e: &gpui::KeyUpEvent, window, cx| {
                if d.voice_key(&e.keystroke, Kind::Release, window, cx) {
                    cx.stop_propagation();
                }
            }));
        let v = &self.voice;
        if v.status.is_empty() && v.picker.is_none() {
            return root;
        }
        let live = v.recording.is_some();
        let accent = if live { 0xff857a } else { 0x83cfed };
        let button = |id: &'static str| {
            div()
                .id(id)
                .cursor_pointer()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x334155))
                .hover(|s| s.bg(rgb(0x475569)))
        };
        let mut controls = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(div().flex_1().text_color(rgb(accent)).child(v.language()));
        if !v.saved.is_empty() {
            controls = controls.child(format!("{} saved", v.saved.len()));
        }
        if !live {
            controls = controls.child(
                button("mic")
                    .child(if v.picker.is_some() { "Back" } else { "Mic" })
                    .on_click(cx.listener(|d, _, _, cx| d.microphones(cx))),
            );
        }
        if live {
            controls = controls.child(button("voice-stop").child("Finish").on_click(cx.listener(
                |d, _, _, cx| {
                    d.voice.stop(false);
                    cx.notify();
                },
            )));
        } else if !v.text.is_empty() && v.picker.is_none() {
            controls = controls.child(button("voice-copy").child("Copy").on_click(cx.listener(
                |d, _, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(d.voice.text.clone()));
                },
            )));
        }
        if !live && v.picker.is_none() {
            let status = v.status.clone();
            controls = controls.child(button("voice-status-copy").child("Copy status").on_click(
                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(status.clone())),
            ));
        }
        if v.picker.is_none() {
            controls = controls.child(
                button("voice-close")
                    .child(if live { "Cancel  Esc" } else { "Dismiss  Esc" })
                    .on_click(cx.listener(|d, _, _, cx| {
                        d.voice.dismiss();
                        cx.notify();
                    })),
            );
        }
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
                            if d.voice.text.is_empty() {
                                d.voice.status = "Microphone selected".into();
                            }
                            cx.notify();
                        })),
                );
            }
        }
        // Review is deferred above the Lua tree. Keep recording status
        // and cancellation controls visible during an approval as well.
        root.child(
            gpui::deferred(
                div()
                    .absolute()
                    .when(self.master.open, |panel| {
                        panel.top((self.live.viewport.height - px(240.)).clamp(px(8.), px(96.)))
                    })
                    .when(!self.master.open, Div::bottom_4)
                    .right_4()
                    .left_4()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .id("dictation")
                            .occlude()
                            .w(px(520.))
                            .max_w_full()
                            .rounded_lg()
                            .shadow_lg()
                            .border_1()
                            .border_color(rgb(accent))
                            .bg(rgb(0x182331))
                            .text_color(rgb(0xe5edf5))
                            .text_size(px(14.))
                            .line_height(px(21.))
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .id(if v.picker.is_some() {
                                        "microphones"
                                    } else {
                                        "voice-body"
                                    })
                                    .max_h(self.live.viewport.height * 0.48)
                                    .overflow_y_scroll()
                                    .overflow_x_scroll()
                                    .child(div().text_color(rgb(accent)).child(
                                        if v.picker.is_some() {
                                            "Choose a microphone".into()
                                        } else {
                                            v.status.clone()
                                        },
                                    ))
                                    .when(v.picker.is_some(), |panel| panel.child(inputs))
                                    .when(v.picker.is_none(), |panel| {
                                        panel.child(
                                            div()
                                                .truncate()
                                                .text_color(rgb(0xaec2d5))
                                                .child(v.device.label.clone()),
                                        )
                                    })
                                    .when(!v.text.is_empty() && v.picker.is_none(), |panel| {
                                        panel.child(div().child(v.text.clone()))
                                    }),
                            )
                            .child(controls),
                    ),
            )
            .with_priority(1),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_speech_can_send() {
        for result in [
            Ok(Outcome::NoSpeech),
            Ok(Outcome::Text("  ".into())),
            Err("dictation exceeded two minutes".into()),
            Err("failed piece".into()),
            Err("capture overrun".into()),
        ] {
            let (text, reason) = transcript(result, "preview".into());
            assert_eq!(text, "preview");
            assert!(reason.is_some());
        }
        assert_eq!(
            transcript(Ok(Outcome::Text("final".into())), "preview".into()),
            ("final".into(), None)
        );
        assert!(
            transcript(Ok(Outcome::Cancelled), "preview".into())
                .0
                .is_empty()
        );
    }

    #[test]
    fn paste_cannot_send_an_enter_or_escape_sequence() {
        assert_eq!(
            single_line(" \r\nhei\tverden\u{1b}[A\u{85}\u{2028} \n"),
            "hei verden [A"
        );
        assert!(single_line("\n\r\u{3}").is_empty());
    }

    #[test]
    fn escape_still_cancels_while_the_master_chord_is_held() {
        let mut key = Keystroke {
            key: "space".into(),
            modifiers: gpui::Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
            key_char: None,
        };
        assert!(shortcut(&key) == Some(Shortcut::Hold(true)));
        key.key = "escape".into();
        assert!(shortcut(&key) == Some(Shortcut::Dismiss));
    }
}
