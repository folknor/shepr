//! Local push-to-talk. Load once on a dedicated worker and run one recording
//! there per key press. Only the controls belong on the window thread.
//! Distribute both notice files in `reference/voice/` alongside binaries linking this crate.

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

mod limits;
mod microphone;

/// Share a fresh one with the worker for each press. Cancellation takes
/// precedence over release, including while the final decode runs.
#[derive(Default)]
pub struct Control {
    released: AtomicBool,
    cancelled: AtomicBool,
}

impl Control {
    pub fn finish(&self) {
        self.released.store(true, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn active(&self) -> bool {
        !self.released.load(Ordering::Relaxed) && !self.cancelled.load(Ordering::Relaxed)
    }
}

pub enum Progress {
    Recording,
    /// Replace the entire displayed draft. Never send previews to a pane.
    Preview {
        committed: String,
        tentative: String,
    },
    Finalizing,
}

#[derive(PartialEq, Eq)]
pub enum Outcome {
    Cancelled,
    NoSpeech,
    Text(String),
}

pub struct Voice {
    vad: Silero,
    engine: Arc<Engine>,
}

impl Voice {
    /// The directory contains stt/ and vad/ as laid out by rost.
    pub fn load(models: &Path) -> Result<Self> {
        let vad = models.join("vad/silero_vad.onnx");
        let model = models.join("stt/nb-whisper-small-q5_0.bin");
        Ok(Self {
            vad: Silero::load(&vad).with_context(|| format!("load {}", vad.display()))?,
            engine: Arc::new(
                Engine::load(&model, &EngineOptions::default())
                    .with_context(|| format!("load {}", model.display()))?,
            ),
        })
    }

    /// Blocking. Use "default" for the desktop ALSA device. Publish progress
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
        let mut session = self.start(language)?;
        microphone::capture(device, control, &mut session, &mut publish)
            .with_context(|| format!("capture from {device}"))?;
        session.finish(control, &mut publish)
    }

    fn start(&self, language: Language) -> Result<Session> {
        let options = Policy {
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
        let (driver, updates) = Dictation::start(source, Arc::new(decoders), Settings::default());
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

struct Session {
    driver: Dictation,
    updates: Updates,
    samples: usize,
}

impl Session {
    fn push(&mut self, audio: &[f32], publish: &mut impl FnMut(Progress)) -> Result<()> {
        self.samples += audio.len();
        ensure!(
            self.samples <= limits::MAX_SAMPLES,
            "dictation exceeded two minutes"
        );
        self.driver.push(audio)?;
        while let Ok(update) = self.updates.try_recv() {
            match update {
                Update::Text { view, .. } => {
                    ensure!(view.gaps.is_empty(), "incomplete transcription");
                    publish(Progress::Preview {
                        committed: view.committed,
                        tentative: view.tentative,
                    });
                }
                Update::Started { .. } | Update::Cut { .. } => {}
                _ => bail!("dictation ended during capture"),
            }
        }
        Ok(())
    }

    fn finish(mut self, control: &Control, publish: &mut impl FnMut(Progress)) -> Result<Outcome> {
        // Ignore accidental taps. A sub-frame clip can bypass speech detection.
        if self.samples < limits::MIN_SAMPLES || control.cancelled.load(Ordering::Relaxed) {
            return Ok(empty(control));
        }
        self.driver.end_of_input();
        publish(Progress::Finalizing);
        while !control.cancelled.load(Ordering::Relaxed) {
            match self
                .updates
                .recv_timeout(Duration::from_millis(limits::POLL_MS.into()))
            {
                Ok(Update::Done { text, .. }) => {
                    self.driver.join();
                    if control.cancelled.load(Ordering::Relaxed) {
                        return Ok(Outcome::Cancelled);
                    }
                    return final_text(&text);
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

// A missing word can reverse a command. Never offer an incomplete result.
fn final_text(text: &FinalText) -> Result<Outcome> {
    if let Some((piece, error)) = text.failures().next() {
        bail!("transcription failed in piece {}: {error}", piece + 1);
    }
    Ok(if text.has_text() {
        Outcome::Text(text.render(""))
    } else {
        Outcome::NoSpeech
    })
}

#[cfg(test)]
mod tests;
