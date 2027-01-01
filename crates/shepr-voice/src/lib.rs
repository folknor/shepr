//! Local push-to-talk and optional continuous listening. Load and run on
//! a dedicated worker. Only the controls belong on the window thread.
//! Distribute both notice files in `reference/voice/` alongside binaries linking this crate.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc::RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use roest::live::{
    Decoders, Dictation, Kept, Lost, PreviewPolicy, Settings, Source, Update, Updates,
};
pub use roest::roest_whisper::Language;
use roest::roest_whisper::{Engine, EngineOptions};
use roest::transcribe::{FinalText, policy::Policy};
use roest::vad::{Silero, Threshold};

use sha2::{Digest, Sha256};

mod limits;
mod listening;
mod microphone;
mod models;
mod phrases;
mod pulse;
pub use limits::{MAX_RECORDINGS, MAX_SAMPLES, SAMPLE_RATE};
pub use listening::{Command, Event, Listening};
pub use microphone::{MicrophoneStep, capture_devices};
pub use models::*;
pub use phrases::{Phrase, PhraseId, PhraseSet, Scope};

/// Share a fresh one with the worker for each press. Cancellation takes
/// precedence over release, including while the final decode runs.
#[derive(Default)]
pub struct Control {
    prompt: String,
    setup: pulse::Interrupt,
    released: AtomicBool,
    cancelled: AtomicBool,
    unchecked: AtomicBool,
}

impl Control {
    pub fn with_prompt(prompt: String) -> Self {
        Self {
            prompt,
            ..Self::default()
        }
    }
    pub fn finish(&self) {
        self.released.store(true, Ordering::Relaxed);
        self.setup.stop();
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.setup.stop();
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// A phrase check of this recording was lost, so nobody knows whether the
    /// owner said to cancel it. Settled before its outcome is published. Keep
    /// the words for review and never deliver them on their own.
    pub fn unchecked(&self) -> bool {
        self.unchecked.load(Ordering::Relaxed)
    }

    fn active(&self) -> bool {
        !self.released.load(Ordering::Relaxed) && !self.cancelled.load(Ordering::Relaxed)
    }
}

#[derive(Clone)]
pub enum Progress {
    Recording {
        fallback: bool,
    },
    /// RMS amplitude of a captured block, normalized to full scale.
    Level(f32),
    /// Replace the entire displayed draft. Never send previews to a pane.
    Preview {
        committed: String,
        tentative: String,
    },
    Finalizing,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    Refused,
    Cancelled,
    NoSpeech,
    Text(String),
}

#[derive(Clone)]
pub struct Voice {
    vad: Silero,
    engine: Arc<Engine>,
}

// Check local rost installs too, before either model parser sees the file.
fn verify(path: &Path, bytes: u64, expected: &str) -> Result<()> {
    let file = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let meta = file
        .metadata()
        .with_context(|| format!("inspect {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() == bytes,
        "wrong size for {}",
        path.display()
    );
    let mut reader = BufReader::new(file);
    let mut hash = Sha256::new();
    loop {
        let chunk = reader
            .fill_buf()
            .with_context(|| format!("read {}", path.display()))?;
        if chunk.is_empty() {
            break;
        }
        let count = chunk.len();
        hash.update(chunk);
        reader.consume(count);
    }
    let mut digest = String::new();
    for byte in hash.finalize() {
        write!(digest, "{byte:02x}")?;
    }
    ensure!(
        digest == expected,
        "SHA-256 mismatch for {}",
        path.display()
    );
    Ok(())
}

#[derive(Debug)]
pub enum ModelFile {
    Vad(std::path::PathBuf),
    Speech(std::path::PathBuf),
}

impl std::fmt::Display for ModelFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Vad(path) => write!(f, "Silero {}", path.display()),
            Self::Speech(path) => write!(f, "Whisper {}", path.display()),
        }
    }
}

impl Voice {
    /// The directory contains stt/ and vad/ as laid out by rost.
    pub fn load(models: &Path) -> Result<Self> {
        let vad = models.join("vad/silero_vad.onnx");
        let model = models.join("stt/nb-whisper-small-q5_0.bin");
        Self::load_paths(&model, &vad)
    }

    pub fn load_paths(model: &Path, vad: &Path) -> Result<Self> {
        verify(
            vad,
            2_327_524,
            "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3",
        )
        .with_context(|| ModelFile::Vad(vad.into()))?;
        models::check_stt(model).with_context(|| ModelFile::Speech(model.into()))?;
        Ok(Self {
            vad: Silero::load(vad).with_context(|| ModelFile::Vad(vad.into()))?,
            engine: Arc::new(
                Engine::load(model, &EngineOptions::default())
                    .with_context(|| ModelFile::Speech(model.into()))?,
            ),
        })
    }

    /// Blocking. Use "default" for the sound server default. Publish progress
    /// without blocking. Bind all events and the result to the original press
    /// and discard late deliveries after cancellation or a target change.
    pub fn record(
        &mut self,
        device: &str,
        language: Language,
        control: &Control,
        mut publish: impl FnMut(Progress),
    ) -> Result<Outcome> {
        if !control.active() {
            return Ok(empty(control));
        }
        let mut session = self
            .start(language, &control.prompt)
            .context("start dictation")?;
        microphone::capture(device, control, &mut session, &mut publish)
            .with_context(|| format!("capture from {device}"))?;
        session
            .finish(control, &mut publish)
            .context("finish dictation")
    }

    /// Begin streamed mono 16 kHz dictation on a blocking worker.
    pub fn start(&self, language: Language, prompt: &str) -> Result<Session> {
        let options = Policy {
            prompt: roest::roest_whisper::Prompt::new(prompt),
            language,
            ..Policy::default()
        }
        .options();
        let decoders = Decoders::new(
            Arc::clone(&self.engine),
            options,
            Some(PreviewPolicy::default()),
        )?;
        let source = Source::Whole {
            vad: self.vad.stream(),
            threshold: Threshold::default(),
        };
        let (driver, updates) = Dictation::start(source, Arc::new(decoders), Settings::default())?;
        Ok(Session {
            driver,
            updates,
            samples: 0,
        })
    }
}

fn empty(control: &Control) -> Outcome {
    if control.cancelled.load(Ordering::Relaxed) {
        Outcome::Cancelled
    } else {
        Outcome::NoSpeech
    }
}

/// One recording. Drop to cancel without producing a final result.
pub struct Session {
    driver: Dictation,
    updates: Updates,
    samples: usize,
}

impl Session {
    pub fn push(&mut self, audio: &[f32], publish: &mut impl FnMut(Progress)) -> Result<()> {
        self.samples += audio.len();
        ensure!(
            self.samples <= limits::MAX_SAMPLES,
            "dictation exceeded two minutes"
        );
        self.driver
            .push(audio)
            .map_err(|_| anyhow::anyhow!("decoder rejected audio"))?;
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Text { view, .. } => {
                    ensure!(view.gaps.is_empty(), "incomplete transcription");
                    publish(Progress::Preview {
                        committed: view.committed.to_string(),
                        tentative: view.tentative,
                    });
                }
                Update::Started { .. } | Update::Cut { .. } => {}
                _ => bail!("dictation ended during capture"),
            }
        }
        Ok(())
    }

    pub fn finish(
        mut self,
        control: &Control,
        publish: &mut impl FnMut(Progress),
    ) -> Result<Outcome> {
        // Ignore accidental taps. A sub-frame clip can bypass speech detection.
        if self.samples < limits::MIN_SAMPLES || control.cancelled.load(Ordering::Relaxed) {
            return Ok(empty(control));
        }
        let started = std::time::Instant::now();
        let limit = limits::final_wait(self.samples);
        self.driver.end_of_input();
        publish(Progress::Finalizing);
        while !control.cancelled.load(Ordering::Relaxed) {
            ensure!(started.elapsed() < limit, "dictation final timed out");
            match self
                .updates
                .recv_timeout(Duration::from_millis(limits::POLL_MS.into()))
            {
                Ok(Update::Done { text, .. }) => {
                    return after_join(
                        control,
                        || {
                            self.driver.join();
                        },
                        &text,
                    );
                }
                Ok(Update::Abandoned { reason, .. }) => bail!("dictation abandoned: {reason}"),
                Ok(Update::Ended { reason, .. }) if reason != Kept::AudioLost(Lost::EndOfInput) => {
                    bail!("dictation interrupted: {reason}");
                }
                Err(RecvTimeoutError::Disconnected) => bail!("dictation worker stopped"),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
        // Dropping the driver interrupts outstanding decoder work and joins it.
        Ok(Outcome::Cancelled)
    }
}

// Escape can arrive after Done while the worker is still joining.
fn after_join(control: &Control, join: impl FnOnce(), text: &FinalText) -> Result<Outcome> {
    join();
    if control.cancelled.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }
    final_text(text)
}

// A missing word can reverse a command. Never offer an incomplete result.
fn final_text(text: &FinalText) -> Result<Outcome> {
    if let Some((piece, error)) = text.failures().next() {
        use roest::roest_whisper::Error;

        // The window displays the entire error chain. Keep decoder data out of it.
        let class = match error {
            Error::Io { .. } => "I/O error",
            Error::ModelFile { .. } => "invalid model",
            Error::UnknownLanguage(_) => "unknown language",
            Error::Options(_) => "invalid options",
            Error::Threads { .. } => "worker startup failed",
            Error::NonFiniteAudio
            | Error::NonFiniteProjection
            | Error::NoSpeechScores { .. }
            | Error::SamplingScores { .. }
            | Error::Scores { .. } => "invalid decoder scores",
            Error::Cancelled => "cancelled",
        };
        bail!("transcription failed in piece {}: {class}", piece + 1);
    }
    Ok(if text.has_text() {
        Outcome::Text(text.render(""))
    } else {
        Outcome::NoSpeech
    })
}

#[cfg(test)]
mod tests;
