//! Whole utterances only. The room estimate and isolated stopp pass are
//! adapted from the owner's fylgja voice segment.rs and worker/monitor.rs.
use super::limits::*;
use super::*;
use roest::roest_whisper::{BeamWidth, Cancel, PreparedOptions, TemperatureLadder};
use roest::transcribe::Cleaner;
use roest::vad::{FRAME_SAMPLES, Verdict};
use std::collections::VecDeque;
use std::thread::JoinHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PhraseId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Always,
    Busy,
    Dictating,
}

impl Scope {
    pub fn active(self, busy: bool, dictating: bool) -> bool {
        match self {
            Self::Always => true,
            Self::Busy => busy,
            Self::Dictating => dictating,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phrase {
    pub id: PhraseId,
    pub scope: Scope,
    work_bound: bool,
    words: String,
}

fn normalize(text: &str) -> String {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

impl Phrase {
    pub fn new(id: PhraseId, scope: Scope, text: &str) -> Result<Self> {
        let words = normalize(text);
        ensure!(!words.is_empty(), "phrase needs a letter or digit");
        // Keep punctuation variants and short bracket pairs reserved even
        // where roest 0.2.0 would keep them (e.g. two adjacent labels).
        // Relaxing this could activate a previously ignored saved command.
        // Check against preview_text below when updating the pinned cleaner.
        let t = text.trim();
        ensure!(
            !matches!(
                words.as_str(),
                "thank you"
                    | "thank you for watching"
                    | "thanks for watching"
                    | "subscribe"
                    | "like and subscribe"
                    | "please subscribe"
                    | "takk for at du så på"
                    | "teksting av nicolai winther"
                    | "undertekster av ai media"
                    | "you"
            ) && !(t.len() < 30
                && ((t.starts_with('[') && t.ends_with(']'))
                    || (t.starts_with('(') && t.ends_with(')')))),
            "Whisper cleanup can remove this phrase"
        );
        Ok(Self {
            id,
            scope,
            work_bound: scope == Scope::Busy,
            words,
        })
    }

    /// Interrupts depend on displayed work even with an unrestricted scope.
    pub fn bind_to_work(&mut self) {
        self.work_bound = true;
    }
}

/// Each accepted utterance identifies one row even across different scopes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PhraseSet {
    entries: Vec<Phrase>,
    forms: std::collections::HashMap<String, usize>,
}

impl PhraseSet {
    pub fn new(entries: Vec<Phrase>) -> Result<Self> {
        let mut set = Self::default();
        for phrase in entries {
            set.insert(phrase)?;
        }
        Ok(set)
    }

    /// A rejected saved row must leave even its non-conflicting forms free
    /// for later rows. Check every repetition before publishing any of them.
    pub fn insert(&mut self, phrase: Phrase) -> Result<()> {
        ensure!(
            !self.entries.iter().any(|entry| entry.id == phrase.id),
            "Duplicate phrase id"
        );
        let mut words = String::new();
        let forms: [_; MAX_REPETITIONS] = std::array::from_fn(|i| {
            if i > 0 {
                words.push(' ');
            }
            words.push_str(&phrase.words);
            words.clone()
        });
        ensure!(
            !forms.iter().any(|form| self.forms.contains_key(form)),
            "That phrase or a repetition is already in use."
        );
        let index = self.entries.len();
        self.forms
            .extend(forms.into_iter().map(|form| (form, index)));
        self.entries.push(phrase);
        Ok(())
    }

    pub fn matches(&self, id: PhraseId, text: &str) -> bool {
        self.lookup(&normalize(text)).is_some_and(|p| p.id == id)
    }

    fn lookup(&self, words: &str) -> Option<&Phrase> {
        self.forms.get(words).map(|&index| &self.entries[index])
    }
}

struct Decoder {
    engine: Arc<Engine>,
    cleaner: Cleaner,
    greedy: PreparedOptions,
    phrases: Arc<PhraseSet>,
}

// One running check. Of the room only the newest waits behind it. Checks of
// recordings queue, since a lost one can be the owner's Cancel. Bind each to
// its recording before decoding so a late match cannot be assigned to the
// next hold.
type Match = (PhraseId, Option<u64>);
type Decode = Box<dyn FnOnce(&AtomicBool) -> Result<Option<Match>> + Send>;

struct Check {
    recording: Option<Arc<Control>>,
    decode: Decode,
}

struct Running {
    recording: Option<Arc<Control>>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<Option<Match>>>,
}

#[derive(Default)]
pub(super) struct Checks {
    work_revision: u64,
    running: Option<Running>,
    waiting: VecDeque<Check>,
    skipped: bool,
    reported: bool,
}

fn cancelled(recording: &Option<Arc<Control>>) -> bool {
    recording
        .as_ref()
        .is_some_and(|c| c.cancelled.load(Ordering::Relaxed))
}

// The listener knows a phrase by its id and not its action, so any lost
// answer about a recording can have been a Cancel.
fn hold_back(recording: Option<&Arc<Control>>) {
    if let Some(control) = recording {
        control.unchecked.store(true, Ordering::Relaxed);
    }
}

impl Drop for Checks {
    fn drop(&mut self) {
        if let Some(job) = self.running.take() {
            job.stop.store(true, Ordering::Relaxed);
            drop(job.thread.join());
        }
    }
}

impl Checks {
    fn lose(&mut self, recording: Option<&Arc<Control>>) {
        self.skipped = true;
        hold_back(recording);
    }

    fn submit(&mut self, check: Check) {
        if self.running.is_some() {
            // Under overload the oldest goes. Somebody who was not heard
            // says it again, so the newest is the one worth keeping.
            let room = check.recording.is_none();
            let limit = if room { 1 } else { WAITING_CHECKS };
            let mut peers = self
                .waiting
                .iter()
                .enumerate()
                .filter(|(_, waiting)| waiting.recording.is_none() == room)
                .map(|(i, _)| i);
            let oldest = peers.next();
            let count = usize::from(oldest.is_some()) + peers.count();
            if count >= limit
                && let Some(lost) = oldest.and_then(|i| self.waiting.remove(i))
            {
                self.lose(lost.recording.as_ref());
            }
            self.waiting.push_back(check);
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let Check { recording, decode } = check;
        match std::thread::Builder::new().spawn(move || decode(&flag)) {
            Ok(thread) => {
                self.running = Some(Running {
                    recording,
                    stop,
                    thread,
                });
            }
            Err(_) => self.lose(recording.as_ref()),
        }
    }

    // A new recording invalidates checks of the room before it started.
    fn invalidate_room(&mut self) {
        if let Some(job) = &self.running
            && job.recording.is_none()
        {
            job.stop.store(true, Ordering::Relaxed);
        }
        self.waiting.retain(|job| job.recording.is_some());
    }

    pub(super) fn pending(&self, control: &Arc<Control>) -> bool {
        let belongs = |recording: &Option<Arc<Control>>| {
            recording.as_ref().is_some_and(|c| Arc::ptr_eq(c, control))
        };
        self.running
            .as_ref()
            .is_some_and(|job| !job.stop.load(Ordering::Relaxed) && belongs(&job.recording))
            || self.waiting.iter().any(|job| belongs(&job.recording))
    }

    pub(super) fn poll(&mut self, wait: bool, publish: &mut impl FnMut(Event)) {
        while let Some(job) = &self.running {
            if cancelled(&job.recording) {
                job.stop.store(true, Ordering::Relaxed);
            }
            if !wait && !job.thread.is_finished() {
                break;
            }
            let Some(job) = self.running.take() else {
                break;
            };
            let result = job.thread.join();
            if !job.stop.load(Ordering::Relaxed) && !cancelled(&job.recording) {
                match result {
                    Ok(Ok(Some((id, work)))) => {
                        if work.is_none_or(|revision| revision == self.work_revision) {
                            publish(Event::Phrase {
                                id,
                                recording: job.recording,
                            });
                        } else {
                            // Heard, but for work that has since changed.
                            hold_back(job.recording.as_ref());
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => self.lose(job.recording.as_ref()),
                }
            }
            while self.running.is_none()
                && let Some(next) = self.waiting.pop_front()
            {
                if !cancelled(&next.recording) {
                    self.submit(next);
                }
            }
        }
        if self.skipped && !self.reported {
            self.reported = true;
            publish(Event::PhraseCheckSkipped);
        }
    }
}

struct Sample {
    samples: [f32; FRAME_SAMPLES],
    energy: f32,
    power: f32,
    voiced: bool,
    busy: bool,
}

// Leave room for 256 ms of onset and 384 ms of trailing quiet. An
// overlong utterance stays ineligible until a pause, even as history rolls.

#[derive(Default)]
struct Segment {
    frames: usize,
    speech: usize,
    quiet: usize,
    armed: bool,
}

impl Segment {
    // Release supplies a right boundary just like a completed pause.
    fn candidate(&self) -> Option<usize> {
        let len = self.frames + PRE;
        (self.armed && self.speech >= MIN_SPEECH && len <= HISTORY).then_some(len)
    }

    fn push(&mut self, voice: bool, quiet: bool) -> Option<usize> {
        if quiet {
            self.quiet += 1;
        } else {
            self.quiet = 0;
        }
        if self.frames > 0 || voice {
            self.frames += 1;
            self.speech += usize::from(voice);
        }
        if self.quiet < PAUSE {
            return None;
        }
        let candidate = self.candidate();
        self.frames = 0;
        self.speech = 0;
        self.armed = true;
        candidate
    }
}

pub(super) struct Monitor {
    decoder: Arc<Decoder>,
    frames: VecDeque<Sample>,
    room: VecDeque<f32>,
    segment: Segment,
    pub(super) checks: Checks,
    recording: Option<Arc<Control>>,
    pub(super) busy: bool,
    fresh_frames: usize,
}

impl Monitor {
    pub(super) fn new(
        engine: Arc<Engine>,
        language: Language,
        phrases: Arc<PhraseSet>,
    ) -> Result<Self> {
        let cleaner = Cleaner::new(
            &engine,
            Policy {
                language,
                ..Policy::default()
            }
            .options(),
        )?;
        let greedy = engine.prepare_options(
            Policy {
                language,
                beam: BeamWidth::GREEDY,
                fallback: TemperatureLadder::OFF,
                ..Policy::default()
            }
            .options(),
        )?;
        Ok(Self {
            decoder: Arc::new(Decoder {
                engine,
                cleaner,
                greedy,
                phrases,
            }),
            frames: VecDeque::new(),
            room: VecDeque::new(),
            segment: Segment::default(),
            checks: Checks::default(),
            recording: None,
            busy: false,
            fresh_frames: 0,
        })
    }

    pub(super) fn change_work(&mut self, busy: bool) {
        self.checks.work_revision += 1;
        self.busy = busy;
        // Keep the whole utterance for recording actions. Work actions
        // require a fresh onset and pre-roll under the same revision.
        self.fresh_frames = 0;
    }

    pub(super) fn pause(&mut self) {
        self.checks.invalidate_room();
        self.room.clear();
    }

    pub(super) fn reset(&mut self, recording: Option<Arc<Control>>) {
        if recording.is_some() {
            self.checks.invalidate_room();
        }
        self.frames.clear();
        self.segment = Segment {
            armed: recording.is_some(),
            ..Segment::default()
        };
        self.fresh_frames = 0;
        self.recording = recording;
    }

    pub(super) fn enabled(&self) -> bool {
        // Keep recording audio across Busy(false), including the tail
        // of a possible Cancel. Room checks can restart immediately.
        let dictating = self.recording.is_some();
        self.decoder
            .phrases
            .entries
            .iter()
            .any(|p| p.scope.active(self.busy || dictating, dictating))
    }

    fn threshold(&self) -> Option<f32> {
        let end = self.room.len().checked_sub(ROOM_SKIP)?;
        let recent = end.checked_sub(ROOM_RECENT)?;
        let level = |start| {
            let mut values: Vec<_> = self.room.range(start..end).copied().collect();
            let index = values.len() * ROOM_PERCENTILE.0 / ROOM_PERCENTILE.1;
            *values.select_nth_unstable_by(index, f32::total_cmp).1
        };
        Some(level(recent).min(level(0)) * ROOM_GAIN)
    }

    pub(super) fn push(&mut self, frame: &[f32; FRAME_SAMPLES], verdict: Verdict) {
        self.fresh_frames = (self.fresh_frames + 1).min(HISTORY);
        let voiced = verdict == Verdict::Speech;
        let energy = frame.iter().map(|s| s * s).sum::<f32>();
        let power = energy
            + self
                .frames
                .iter()
                .rev()
                .take(2 * POWER_RADIUS)
                .map(|s| s.energy)
                .sum::<f32>();
        if self.frames.len() == HISTORY {
            self.frames.pop_front();
        }
        self.frames.push_back(Sample {
            samples: *frame,
            energy,
            power,
            voiced,
            busy: self.busy,
        });
        if self.room.len() == ROOM_HISTORY {
            self.room.pop_front();
        }
        self.room.push_back(power);
        if let Some(len) = self.segment.push(voiced, verdict == Verdict::Quiet) {
            self.check(len);
        }
    }

    pub(super) fn release(&mut self) {
        // Key up supplies the right boundary when it precedes the pause.
        if let Some(len) = self.segment.candidate() {
            self.check(len);
        }
    }

    fn check(&mut self, len: usize) {
        let start = self.frames.len().saturating_sub(len);
        let window = self.frames.range(start..);
        let threshold = self.threshold();
        let busy = self.busy;
        let dictating = self.recording.is_some();
        let work = self.checks.work_revision;
        let fresh = self.fresh_frames >= len.min(self.frames.len());
        // Decode across a work change only for review. A stale revision
        // makes poll withhold a matching recording without firing the action.
        let review = dictating && !fresh && window.clone().any(|frame| frame.busy);
        let eligible = move |p: &Phrase| {
            p.scope.active(busy, dictating) && (!p.work_bound || fresh)
                || (review && p.scope == Scope::Busy)
        };
        if !self.decoder.phrases.entries.iter().any(eligible) {
            return;
        }
        if !busy
            && !dictating
            && threshold.is_some_and(|t| {
                window.clone().filter(|s| s.power > t).count() < MIN_LOUD
                    || window.clone().rev().take(QUIET_TAIL).any(|s| s.power > t)
            })
        {
            return;
        }
        let audio: Vec<_> = window.flat_map(|f| f.samples).collect();
        let decoder = Arc::clone(&self.decoder);
        let peak = if (busy || review) && decoder.phrases.lookup("stopp").is_some_and(eligible) {
            self.peak(start, threshold)
        } else {
            None
        };
        self.checks.submit(Check {
            recording: self.recording.as_ref().map(Arc::clone),
            decode: Box::new(move |flag| {
                let stopped = || flag.load(Ordering::Relaxed);
                let cancel = Cancel::when(&stopped);
                let text = decoder
                    .cleaner
                    .transcribe(&decoder.engine, &audio, cancel, &mut |_| {})
                    .map_err(|_| anyhow::anyhow!("phrase decode failed"))?;
                let words = normalize(&text.text);
                let revision = if fresh { work } else { work.saturating_sub(1) };
                let matched = |p: &Phrase| (p.id, p.work_bound.then_some(revision));
                if let Some(p) = decoder.phrases.lookup(&words).filter(|p| eligible(p)) {
                    return Ok(Some(matched(p)));
                }
                // Never reinterpret a known confusable or extract an order
                // from a longer reading.
                if let Some(peak) = peak
                    && !words.contains(' ')
                    && !matches!(words.as_str(), "stokk" | "stoppe" | "busstopp")
                    && decode_peak(&decoder, &peak, cancel)
                        .map_err(|_| anyhow::anyhow!("syllable decode failed"))?
                {
                    return Ok(decoder
                        .phrases
                        .lookup("stopp")
                        .filter(|p| eligible(p))
                        .map(matched));
                }
                Ok(None)
            }),
        });
    }

    fn peak(&self, start: usize, threshold: Option<f32>) -> Option<Vec<f32>> {
        let index = (start..self.frames.len())
            .max_by(|a, b| self.frames[*a].energy.total_cmp(&self.frames[*b].energy))?;
        let window = peak_start(index, self.frames.len())?;
        if threshold.is_none_or(|t| self.frames[index + POWER_RADIUS].power > t * MAX_ROOM_MULTIPLE)
        {
            return None;
        }
        if self
            .frames
            .range(start..)
            .enumerate()
            .any(|(i, s)| s.voiced && (start + i).abs_diff(index) > AFTER_PEAK)
        {
            return None;
        }
        self.isolated_word(window)
    }
    fn isolated_word(&self, start: usize) -> Option<Vec<f32>> {
        // At 32 ms/frame, wait 320 ms past the peak. Require a single
        // syllable about 10 dB over its surroundings, including a quiet
        // ending so we don't cut a word like "stoppe" in two.

        let peak = self.frames[start + PEAK].energy;
        if peak < PEAK_FLOOR {
            return None;
        }
        let mut background = 0.;
        for (i, heard) in self.frames.range(start..start + SPAN).enumerate() {
            if !(PEAK - RADIUS..=PEAK + RADIUS).contains(&i) {
                if heard.energy * NEIGHBOR_RATIO > peak {
                    return None;
                }
                background += heard.energy;
            } else if heard.energy > peak {
                return None;
            }
        }
        if background * BACKGROUND_RATIO > peak * SURROUNDINGS as f32 {
            return None;
        }
        // A quiet gap elsewhere in the window can make a TV syllable look
        // prominent. Require at least 9 dB over every 96 ms stretch on
        // either side of the vowel before isolating it from its context.
        for shoulder in [
            PEAK - LEAD..PEAK - VOWEL_RADIUS,
            PEAK + VOWEL_RADIUS + 1..SPAN,
        ] {
            for i in shoulder.start..=shoulder.end - SHOULDER {
                let power: f32 = (i..i + SHOULDER)
                    .map(|j| self.frames[start + j].energy)
                    .sum();
                if power * SHOULDER_RATIO > peak * SHOULDER as f32 {
                    return None;
                }
            }
        }
        Some(
            self.frames
                .range(start + PEAK - LEAD..start + SPAN)
                .flat_map(|f| f.samples)
                .collect(),
        )
    }
}

fn peak_start(index: usize, len: usize) -> Option<usize> {
    index.checked_sub(PEAK).filter(|&start| start + SPAN <= len)
}

fn is_stop(text: &str) -> bool {
    text.trim_matches(|c: char| !c.is_alphanumeric())
        .eq_ignore_ascii_case("stopp")
}

/// Keep the vowel intact. Where the TV can be louder than the initial
/// /s/ and final burst, use a high-pass filter (successive differences
/// divided by their maximum gain). Crossfade over 25 ms to avoid clicks.
fn focus<const ORDER: usize>(audio: &[f32], center: f32, fade_end: bool) -> Vec<f32> {
    let mut differences = [0.; ORDER];
    audio
        .iter()
        .enumerate()
        .map(|(i, &sample)| {
            let mut high = sample;
            for last in &mut differences {
                let previous = std::mem::replace(last, high);
                high -= previous;
            }
            let distance = i as f32 - center;
            // Full band within 60 ms of center, high frequencies only beyond 85 ms.
            let weight = (((FULL_BAND + CROSSFADE) as f32 - distance.abs()) / CROSSFADE as f32)
                .clamp(0., 1.);
            let fade = if fade_end {
                ((FADE_END as f32 - distance) / FADE_LENGTH as f32).clamp(0., 1.)
            } else {
                1.
            };
            (sample * weight + high * (1. - weight) / (1 << ORDER) as f32) * fade
        })
        .collect()
}

fn decode_peak(decoder: &Decoder, audio: &[f32], cancel: Cancel<'_>) -> Result<bool> {
    let submitted = std::time::Instant::now();
    let middle = LEAD * FRAME_SAMPLES + FRAME_SAMPLES / 2;
    let first = decoder
        .engine
        .transcribe(
            &focus::<FIRST_ORDER>(audio, middle as f32, false),
            &decoder.greedy,
            cancel,
        )?
        .transcript
        .text();
    if is_stop(&first) {
        return Ok(true);
    }
    // A peak on a frame boundary can leave part of the vowel under the
    // filter. Recenter on its energy, more strongly suppress the TV and
    // fade back to silence by 160 ms after the vowel. While a final has
    // the engine the first pass alone can take a second, and a late stop
    // is better than none.
    let expired = || cancel.check().is_err() || submitted.elapsed() >= limits::CHECK_TIMEOUT;
    if expired() {
        return Ok(false);
    }
    // The peak itself is non-silent and wholly within this +/-80 ms range.
    let mut total = 0.;
    let mut weighted = 0.;
    for (i, &sample) in audio.iter().enumerate() {
        if i.abs_diff(middle) < RECENTER {
            let energy = sample * sample;
            total += energy;
            weighted += i as f32 * energy;
        }
    }
    let retry = focus::<RETRY_ORDER>(audio, weighted / total, true);
    match decoder
        .engine
        .transcribe(&retry, &decoder.greedy, Cancel::when(&expired))
    {
        Ok(result) => Ok(is_stop(&result.transcript.text())),
        Err(roest::roest_whisper::Error::Cancelled) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_discards_running_and_queued_room_matches() {
        let mut checks = Checks::default();
        let submit = |checks: &mut Checks, id| {
            checks.submit(Check {
                recording: None,
                decode: Box::new(move |_| Ok(Some((PhraseId(id), None)))),
            });
        };
        submit(&mut checks, 1);
        submit(&mut checks, 2);
        checks.invalidate_room();
        submit(&mut checks, 3);
        let mut ids = Vec::new();
        checks.poll(true, &mut |event| {
            if let Event::Phrase { id, .. } = event {
                ids.push(id.0);
            }
        });
        assert_eq!(ids, [3]);
    }

    #[test]
    fn work_changes_preserve_recording_checks_and_reject_old_interrupts() {
        let mut checks = Checks::default();
        let control = Arc::new(Control::default());
        for (id, revision) in [(1, None), (2, Some(0))] {
            checks.submit(Check {
                recording: Some(Arc::clone(&control)),
                decode: Box::new(move |_| Ok(Some((PhraseId(id), revision)))),
            });
        }
        checks.work_revision += 2;
        assert!(checks.pending(&control));
        let mut matches = Vec::new();
        checks.poll(true, &mut |event| {
            if let Event::Phrase { id, .. } = event {
                matches.push(id.0);
            }
        });
        assert_eq!(matches, [1]);
        assert!(!checks.pending(&control));
        assert!(control.unchecked());
    }

    #[test]
    fn a_queued_recording_keeps_every_check_until_the_queue_is_full() {
        let mut checks = Checks::default();
        let control = Arc::new(Control::default());
        let (send, receive) = std::sync::mpsc::channel::<()>();
        let submit = |checks: &mut Checks, recording, id| {
            checks.submit(Check {
                recording,
                decode: Box::new(move |_| Ok(Some((PhraseId(id), None)))),
            });
        };
        checks.submit(Check {
            recording: None,
            decode: Box::new(move |_| {
                receive.recv()?;
                Ok(None)
            }),
        });
        for id in 0..WAITING_CHECKS as u64 {
            submit(&mut checks, Some(Arc::clone(&control)), id);
        }
        // The room never takes a recording's place.
        for id in 10..13 {
            submit(&mut checks, None, id);
        }
        assert!(!control.unchecked());
        send.send(()).expect("blocked check");
        let mut ids = Vec::new();
        checks.poll(true, &mut |event| {
            if let Event::Phrase { id, .. } = event {
                ids.push(id.0);
            }
        });
        assert_eq!(ids, [0, 1, 2, 3, 12]);
        assert!(!control.unchecked());
    }

    #[test]
    fn overload_keeps_running_and_latest_and_warns_once() -> Result<()> {
        let mut checks = Checks::default();
        let first = Arc::new(Control::default());
        let next = Arc::new(Control::default());
        let (send, receive) = std::sync::mpsc::channel();
        checks.submit(Check {
            recording: Some(Arc::clone(&first)),
            decode: Box::new(move |_| {
                receive.recv()?;
                Ok(Some((PhraseId(1), None)))
            }),
        });
        for id in 2..=8 {
            checks.submit(Check {
                recording: Some(Arc::clone(&next)),
                decode: Box::new(move |_| Ok(Some((PhraseId(id), None)))),
            });
        }
        let mut ids = Vec::new();
        let mut warnings = 0;
        let mut publish = |event| match event {
            Event::PhraseCheckSkipped => warnings += 1,
            Event::Phrase {
                id,
                recording: Some(control),
            } => {
                assert!(Arc::ptr_eq(
                    &control,
                    if id == PhraseId(1) { &first } else { &next }
                ));
                ids.push(id.0);
            }
            _ => panic!("unexpected event"),
        };
        checks.poll(false, &mut publish);
        send.send(())?;
        checks.poll(true, &mut publish);
        checks.submit(Check {
            recording: None,
            decode: Box::new(|_| bail!("decoder failed")),
        });
        checks.submit(Check {
            recording: Some(Arc::clone(&next)),
            decode: Box::new(|_| Ok(Some((PhraseId(9), None)))),
        });
        checks.poll(true, &mut publish);
        assert_eq!(ids, [1, 5, 6, 7, 8, 9]);
        assert_eq!(warnings, 1);
        assert!(!first.unchecked());
        assert!(next.unchecked());
        Ok(())
    }

    #[test]
    fn a_failed_check_alone_reports_a_skip() {
        let mut checks = Checks::default();
        checks.submit(Check {
            recording: None,
            decode: Box::new(|_| bail!("decoder failed")),
        });
        let mut warnings = 0;
        checks.poll(true, &mut |event| {
            assert!(matches!(event, Event::PhraseCheckSkipped));
            warnings += 1;
        });
        assert_eq!(warnings, 1);
    }

    #[test]
    fn overlapping_repetitions_across_scopes() -> Result<()> {
        let short = Phrase::new(PhraseId(1), Scope::Busy, "Go, go!")?;
        let long = Phrase::new(PhraseId(2), Scope::Always, "go go go")?;
        assert!(PhraseSet::new(vec![short.clone(), long.clone()]).is_err());
        assert!(PhraseSet::new(vec![long, short]).is_err());
        Ok(())
    }

    #[test]
    fn rejected_rows_reserve_neither_ids_nor_forms() -> Result<()> {
        let mut set = PhraseSet::default();
        set.insert(Phrase::new(PhraseId(1), Scope::Busy, "go go")?)?;
        let rejected = Phrase::new(PhraseId(2), Scope::Always, "go")?;
        assert!(set.insert(rejected).is_err());
        assert!(!set.matches(PhraseId(2), "go"));
        let duplicate = Phrase::new(PhraseId(1), Scope::Always, "wait")?;
        assert!(set.insert(duplicate).is_err());
        set.insert(Phrase::new(PhraseId(2), Scope::Always, "wait")?)?;
        assert!(set.matches(PhraseId(2), "wait"));
        Ok(())
    }

    #[test]
    fn exact_words_only() -> Result<()> {
        let p = Phrase::new(PhraseId(4), Scope::Always, "Snu, på Øya! Æ")?;
        assert!(PhraseSet::new(vec![p])?.matches(PhraseId(4), "snu PÅ øya æ. Snu på Øya æ!"));
        let p = PhraseSet::new(vec![Phrase::new(PhraseId(1), Scope::Busy, "stopp")?])?;
        for text in ["STopP!", "stopp, stopp", "Stopp stopp stopp stopp"] {
            assert!(p.matches(PhraseId(1), text));
        }
        for text in [
            "stopp stopp stopp stopp stopp",
            "busstopp",
            "stoppe",
            "ikke stopp",
            "stokk",
            "stå opp",
            "stopp nå",
        ] {
            assert!(!p.matches(PhraseId(1), text));
        }
        Ok(())
    }

    #[test]
    fn reserved_phrases_track_roest_cleanup() {
        use roest::roest_whisper::{Segment as TextSegment, Transcript};
        use roest::transcribe::preview_text;

        let removed = |text: &str| {
            let transcript = Transcript {
                segments: vec![TextSegment {
                    start: Duration::ZERO,
                    end: Duration::ZERO,
                    text: text.into(),
                    no_speech_prob: 0.,
                    avg_logprob: 0.,
                }],
            };
            preview_text(&transcript, &mut |_| {}).is_empty()
        };
        let rejected = |text: &str| Phrase::new(PhraseId(1), Scope::Always, text).is_err();
        for text in [
            "Thank you.",
            "Thank you!",
            "Thank you for watching.",
            "Thank you for watching!",
            "Thanks for watching.",
            "Thanks for watching!",
            "subscribe",
            "like and subscribe",
            "please subscribe",
            "Takk for at du så på.",
            "Takk for at du så på!",
            "teksting av nicolai winther",
            "undertekster av ai-media",
            "...",
            "you",
            "(music)",
            &format!("[{}]", "a".repeat(27)),
        ] {
            assert!(removed(text) && rejected(text));
        }
        for text in ["stopp", &format!("[{}]", "a".repeat(28))] {
            assert!(!removed(text) && !rejected(text));
        }
        assert!(!removed("[a] [b]") && rejected("[a] [b]"));
    }

    #[test]
    fn validation_never_quotes_input() {
        for text in [
            "",
            "?!",
            "Thank you",
            "you",
            "subscribe!",
            "[private]",
            "Takk for at du så på",
        ] {
            let Err(e) = Phrase::new(PhraseId(3), Scope::Always, text) else {
                panic!("invalid phrase accepted");
            };
            assert!(text.is_empty() || !format!("{e:?}").contains(text));
        }
    }

    #[test]
    fn scopes_are_independent() {
        for busy in [true, false] {
            for active in [true, false] {
                assert!(Scope::Always.active(busy, active));
                assert_eq!(Scope::Busy.active(busy, active), busy);
                assert_eq!(Scope::Dictating.active(busy, active), active);
            }
        }
    }

    #[test]
    fn onset_pause_and_release_boundaries() {
        let mut segment = Segment::default();
        for _ in 1..12 {
            assert!(segment.push(false, true).is_none());
            assert!(!segment.armed);
        }
        assert!(segment.push(false, true).is_none());
        assert!(segment.armed);
        for _ in 0..2 {
            assert!(segment.push(true, false).is_none());
            assert_eq!(segment.candidate(), None);
        }
        assert!(segment.push(true, false).is_none());
        assert_eq!(segment.candidate(), Some(11));
        for _ in 1..12 {
            assert!(segment.push(false, true).is_none());
        }
        assert_eq!(segment.push(false, true), Some(23));
        assert_eq!(segment.candidate(), None);
        for _ in 0..122 {
            assert!(segment.push(true, false).is_none());
        }
        assert_eq!(segment.candidate(), Some(130));
        assert!(segment.push(true, false).is_none());
        assert_eq!(segment.candidate(), None);
    }

    #[test]
    fn peak_needs_both_edges() {
        assert_eq!(peak_start(20, 32), None);
        assert_eq!(peak_start(21, 31), None);
        assert_eq!(peak_start(21, 32), Some(0));
        assert_eq!(peak_start(22, 32), None);
        assert_eq!(peak_start(22, 33), Some(1));
    }

    #[test]
    fn no_tail_of_a_sentence_or_startup_fragment() {
        let mut segment = Segment::default();
        for expected in [false, true, false, true] {
            let count = if !expected && segment.armed {
                HISTORY
            } else {
                10
            };
            for _ in 0..count {
                assert!(segment.push(true, false).is_none());
            }
            for _ in 1..PAUSE {
                assert!(segment.push(false, true).is_none());
            }
            assert_eq!(segment.push(false, true).is_some(), expected);
        }
    }
}
