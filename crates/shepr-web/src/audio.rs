//! One bounded PCM stream per browser. Closing a socket drops its recording.
//! Only the browser that pinned the target can use the final transcription.
use crate::limits;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use shepr_core::env;
use shepr_voice::{Control, Language, Outcome, Progress, Voice};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

#[derive(Default)]
pub(crate) struct Models(Mutex<Option<Voice>>);

impl Models {
    fn load(&self) -> Result<Voice> {
        let mut slot = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("model worker stopped"))?;
        if let Some(voice) = slot.as_ref() {
            return Ok(voice.clone());
        }
        let root =
            env::xdg_config_home_with(|key| env::read_path(key).map_err(std::io::Error::from))?;
        let voice = Voice::load(&root.join("rost/models"))?;
        *slot = Some(voice.clone());
        Ok(voice)
    }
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
    ) -> Self {
        let (tx, mut rx) = mpsc::channel(limits::AUDIO);
        let control = Arc::new(Control::default());
        let worker = Arc::clone(&control);
        tokio::task::spawn_blocking(move || {
            let language = if english {
                Language::ENGLISH
            } else {
                Language::NORWEGIAN
            };
            let result = (|| -> Result<Outcome> {
                let mut session = models.load()?.start(language, "")?;
                let mut publish = |p| {
                    if let Progress::Preview {
                        committed,
                        tentative,
                    } = p
                    {
                        drop(output.try_send(json!({"type":"preview","id":id,"text":format!("{committed} {tentative}").trim()})));
                    }
                };
                output.blocking_send(json!({"type":"ready","id":id}))?;
                while let Some(block) = rx.blocking_recv() {
                    match block {
                        Block::Pcm(samples) => session.push(&samples, &mut publish)?,
                        Block::Stop => return session.finish(&worker, &mut publish),
                    }
                }
                Ok(Outcome::Cancelled)
            })();
            let message = match result {
                Ok(Outcome::Cancelled) => return,
                Ok(Outcome::Text(text)) => json!({"type":"final","id":id,"text":text}),
                Ok(Outcome::Refused) => {
                    json!({"type":"voice_error","id":id,"error":"Recording could not start. Try again."})
                }
                Ok(Outcome::NoSpeech) => {
                    json!({"type":"voice_error","id":id,"error":"No speech detected."})
                }
                Err(_) => {
                    json!({"type":"voice_error","id":id,"error":"Transcription unavailable. Check the local models and recording."})
                }
            };
            drop(output.blocking_send(message));
        });
        Self {
            id,
            sequence: 0,
            control,
            input: Some(tx),
        }
    }

    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    pub(crate) fn matches(&self, id: u32) -> bool {
        self.id == id
    }

    pub(crate) fn push(&mut self, frame: &[u8]) -> Result<()> {
        let (id, sequence, samples) = decode(frame)?;
        ensure!(self.id == id && self.sequence == sequence, "audio gap");
        self.input
            .as_ref()
            .context("already stopped")?
            .try_send(Block::Pcm(samples))
            .map_err(|_| anyhow::anyhow!("audio stalled"))?;
        self.sequence = self.sequence.checked_add(1).context("too many samples")?;
        Ok(())
    }
    pub(crate) fn stop(&mut self, id: u32, count: u64) -> Result<()> {
        ensure!(
            id == self.id && count == u64::from(self.sequence),
            "incomplete audio"
        );
        self.input
            .take()
            .context("already stopped")?
            .try_send(Block::Stop)
            .map_err(|_| anyhow::anyhow!("audio stalled"))
    }
}

fn decode(frame: &[u8]) -> Result<(u32, u32, Vec<f32>)> {
    ensure!(
        (10..=limits::CHUNK).contains(&frame.len()) && frame.len().is_multiple_of(2),
        "invalid PCM chunk"
    );
    let id = u32::from_le_bytes(frame[..4].try_into()?);
    let sequence = u32::from_le_bytes(frame[4..8].try_into()?);
    let samples = frame[8..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.)
        .collect();
    Ok((id, sequence, samples))
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert!(recording.push(&frame[..9]).is_err());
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
