//! Window-local dictation. A single press owns its destination, control
//! and update channel. Only a complete, uncancelled result can leave here.
mod bar;
mod devices;
mod meter;
pub(crate) use meter::Root;
mod worker;
use devices::Device;

use crate::{Action, Desktop};
use gpui::{Context, Div, Keystroke, prelude::*};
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
            Self::Master((_, Some(_))) => "Master send".into(),
            Self::Master(_) => "Master draft".into(),
            Self::Pane(None, _) => "Copy only".into(),
            Self::Pane(Some(_), label) => format!("Pane {label}"),
        }
    }
}

struct Recording {
    target: Target,
    control: Arc<Control>,
    held: bool,
    master_key: bool,
    meter: gpui::Entity<meter::Meter>,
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

struct ResultText {
    text: String,
    problem: Option<String>,
}

pub(super) struct Dictation {
    worker: Worker,
    device: Device,
    picker: Option<Vec<Device>>,
    scan: Option<gpui::Task<()>>,
    recording: Option<Recording>,
    english: bool,

    text: String,
    scroll: gpui::ScrollHandle,
    // Only problems and drafts for review survive the recording.
    saved: Vec<ResultText>,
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

            text: String::new(),
            scroll: Default::default(),
            saved: vec![],
            pressed: Default::default(),
        }
    }

    pub(crate) fn preview(&self, id: &str) -> Option<&str> {
        let r = self.recording.as_ref()?;
        match &r.target {
            Target::Master((target, _))
                if !r.cancelled && target == id && !self.text.is_empty() =>
            {
                Some(&self.text)
            }
            _ => None,
        }
    }

    pub(super) fn idle(&self) -> bool {
        self.recording.is_none() && self.saved.is_empty()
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
        }
    }

    fn retain_result(&mut self, problem: Option<String>) {
        self.saved.push(ResultText {
            text: std::mem::take(&mut self.text),
            problem,
        });
    }

    fn dismiss(&mut self) {
        if self.picker.take().is_some() {
            self.scan = None;
        } else if self.recording.is_some() {
            self.stop(true);
        } else {
            self.scroll = Default::default();
            self.saved.pop();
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
        if action == Shortcut::Dismiss && self.voice.idle() && self.voice.picker.is_none() {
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
                }
            }
            Shortcut::Hold(master) | Shortcut::Toggle(master) => {
                let held = matches!(action, Shortcut::Hold(_));
                if self.voice.recording.is_none() {
                    self.start_voice(master, held, cx);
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

    fn start_voice(&mut self, master_key: bool, held: bool, cx: &mut Context<'_, Self>) {
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        }
        let target = if master_key || self.master.open {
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
        self.voice.scroll = Default::default();
        let Some(target) = target else {
            worker::failure(
                &self.voice.device.pcm,
                "select target",
                "No draft or pane available",
            );
            self.voice
                .retain_result(Some("No draft or pane available".into()));
            return;
        };
        let control = Arc::new(Control::default());
        let language = if self.voice.english {
            Language::ENGLISH
        } else {
            Language::NORWEGIAN
        };
        let device = self.voice.device.pcm.clone();
        let (meter, levels) = meter::Meter::start(cx);
        let mut rx =
            self.voice
                .worker
                .start(Arc::clone(&control), device.clone(), language, levels);

        self.voice.recording = Some(Recording {
            target,
            control,
            held,
            meter,
            master_key,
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
            Update::Starting | Update::Live(Progress::Level(_) | Progress::Recording) => {}
            Update::Live(_) if r.ending => {}
            Update::Live(Progress::Finalizing) => v.stop(false),
            Update::Live(Progress::Preview {
                committed,
                tentative,
            }) => {
                v.text = single_line(&format!("{committed} {tentative}"));
            }
            Update::Done(result, heard) => {
                let Some(r) = v.recording.take() else {
                    return;
                };
                if r.cancelled || matches!(result, Ok(Outcome::Cancelled)) {
                    v.text.clear();
                    v.scroll = Default::default();
                    return;
                }
                let (text, reason) = transcript(
                    result,
                    if heard.is_empty() {
                        std::mem::take(&mut v.text)
                    } else {
                        heard
                    },
                );
                v.text = text;
                v.scroll = Default::default();
                if v.text.is_empty() {
                    v.retain_result(reason);
                    return;
                }
                match r.target {
                    Target::Master((id, revision)) => {
                        if !self.master.speech(
                            &id,
                            revision.filter(|_| {
                                r.ending && reason.is_none() && self.display.dialog.is_none()
                            }),
                            &v.text,
                        ) {
                            // A visible draft is already editable and scrollable.
                            // Keep a recovery copy for hidden targets and failures.
                            if reason.is_none()
                                && self.master.open
                                && self.master.active_id().as_ref() == Some(&id)
                            {
                                v.text.clear();
                            } else {
                                v.retain_result(
                                    reason.map(|message| format!("{message}. Review Master draft")),
                                );
                            }
                            return;
                        }
                    }
                    Target::Pane(destination, label) => {
                        if let Some(message) = reason {
                            v.retain_result(Some(format!("{message}. Nothing pasted")));
                            return;
                        }
                        if !destination.is_some_and(|destination| {
                            current.as_ref() == Some(&destination)
                                && self
                                    .display
                                    .nav
                                    .machines
                                    .iter()
                                    .any(|m| m.selected && m.label == label && m.target.is_some())
                                && self
                                    .actions
                                    .send(Action::Dispatch(WindowAction::Host(
                                        destination,
                                        WindowInput::Paste(v.text.clone()),
                                    )))
                                    .is_ok()
                        }) {
                            worker::failure(&v.device.pcm, "paste", "Pane changed or unavailable");
                            v.retain_result(Some(
                                "Pane changed or unavailable. Copy to recover".into(),
                            ));
                            return;
                        }
                    }
                }
                // Submission is local. The chat and pane show what actually arrived.
                v.text.clear();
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
        if self.voice.picker.is_some() {
            root.child(gpui::deferred(self.microphone_menu(cx)).with_priority(1))
        } else {
            root
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_review_text_survive_picker_and_newer_results() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut voice = Dictation::new();
        voice.retain_result(Some("missing device".into()));
        voice.text = "review".into();
        voice.retain_result(None);
        voice.picker = Some(vec![]);
        voice.dismiss();
        assert_eq!(voice.saved.len(), 2);
        assert_eq!(voice.saved[1].text, "review");
        assert!(voice.text.is_empty());
        voice.dismiss();
        assert_eq!(voice.saved[0].problem.as_deref(), Some("missing device"));
        assert!(!voice.idle());
        voice.dismiss();
        assert!(voice.idle());
    }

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
