//! A setup owns its callback, input stream and lease. A candidate cannot
//! replace the current setup or its preferences until the stream is ready.
use super::*;
use crate::input::commands::{LOCAL, TRANSCRIPT};
use shepr_platform::ipc::{FlockLock, LockWait, acquire_flock_lock};
use shepr_voice::{
    Command, Event, Listening, Phrase, PhraseSet, Probability, Scope, ThresholdSource, Voice, Wake,
};
use std::{io, path::Path, sync::mpsc, thread};
use tokio::sync::mpsc as queue;

use crate::limits;

pub(super) const WHEN: [&str; 3] = [
    "Always",
    "While something can be stopped",
    "While dictating",
];
pub(super) fn actions() -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        ("cancel", "Cancel this dictation"),
        ("send", "Stop and send this dictation"),
    ]
    .into_iter()
    .chain(
        LOCAL
            .iter()
            .chain(TRANSCRIPT)
            .filter(|c| c.2)
            .map(|c| (c.0.name(), c.1)),
    )
}
pub(super) type Row = (u64, String, usize, String);
#[derive(Clone)]
pub(super) struct Choices {
    pub model: String,
    pub word: String,
    pub cutoff: u8,
    pub pane: bool,
    pub rows: Vec<Row>,
    pub device: Device,
    pub english: bool,
}
fn filename(name: &str, ext: &str) -> bool {
    Path::new(name).file_name().is_some_and(|n| n == name) && name.ends_with(ext)
}
impl Choices {
    /// Where the words after a wake word go.
    pub(super) fn destination(&self) -> shepr_config::SpeechDestination {
        if self.pane {
            shepr_config::SpeechDestination::Here
        } else {
            shepr_config::SpeechDestination::Master
        }
    }

    pub(super) fn load(store: &mut Store) -> Self {
        let (device, english) = preferences::load(store);
        Self::speech(device, english, store, None)
    }
    fn speech(device: Device, english: bool, store: &mut Store, fallback: Option<&Self>) -> Self {
        let mut c = Self {
            model: "nb-whisper-small-q5_0.bin".into(),
            word: String::new(),
            cutoff: 50,
            pane: false,
            rows: vec![],
            device,
            english,
        };
        // One phrase that cannot be used must not cost the owner every other
        // choice. The rows before it win, as they did when phrases could
        // still clash. Name it, since the next save writes the list without.
        let mut ignored = Vec::new();
        if let Some((model, word, cutoff, pane, rows)) = store.read(Key::Speech, |b| {
            let mut data: (String, String, u8, bool, Vec<Row>) = serde_json::from_slice(b).ok()?;
            if !filename(&data.0, ".bin")
                || !(data.1.is_empty() || filename(&data.1, ".onnx"))
                || !(1..=100).contains(&data.2)
            {
                return None;
            }
            for row in std::mem::take(&mut data.4) {
                data.4.push(row);
                if let Err(why) = phrases(&data.4)
                    && let Some((_, text, ..)) = data.4.pop()
                {
                    ignored.push(format!("Ignored the saved phrase {text:?}. {why}"));
                }
            }
            Some(data)
        }) {
            (c.model, c.word, c.cutoff, c.pane, c.rows) = (model, word, cutoff, pane, rows);
        } else if let Some(previous) = fallback {
            return previous.clone();
        }
        store
            .problems
            .extend(ignored.into_iter().map(|e| (Key::Speech, e)));
        c
    }
    fn save(&self, previous: &Self, store: &mut Store) -> io::Result<()> {
        std::fs::create_dir_all(&store.root)?;
        let _guard = acquire_flock_lock(&store.root.join("speech.lock"), LockWait::UntilFree)?;
        // The live setup must keep the values its engine was prepared with.
        // Merge only on disk, using the last choices displayed in this window.
        let mut current = Self::speech(self.device.clone(), self.english, store, Some(previous));
        if self.model != previous.model {
            current.model.clone_from(&self.model);
        }
        if self.word != previous.word {
            current.word.clone_from(&self.word);
        }
        if self.cutoff != previous.cutoff {
            current.cutoff = self.cutoff;
        }
        if self.pane != previous.pane {
            current.pane = self.pane;
        }
        if self.rows != previous.rows {
            current.rows.clone_from(&self.rows);
        }
        store.write(
            Key::Speech,
            &serde_json::to_vec(&(
                current.model,
                current.word,
                current.cutoff,
                current.pane,
                current.rows,
            ))?,
        )
    }
    pub(super) fn language(&self) -> Language {
        if self.english {
            Language::ENGLISH
        } else {
            Language::NORWEGIAN
        }
    }
}
pub(super) fn phrases(rows: &[Row]) -> Result<PhraseSet, String> {
    let mut result = Vec::<Phrase>::new();
    for (id, text, when, action) in rows {
        let scope = *[Scope::Always, Scope::Busy, Scope::Dictating]
            .get(*when)
            .ok_or("Unknown condition")?;
        if !actions().any(|a| a.0 == action) {
            return Err("Unknown action".into());
        }
        let mut p = Phrase::new(*id, scope, text).map_err(|e| e.to_string())?;
        if action.starts_with("interrupt") {
            p.bind_to_work();
        }
        result.push(p);
    }
    PhraseSet::new(result).map_err(|e| e.to_string())
}
fn manifest(bytes: &[u8]) -> io::Result<Option<Probability>> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    let object = value
        .as_object()
        .ok_or_else(|| io::Error::other("Expected an object"))?;
    object
        .get("probability_cutoff")
        .map(|n| {
            let n: f32 = serde_json::from_value(n.clone())?;
            Probability::new(n)
                .filter(|_| n > 0.)
                .ok_or_else(|| io::Error::other("Expected a cutoff above zero and at most one"))
        })
        .transpose()
}

#[derive(Default)]
struct Room {
    revision: u64,
    // Outer None means paused. Phrases also work without a wake destination.
    displayed: Option<(Option<Target>, Option<names::Route>)>,
    pauses_pending: usize,
}

impl Room {
    fn pause(&mut self) -> bool {
        self.displayed.take().is_some()
    }

    fn show(&mut self, target: Option<Target>, route: Option<names::Route>) -> Option<u64> {
        let displayed = (target, route);
        if self.displayed.as_ref() == Some(&displayed) {
            return None;
        }
        self.revision += 1;
        self.displayed = Some(displayed);
        Some(self.revision)
    }

    fn accepts_phrases(&self) -> bool {
        self.displayed.is_some() && self.pauses_pending == 0
    }

    fn accepts(&self, revision: u64, target: &Target, route: Option<&names::Route>) -> bool {
        self.revision == revision
            && self.displayed.as_ref().is_some_and(|(shown, names)| {
                shown.as_ref() == Some(target) && names.as_ref() == route
            })
    }
}

struct Run {
    room: Room,
    id: u64,
    life: Arc<Control>,
    tx: mpsc::SyncSender<Command>,
    lease: Option<Arc<FlockLock>>,
    choices: Choices,
    busy_pending: usize,
    waiting: Waiting,
}

/// State the listener has not been given yet. Only the newest value of each
/// matters, so a listener that falls behind costs no memory and loses
/// nothing. The flags count each pause and work change once, as the listener
/// answers it once.
#[derive(Default)]
struct Waiting {
    pause: bool,
    busy: Option<bool>,
    prompt: Option<String>,
    room: Option<u64>,
}

impl Run {
    fn update(&mut self, command: Command) {
        let waiting = &mut self.waiting;
        match command {
            Command::Room(None) => {
                waiting.room = None;
                if !std::mem::replace(&mut waiting.pause, true) {
                    self.room.pauses_pending += 1;
                }
            }
            Command::Room(room) => waiting.room = room,
            Command::Busy(busy) => {
                if waiting.busy.replace(busy).is_none() {
                    self.busy_pending += 1;
                }
            }
            Command::WakePrompt(prompt) => waiting.prompt = Some(prompt),
            Command::Hold(_) | Command::Try(..) => return,
        }
        self.flush();
    }

    /// Hands over what fits. The listener's own events call this again, so
    /// the rest follows once it catches up. A pause goes first, and a prompt
    /// goes before the room revision it belongs to.
    fn flush(&mut self) -> bool {
        let waiting = &mut self.waiting;
        if waiting.pause {
            if self.tx.try_send(Command::Room(None)).is_err() {
                return false;
            }
            waiting.pause = false;
        }
        if let Some(busy) = waiting.busy {
            if self.tx.try_send(Command::Busy(busy)).is_err() {
                return false;
            }
            waiting.busy = None;
        }
        if let Some(prompt) = waiting.prompt.take()
            && let Err(
                mpsc::TrySendError::Full(command) | mpsc::TrySendError::Disconnected(command),
            ) = self.tx.try_send(Command::WakePrompt(prompt))
        {
            if let Command::WakePrompt(prompt) = command {
                waiting.prompt = Some(prompt);
            }
            return false;
        }
        if let Some(room) = waiting.room {
            if self.tx.try_send(Command::Room(Some(room))).is_err() {
                return false;
            }
            waiting.room = None;
        }
        true
    }

    /// A press is only taken after every state change before it. A listener
    /// too far behind refuses it, which leaves an active recording alone.
    fn press(&mut self, command: Command) -> bool {
        self.flush() && self.tx.try_send(command).is_ok()
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        self.life.cancel();
    }
}
enum Signal {
    Ready(Voice, bool, Option<f32>),
    Audio(Event),
    Level(tokio::sync::watch::Receiver<(Option<Arc<Control>>, f32)>),
    Failed(String),
}
type Message = (u64, Signal);
#[derive(Default, PartialEq)]
struct Work {
    master: Option<(String, usize)>,
    agent: Option<(shepr_client::WindowTarget, shepr_protocol::ClientShellAgent)>,
    in_master: bool,
}
impl Work {
    fn available(&self, action: &str) -> bool {
        match action {
            "interrupt_master" => self.master.is_some(),
            "interrupt" if self.in_master => self.master.is_some(),
            "interrupt_agent" | "interrupt" => self.agent.is_some(),
            _ => self.master.is_some() || self.agent.is_some(),
        }
    }
}
#[derive(Default)]
pub(super) struct Listener {
    next: u64,
    run: Option<Run>,
    pending: Option<Run>,
    /// This window's own lease. A stopped run holds it until its thread has
    /// ended, and must not read as another window meanwhile.
    lease: std::sync::Weak<FlockLock>,
    events: Option<queue::UnboundedSender<Message>>,
    busy: Work,
    pub error: String,
    pub enabled: bool,
    root: std::path::PathBuf,
    persisted: bool,
    pub save_errors: std::collections::BTreeMap<Key, String>,
    pub override_value: Option<f32>,
    pub levels: Option<tokio::sync::watch::Sender<meter::Levels>>,
}
impl Listener {
    pub(super) fn microphone(&mut self) -> Result<Arc<FlockLock>, String> {
        let lease = self.lease.upgrade().map_or_else(|| lock(&self.root), Ok)?;
        self.lease = Arc::downgrade(&lease);
        Ok(lease)
    }

    pub(super) fn load(store: &mut Store) -> Self {
        let enabled = store
            .read(Key::Listening, |b| serde_json::from_slice(b).ok())
            .unwrap_or(false);
        Self {
            enabled,
            root: store.root.clone(),
            persisted: enabled,
            ..Default::default()
        }
    }
    pub(super) fn remember(&mut self, on: bool, writer: &Writer) {
        self.enabled = on;
        writer.submit(Key::Listening, Some(on), move |store| {
            store.write(Key::Listening, if on { b"true" } else { b"false" })
        });
    }

    pub(super) fn saved(&mut self, key: Key, listening: Option<bool>, result: io::Result<()>) {
        if let Err(error) = result {
            let mut message = format!("Cannot save {}. {error}", key.name());
            if key == Key::Listening && self.persisted {
                message.push_str(" Listening is saved as On for next launch.");
            }
            self.save_errors.insert(key, message);
        } else {
            // The button can have changed again while this save was pending.
            if let Some(on) = listening {
                self.persisted = on;
            }
            self.save_errors.remove(&key);
        }
    }

    pub(super) fn pause_room(&mut self) {
        if let Some(run) = &mut self.run
            && run.room.pause()
        {
            run.update(Command::Room(None));
        }
    }

    pub(super) fn active(&self) -> bool {
        self.run.is_some()
    }
    pub(super) fn loading(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn open(&self) -> bool {
        self.active() || self.pending.as_ref().is_some_and(|p| p.lease.is_some())
    }
    /// Whether the listener took this press.
    pub(super) fn press(&mut self, command: Command) -> bool {
        self.run.as_mut().is_some_and(|r| r.press(command))
    }
    pub(super) fn wake_prompt(&mut self, prompt: String) {
        if let Some(run) = &mut self.run {
            run.update(Command::WakePrompt(prompt));
        }
    }
    fn busy(&self) -> bool {
        self.busy.available("")
    }
}
fn lock(root: &Path) -> Result<Arc<FlockLock>, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = root.join("listener.lock");
    acquire_flock_lock(&path, LockWait::FailIfHeld)
        .map(Arc::new)
        .map_err(|e| {
            if e.kind() == io::ErrorKind::WouldBlock {
                "Another window is listening. Turn it off there first.".into()
            } else {
                format!("Cannot lock microphone. {e}")
            }
        })
}
impl Desktop {
    fn work(&self) -> Work {
        Work {
            master: self.master.working_revision(),
            agent: self
                .display
                .destination()
                .filter(|_| !self.panes_covered())
                .and_then(|d| self.display.nav.working_agent(d))
                .map(|(target, mut agent)| {
                    agent.terminal_title = None;
                    agent.terminal_title_stripped = None;
                    (target, agent)
                }),
            in_master: self.master.open,
        }
    }
    pub(crate) fn interrupt_work(&mut self, name: &str, cx: &mut Context<'_, Self>) {
        let work = self.work();
        if name == "interrupt_master" || (name == "interrupt" && work.in_master) {
            if !work
                .master
                .is_some_and(|(id, revision)| self.master.interrupt(id, revision))
            {
                self.voice
                    .notify_briefly("No interruptible Master turn", cx);
            }
        } else if let Some((target, agent)) = work.agent {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let id = self.voice.request_id();
            let queued = self
                .actions
                .send(Action::Interrupt(target, agent, id, tx))
                .is_ok();
            cx.spawn(async move |this, cx| {
                let answer = tokio::select! {
                    r=rx=>r.ok(),
                    _=cx.background_executor().timer(crate::limits::VOICE_REPLY_WAIT)=>None,
                };
                let _updated = this.update(cx, |d, cx| {
                    use shepr_protocol::command::InterruptOutcome;
                    let message = match answer {
                        Some(InterruptOutcome::Queued) => "Agent interrupt queued".into(),
                        Some(InterruptOutcome::Refused(reason)) => {
                            format!("Agent interrupt refused. {reason}")
                        }
                        None if !queued => "Agent interrupt not sent".into(),
                        None => "Agent interrupt delivery unknown".to_string(),
                    };
                    d.voice.notify_briefly(message, cx);
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.voice
                .notify_briefly("No working agent in the focused pane", cx);
        }
        cx.notify();
    }

    pub(super) fn sync_room(&mut self) {
        if self.settings.open {
            self.voice.listener.pause_room();
            return;
        }
        if !self.voice.listener.active() {
            return;
        }
        let target = if self.voice.choices.word.is_empty() {
            None
        } else {
            self.wake_destination()
        };
        let route = target.as_ref().and_then(|t| self.route(t));
        if let Some(run) = &mut self.voice.listener.run
            && let Some(revision) = run.room.show(target, route)
        {
            run.update(Command::Room(Some(revision)));
        }
    }

    pub(crate) fn listen_events(&mut self, w: &gpui::Window, cx: &mut Context<'_, Self>) {
        // FIFO: install the route's prompt before enabling its revision.
        // A later vocabulary refresh alone keeps that revision valid.
        self.sync_prompt(cx);
        self.sync_room();
        let busy = self.work();
        let l = &mut self.voice.listener;
        if l.busy != busy {
            l.busy = busy;
            let busy = l.busy();
            for r in l.run.iter_mut().chain(&mut l.pending) {
                r.update(Command::Busy(busy));
            }
        }
        if l.events.is_some() {
            return;
        }
        let (tx, mut rx) = queue::unbounded_channel();
        l.events = Some(tx);
        if l.enabled {
            if self.voice.choices.word.is_empty() && self.voice.choices.rows.is_empty() {
                l.error = "Choose a wake word or add a phrase in Settings.".into();
            } else {
                self.configure(self.voice.choices.clone(), true, cx);
            }
        }
        cx.spawn_in(w, async move |this, cx| {
            while let Some((id, msg)) = rx.recv().await {
                if this
                    .update_in(cx, |d, w, cx| d.listener_event(id, msg, w, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn configure(&mut self, choices: Choices, on: bool, cx: &mut Context<'_, Self>) {
        cx.notify();
        let work = self.work();
        let v = &mut self.voice;
        let l = &mut v.listener;
        if !l.open() {
            l.busy = work;
        }
        if l.loading() || v.recording.is_some() || !v.finishing.is_empty() {
            l.error = "Wait for the current operation to finish.".into();
            return;
        }
        let lease = if on {
            match l.microphone() {
                Ok(f) => Some(f),
                Err(e) => {
                    l.error = e;
                    return;
                }
            }
        } else {
            None
        };
        let Some(events) = l.events.clone() else {
            return;
        };
        l.error.clear();
        l.next += 1;
        let id = l.next;
        let (tx, rx) = mpsc::sync_channel(limits::LISTENER_COMMANDS);
        let life = Arc::new(Control::default());
        let lifetime = Arc::clone(&life);
        let c = choices.clone();
        let busy = l.busy();
        let engine = v.worker.prepare(c.model.clone());
        // The thread owns the lease through decoder and phrase worker joins.
        // Dropping the GUI handle revokes its id without waiting for IO.
        let stream_lease = lease.clone();
        let _listener = thread::spawn(move || {
            let _lease = stream_lease;
            let publish = |msg| {
                drop(events.send((id, msg)));
            };
            let setup = || -> Result<(), String> {
                let device = &c.device.source;
                let voice = loop {
                    if lifetime.cancelled() {
                        return Ok(());
                    }
                    match engine.recv_timeout(limits::SPEECH_SETUP_POLL) {
                        Ok(Ok(voice)) => break voice,
                        Ok(Err(error)) => {
                            worker::failure(device, "load models", &error.cause);
                            return Err(error.advice);
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            worker::failure(device, "load models", "speech worker stopped");
                            return Err("Speech worker stopped.".into());
                        }
                    }
                };
                if lifetime.cancelled() {
                    return Ok(());
                }
                if !on {
                    publish(Signal::Ready(voice, false, None));
                    return Ok(());
                }
                let wake = if c.word.is_empty() {
                    None
                } else {
                    let root = worker::root().inspect_err(|error| {
                        worker::failure(device, "locate wake word", error);
                    })?;
                    let path = root.join("wake_word").join(&c.word);
                    Some(
                        Wake::load(
                            &path,
                            Probability::new(f32::from(c.cutoff) / 100.),
                            manifest,
                        )
                        .map_err(|e| {
                            worker::failure(device, "load wake word", &format!("{e:#}"));
                            format!(
                                "Cannot load {}. Check the wake networks and manifest.",
                                c.word
                            )
                        })?,
                    )
                };
                if lifetime.cancelled() {
                    return Ok(());
                }
                let threshold = wake.as_ref().and_then(|w| match w.threshold {
                    ThresholdSource::Manifest(p) => Some(p.get()),
                    _ => None,
                });
                let listener =
                    Listening::new(voice.clone(), c.language(), wake, phrases(&c.rows)?, busy)
                        .map_err(|e| {
                            worker::failure(device, "prepare listener", &format!("{e:#}"));
                            "Cannot prepare speech detection."
                        })?;
                // Keep one outstanding room heartbeat, including while idle.
                // Never coalesce actions or completions.
                let (levels, _) = tokio::sync::watch::channel((None, 0_f32));
                listener
                    .run(&c.device.source, &lifetime, &rx, |e| match e {
                        Event::Ready { fallback } => {
                            publish(Signal::Ready(voice.clone(), fallback, threshold));
                        }
                        Event::Fault(step, cause) => worker::failure(device, step, &cause),
                        Event::Level(control, value) => {
                            drop(levels.send_replace((control, value)));
                            if levels.receiver_count() == 0 {
                                publish(Signal::Level(levels.subscribe()));
                            }
                        }
                        // The run error below includes this step and its source.
                        Event::MicrophoneLost(_) => {}
                        other => publish(Signal::Audio(other)),
                    })
                    .map_err(|error| {
                        if let Some(step) = error.downcast_ref::<shepr_voice::MicrophoneStep>() {
                            worker::failure(device, &step.to_string(), &format!("{error:#}"));
                            format!("Microphone failure ({step}). Check the microphone and retry.")
                        } else {
                            worker::failure(device, "listener", &format!("{error:#}"));
                            "Speech processing stopped. Check speech settings.".to_owned()
                        }
                    })
            };
            if let Err(e) = setup() {
                publish(Signal::Failed(e));
            }
        });
        l.pending = Some(Run {
            id,
            life,
            tx,
            lease,
            room: Room::default(),
            busy_pending: 0,
            waiting: Waiting::default(),
            choices,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(limits::SPEECH_SETUP).await;
            drop(this.update(cx, |d, cx| {
                let listener = &mut d.voice.listener;
                if let Some(run) = listener.pending.take_if(|run| run.id == id) {
                    worker::failure(&run.choices.device.source, "prepare listener", "timed out");
                    listener.error = "Speech setup timed out. Retry in Settings.".into();
                    cx.notify();
                }
            }));
        })
        .detach();
    }

    pub(super) fn off(&mut self, cx: &mut Context<'_, Self>) {
        self.stop_listener(true, cx);
        self.voice.listener.remember(false, &self.settings.writer);
    }
    fn stop_listener(&mut self, discard_completed: bool, cx: &mut Context<'_, Self>) {
        let v = &mut self.voice;
        v.listener.pending = None;
        if v.listener.run.take().is_some() {
            if discard_completed {
                v.interrupted();
            } else {
                v.interrupt_capture();
            }
            v.recording = None;
            v.text.clear();
            v.listener.levels = None;
        }
        v.listener.error.clear();
        v.listener.override_value = None;
        v.panel.cancel_trial();
        cx.notify();
    }

    fn listener_event(
        &mut self,
        id: u64,
        msg: Signal,
        w: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) {
        // A covered or minimized window may not render for a long time, and a
        // painted decision becomes a destination without another render. Follow
        // both at the pace of the microphone, or every wake until the next
        // render would be refused as meant for an earlier display.
        if let Signal::Level(levels) = &msg {
            if self
                .voice
                .listener
                .run
                .as_ref()
                .is_none_or(|run| run.id != id)
            {
                return;
            }
            self.sync_prompt(cx);
            self.sync_room();
            // The listener just took a block, so its queue has room again.
            if let Some(run) = &mut self.voice.listener.run {
                run.flush();
            }
            let (control, value) = &*levels.borrow();
            if let Some(control) = control
                && self
                    .voice
                    .recording
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(&r.control, control))
                && let Some(history) = &self.voice.listener.levels
            {
                worker::level_history(history, *value);
            }
            return;
        }
        let work = self.work();
        let covered = self.input_owner().covers();
        let v = &mut self.voice;
        if v.listener.pending.as_ref().is_some_and(|p| p.id == id) {
            let Some(run) = v.listener.pending.take() else {
                return;
            };
            match msg {
                Signal::Ready(engine, fallback, threshold) => {
                    if v.recording.is_some() || !v.finishing.is_empty() {
                        v.listener.error = "Recording in progress. Retry the change.".into();
                        cx.notify();
                        return;
                    }
                    let c = run.choices.clone();
                    let mic = c.device.source != v.device.source;
                    let language = c.english != v.english;
                    let changed = c.model != v.choices.model
                        || c.word != v.choices.word
                        || c.cutoff != v.choices.cutoff
                        || c.pane != v.choices.pane
                        || c.rows != v.choices.rows;
                    v.worker.adopt(c.model.clone(), engine);
                    v.device = c.device.clone();
                    v.english = c.english;
                    if run.lease.is_some() && fallback && !v.missing {
                        v.notify_briefly("Microphone unavailable. Using system default.", cx);
                    }
                    if run.lease.is_some() {
                        v.missing = fallback;
                    }
                    let previous = std::mem::replace(&mut v.choices, c);
                    v.listener.override_value = threshold;
                    if run.lease.is_some() {
                        v.listener.run = Some(run);
                        v.names.wake = None;
                    }
                    if changed {
                        v.save_choices(previous, &self.settings.writer);
                    }
                    if mic {
                        self.remember_voice(true, cx);
                    }
                    if language {
                        self.remember_voice(false, cx);
                    }
                }
                Signal::Failed(error) => v.listener.error = error,
                Signal::Audio(_) | Signal::Level(_) => {
                    v.listener.pending = Some(run);
                    return;
                }
            }
            cx.notify();
            return;
        }
        if !v.listener.run.as_ref().is_some_and(|r| r.id == id) {
            return;
        }
        let e = match msg {
            Signal::Failed(error) => {
                self.stop_listener(false, cx);
                self.voice.listener.error = error.clone();
                self.voice.notify_briefly(error, cx);
                return;
            }
            Signal::Ready(..) | Signal::Level(_) => return,
            Signal::Audio(e) => e,
        };
        // A previous final may arrive after a new wake or press. Never
        // use the new draft, meter or destination for the older control.
        if let Event::Finished(control, _) | Event::DictationFailed(control) = &e
            && let Some(i) = v
                .finishing
                .iter()
                .position(|r| Arc::ptr_eq(&r.control, control))
        {
            let earlier = v.finishing.remove(i);
            if let Event::Finished(_, outcome) = e {
                let draft = std::mem::take(&mut v.text);
                self.complete_voice(earlier, String::new(), Issue::Temporary, Ok(outcome), cx);
                self.voice.text = draft;
            } else {
                v.notify_briefly("Dictation failed. Nothing sent.", cx);
            }
            cx.notify();
            return;
        }
        let failed = matches!(e, Event::DictationFailed(_));
        let same = |control: &Arc<Control>| {
            v.recording
                .as_ref()
                .is_some_and(|r| Arc::ptr_eq(&r.control, control) && !r.control.cancelled())
        };
        match e {
            Event::BusyApplied => {
                if let Some(run) = &mut v.listener.run {
                    run.busy_pending = run.busy_pending.saturating_sub(1);
                }
                return;
            }
            Event::RoomPaused => {
                // FIFO barrier. Even if Settings already closed, earlier
                // phrase events belong to the room before the pause.
                if let Some(run) = &mut v.listener.run {
                    run.room.pauses_pending = run.room.pauses_pending.saturating_sub(1);
                }
                return;
            }
            Event::Wake(control, revision) => {
                let destination = self.voice.choices.destination();
                let Some(target) = self.wake_destination() else {
                    control.cancel();
                    self.voice.notify_briefly(
                        if self.settings.open {
                            "Wake paused in Settings"
                        } else if self.master.open && self.voice.choices.pane {
                            "Wake needs a visible pane"
                        } else {
                            "Wake unavailable. Finish the open dialog or choose a pane."
                        },
                        cx,
                    );
                    cx.notify();
                    return;
                };
                let route = self.route(&target);
                if !self
                    .voice
                    .listener
                    .run
                    .as_ref()
                    .is_some_and(|run| run.room.accepts(revision, &target, route.as_ref()))
                {
                    control.cancel();
                    self.voice
                        .notify_briefly("Display changed. Say the wake word again.", cx);
                    cx.notify();
                    return;
                }
                if !self.voice.can_start() {
                    control.cancel();
                    self.voice
                        .notify_briefly("Finish the current recording first.", cx);
                    cx.notify();
                    return;
                }
                self.begin_voice(destination, false, Some((Arc::clone(&control), target)), cx);
                if !self
                    .voice
                    .recording
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(&r.control, &control))
                {
                    control.cancel();
                }
            }
            Event::Progress(control, p) if same(&control) => {
                if matches!(p, Progress::Finalizing) {
                    self.finish_voice();
                }
                self.voice_update(Update::Live(p), cx);
            }
            Event::Finished(control, outcome) if same(&control) => {
                if v.recording.as_ref().is_some_and(|r| r.wake) {
                    self.finish_voice();
                }
                self.voice_update(
                    Update::Done(Ok(outcome), String::new(), Issue::Temporary),
                    cx,
                );
            }
            Event::Finished(control, _) | Event::DictationFailed(control)
                if v.recording
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(&r.control, &control)) =>
            {
                self.voice_update(
                    Update::Done(Ok(Outcome::Cancelled), String::new(), Issue::Temporary),
                    cx,
                );
                if failed {
                    self.voice
                        .notify_briefly("Dictation failed. Nothing sent.", cx);
                }
            }
            Event::Phrase { id, recording } => {
                if !v
                    .listener
                    .run
                    .as_ref()
                    .is_some_and(|r| r.room.accepts_phrases())
                {
                    return;
                }
                let covered = covered || v.picker.is_some();
                let Some((_, _, scope, action)) = v.choices.rows.iter().find(|r| r.0 == id) else {
                    return;
                };
                let (scope, action) = (*scope, action.clone());
                let dictating = recording.is_some();
                match v.phrase_action(recording.as_ref(), &action) {
                    PhraseAction::Ignore => return,
                    PhraseAction::Cancelled => {
                        cx.notify();
                        return;
                    }
                    PhraseAction::Dispatch => {}
                }
                if covered || (scope == 2 && !dictating) {
                    return;
                }
                let interrupt = action.starts_with("interrupt");
                if (scope == 1 || interrupt)
                    && (v.listener.run.as_ref().is_none_or(|r| r.busy_pending > 0)
                        || v.listener.busy != work
                        || (scope == 1 && !work.available(&action)))
                {
                    if interrupt {
                        v.notify_briefly("Interrupt skipped. Work changed or unavailable.", cx);
                        cx.notify();
                    }
                    return;
                }
                match action.as_str() {
                    "send" => self.finish_voice(),
                    name if TRANSCRIPT.iter().any(|c| c.0.name() == name && c.2)
                        && self.master.open =>
                    {
                        self.master.navigate_transcript(name, cx);
                    }
                    name => {
                        let Some(command) = LOCAL.iter().find(|c| c.0.name() == name && c.2) else {
                            return;
                        };
                        self.local_command(command.0, w, cx);
                    }
                }
            }
            Event::WakeRefused => v.notify_briefly("Listener busy. Say the wake word again.", cx),
            Event::PhraseCheckSkipped => v.notify_briefly("Some phrase checks were skipped", cx),
            _ => return,
        }
        cx.notify();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PhraseAction {
    Ignore,
    Cancelled,
    Dispatch,
}

impl Dictation {
    // Room commands require no current recording. During capture all actions
    // are eligible for the usual scope and work checks. After release only
    // Cancel can still affect the original recording. A late command must
    // never act on a newer hold or on the view behind it.
    fn phrase_action(&mut self, control: Option<&Arc<Control>>, action: &str) -> PhraseAction {
        let Some(control) = control else {
            return if self.recording.is_none() && !matches!(action, "cancel" | "send") {
                PhraseAction::Dispatch
            } else {
                PhraseAction::Ignore
            };
        };
        let Some(r) = self
            .recording
            .iter_mut()
            .chain(&mut self.finishing)
            .find(|r| Arc::ptr_eq(&r.control, control))
        else {
            return PhraseAction::Ignore;
        };
        if control.cancelled() {
            PhraseAction::Ignore
        } else if action == "cancel" {
            // An open dialog or a change of work must not release words
            // the owner cancelled.
            r.stop(true);
            PhraseAction::Cancelled
        } else if r.ending {
            PhraseAction::Ignore
        } else {
            PhraseAction::Dispatch
        }
    }

    pub(super) fn save_choices(&self, previous: Choices, writer: &Writer) {
        let choices = self.choices.clone();
        writer.submit(Key::Speech, None, move |store| {
            choices.save(&previous, store)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_phrases_follow_release_even_after_another_hold() {
        let _env = shepr_test_support::IsolatedEnv::new();
        for another in [false, true] {
            let mut voice = Dictation::test_new();
            let first = voice.test_wake();
            let commands = ["send", "interrupt", "next_machine", "master_next"];
            for action in commands {
                assert_eq!(
                    voice.phrase_action(Some(&first), action),
                    PhraseAction::Dispatch
                );
            }
            voice.stop(false);
            let next = another.then(|| voice.test_wake());
            for action in commands {
                assert_eq!(
                    voice.phrase_action(Some(&first), action),
                    PhraseAction::Ignore
                );
            }
            assert_eq!(
                voice.phrase_action(Some(&first), "cancel"),
                PhraseAction::Cancelled
            );
            assert!(first.cancelled());
            if let Some(next) = next {
                assert!(!next.cancelled());
                assert_eq!(
                    voice.phrase_action(Some(&next), "send"),
                    PhraseAction::Dispatch
                );
            }
        }
    }

    #[test]
    fn failed_off_survives_navigation_and_other_saves() -> io::Result<()> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let mut store = Store::new(env.path().join("gui"));
        let path = store.root.join(Key::Listening.name());
        let mut listener = Listener::load(&mut store);
        let (writer, mut reports, worker) = Writer::start(store)?;
        let mut receive = |listener: &mut Listener| -> io::Result<()> {
            let saved = reports
                .blocking_recv()
                .ok_or_else(|| io::Error::other("missing report"))?;
            listener.saved(saved.key, saved.listening, saved.result);
            Ok(())
        };
        listener.remember(true, &writer);
        receive(&mut listener)?;
        std::fs::remove_file(&path)?;
        std::fs::create_dir(&path)?;
        listener.remember(false, &writer);
        receive(&mut listener)?;
        listener.error.clear();
        listener.saved(Key::Names, None, Ok(()));
        assert!(!listener.enabled && listener.persisted);
        assert!(listener.save_errors[&Key::Listening].contains("On"));
        std::fs::remove_dir(path)?;
        listener.remember(false, &writer);
        receive(&mut listener)?;
        assert!(!listener.persisted && listener.save_errors.is_empty());
        writer.finish(worker).map_err(io::Error::other)?;
        Ok(())
    }

    #[test]
    fn queued_wake_requires_the_same_display_even_after_returning() {
        let mut room = Room::default();
        let draft = || Target::Master(("chat".into(), None));
        let decision = || Target::Master(("chat".into(), Some(4)));
        assert!(!room.accepts(0, &draft(), None));
        assert_eq!(room.show(Some(draft()), None), Some(1));
        assert!(room.show(Some(draft()), None).is_none());
        assert!(room.accepts(1, &draft(), None));
        assert!(!room.accepts(1, &decision(), None));
        assert_eq!(room.show(Some(decision()), None), Some(2));
        assert_eq!(room.show(Some(draft()), None), Some(3));
        assert!(!room.accepts(1, &draft(), None));
        assert!(room.pause());
        room.pauses_pending += 1;
        assert!(!room.accepts(3, &draft(), None));
        assert_eq!(room.show(Some(draft()), None), Some(4));
        assert!(!room.accepts(3, &draft(), None));
        assert!(!room.accepts_phrases());
        room.pauses_pending -= 1;
        assert!(room.accepts_phrases());
        assert!(room.accepts(4, &draft(), None));
    }

    #[test]
    fn no_implicit_actions_or_ambiguous_words() {
        let mut rows = vec![(1, "Stopp!".to_string(), 2, "cancel".to_string())];
        assert!(phrases(&rows).is_ok());
        rows.push((2, "stopp stopp".into(), 1, "send".into()));
        assert!(phrases(&rows).is_err());
        rows[1].1 = "stopp nå".into();
        assert!(phrases(&rows).is_ok());
        for unsafe_action in ["paste", "close_pane", "approve", "restart", "future"] {
            rows[1].3 = unsafe_action.into();
            assert!(phrases(&rows).is_err());
        }
    }

    #[test]
    fn combined_interrupt_does_not_fall_back_to_hidden_master() {
        let mut w = Work {
            master: Some(("chat".to_owned(), 7)),
            ..Default::default()
        };
        assert!(!w.available("interrupt"));
        assert!(w.available("interrupt_master"));
        w.in_master = true;
        assert!(w.available("interrupt"));
        assert!(!w.available("interrupt_agent"));
    }

    #[test]
    fn only_positive_top_level_manifest_cutoffs() -> io::Result<()> {
        assert_eq!(
            manifest(br#"{"probability_cutoff":0.7}"#)?,
            Probability::new(0.7)
        );
        assert_eq!(manifest(br#"{"micro":{"probability_cutoff":1}}"#)?, None);
        for bad in ["0", "-1", "2", "null", "false", "[]"] {
            assert!(manifest(format!(r#"{{"probability_cutoff":{bad}}}"#).as_bytes()).is_err());
        }
        Ok(())
    }

    #[test]
    fn cancelled_setup_retires_before_the_lease_is_released() -> Result<(), String> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let (tx, commands) = mpsc::sync_channel(limits::LISTENER_COMMANDS);
        let life = Arc::new(Control::default());
        let mut store = Store::new(env.path().join("gui"));
        let lease = lock(&store.root)?;
        let stream = Arc::clone(&lease);
        let mut listener = Listener {
            pending: Some(Run {
                room: Room::default(),
                id: 1,
                life: Arc::clone(&life),
                tx,
                lease: Some(lease),
                choices: Choices::load(&mut store),
                busy_pending: 0,
                waiting: Waiting::default(),
            }),
            ..Default::default()
        };
        assert!(listener.loading() && !listener.active());
        assert!(listener.open());
        // A listener that falls behind keeps running. It gets the newest
        // state once it catches up, and refuses presses until then.
        let run = listener.pending.as_mut().ok_or("missing setup")?;
        for _ in 0..limits::LISTENER_COMMANDS {
            run.update(Command::Busy(true));
        }
        for prompt in ["old", "new"] {
            run.update(Command::Room(Some(1)));
            run.update(Command::Room(None));
            run.update(Command::Busy(false));
            run.update(Command::WakePrompt(prompt.into()));
            run.update(Command::Room(Some(2)));
        }
        assert!(!run.press(Command::Hold(Arc::default())));
        assert!(!life.cancelled());
        assert_eq!(run.busy_pending, limits::LISTENER_COMMANDS + 1);
        assert_eq!(run.room.pauses_pending, 1);
        assert_eq!(commands.try_iter().count(), limits::LISTENER_COMMANDS);
        assert!(run.press(Command::Hold(Arc::default())));
        assert!(matches!(commands.try_recv(), Ok(Command::Room(None))));
        assert!(matches!(commands.try_recv(), Ok(Command::Busy(false))));
        assert!(matches!(commands.try_recv(), Ok(Command::WakePrompt(p)) if p == "new"));
        assert!(matches!(commands.try_recv(), Ok(Command::Room(Some(2)))));
        assert!(matches!(commands.try_recv(), Ok(Command::Hold(_))));
        assert!(commands.try_recv().is_err());
        drop(listener.pending.take());
        assert!(life.cancelled());
        assert!(lock(&store.root).is_err());
        drop(stream);
        drop(lock(&store.root)?);
        Ok(())
    }

    #[test]
    fn one_listener_and_separate_preferences() -> Result<(), String> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let mut store = Store::new(env.path().join("gui"));
        let mut owner = Listener::load(&mut store);
        let mut other = Listener::load(&mut store);
        let lease = owner.microphone()?;
        let capture = owner.microphone()?;
        drop(capture);
        assert!(other.microphone().is_err());
        drop(lease);
        drop(lock(&store.root)?);
        assert!(!Listener::load(&mut store).enabled);
        for on in [true, false] {
            store
                .write(Key::Listening, on.to_string().as_bytes())
                .map_err(|e| e.to_string())?;
            assert_eq!(Listener::load(&mut store).enabled, on);
        }
        let mut c = Choices::load(&mut store);
        assert!(c.rows.is_empty() && !c.pane && c.word.is_empty());
        let original = c.clone();
        c.rows.push((7, "stopp".into(), 2, "cancel".into()));
        c.save(&original, &mut store).map_err(|e| e.to_string())?;
        assert_eq!(Choices::load(&mut store).rows, c.rows);
        let mut other = original.clone();
        other.pane = true;
        other
            .save(&original, &mut store)
            .map_err(|e| e.to_string())?;
        let merged = Choices::load(&mut store);
        assert!(merged.pane);
        assert_eq!(merged.rows, c.rows);
        // Saved before these two counted as one utterance.
        store.write(
            Key::Speech,
            br#"["m.bin","w.onnx",70,true,[[1,"go go",0,"cancel"],[2,"go go go",1,"send"],[3,"stopp",2,"send"]]]"#,
        )
        .map_err(|e| e.to_string())?;
        let kept = Choices::load(&mut store);
        assert_eq!(
            (kept.word.as_str(), kept.cutoff, kept.pane),
            ("w.onnx", 70, true)
        );
        assert_eq!(kept.rows.iter().map(|r| r.0).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(store.problems.len(), 1);
        assert!(store.problems[0].1.contains("go go go"));
        store.problems.clear();
        store.write(Key::Speech, b"[]").map_err(|e| e.to_string())?;
        let mut changed = kept.clone();
        changed.cutoff = 80;
        changed.save(&kept, &mut store).map_err(|e| e.to_string())?;
        assert_eq!(store.problems.len(), 1);
        store.problems.clear();
        let restored = Choices::load(&mut store);
        assert_eq!(restored.rows, kept.rows);
        assert_eq!(restored.word, kept.word);
        assert_eq!(restored.cutoff, 80);
        assert!(restored.pane);
        assert!(store.problems.is_empty());
        Ok(())
    }
}
