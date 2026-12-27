//! Window-local dictation. A single press owns its destination, control
//! and update channel. Only a complete, uncancelled result can leave here.
mod bar;
mod devices;
mod hold;
mod meter;
mod preferences;
pub(crate) use meter::Root;
mod worker;
use devices::Device;

use crate::{Action, Desktop};
use gpui::{Context, Div, Keystroke, prelude::*};
use shepr_client::{WindowAction, WindowDestination, WindowInput};
use shepr_protocol::ClientKeyKind as Kind;
use shepr_voice::{Control, Language, Outcome, Progress};
use std::sync::Arc;
use worker::{Issue, Update, Worker};

enum Target {
    Master((String, Option<usize>)),
    Pane(Option<WindowDestination>, String),
}

impl Target {
    fn label(&self) -> String {
        match self {
            Self::Master((_, Some(_))) => "Send to Master".into(),
            Self::Master(_) => "Paste in Master draft".into(),
            Self::Pane(None, _) => "Save text for copying".into(),
            Self::Pane(Some(_), label) => format!("Paste in {label}"),
        }
    }
}

struct Recording {
    interrupted_jump: bool,
    can_submit: bool,
    hidden: bool,
    hold_key: Option<String>,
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

fn shortcut(d: &Desktop, k: &Keystroke) -> Option<Shortcut> {
    if k.key == "escape" {
        return Some(Shortcut::Dismiss);
    }
    [
        ("speech", Shortcut::Hold(false)),
        ("speech_master", Shortcut::Hold(true)),
        ("toggle_speech", Shortcut::Toggle(false)),
        ("toggle_speech_master", Shortcut::Toggle(true)),
        ("language", Shortcut::Language),
        ("microphone", Shortcut::Microphone),
    ]
    .into_iter()
    .find_map(|(name, action)| d.window_binding(name, k).then_some(action))
}

fn transcript(result: Result<Outcome, String>, heard: String) -> (String, Option<String>) {
    match result {
        Ok(Outcome::Text(text)) => (single_line(&text), None),
        // A tentative preview is not evidence against a final silence result.
        Ok(Outcome::NoSpeech | Outcome::Cancelled) => (String::new(), None),
        Err(error) => (heard, Some(format!("Dictation stopped: {error}"))),
    }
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
    issue: Issue,
}

pub(super) struct Dictation {
    gesture: crate::input::gesture::Gesture,
    worker: Worker,
    device: Device,
    picker: Option<Vec<Device>>,
    scan: Option<gpui::Task<()>>,
    recording: Option<Recording>,
    english: bool,
    missing: bool,

    text: String,
    scroll: gpui::ScrollHandle,
    notice: Option<(&'static str, gpui::Task<()>)>,
    // Only problems and drafts for review survive the recording.
    saved: Vec<ResultText>,
}

impl Dictation {
    pub(super) fn new() -> Self {
        let (device, english) = preferences::load();
        Self {
            gesture: Default::default(),
            worker: Worker::new(),
            device,
            picker: None,
            scan: None,
            recording: None,
            english,
            missing: false,

            text: String::new(),
            scroll: Default::default(),
            notice: None,
            saved: vec![],
        }
    }

    pub(crate) fn preview(&self, id: &str) -> Option<&str> {
        let r = self.recording.as_ref()?;
        match &r.target {
            Target::Master((target, _))
                if !r.hidden && !r.cancelled && target == id && !self.text.is_empty() =>
            {
                Some(&self.text)
            }
            _ => None,
        }
    }

    pub(crate) fn busy_for_jump(&self) -> bool {
        self.recording.is_some() || self.picker.is_some()
    }
    pub(super) fn idle(&self) -> bool {
        self.recording.as_ref().is_none_or(|r| r.hidden)
            && self.saved.is_empty()
            && self.notice.is_none()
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
        self.gesture = Default::default();
        self.cancel();
    }

    fn stop(&mut self, cancel: bool) {
        if let Some(r) = &mut self.recording {
            r.stop(cancel);
        }
    }

    fn notify_briefly(&mut self, message: &'static str, cx: &mut Context<'_, Desktop>) {
        // Replacing the task cancels the old timeout, even for repeated silence.
        self.notice = Some((
            message,
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::limits::SHOT_NOTICE / 2)
                    .await;
                let _expired = this.update(cx, |d, cx| {
                    d.voice.notice = None;
                    cx.notify();
                });
            }),
        ));
    }

    fn retain_result(&mut self, problem: Option<String>) {
        self.recover(problem, Issue::Temporary);
    }

    fn recover(&mut self, problem: Option<String>, issue: Issue) {
        if self.text.is_empty()
            && self
                .saved
                .last()
                .is_some_and(|r| r.text.is_empty() && r.problem == problem)
        {
            return;
        }
        self.saved.push(ResultText {
            text: std::mem::take(&mut self.text),
            problem,
            issue,
        });
    }

    fn dismiss(&mut self) {
        if self.picker.take().is_some() {
            self.scan = None;
        } else if self.recording.is_some() {
            self.stop(true);
        } else if self.notice.take().is_none() {
            self.scroll = Default::default();
            self.saved.pop();
        }
    }

    pub(crate) fn language(&self) -> &'static str {
        if self.english { "English" } else { "Norwegian" }
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.stop(true);
    }
}

impl Desktop {
    pub(crate) fn switch_language(&mut self, cx: &mut Context<'_, Self>) {
        if self.voice.recording.is_some() {
            return;
        }
        self.voice.english = !self.voice.english;
        self.remember_voice(false, cx);
        cx.notify();
    }

    fn remember_voice(&mut self, mic: bool, cx: &mut Context<'_, Self>) {
        let v = &mut self.voice;
        if let Err(error) = preferences::save(mic.then_some(&v.device), v.language()) {
            worker::failure(&v.device.source, "save preferences", &error.to_string());
            v.notify_briefly("Could not save dictation settings", cx);
        } else if !mic {
            v.notify_briefly(
                if v.english {
                    "Dictation language: English"
                } else {
                    "Dictation language: Norwegian"
                },
                cx,
            );
        }
    }

    pub(crate) fn microphones(&mut self, cx: &mut Context<'_, Self>) {
        if self.voice.recording.is_some() {
            return;
        }
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        } else {
            self.voice.picker = Some(vec![]);
            let selected = self.voice.device.source.clone();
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
        if kind != Kind::Release {
            let escape = k.key == "escape" && self.voice.recording.is_some();
            self.chord(false, cx);
            if escape {
                self.voice.cancel();
                cx.notify();
                return true;
            }
        }
        if let Some(released) = self.consumed_keys.get_mut(&k.key) {
            // X11 can split the synthetic release/press pair for auto-repeat
            // across event batches. A repeat before paint rescinds release.
            *released = kind == Kind::Release;
            if *released {
                let key = k.key.clone();
                cx.on_next_frame(window, move |d, _, cx| {
                    if d.consumed_keys.get(&key) != Some(&true) {
                        return;
                    }
                    d.consumed_keys.remove(&key);
                    if d.voice
                        .recording
                        .as_ref()
                        .is_some_and(|r| r.hold_key.as_ref() == Some(&key) && !r.ending)
                    {
                        d.finish_voice();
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
        let Some(action) = shortcut(self, k) else {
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
        self.prefix = false;
        self.consumed_keys.insert(k.key.clone(), false);
        match action {
            Shortcut::Microphone => self.microphones(cx),
            Shortcut::Dismiss => self.voice.dismiss(),
            Shortcut::Language => self.switch_language(cx),
            Shortcut::Hold(master) if self.voice.recording.is_none() => {
                self.start_voice(master, true, cx);
                if let Some(r) = &mut self.voice.recording {
                    r.hold_key = Some(k.key.clone());
                }
            }
            Shortcut::Hold(_) => {}
            Shortcut::Toggle(master) => self.toggle_speech(master, cx),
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
        (shown.destination.terminal
            && !shown.modal_paste
            && !latest.modal_paste
            && shown.destination == latest.destination
            && self.display.nav.focused(&shown.destination))
        .then(|| shown.destination.clone())
    }

    fn speech_destination(&self, master_key: bool) -> Option<Target> {
        if master_key || self.master.open {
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
        }
    }

    fn start_voice(&mut self, master_key: bool, held: bool, cx: &mut Context<'_, Self>) {
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        }
        self.voice.notice = None;
        self.master.speaking();
        let target = self.speech_destination(master_key);
        self.voice.scroll = Default::default();
        let Some(target) = target else {
            self.voice.notify_briefly("No draft or pane available", cx);
            return;
        };
        if matches!(&target, Target::Pane(Some(destination), _) if destination.awaiting_restore) {
            self.voice
                .notify_briefly("Choose Resume or New shell before dictating", cx);
            return;
        }
        let control = Arc::new(Control::default());
        let language = if self.voice.english {
            Language::ENGLISH
        } else {
            Language::NORWEGIAN
        };
        let device = self.voice.device.source.clone();
        let (meter, levels) = meter::Meter::start(cx);
        let mut rx =
            self.voice
                .worker
                .start(Arc::clone(&control), device.clone(), language, levels);

        let token = Arc::clone(&control);
        self.voice.recording = Some(Recording {
            interrupted_jump: false,
            can_submit: false,
            hidden: false,
            hold_key: None,
            target,
            control,
            held,
            meter,
            master_key,
            ending: false,
            cancelled: false,
        });
        cx.spawn(async move |this, cx| {
            if held {
                cx.background_executor()
                    .timer(crate::limits::SPEECH_HOLD)
                    .await;
            }
            loop {
                let update = if rx.changed().await.is_ok() {
                    rx.borrow_and_update().clone()
                } else {
                    worker::failure(&device, "receive result", "Voice worker stopped");
                    Update::Done(
                        Err("Voice worker stopped".into()),
                        String::new(),
                        Issue::Temporary,
                    )
                };
                let done = matches!(update, Update::Done(..));
                if this
                    .update(cx, |d, cx| {
                        if !d
                            .voice
                            .recording
                            .as_ref()
                            .is_some_and(|r| Arc::ptr_eq(&r.control, &token))
                        {
                            return false;
                        }
                        d.voice_update(update, cx);
                        cx.notify();
                        true
                    })
                    .ok()
                    != Some(true)
                    || done
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn voice_update(&mut self, update: Update, cx: &mut Context<'_, Self>) {
        let current = if matches!(update, Update::Done(Ok(Outcome::Text(_)), _, _)) {
            self.pane_destination()
        } else {
            None
        };
        let v = &mut self.voice;
        let Some(r) = &v.recording else {
            return;
        };
        match update {
            Update::Starting | Update::Live(Progress::Level(_)) => {}
            Update::Live(Progress::Recording { fallback }) => {
                // A successful open resolves old setup errors, never recovered words.
                v.saved
                    .retain(|r| !r.text.is_empty() || r.issue == Issue::Temporary);
                if fallback && !v.missing {
                    v.notify_briefly("Microphone unavailable. Using system default.", cx);
                }
                v.missing = fallback;
            }
            Update::Live(..) if r.ending => {}
            Update::Live(Progress::Finalizing) => v.stop(false),
            Update::Live(Progress::Preview {
                committed,
                tentative,
            }) => {
                v.text = single_line(&format!("{committed} {tentative}"));
            }
            Update::Done(result, heard, issue) => {
                let Some(r) = v.recording.take() else {
                    return;
                };
                if r.cancelled || matches!(result, Ok(Outcome::Cancelled)) {
                    self.master.interrupt_jump();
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
                    self.master.interrupt_jump();
                    if issue != Issue::Temporary {
                        v.recover(reason, issue);
                    } else if reason.is_some() {
                        v.notify_briefly("Dictation stopped. Try again.", cx);
                    } else {
                        v.notify_briefly("No speech", cx);
                    }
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
                            self.master.interrupt_jump();
                            // The draft already holds the words, even behind panes.
                            if reason.is_none() && self.master.active_id().as_ref() == Some(&id) {
                                v.text.clear();
                                if !self.master.open {
                                    v.notify_briefly("Review Master draft", cx);
                                }
                            } else {
                                v.recover(
                                    reason.map(|message| {
                                        format!("{message}. Review the Master draft")
                                    }),
                                    issue,
                                );
                            }
                            return;
                        }
                        if r.interrupted_jump {
                            self.master.interrupt_jump();
                        }
                    }
                    Target::Pane(destination, label) => {
                        self.master.interrupt_jump();
                        if let Some(message) = reason {
                            v.recover(Some(format!("{message}. Nothing pasted")), issue);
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
                                        if r.can_submit {
                                            WindowInput::Dictation(v.text.clone())
                                        } else {
                                            WindowInput::Paste(v.text.clone())
                                        },
                                    )))
                                    .is_ok()
                        }) {
                            worker::failure(
                                &v.device.source,
                                "paste",
                                "Pane changed or unavailable",
                            );
                            v.retain_result(Some(
                                "Pane changed or unavailable. Copy the text to keep it.".into(),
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

    pub(crate) fn owner_input(&mut self) {
        // Recognition may still be finishing after release. The order
        // can still be sent, but must not take over the keyboard later.
        if let Some(r) = self.voice.recording.as_mut()
            && r.ending
        {
            r.interrupted_jump = true;
        }
        self.master.owner_input();
    }

    pub(super) fn with_voice(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        let root = root
            .on_modifiers_changed(cx.listener(|d, e: &gpui::ModifiersChangedEvent, w, cx| {
                d.modifiers_changed(e.modifiers, w, cx);
            }))
            .capture_any_mouse_down(cx.listener(|d, _, _, cx| {
                d.prefix = false;
                d.chord(true, cx);
            }))
            .capture_key_down(cx.listener(|d, e: &gpui::KeyDownEvent, window, cx| {
                d.owner_input();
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
            root.child(gpui::deferred(self.microphone_menu(cx)).with_priority(3))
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
    fn silence_discards_even_a_tentative_preview() {
        for result in [Outcome::NoSpeech, Outcome::Text("  ".into())] {
            assert_eq!(
                transcript(Ok(result), "preview".into()),
                (String::new(), None)
            );
        }
    }

    #[test]
    fn only_complete_speech_can_send() {
        for result in [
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
}
