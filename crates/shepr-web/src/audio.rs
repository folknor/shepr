//! One bounded PCM stream per browser. Closing a socket drops its recording.
//! Only the browser that pinned the target can use the final transcription.
//! The phone records from Record to Stop or Cancel and never listens in the
//! background. A lost recording never submits anything.
use crate::limits;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use shepr_core::env;
use shepr_voice::{Control, Language, Outcome, Progress, Voice};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use tokio::sync::{Semaphore, mpsc};

// A few recordings per service. A cancelled one keeps its permit until its
// worker returns, so repeated Record taps cannot queue more blocking jobs.
pub(crate) struct Models {
    slot: Arc<Semaphore>,
    voice: OnceLock<Voice>,
    loading: Mutex<()>,
}

impl Default for Models {
    fn default() -> Self {
        Self {
            slot: Arc::new(Semaphore::new(limits::RECORDINGS)),
            voice: OnceLock::new(),
            loading: Mutex::new(()),
        }
    }
}

impl Models {
    fn load(&self) -> Result<Voice> {
        // The models take a lot of memory. A second recording waits for the
        // first load instead of starting its own.
        let _loading = self.loading.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(voice) = self.voice.get() {
            return Ok(voice.clone());
        }
        let root =
            env::xdg_config_home_with(|key| env::read_path(key).map_err(std::io::Error::from))?;
        let voice = Voice::load(&root.join("rost/models"))?;
        Ok(self.voice.get_or_init(|| voice).clone())
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Failure {
    Busy,
    Models,
    Decoder,
    Gap,
    Overload,
    Silent,
}

impl Failure {
    pub(crate) fn message(self, id: u32) -> Value {
        let (code, error) = match self {
            Self::Busy => ("busy", "Transcriber busy. Try again shortly."),
            Self::Models => ("models", "Local speech models unavailable."),
            Self::Decoder => ("decoder", "Transcription failed. Nothing sent."),
            Self::Gap => ("gap", "Recording interrupted. Nothing sent."),
            Self::Overload => ("overload", "Audio queue full. Nothing sent."),
            Self::Silent => ("silent", "No speech detected."),
        };
        json!({"type":"voice_error","id":id,"code":code,"error":error})
    }
}

// A project named "yes" can consume its trigger. Only the original words
// may decide, even when a correction arrives.
fn final_message(id: u32, text: &str) -> Value {
    json!({
        "type":"final","id":id,"text":text,
        "decision":shepr_api::schema::master::decision(text)
    })
}

enum Block {
    Pcm(Vec<f32>),
    Stop,
}

pub(crate) struct Recording {
    id: u32,
    sequence: u32,
    control: Arc<Control>,
    input: Option<mpsc::Sender<Block>>,
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

impl Recording {
    pub(crate) fn start(
        id: u32,
        english: bool,
        models: Arc<Models>,
        output: mpsc::Sender<Value>,
    ) -> Result<Self, Failure> {
        Self::start_with(id, english, models, output, Models::load)
    }

    fn start_with(
        id: u32,
        english: bool,
        models: Arc<Models>,
        output: mpsc::Sender<Value>,
        load: impl FnOnce(&Models) -> Result<Voice> + Send + 'static,
    ) -> Result<Self, Failure> {
        let permit = Arc::clone(&models.slot)
            .try_acquire_owned()
            .map_err(|_| Failure::Busy)?;
        let (tx, mut rx) = mpsc::channel(limits::AUDIO);
        let control = Arc::new(Control::default());
        let worker = Arc::clone(&control);
        let updates = output.clone();
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let language = if english {
                Language::ENGLISH
            } else {
                Language::NORWEGIAN
            };
            (|| -> Result<Outcome, Failure> {
                if worker.cancelled() {
                    return Ok(Outcome::Cancelled);
                }
                let voice = load(&models).map_err(|_| Failure::Models)?;
                if worker.cancelled() {
                    return Ok(Outcome::Cancelled);
                }
                let mut session = voice.start(language, "").map_err(|_| Failure::Decoder)?;
                let mut publish = |p| {
                    if worker.cancelled() {
                        return;
                    }
                    if let Progress::Preview {
                        committed,
                        tentative,
                    } = p
                    {
                        drop(updates.try_send(json!({"type":"preview","id":id,"text":format!("{committed} {tentative}").trim()})));
                    }
                };
                if worker.cancelled() {
                    return Ok(Outcome::Cancelled);
                }
                drop(updates.try_send(json!({"type":"ready","id":id})));
                while let Some(block) = rx.blocking_recv() {
                    if worker.cancelled() {
                        return Ok(Outcome::Cancelled);
                    }
                    match block {
                        Block::Pcm(samples) => session
                            .push(&samples, &mut publish)
                            .map_err(|_| Failure::Decoder)?,
                        Block::Stop => {
                            return session
                                .finish(&worker, &mut publish)
                                .map_err(|_| Failure::Decoder);
                        }
                    }
                }
                Ok(Outcome::Cancelled)
            })()
        });
        let terminal = Arc::clone(&control);
        tokio::spawn(async move {
            let result = job.await.unwrap_or(Err(Failure::Decoder));
            if terminal.cancelled() {
                return;
            }
            let message = match result {
                Ok(Outcome::Cancelled | Outcome::Refused) => Failure::Decoder.message(id),
                Ok(Outcome::Text(text)) => final_message(id, &text),
                Ok(Outcome::NoSpeech) => Failure::Silent.message(id),
                Err(error) => error.message(id),
            };
            drop(output.send(message).await);
        });
        Ok(Self {
            id,
            sequence: 0,
            control,
            input: Some(tx),
        })
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    pub(crate) fn matches(&self, id: u32) -> bool {
        self.id == id
    }

    // A closed receiver already owns the terminal response. Drain packets
    // for that recording without replacing its error with a queue failure.
    fn enqueue(&self, block: Block) -> Result<(), Failure> {
        match self.input.as_ref().ok_or(Failure::Gap)?.try_send(block) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => Err(Failure::Overload),
        }
    }

    pub(crate) fn push(&mut self, frame: &[u8]) -> Result<(), Failure> {
        let Packet {
            id,
            sequence,
            samples,
        } = decode(frame).map_err(|_| Failure::Gap)?;
        if self.id != id || self.sequence != sequence {
            return Err(Failure::Gap);
        }
        let next = sequence.checked_add(1).ok_or(Failure::Gap)?;
        self.enqueue(Block::Pcm(samples))?;
        self.sequence = next;
        Ok(())
    }

    pub(crate) fn stop(&mut self, id: u32, count: u32) -> Result<(), Failure> {
        if id != self.id || count != self.sequence {
            return Err(Failure::Gap);
        }
        self.enqueue(Block::Stop)?;
        self.input = None;
        Ok(())
    }
}

struct Packet {
    id: u32,
    sequence: u32,
    samples: Vec<f32>,
}

// Two little-endian words followed by one nonempty block of mono Q15.
fn decode(frame: &[u8]) -> Result<Packet> {
    let (header, payload) = frame.split_at_checked(8).context("missing PCM header")?;
    let (samples, rest) = payload.as_chunks::<2>();
    ensure!(
        rest.is_empty() && (1..=limits::PCM_SAMPLES).contains(&samples.len()),
        "invalid PCM chunk"
    );
    let (id, sequence) = header.split_at(4);
    Ok(Packet {
        id: u32::from_le_bytes(id.try_into()?),
        sequence: u32::from_le_bytes(sequence.try_into()?),
        samples: samples
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_words_carry_the_server_decision() {
        let fixtures = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../scripts/web/decisions.json"),
        )
        .expect("decision fixtures");
        let cases: Vec<(String, Option<bool>)> =
            serde_json::from_str(&fixtures).expect("decision fixtures");
        for (text, expected) in cases {
            assert_eq!(
                final_message(7, &text),
                json!({"type":"final","id":7,"text":text,"decision":expected})
            );
        }
    }

    #[tokio::test]
    async fn cancelled_load_holds_admission_until_it_returns() -> Result<()> {
        let models = Arc::new(Models::default());
        let (output, mut replies) = mpsc::channel(2);
        // Dropping the senders at the end lets every load return.
        let mut loads = Vec::new();
        for _ in 0..limits::RECORDINGS {
            let (resume, held) = std::sync::mpsc::channel();
            let (entered, started) = tokio::sync::oneshot::channel();
            let recording =
                Recording::start_with(1, false, Arc::clone(&models), output.clone(), move |_| {
                    entered
                        .send(())
                        .map_err(|()| anyhow::anyhow!("test gone"))?;
                    held.recv()?;
                    anyhow::bail!("load failed")
                })
                .expect("admitted");
            started.await?;
            drop(recording);
            loads.push(resume);
        }
        for id in 2..10 {
            assert!(matches!(
                Recording::start(id, false, Arc::clone(&models), output.clone()),
                Err(Failure::Busy)
            ));
        }
        loads.pop().expect("a held load").send(())?;
        let permit = models.slot.acquire().await?;
        drop(permit);
        assert!(replies.try_recv().is_err());
        let mut retry =
            Recording::start_with(10, false, models, output, |_| anyhow::bail!("private path"))
                .expect("retry");
        assert_eq!(replies.recv().await, Some(Failure::Models.message(10)));
        retry
            .push(&[10, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .expect("drained");
        retry.stop(10, 1).expect("drained stop");
        Ok(())
    }

    #[test]
    fn full_queue_rejects_stop_and_cancels_queued_audio() {
        let (tx, mut rx) = mpsc::channel(1);
        let control = Arc::new(Control::default());
        let mut recording = Recording {
            id: 1,
            sequence: 0,
            control: Arc::clone(&control),
            input: Some(tx),
        };
        recording
            .push(&[1, 0, 0, 0, 0, 0, 0, 0, 0, 0])
            .expect("pcm");
        assert_eq!(recording.stop(1, 1), Err(Failure::Overload));
        drop(recording);
        assert!(control.cancelled());
        assert!(matches!(rx.try_recv(), Ok(Block::Pcm(_))));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn capture_golden_tail() {
        // Same bytes as the synthetic worklet in scripts/web/browser.cjs.
        let packet = decode(&[4, 3, 2, 1, 1, 0, 0, 0, 0, 128, 255, 127]).expect("tail");
        assert_eq!(packet.id, 0x01020304);
        assert_eq!(packet.sequence, 1);
        assert_eq!(packet.samples, [-1.0, 32767.0 / 32768.0]);
        assert!(decode(&[0; 8]).is_err());
        assert!(decode(&[0; 8 + 2 * limits::PCM_SAMPLES]).is_ok());
        assert!(decode(&[0; 10 + 2 * limits::PCM_SAMPLES]).is_err());
    }

    #[test]
    fn only_complete_recording_can_end() {
        let (tx, mut rx) = mpsc::channel(3);
        let control = Arc::new(Control::default());
        let mut recording = Recording {
            id: 1,
            sequence: 0,
            control,
            input: Some(tx),
        };
        let frame = [1, 0, 0, 0, 0, 0, 0, 0, 0, 128];
        assert_eq!(recording.push(&frame[..9]), Err(Failure::Gap));
        recording.push(&frame).expect("first");
        assert!(recording.push(&frame).is_err());
        assert!(recording.stop(2, 1).is_err());
        assert!(recording.stop(1, 2).is_err());
        recording.stop(1, 1).expect("complete");
        assert!(recording.stop(1, 1).is_err());
        assert!(matches!(rx.try_recv(),Ok(Block::Pcm(v)) if v==[-1.0]));
        assert!(matches!(rx.try_recv(), Ok(Block::Stop)));
    }
}
