//! Window-local dictation. A single press owns its destination, control
//! and update channel. Only a complete, uncancelled result can leave here.
//!
//! Audio never leaves this host. Listening is off until the owner turns it on,
//! and never raises the window. A wake word pins its target when it is heard
//! and passes the same checks as a press. Words with no safe target are kept
//! for review. A spoken action never closes, removes, approves or deploys
//! anything, and an interrupt reaches only the work that was on screen, once.
//! A private trial stays in Settings, except that a name trial asks the owning
//! server for corrections.
mod bar;
mod devices;
mod hold;
mod meter;
mod preferences;
pub(crate) use meter::Root;
mod listener;
mod names;
mod panel;
mod worker;
use devices::Device;

use crate::limits::REVIEW_BYTES;
use crate::preferences::{Key, Saved, Store, Writer};
use crate::{Action, Desktop, session::SpeechReply};
use gpui::{Context, Div, Keystroke, prelude::*};
use shepr_client::WindowDestination;
use shepr_config::{SpeechDestination, WindowKey};
use shepr_protocol::{ClientKeyKind as Kind, DictationIntent, names::single_line};
use shepr_voice::{Control, Language, Outcome, Progress};
use std::sync::Arc;
use worker::{Issue, Update, Worker};

#[derive(PartialEq)]
enum Target {
    Master((String, Option<usize>)),
    Pane(Option<WindowDestination>, String),
}

impl Target {
    fn pane_intent(&self, nav: &crate::sidebar::Navigation) -> DictationIntent {
        match self {
            Self::Pane(Some(dest), _) => nav.dictation_intent(dest),
            Self::Pane(None, _) | Self::Master(_) => DictationIntent::PasteOnly,
        }
    }

    fn label(&self, send: bool) -> String {
        match self {
            Self::Master((_, Some(_))) => "Send to Master".into(),
            Self::Master(_) => "Paste in Master draft".into(),
            Self::Pane(None, _) => "Save text for copying".into(),
            Self::Pane(Some(_), label) => pane_label(label, send),
        }
    }
}

fn pane_label(label: &str, send: bool) -> String {
    // Read at a glance while speaking. The server's own check can still
    // leave Enter to the owner, which the drive guide explains.
    let verb = if send { "Send" } else { "Paste" };
    format!("{verb} in {label}")
}

struct Recording {
    route: Option<names::Route>,
    wake: bool,
    interrupted_jump: bool,
    release: DictationIntent,
    hidden: bool,
    hold_key: Option<String>,
    target: Target,
    control: Arc<Control>,
    held: bool,
    /// What the pressed key asked for. `target` is where the words go.
    destination: SpeechDestination,
    ending: bool,
}

impl Recording {
    fn stop(&mut self, cancel: bool) {
        self.ending = true;
        if cancel {
            self.control.cancel();
        } else {
            self.control.finish();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    Hold(SpeechDestination),
    Toggle(SpeechDestination),
    Language,
    Microphone,
    Dismiss,
}

fn shortcut(d: &Desktop, k: &Keystroke) -> Option<Shortcut> {
    if k.key == "escape" {
        return Some(Shortcut::Dismiss);
    }
    [
        (WindowKey::Speech, Shortcut::Hold(SpeechDestination::Here)),
        (
            WindowKey::SpeechMaster,
            Shortcut::Hold(SpeechDestination::Master),
        ),
        (
            WindowKey::ToggleSpeech,
            Shortcut::Toggle(SpeechDestination::Here),
        ),
        (
            WindowKey::ToggleSpeechMaster,
            Shortcut::Toggle(SpeechDestination::Master),
        ),
        (WindowKey::Language, Shortcut::Language),
        (WindowKey::Microphone, Shortcut::Microphone),
    ]
    .into_iter()
    .find_map(|(name, action)| d.window_binding(name, k).then_some(action))
}

fn transcript(result: Result<Outcome, String>, heard: String) -> (String, Option<String>) {
    match result {
        Ok(Outcome::Refused) => (heard, Some("Recording could not start. Try again.".into())),
        Ok(Outcome::Text(text)) => (single_line(&text), None),
        // A tentative preview is not evidence against a final silence result.
        Ok(Outcome::NoSpeech | Outcome::Cancelled) => (String::new(), None),
        Err(error) => (heard, Some(format!("Dictation stopped: {error}"))),
    }
}

struct ResultText {
    text: String,
    problem: Option<String>,
    issue: Issue,
}

fn speech_review(text: String, reply: Option<SpeechReply>) -> Option<ResultText> {
    let problem = match reply {
        Some(SpeechReply::Queued) => return None,
        Some(SpeechReply::Refused) => "Pane changed or unavailable. Nothing pasted.".into(),
        Some(SpeechReply::Rejected(reason)) => format!("Pane refused speech. {reason}"),
        None => "Delivery unknown. Check the pane before pasting.".into(),
    };
    Some(ResultText {
        text,
        problem: Some(problem),
        issue: Issue::Temporary,
    })
}

pub(super) struct Dictation {
    serial: u64,
    names: names::Names,
    gesture: crate::input::gesture::Gesture,
    worker: Worker,
    listener: listener::Listener,
    choices: listener::Choices,
    panel: panel::Panel,
    device: Device,
    picker: Option<devices::Picker>,
    recording: Option<Recording>,
    finishing: Vec<Recording>,
    /// The waveform of the newest press. Only the recording draws it.
    meter: Option<gpui::Entity<meter::Meter>>,
    english: bool,
    missing: bool,

    text: String,
    scroll: gpui::ScrollHandle,
    notice: Option<(String, gpui::Task<()>)>,
    // Only problems and drafts for review survive the recording.
    saved: Vec<Arc<ResultText>>,
}

impl Dictation {
    pub(super) fn new(store: &mut Store) -> Self {
        let choices = listener::Choices::load(store);
        let device = choices.device.clone();
        let english = choices.english;
        Self {
            serial: 0,
            names: names::Names::load(store),
            gesture: Default::default(),
            worker: Worker::new(choices.model.clone()),
            choices,
            listener: listener::Listener::load(store),
            panel: Default::default(),
            device,
            picker: None,
            recording: None,
            finishing: vec![],
            meter: None,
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
                if !r.hidden && !r.control.cancelled() && target == id && !self.text.is_empty() =>
            {
                Some(&self.text)
            }
            _ => None,
        }
    }

    fn request_id(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }
    fn can_start(&self) -> bool {
        self.recording
            .as_ref()
            .is_none_or(|r| self.listener.active() && r.ending)
    }
    pub(crate) fn busy_for_jump(&self) -> bool {
        !self.names.pending.is_empty()
            || self.recording.is_some()
            || !self.finishing.is_empty()
            || self.picker.is_some()
    }
    pub(super) fn idle(&self) -> bool {
        self.latest().is_none_or(|r| r.hidden) && self.saved.is_empty() && self.notice.is_none()
    }

    // Finals enter name matching in capture order. Keep cancelled slots
    // until their workers answer, but expose the next live result immediately.
    fn latest(&self) -> Option<&Recording> {
        self.recording
            .iter()
            .chain(self.finishing.iter().rev())
            .chain(self.names.pending.iter().rev().map(|p| &p.recording))
            .find(|r| !r.control.cancelled())
    }

    pub(crate) fn cancel(&mut self) {
        if let Some(r) = &mut self.recording
            && !r.control.cancelled()
        {
            r.stop(true);
        } else if let Some(r) = self.latest() {
            r.control.cancel();
        }
    }

    // Final decoding can outlive both opening and closing an overlay.
    // Preserve the transcript for Copy, but revoke its paste destination.
    pub(super) fn leave_pane(&mut self) {
        for r in self
            .finishing
            .iter_mut()
            .chain(self.names.pending.iter_mut().map(|p| &mut p.recording))
        {
            if let Target::Pane(destination, _) = &mut r.target {
                *destination = None;
            }
        }
        if let Some(Recording {
            target: Target::Pane(destination, _),
            ..
        }) = &mut self.recording
        {
            *destination = None;
        }
    }

    pub(super) fn inactive(&mut self) {
        self.panel.cancel_trial();
        self.gesture = Default::default();
        if let Some(r) = &mut self.recording
            && !r.wake
        {
            r.stop(true);
        }
        self.finishing.retain(|r| {
            if !r.wake {
                r.control.cancel();
            }
            r.wake
        });
        for p in &mut self.names.pending {
            if !p.recording.wake {
                p.recording.stop(true);
            }
        }
    }
    pub(super) fn dialog_changed(&mut self, master_idle: bool) {
        self.inactive();
        // A login dialog does not change the pinned Master destination.
        // Preserve that recording, but never answer a covered proposal.
        for r in self
            .recording
            .iter_mut()
            .chain(&mut self.finishing)
            .chain(self.names.pending.iter_mut().map(|p| &mut p.recording))
        {
            match &mut r.target {
                Target::Master((_, revision)) if r.wake => {
                    if !master_idle {
                        *revision = None;
                    }
                }
                _ => r.stop(true),
            }
        }
    }
    pub(super) fn interrupted(&mut self) {
        self.listener.pause_room();
        self.names.pending.clear();
        self.interrupt_capture();
    }

    // A stream failure leaves already completed results in name matching.
    fn interrupt_capture(&mut self) {
        self.panel.cancel_trial();
        for r in self.finishing.drain(..) {
            r.control.cancel();
        }
        self.gesture = Default::default();
        self.stop(true);
    }

    fn stop(&mut self, cancel: bool) {
        if let Some(r) = &mut self.recording {
            r.stop(cancel);
        }
    }

    pub(crate) fn notify_briefly(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<'_, Desktop>,
    ) {
        // Replacing the task cancels the old timeout, even for repeated silence.
        self.notice = Some((
            message.into(),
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
        self.saved.push(Arc::new(ResultText {
            text: std::mem::take(&mut self.text),
            problem,
            issue,
        }));
    }

    fn review_bytes(&self) -> usize {
        self.saved
            .iter()
            .map(|item| item.text.len() + item.problem.as_ref().map_or(0, String::len))
            .sum()
    }

    fn discard(&mut self, displayed: &Arc<ResultText>) {
        self.saved.retain(|item| !Arc::ptr_eq(item, displayed));
    }

    fn dismiss(&mut self) {
        if self.picker.take().is_some() {
            return;
        }
        if self.latest().is_some() {
            self.cancel();
        } else if self.notice.take().is_none() {
            self.scroll = Default::default();
            self.saved.pop();
        }
    }

    pub(crate) fn chat_notice(&self) -> Option<&str> {
        if self.latest().is_some() {
            return None;
        }
        self.notice.as_ref().map(|n| n.0.as_str())
    }
    pub(crate) fn picking(&self) -> bool {
        self.picker.is_some()
    }
    pub(crate) fn language(&self) -> &'static str {
        if self.english { "English" } else { "Norwegian" }
    }
}

impl Drop for Dictation {
    fn drop(&mut self) {
        self.panel.cancel_trial();
        self.stop(true);
    }
}

impl Desktop {
    pub(crate) fn switch_language(&mut self, cx: &mut Context<'_, Self>) {
        if self.voice.recording.is_some() || self.voice.listener.loading() {
            return;
        }
        if self.voice.listener.active() {
            let mut c = self.voice.choices.clone();
            c.english = !c.english;
            self.configure(c, true, cx);
            return;
        }
        self.voice.english = !self.voice.english;
        self.voice.choices.english = self.voice.english;
        self.remember_voice(false, cx);
        cx.notify();
    }

    fn choose_device(&mut self, device: Device, cx: &mut Context<'_, Self>) {
        let v = &mut self.voice;
        if v.listener.loading() {
            return;
        }
        let mut choices = v.choices.clone();
        choices.device = device.clone();
        if v.listener.active() {
            self.configure(choices, true, cx);
        } else {
            v.device = device;
            v.choices = choices;
            v.missing = false;
            self.remember_voice(true, cx);
        }
    }

    fn remember_voice(&mut self, mic: bool, cx: &mut Context<'_, Self>) {
        let v = &mut self.voice;
        if mic {
            let device = v.device.clone();
            self.settings
                .writer
                .submit(Key::Microphone, None, move |store| {
                    preferences::save_device(store, &device)
                });
        } else {
            self.settings
                .writer
                .save(Key::Language, v.language().into());
            v.notify_briefly(format!("Dictation language: {}", v.language()), cx);
        }
    }

    pub(super) fn voice_saved(&mut self, saved: Saved, cx: &mut Context<'_, Self>) {
        let Saved {
            key,
            listening,
            result,
        } = saved;
        let v = &mut self.voice;
        v.listener.saved(key, listening, result);
        if let Some(error) = v.listener.save_errors.get(&key).cloned() {
            v.notify_briefly(error, cx);
        }
    }

    pub(crate) fn microphones(&mut self, cx: &mut Context<'_, Self>) {
        if self.voice.recording.is_some() {
            return;
        }
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        } else {
            self.scan_inputs(false, cx);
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
            let escape = k.key == "escape" && self.voice.latest().is_some();
            // A chord may remove a short hold and expose an older final.
            // Revoke the displayed result before that transition.
            if escape && kind == Kind::Press {
                self.voice.cancel();
                cx.notify();
            }
            self.chord(false, cx);
            if escape {
                // The cancelled result no longer claims Escape. Keep the rest
                // of this press, or its repeats would reach the pane's agent.
                if kind == Kind::Press {
                    self.consumed_keys.insert(k.key.clone(), false);
                }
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
            Shortcut::Hold(destination) if self.voice.can_start() => {
                self.start_voice(destination, true, cx);
                if let Some(r) = &mut self.voice.recording {
                    r.hold_key = Some(k.key.clone());
                }
            }
            Shortcut::Hold(_) => {}
            Shortcut::Toggle(destination) => self.toggle_speech(destination, cx),
        }
        cx.notify();
        true
    }

    fn intent(&self, r: &Recording) -> String {
        let send = (!r.ending || r.release == DictationIntent::CheckForEnter)
            && r.target.pane_intent(&self.display.nav) == DictationIntent::CheckForEnter;
        let label = r.target.label(send);
        if r.wake {
            format!("Wake word / {label}")
        } else {
            label
        }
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

    fn speech_target(&self, destination: SpeechDestination) -> Option<Target> {
        if destination == SpeechDestination::Master || self.master.open {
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

    fn checked_destination(&self, destination: SpeechDestination) -> Option<Target> {
        self.speech_target(destination)
            .filter(|target| !matches!(target, Target::Pane(Some(d), _) if d.awaiting_restore))
    }

    fn wake_destination(&self) -> Option<Target> {
        let destination = self.voice.choices.destination();
        let covered = self.input_owner().covers();
        if self.settings.open
            || self.voice.picker.is_some()
            || (destination == SpeechDestination::Here && (covered || self.master.open))
        {
            return None;
        }
        let mut target = self.checked_destination(destination)?;
        if let Target::Master((_, revision)) = &mut target
            && covered
            && !self.master.idle_for_speech()
        {
            *revision = None;
        }
        Some(target)
    }

    fn start_voice(
        &mut self,
        destination: SpeechDestination,
        held: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.begin_voice(destination, held, None, cx);
    }

    // A wake brings the control it started with and the destination that was
    // checked for it.
    fn begin_voice(
        &mut self,
        destination: SpeechDestination,
        held: bool,
        wake: Option<(Arc<Control>, Target)>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.voice.picker.is_some() {
            self.voice.dismiss();
        }
        self.voice.notice = None;
        if self.voice.review_bytes() >= REVIEW_BYTES {
            self.voice
                .notify_briefly("Clear saved results before dictating.", cx);
            return;
        }
        // Count presses even before the listener receives its next audio block.
        if wake.is_none()
            && self.voice.finishing.len() + usize::from(self.voice.recording.is_some())
                >= shepr_voice::MAX_RECORDINGS
        {
            self.voice
                .notify_briefly("Listener busy. Try again shortly.", cx);
            return;
        }
        self.master.speaking();
        let (wake, target) = match wake {
            Some((control, target)) => (Some(control), Some(target)),
            None => (None, self.checked_destination(destination)),
        };
        let woke = wake.is_some();
        self.voice.scroll = Default::default();
        let Some(target) = target else {
            if self.speech_target(destination).is_some() {
                self.voice
                    .notify_briefly("Choose Resume or New shell before dictating", cx);
            } else {
                self.voice.notify_briefly("No draft or pane available", cx);
            }
            return;
        };
        let standalone = if self.voice.listener.active() {
            None
        } else {
            match self.voice.listener.microphone() {
                Ok(lease) => Some(lease),
                Err(error) => {
                    self.voice.notify_briefly(error, cx);
                    return;
                }
            }
        };
        let route = self.route(&target);
        let prompt = self.refresh(route.as_ref(), cx);
        let control = wake.unwrap_or_else(|| Arc::new(Control::with_prompt(prompt)));
        let language = if self.voice.english {
            Language::ENGLISH
        } else {
            Language::NORWEGIAN
        };
        let device = self.voice.device.source.clone();
        let (meter, levels) = meter::Meter::start(cx);
        let token = Arc::clone(&control);
        if let Some(mut earlier) = self.voice.recording.take() {
            earlier.interrupted_jump = true;
            self.voice.finishing.push(earlier);
            self.voice.text.clear();
        }
        self.voice.meter = Some(meter);
        self.voice.recording = Some(Recording {
            route,
            wake: woke,
            interrupted_jump: false,
            release: DictationIntent::PasteOnly,
            hidden: false,
            hold_key: None,
            target,
            control,
            held,
            destination,
            ending: false,
        });
        let Some(lease) = standalone else {
            if !woke {
                // A paused room refuses presses. Resume it first, or a press
                // before the next render or level would be cancelled.
                self.sync_prompt(cx);
                self.sync_room();
            }
            self.voice.listener.levels = Some(levels);
            if !woke && !self.voice.listener.press(shepr_voice::Command::Hold(token)) {
                self.voice.recording = None;
                self.voice
                    .notify_briefly("Listener not ready. Try again shortly.", cx);
            }
            return;
        };
        let mut rx =
            self.voice
                .worker
                .start(Arc::clone(&token), device.clone(), language, lease, levels);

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
                self.complete_voice(r, heard, issue, result, cx);
            }
        }
    }

    // Final text from either capture path meets here, before destination checks.
    fn complete_voice(
        &mut self,
        r: Recording,
        heard: String,
        issue: Issue,
        result: Result<Outcome, String>,
        cx: &mut Context<'_, Self>,
    ) {
        let v = &mut self.voice;
        if r.control.cancelled() || matches!(result, Ok(Outcome::Cancelled)) {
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
        // A spoken Cancel can be among the checks that were lost. Any problem
        // here keeps the words for review, in the draft or for copying.
        let reason = reason.or_else(|| {
            (r.control.unchecked() && !text.is_empty())
                .then(|| "A spoken command may have been missed".into())
        });
        v.text = text;
        v.scroll = Default::default();
        if v.text.is_empty() {
            self.master.interrupt_jump();
            if issue != Issue::Temporary {
                v.recover(reason, issue);
            } else if reason.is_some() {
                v.notify_briefly("Dictation stopped. Try again.", cx);
            } else if !r.wake {
                v.notify_briefly("No speech", cx);
            }
            return;
        }
        if reason.is_none() {
            let text = std::mem::take(&mut v.text);
            self.match_names(r, text, cx);
        } else {
            self.deliver_voice(r, reason, issue, None, cx);
        }
    }

    fn deliver_voice(
        &mut self,
        r: Recording,
        reason: Option<String>,
        issue: Issue,
        original: Option<&str>,
        cx: &mut Context<'_, Self>,
    ) {
        let current = self.pane_destination();
        let v = &mut self.voice;
        match r.target {
            Target::Master((id, revision)) => {
                if !self.master.speech_with_original(
                    &id,
                    revision.filter(|_| {
                        r.ending
                            && reason.is_none()
                            && (self.display.dialog.is_none() && self.display.question.is_none()
                                || r.wake && self.master.idle_for_speech())
                    }),
                    &v.text,
                    original,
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
                            reason.map(|message| format!("{message}. Review the Master draft")),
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
                let (tx, rx) = tokio::sync::oneshot::channel();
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
                            .send(Action::Speech(destination, v.text.clone(), r.release, tx))
                            .is_ok()
                }) {
                    worker::failure(&v.device.source, "paste", "Pane changed or unavailable");
                    v.retain_result(Some(
                        "Pane changed or unavailable. Copy the text to keep it.".into(),
                    ));
                    return;
                }
                // Each waiter owns its words independently of the next recording.
                let text = std::mem::take(&mut v.text);
                cx.spawn(async move |this, cx| {
                    let timer = cx
                        .background_executor()
                        .timer(crate::limits::VOICE_REPLY_WAIT);
                    let reply = tokio::select! {
                        result = rx => result.ok(),
                        _ = timer => None,
                    };
                    if let Some(result) = speech_review(text, reply) {
                        let _updated = this.update(cx, |d, cx| {
                            d.voice.saved.push(Arc::new(result));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
        }
        v.text.clear();
    }

    pub(crate) fn owner_input(&mut self) {
        // Recognition may still be finishing after release. The order
        // can still be sent, but must not take over the keyboard later.
        if let Some(r) = self.voice.recording.as_mut()
            && r.ending
        {
            r.interrupted_jump = true;
        }
        for p in &mut self.voice.names.pending {
            p.recording.interrupted_jump = true;
        }
        self.master.owner_input();
    }

    pub(super) fn with_voice(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        if self.settings.open {
            return root;
        }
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
impl Dictation {
    pub(crate) fn test_new() -> Self {
        let scratch = shepr_test_support::ScratchDir::new("voice");
        Self::new(&mut Store::new(scratch.path().to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_shortcuts_appear_once_per_action() {
        let guide = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/config.md");
        let guide = std::fs::read_to_string(guide).expect("shortcut guide");
        let mut seen = std::collections::HashSet::new();
        for row in guide
            .lines()
            .skip_while(|line| *line != "## [window_keys]")
            .skip(1)
            .take_while(|line| !line.starts_with("## "))
            .filter(|line| line.starts_with("| `"))
        {
            for key in row.split('|').nth(1).unwrap_or_default().split(',') {
                let action = key.trim().trim_matches('`');
                assert!(seen.insert(action), "duplicate window shortcut {action}");
            }
        }
        assert!(seen.contains("toggle_speech"));
        assert!(seen.contains("toggle_speech_master"));
    }

    #[test]
    fn decision_and_unavailable_pane_labels_follow_the_destination() {
        assert_eq!(pane_label("work", true), "Send in work");
        assert_eq!(pane_label("work", false), "Paste in work");
        let master = Target::Master(("chat".into(), Some(1)));
        assert_eq!(master.label(false), "Send to Master");
        let master = Target::Master(("chat".into(), None));
        assert_eq!(master.label(true), "Paste in Master draft");
        let lost = Target::Pane(None, "gone".into());
        assert_eq!(lost.label(true), "Save text for copying");
    }

    impl Dictation {
        /// Begin a wake dictation to Master as the listener does, moving a
        /// live one to finishing.
        pub(crate) fn test_wake(&mut self) -> Arc<Control> {
            let control = Arc::new(Control::default());
            let recording = Recording {
                route: None,
                wake: true,
                interrupted_jump: false,
                release: DictationIntent::PasteOnly,
                hidden: false,
                hold_key: None,
                target: Target::Master(("chat".into(), Some(1))),
                control: Arc::clone(&control),
                held: false,
                destination: SpeechDestination::Master,
                ending: false,
            };
            self.finishing.extend(self.recording.replace(recording));
            control
        }
    }

    #[test]
    fn only_queue_admission_releases_the_words() {
        for reply in [
            None,
            Some(SpeechReply::Refused),
            Some(SpeechReply::Rejected("full".into())),
        ] {
            let review = speech_review("words".into(), reply).expect("copy");
            assert_eq!(review.text, "words");
            assert!(review.problem.is_some());
        }
        assert!(speech_review("words".into(), Some(SpeechReply::Queued)).is_none());
    }

    #[test]
    fn errors_and_review_text_survive_picker_and_newer_results() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut voice = Dictation::test_new();
        voice.retain_result(Some("missing device".into()));
        voice.retain_result(Some("missing device".into()));
        voice.text = "review".into();
        voice.retain_result(None);
        voice.picker = Some(Default::default());
        voice.dismiss();
        assert_eq!(voice.saved.len(), 2);
        let displayed = Arc::clone(&voice.saved[0]);
        voice.discard(&displayed);
        assert_eq!(voice.saved.len(), 1);
        assert_eq!(voice.saved[0].text, "review");
        assert!(voice.text.is_empty());
        voice.text = "a".repeat(REVIEW_BYTES);
        voice.retain_result(None);
        assert!(voice.review_bytes() >= REVIEW_BYTES);
        voice.dismiss();
        assert_eq!(voice.review_bytes(), "review".len());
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
