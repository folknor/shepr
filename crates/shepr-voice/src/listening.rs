use super::limits::*;
use super::*;
use phrases::Monitor;
use roest::listen::WordObservation;
use roest::vad::{End, EndpointOptions, Endpointer, FrameBuffer, Score, Stream};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender};

pub enum Command {
    Busy(bool),
    /// None suspends room actions until the window supplies a new context.
    Room(Option<u64>),
    WakePrompt(String),
    Hold(Arc<Control>),
    /// A private held trial. No phrase, preview or text events.
    Try(Arc<Control>, Sender<Outcome>),
}

pub enum Event {
    /// Ordered after changing the work revision for phrase checks.
    BusyApplied,
    Ready {
        fallback: bool,
    },
    Level(Option<Arc<Control>>, f32),
    /// Safe stage and cause only. Never include recognised words.
    Fault(&'static str, String),
    RoomPaused,
    WakeRefused,
    Wake(Arc<Control>, u64),
    Phrase {
        id: PhraseId,
        recording: Option<Arc<Control>>,
    },
    Progress(Arc<Control>, Progress),
    Finished(Arc<Control>, Outcome),
    /// At most once per run. A phrase check was lost to load or failure.
    PhraseCheckSkipped,
    /// This recording failed. Other recordings remain valid.
    DictationFailed(Arc<Control>),
    MicrophoneLost(MicrophoneStep),
}

struct Active {
    control: Arc<Control>,
    session: Session,
    endpoint: Option<Endpointer>,
    trial: Option<Sender<Outcome>>,
}

// Keep draining Pulse and scoring the wake network while Whisper finishes.
// A dropped run must stop its decoder before releasing the setup.
struct Final {
    control: Arc<Control>,
    trial: Option<Sender<Outcome>>,
    // None if capture failed or the final worker could not start.
    job: Option<std::thread::JoinHandle<Result<Outcome>>>,
}

impl Final {
    fn publish(mut self, publish: &mut impl FnMut(Event)) {
        let result = self.job.take().and_then(|job| match job.join() {
            Ok(Ok(outcome)) => Some(outcome),
            Ok(Err(error)) => {
                // Session::finish exposes only fixed reasons, indexes
                // and error classes, including for failed pieces.
                publish(Event::Fault("finalize recording", error.to_string()));
                None
            }
            Err(_) => {
                publish(Event::Fault("finalize recording", "worker panicked".into()));
                None
            }
        });
        let outcome = if self.control.cancelled.load(Ordering::Relaxed) {
            Outcome::Cancelled
        } else if let Some(outcome) = result {
            outcome
        } else {
            if self.trial.is_none() {
                publish(Event::DictationFailed(Arc::clone(&self.control)));
            }
            return;
        };
        if let Some(reply) = self.trial.take() {
            drop(reply.send(outcome));
        } else {
            publish(Event::Finished(Arc::clone(&self.control), outcome));
        }
    }
}

impl Drop for Final {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            self.control.cancel();
            drop(job.join());
        }
    }
}

// Each live session may own up to two minutes of audio and its own
// decoder state. Reserve a final slot before taking the first sample.

pub struct Listening {
    context: Option<u64>,
    prompt: String,
    ending: VecDeque<Final>,
    voice: Voice,
    language: Language,
    wake: Option<Wake>,
    monitor: Monitor,
    frames: FrameBuffer,
    vad: Stream,
    active: Option<Active>,
    fallback: bool,
    position: u64,
}

impl Listening {
    pub fn new(
        voice: Voice,
        language: Language,
        wake: Option<Wake>,
        phrases: impl Into<Arc<PhraseSet>>,
        busy: bool,
    ) -> Result<Self> {
        let mut monitor = Monitor::new(Arc::clone(&voice.engine), language, phrases.into())?;
        monitor.busy = busy;
        Ok(Self {
            context: None,
            prompt: String::new(),
            ending: VecDeque::new(),
            vad: voice.vad.stream(),
            voice,
            language,
            wake,
            monitor,
            frames: FrameBuffer::default(),
            active: None,
            fallback: false,
            position: 0,
        })
    }

    /// One setup per run. Cancel the lifetime control and retire the
    /// callback together. An open failure never emits Ready.
    pub fn run(
        mut self,
        device: &str,
        lifetime: &Control,
        commands: &Receiver<Command>,
        mut publish: impl FnMut(Event),
    ) -> Result<()> {
        if !lifetime.active() {
            return Ok(());
        }
        let opened = microphone::open(device, lifetime);
        lifetime.setup.finish();
        if !lifetime.active() {
            return Ok(());
        }
        let result = opened.and_then(|(mut recording, fallback)| {
            self.fallback = fallback;
            publish(Event::Ready { fallback });
            microphone::receive(&mut recording, lifetime, limits::STALL, |samples| {
                if lifetime.active() {
                    let previous = self.context;
                    for command in commands.try_iter() {
                        self.command(command, &mut publish)?;
                    }
                    // A buffered block predates the new display. Keep any
                    // pinned capture, but do not start a wake for the new one.
                    if previous != self.context
                        && self.context.is_some()
                        && self.active.as_ref().is_none_or(|a| !a.control.active())
                    {
                        return Ok(microphone::Packet::DiscardRest);
                    }
                    if samples.is_empty() {
                        self.settle_release(&mut publish)?;
                        self.complete(false, &mut publish)?;
                    } else {
                        self.push(samples, &mut publish)?;
                    }
                }
                Ok(microphone::Packet::Continue)
            })
        });
        if !lifetime.active() {
            return Ok(());
        }
        if let Err(error) = &result
            && let Some(step) = error.downcast_ref::<MicrophoneStep>()
        {
            publish(Event::MicrophoneLost(*step));
        }
        result
    }

    fn reset(&mut self, recording: Option<Arc<Control>>) {
        self.frames.clear();
        self.vad.reset();
        self.monitor.reset(recording);
    }

    fn settle_release(&mut self, publish: &mut impl FnMut(Event)) -> Result<()> {
        if self.active.as_ref().is_some_and(|a| !a.control.active()) {
            self.finish(false, publish)?;
        }
        Ok(())
    }

    fn command(&mut self, command: Command, publish: &mut impl FnMut(Event)) -> Result<()> {
        let (control, trial) = match command {
            Command::Room(context) => {
                self.context = context;
                if context.is_none() {
                    if let Some(wake) = &mut self.wake {
                        // The detector keeps its absolute sample position.
                        wake.words.reset();
                    }
                    if let Some(a) = &self.active
                        && a.trial.is_none()
                    {
                        a.control.cancel();
                    }
                    for ending in &self.ending {
                        if ending.trial.is_none() {
                            ending.control.cancel();
                        }
                    }
                    self.monitor.pause();
                    self.reset(None);
                    publish(Event::RoomPaused);
                }
                return Ok(());
            }
            Command::WakePrompt(p) => {
                self.prompt = p;
                return Ok(());
            }
            Command::Busy(busy) => {
                let enabled = self.monitor.enabled();
                self.monitor.change_work(busy);
                if enabled != self.monitor.enabled() {
                    self.monitor
                        .reset(self.active.as_ref().map(|a| Arc::clone(&a.control)));
                    self.frames.clear();
                    // The end of a wake dictation is still being judged on
                    // this stream. Unrelated work must not disturb it.
                    if self.active.is_none() {
                        self.vad.reset();
                    }
                }
                publish(Event::BusyApplied);
                return Ok(());
            }
            Command::Hold(control) => (control, None),
            Command::Try(control, reply) => (control, Some(reply)),
        };
        // Key up and the next key down can land between the same two blocks.
        self.settle_release(publish)?;
        self.complete(false, publish)?;
        if (self.context.is_none() && trial.is_none())
            || self.active.is_some()
            || self.ending.len() >= MAX_RECORDINGS
            || !control.active()
        {
            let outcome = if control.cancelled() {
                Outcome::Cancelled
            } else {
                Outcome::Refused
            };
            if let Some(reply) = trial {
                drop(reply.send(outcome));
            } else {
                publish(Event::Finished(control, outcome));
            }
            return Ok(());
        }
        self.start(control, trial, false, publish)
    }

    fn start(
        &mut self,
        control: Arc<Control>,
        trial: Option<Sender<Outcome>>,
        wake: bool,
        publish: &mut impl FnMut(Event),
    ) -> Result<()> {
        let session = match self.voice.start(
            self.language,
            if wake { &self.prompt } else { &control.prompt },
        ) {
            Ok(session) => session,
            Err(_) => {
                publish(Event::Fault(
                    "start recording",
                    "decoder setup failed".into(),
                ));
                if !wake {
                    self.reject(control, trial);
                }
                return Ok(());
            }
        };
        self.reset(Some(Arc::clone(&control)));
        if wake {
            let revision = self.context.context("room paused")?;
            publish(Event::Wake(Arc::clone(&control), revision));
        }
        if trial.is_none() {
            publish(Event::Progress(
                Arc::clone(&control),
                Progress::Recording {
                    fallback: self.fallback,
                },
            ));
        }
        self.active = Some(Active {
            control,
            session,
            endpoint: wake.then(|| Endpointer::new(&EndpointOptions::default())),
            trial,
        });
        Ok(())
    }

    fn reject(&mut self, control: Arc<Control>, trial: Option<Sender<Outcome>>) {
        self.reset(None);
        self.ending.push_back(Final {
            control,
            trial,
            job: None,
        });
    }

    fn finish(&mut self, no_speech: bool, publish: &mut impl FnMut(Event)) -> Result<()> {
        let Active {
            control,
            session,
            trial,
            ..
        } = self.active.take().context("missing dictation")?;
        if trial.is_none() && !no_speech && !control.cancelled.load(Ordering::Relaxed) {
            self.monitor.release();
            publish(Event::Progress(Arc::clone(&control), Progress::Finalizing));
        }
        self.reset(None);
        let worker = Arc::clone(&control);
        let job = std::thread::Builder::new()
            .spawn(move || {
                if no_speech {
                    Ok(empty(&worker))
                } else {
                    session.finish(&worker, &mut |_| {})
                }
            })
            .map_err(|error| publish(Event::Fault("spawn final", error.to_string())))
            .ok();
        self.ending.push_back(Final {
            control,
            trial,
            job,
        });
        Ok(())
    }

    fn complete(&mut self, wait: bool, publish: &mut impl FnMut(Event)) -> Result<()> {
        self.monitor.checks.poll(wait, publish);
        while let Some(front) = self.ending.front() {
            if !wait
                && ((!front.control.cancelled.load(Ordering::Relaxed)
                    && self.monitor.checks.pending(&front.control))
                    || front.job.as_ref().is_some_and(|job| !job.is_finished()))
            {
                break;
            }
            self.ending
                .pop_front()
                .context("missing recording")?
                .publish(publish);
        }
        Ok(())
    }

    fn wake_edge(&mut self, audio: &[f32]) -> Result<Option<usize>> {
        let Some(wake) = &mut self.wake else {
            return Ok(None);
        };
        let mut edge = None;
        let mut failed = false;
        wake.words.process(audio, |_, observation| {
            if let WordObservation::Chunk {
                classifications, ..
            } = observation
            {
                match classifications {
                    Err(_) => failed = true,
                    Ok(scores) => {
                        for score in scores {
                            match &score.result {
                                Err(_) => failed = true,
                                Ok(s) if s.rose => {
                                    edge = usize::try_from(score.at.get() - self.position).ok();
                                }
                                Ok(_) => {}
                            }
                        }
                    }
                }
            }
        });
        self.position += audio.len() as u64;
        ensure!(!failed, "wake inference failed");
        Ok(edge)
    }

    fn push(&mut self, mut audio: &[f32], publish: &mut impl FnMut(Event)) -> Result<()> {
        let recording = self.active.as_ref().map(|a| Arc::clone(&a.control));
        publish(Event::Level(recording, microphone::level(audio)));
        let edge = if self.context.is_some() {
            self.wake_edge(audio)?
        } else {
            None
        };
        self.settle_release(publish)?;
        self.complete(false, publish)?;
        if self.active.is_none()
            && let Some(offset) = edge
        {
            if self.ending.len() >= MAX_RECORDINGS {
                // The phrase checks below still need this block.
                publish(Event::WakeRefused);
            } else {
                self.start(Arc::default(), None, true, publish)?;
                // Preserve even the fraction of a microphone block after the rise.
                audio = &audio[offset..];
            }
        }

        if let Some(a) = &mut self.active
            && !audio.is_empty()
        {
            let pushed = a.session.push(audio, &mut |p| {
                if a.trial.is_none() {
                    publish(Event::Progress(Arc::clone(&a.control), p));
                }
            });
            if let Err(error) = pushed {
                // A bad piece or a recording over the limit invalidates
                // only its own result. Preserve its place in delivery order.
                let failed = self.active.take().context("missing recording")?;
                publish(Event::Fault("capture recording", error.to_string()));
                self.reject(failed.control, failed.trial);
                return Ok(());
            }
        }
        let check = self.context.is_some()
            && self.monitor.enabled()
            && self.active.as_ref().is_none_or(|a| a.trial.is_none());
        let mut endpoint = self.active.as_mut().and_then(|a| a.endpoint.as_mut());
        if !check && endpoint.is_none() {
            return Ok(());
        }
        while let Some(frame) = self.frames.next(&mut audio) {
            let Ok(probability) = self.vad.push(frame) else {
                let Some(failed) = self.active.take() else {
                    bail!("room speech detection failed");
                };
                publish(Event::Fault(
                    "speech detection",
                    "Silero inference failed".into(),
                ));
                self.reject(failed.control, failed.trial);
                return Ok(());
            };
            let score = Score::Heard(probability);
            if check {
                self.monitor
                    .push(frame, Threshold::default().verdict(score));
            }
            if let Some(end) = endpoint.as_mut().and_then(|e| e.push(score)) {
                ensure!(
                    matches!(end, End::Silence | End::NoSpeech),
                    "dictation interrupted"
                );
                return self.finish(end == End::NoSpeech, publish);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roest::roest_whisper::Cancel;
    use roest::transcribe::Cleaner;
    use std::time::Instant;

    #[test]
    fn failed_final_reports_its_cause_and_only_rejects_its_own_control() {
        let first = Arc::new(Control::default());
        let next = Arc::new(Control::default());
        let mut stages = Vec::new();
        let mut publish = |event| match event {
            Event::Fault(stage, cause) => {
                assert_eq!(cause, "incomplete transcription");
                stages.push(stage);
            }
            Event::DictationFailed(c) if Arc::ptr_eq(&c, &first) => stages.push("rejected"),
            Event::Finished(c, Outcome::NoSpeech) if Arc::ptr_eq(&c, &next) => stages.push("next"),
            _ => stages.push("unexpected"),
        };
        for (control, result) in [
            (
                Arc::clone(&first),
                Err(anyhow::anyhow!("incomplete transcription")),
            ),
            (Arc::clone(&next), Ok(Outcome::NoSpeech)),
        ] {
            Final {
                control,
                trial: None,
                job: Some(std::thread::spawn(move || result)),
            }
            .publish(&mut publish);
        }
        assert_eq!(stages, ["finalize recording", "rejected", "next"]);
    }

    fn root() -> &'static Path {
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
    }

    // NPSC.md identifies only the npsc-* clips here as recorded human speech.
    fn clip(name: &str) -> Result<Vec<f32>> {
        Ok(roest::wav::read(&root().join(format!(
            "research/rost/brokkr.d/speech/npsc-{name}.wav"
        )))?)
    }

    fn listener(scope: Scope, busy: bool) -> Result<Listening> {
        let voice = Voice::load(&root().join(".reports/voice"))?;
        let path = root().join("../røst/models/wake_word/hey_jarvis_v0.1.onnx");
        let wake = Wake::load(&path, None, |_| {
            Err(std::io::Error::other("unexpected sidecar"))
        })?;
        Listening::new(
            voice,
            Language::NORWEGIAN,
            Some(wake),
            PhraseSet::new(vec![Phrase::new(PhraseId(1), scope, "stopp")?])?,
            busy,
        )
    }

    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_listener() -> Result<()> {
        let mut l = listener(Scope::Dictating, false)?;
        l.command(Command::Room(Some(7)), &mut |_| {})?;
        let speech = clip("short-east")?;
        let room = clip("window")?;
        let quiet = &room[47680..55680];
        let mut done = false;

        let mut publish = |event| {
            if let Event::Finished(_, Outcome::Text(_)) = event {
                done = true;
            }
        };
        l.start(Arc::default(), None, true, &mut publish)?;
        for block in speech
            .chunks(320)
            .chain(quiet.chunks(320).cycle().take(150))
        {
            l.push(block, &mut publish)?;
        }
        l.complete(true, &mut publish)?;
        assert!(done);
        l.command(Command::Room(None), &mut |e| {
            assert!(matches!(e, Event::RoomPaused));
        })?;
        let position = l.position;
        let (tx, rx) = std::sync::mpsc::channel();
        let control = Arc::new(Control::default());
        let mut trial = |e| assert!(matches!(e, Event::Level(..)));
        l.command(Command::Try(Arc::clone(&control), tx), &mut trial)?;
        for block in speech.chunks(320) {
            l.push(block, &mut trial)?;
        }
        control.finish();
        l.push(&quiet[..320], &mut trial)?;
        l.complete(true, &mut trial)?;
        assert_eq!(l.position, position);
        let Outcome::Text(text) = rx.recv()? else {
            bail!("no private trial result");
        };

        // Use the private trial reading as the owner's exact phrase. The
        // callback gets only its id. Cancellation remains a caller choice.
        let mut scoped = Listening::new(
            l.voice.clone(),
            Language::NORWEGIAN,
            None,
            PhraseSet::new(vec![Phrase::new(PhraseId(17), Scope::Busy, &text)?])?,
            true,
        )?;
        scoped.command(Command::Room(Some(7)), &mut |_| {})?;
        let control = Arc::new(Control::default());
        let mut reject = |event| assert!(!matches!(event, Event::Phrase { .. }));
        scoped.command(Command::Hold(Arc::clone(&control)), &mut reject)?;
        for (index, block) in speech.chunks(320).enumerate() {
            if index == speech.len() / 640 {
                scoped.command(Command::Busy(false), &mut reject)?;
            }
            scoped.push(block, &mut reject)?;
        }
        control.finish();
        scoped.push(&quiet[..320], &mut reject)?;
        scoped.complete(true, &mut reject)?;
        assert!(control.unchecked());

        let mut held = Listening::new(
            l.voice,
            Language::NORWEGIAN,
            None,
            PhraseSet::new(vec![Phrase::new(PhraseId(17), Scope::Dictating, &text)?])?,
            false,
        )?;
        held.command(Command::Room(Some(7)), &mut |_| {})?;
        let key = Arc::new(Control::default());
        let mut matches = 0;
        let mut cancelled = false;
        let mut handle = |event| match event {
            Event::Phrase {
                id,
                recording: Some(control),
            } => {
                assert_eq!(id, PhraseId(17));
                assert!(Arc::ptr_eq(&key, &control));
                matches += 1;
                control.cancel();
            }
            Event::Finished(_, Outcome::Cancelled) => cancelled = true,
            _ => {}
        };
        held.command(Command::Hold(Arc::clone(&key)), &mut handle)?;
        for block in speech.chunks(320) {
            held.push(block, &mut handle)?;
        }
        key.finish();
        held.push(&quiet[..320], &mut handle)?;
        held.complete(true, &mut handle)?;
        assert_eq!(matches, 1);
        assert!(cancelled);
        Ok(())
    }

    // Compare the wake path with the press decoder on the exact same
    // suffix. Repeated words can be intentional. Never trim them on delivery.
    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_window_dictation() -> Result<()> {
        let models = root().join("../røst/models");
        let voice = Voice::load_paths(
            &models.join("stt/nb-whisper-small-q5_0.bin"),
            &models.join("vad/silero_vad.onnx"),
        )?;
        let wake = Wake::load(
            &models.join("wake_word/hey_jarvis_v0.1.onnx"),
            Probability::new(f32::MIN_POSITIVE),
            |_| Err(std::io::Error::other("unexpected sidecar")),
        )?;
        let mut listener = Listening::new(
            voice.clone(),
            Language::NORWEGIAN,
            Some(wake),
            PhraseSet::new(vec![])?,
            false,
        )?;
        listener.command(Command::Room(Some(1)), &mut |_| {})?;
        let mut audio =
            roest::wav::read(&root().join("../røst/brokkr.d/speech/npsc-short-east.wav"))?;
        audio.resize(audio.len() + 16000 * 4, 0.);
        let mut results = Vec::new();
        let mut start = None;
        let mut end = 0;
        let mut collect = |event| {
            if let Event::Finished(_, Outcome::Text(text)) = event {
                results.push(text);
            }
        };
        for (index, block) in audio.chunks(320).enumerate() {
            listener.push(block, &mut collect)?;
            if let Some(active) = &listener.active {
                let limit = index * 320 + block.len();
                let offset = *start.get_or_insert(limit - active.session.samples);
                assert_eq!(active.session.samples, limit - offset);
                end = limit;
            } else if start.is_some() {
                end += block.len();
                break;
            }
        }
        listener.complete(true, &mut collect)?;
        assert_eq!(results.len(), 1);
        let mut direct = voice.start(Language::NORWEGIAN, "")?;
        let offset = start.context("missing wake")?;
        for block in audio[offset..end].chunks(320) {
            direct.push(block, &mut |_| {})?;
        }
        let Outcome::Text(text) = direct.finish(&Control::default(), &mut |_| {})? else {
            bail!("missing direct result");
        };
        eprintln!("listener {:?}, direct {text:?}", results[0]);
        assert_eq!(results[0], text);
        Ok(())
    }

    // Deliberately lower the score threshold on recorded speech. This
    // checks the sample boundary and state transitions, not word accuracy.
    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_rise() -> Result<()> {
        let voice = Voice::load(&root().join(".reports/voice"))?;
        let path = root().join("../røst/models/wake_word/hey_jarvis_v0.1.onnx");
        let wake = Wake::load(&path, Probability::new(f32::MIN_POSITIVE), |_| {
            Err(std::io::Error::other("unexpected sidecar"))
        })?;
        let mut listener = Listening::new(
            voice,
            Language::NORWEGIAN,
            Some(wake),
            PhraseSet::new(vec![])?,
            false,
        )?;
        let speech = clip("short-east")?;
        for block in speech.chunks(320) {
            listener.push(block, &mut |e| assert!(matches!(e, Event::Level(..))))?;
        }
        assert_eq!(listener.position, 0);
        listener.command(Command::Room(Some(6)), &mut |_| {})?;
        listener.push(&speech[..320], &mut |_| {})?;
        listener.command(Command::Room(None), &mut |_| {})?;
        listener.command(Command::Room(Some(7)), &mut |_| {})?;
        let (send, receive) = std::sync::mpsc::channel();
        listener.ending.push_back(Final {
            control: Arc::default(),
            trial: None,
            job: Some(std::thread::spawn(move || {
                receive.recv()?;
                Ok(Outcome::NoSpeech)
            })),
        });
        let mut calls = 0;
        for block in speech.chunks(320) {
            listener.push(block, &mut |event| {
                if let Event::Wake(control, 7) = event {
                    calls += 1;
                    control.cancel();
                }
            })?;
            if let Some(active) = &listener.active {
                // 480 samples of history and 1280 per hop puts each edge
                // halfway through a 320-sample microphone block.
                assert_eq!(active.session.samples, 160);
                break;
            }
        }
        assert_eq!(calls, 1);
        assert_eq!(listener.ending.len(), 1);
        send.send(())?;
        listener.complete(true, &mut |_| {})?;
        Ok(())
    }

    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_scope_change() -> Result<()> {
        let mut listener = listener(Scope::Busy, true)?;
        listener.command(Command::Room(Some(7)), &mut |_| {})?;
        let control = Arc::new(Control::default());
        listener.command(Command::Hold(Arc::clone(&control)), &mut |_| {})?;
        let room = clip("window")?;
        let quiet = &room[47680..55680];
        let speech = clip("short-east")?;
        for block in quiet
            .chunks(320)
            .chain(speech.chunks(320))
            .chain(quiet.chunks(320).cycle().take(75))
        {
            listener.push(block, &mut |_| {})?;
            if listener.monitor.checks.pending(&control) {
                break;
            }
        }
        assert!(listener.monitor.checks.pending(&control));
        listener.command(Command::Busy(false), &mut |_| {})?;
        assert!(listener.monitor.checks.pending(&control));
        listener.monitor.checks.poll(true, &mut |event| {
            assert!(!matches!(event, Event::Phrase { .. }));
        });
        assert!(listener.monitor.enabled());
        listener.monitor.reset(None);
        assert!(!listener.monitor.enabled());
        Ok(())
    }

    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_overlapping_holds() -> Result<()> {
        let mut l = listener(Scope::Busy, false)?;
        l.command(Command::Room(Some(7)), &mut |_| {})?;
        let released = Arc::new(Control::default());
        released.finish();
        let mut refused = false;
        l.command(Command::Hold(Arc::clone(&released)), &mut |event| {
            if let Event::Finished(control, Outcome::Refused) = event {
                refused = Arc::ptr_eq(&released, &control);
            }
        })?;
        assert!(refused);
        let speech = clip("short-east")?;
        let controls = [Arc::new(Control::default()), Arc::default(), Arc::default()];
        let (send, receive) = std::sync::mpsc::channel();
        let mut gate = Some(receive);
        let mut finished = Vec::new();
        let mut refused = false;
        let extra = Arc::new(Control::default());
        let mut publish = |event| match event {
            Event::Finished(control, Outcome::Text(_)) => finished.push(control),
            Event::Finished(control, Outcome::Refused) => {
                assert!(Arc::ptr_eq(&extra, &control));
                refused = true;
            }
            Event::Finished(_, _) | Event::DictationFailed(_) => panic!("unexpected result"),
            _ => {}
        };
        for control in &controls {
            l.command(Command::Hold(Arc::clone(control)), &mut publish)?;
            for block in speech.chunks(320) {
                l.push(block, &mut publish)?;
            }
            assert_eq!(
                l.active.as_ref().context("no capture")?.session.samples,
                speech.len()
            );
            control.finish();
            if let Some(receive) = gate.take() {
                // Hold back the first real result even if the machine is fast.
                l.finish(false, &mut publish)?;
                let front = l.ending.front_mut().context("first final")?;
                let job = front.job.take().context("missing worker")?;
                front.job = Some(std::thread::spawn(move || {
                    let result = job.join().expect("decoder");
                    receive.recv()?;
                    result
                }));
            }
        }
        l.command(Command::Hold(Arc::clone(&extra)), &mut publish)?;
        assert_eq!(l.ending.len(), MAX_RECORDINGS);
        send.send(())?;
        l.complete(true, &mut publish)?;
        assert!(refused);
        assert_eq!(finished.len(), controls.len());
        for (result, key) in finished.iter().zip(&controls) {
            assert!(Arc::ptr_eq(result, key));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_empty_wake() -> Result<()> {
        let mut l = listener(Scope::Always, false)?;
        l.command(Command::Room(Some(7)), &mut |_| {})?;
        let room = clip("window")?;
        let quiet = &room[47680..55680];
        let key = Arc::new(Control::default());
        let mut closed = 0;
        let mut publish = |event| match event {
            Event::Finished(control, Outcome::NoSpeech) => {
                assert!(Arc::ptr_eq(&control, &key));
                closed += 1;
            }
            Event::Wake(..) | Event::Progress(_, Progress::Recording { .. }) | Event::Level(..) => {
            }
            _ => panic!("unexpected event for a silent wake"),
        };
        l.start(Arc::clone(&key), None, true, &mut publish)?;
        for block in quiet.chunks(320).cycle().take(300) {
            l.push(block, &mut publish)?;
        }
        l.complete(true, &mut publish)?;
        assert_eq!(closed, 1);
        assert!(l.active.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "requires local models and NPSC"]
    fn replay_contention() -> Result<()> {
        let voice = Voice::load(&root().join(".reports/voice"))?;
        let cleaner = Cleaner::new(&voice.engine, Policy::default().options())?;
        let long = clip("window")?;
        let short = clip("short-east")?;
        let decode = |audio: &[f32]| -> Result<Duration> {
            let start = Instant::now();
            let _text = cleaner
                .transcribe(&voice.engine, audio, Cancel::never(), &mut |_| {})
                .map_err(|_| anyhow::anyhow!("decode failed"))?;
            Ok(start.elapsed())
        };
        for _ in 0..3 {
            let alone = decode(&short)?;
            std::thread::scope(|s| -> Result<()> {
                let job = s.spawn(|| decode(&long));
                std::thread::sleep(Duration::from_millis(100));
                let shared = decode(&short)?;
                let full = job.join().expect("worker")?;
                eprintln!("short {alone:?} shared {shared:?} long {full:?}");
                Ok(())
            })?;
        }
        Ok(())
    }
}
