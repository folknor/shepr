//! The microphone and both decoders live off the window thread.
use shepr_core::env;
use shepr_voice::{Control, Language, MicrophoneStep, Outcome, Progress, Voice};
use std::{
    io,
    sync::{Arc, mpsc},
    thread,
};
use tokio::sync::watch;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Issue {
    #[default]
    Temporary,
    Microphone(&'static str),
    Models,
}

#[derive(Clone)]
pub(super) enum Update {
    Starting,
    Live(Progress),
    Done(Result<Outcome, String>, String, Issue),
}

enum Work {
    Record(Job),
    Prepare(String, mpsc::Sender<Result<Voice, String>>),
    Adopt(String, Voice),
}
struct Job {
    device: String,
    control: Arc<Control>,
    language: Language,
    progress: watch::Sender<Update>,
    levels: watch::Sender<super::meter::Levels>,
}

pub(super) struct Worker {
    jobs: Option<mpsc::Sender<Work>>,
    thread: Option<thread::JoinHandle<()>>,
}

// Only pass diagnostics here. Progress, outcomes and draft text never
// belong in a tracing event.
pub(super) fn failure(device: &str, step: &str, error: &str) {
    shepr_platform::structured_log!(
        ERROR,
        event = client.dictation,
        outcome = Error,
        device,
        step,
        error,
        "dictation failed"
    );
}

pub(super) fn root() -> Result<std::path::PathBuf, String> {
    Ok(
        env::xdg_config_home_with(|key| env::read_path(key).map_err(io::Error::from))
            .map_err(|e| e.to_string())?
            .join("rost/models"),
    )
}
fn load(name: &str) -> Result<Voice, String> {
    let root = root()?;
    Voice::load_paths(&root.join("stt").join(name), &root.join("vad/silero_vad.onnx")).map_err(|e| format!(
        "{e:#}. From the shepr checkout run python3 reference/voice/install.py for NbAiLab Whisper (Hugging Face, 175 MB) and Silero (GitHub, 2.3 MB)."
    ))
}

fn remember_preview(heard: &mut String, progress: &Progress) {
    if let Progress::Preview {
        committed,
        tentative,
    } = progress
    {
        let preview = super::single_line(&format!("{committed} {tentative}"));
        if !preview.is_empty() {
            *heard = preview;
        }
    }
}

pub(super) fn level_history(levels: &watch::Sender<super::meter::Levels>, level: f32) {
    levels.send_modify(|history| {
        let previous = history[history.len() - 1];
        history.rotate_left(1);
        history[history.len() - 1] = (level * 6.).min(1.).sqrt().max(previous * 0.82);
    });
}
impl Worker {
    pub(super) fn new(mut name: String) -> Self {
        let (tx, rx) = mpsc::channel::<Work>();
        let thread = thread::spawn(move || {
            let mut voice = load(&name);
            for work in rx {
                let job = match work {
                    Work::Adopt(file, engine) => {
                        name = file;
                        voice = Ok(engine);
                        continue;
                    }
                    Work::Prepare(file, reply) => {
                        let candidate = if file == name && voice.is_ok() {
                            voice.clone()
                        } else {
                            load(&file)
                        };
                        drop(reply.send(candidate));
                        continue;
                    }
                    Work::Record(job) => job,
                };
                if voice.is_err() {
                    voice = load(&name);
                }
                let mut heard = String::new();
                let device = &job.device;
                let mut issue = Issue::Temporary;
                let result = match &mut voice {
                    Ok(engine) => engine
                        .record(device, job.language, &job.control, |p| {
                            if let Progress::Level(level) = p {
                                // Compress peaks and smooth the release. A separate
                                // channel cannot displace a preview or final result.
                                level_history(&job.levels, level);
                                return;
                            }
                            remember_preview(&mut heard, &p);
                            job.progress.send_replace(Update::Live(p));
                        })
                        .map_err(|e| {
                            let message = format!("{e:#}");
                            if let Some(step) = e.downcast_ref::<MicrophoneStep>() {
                                failure(device, &step.to_string(), &message);
                                issue = Issue::Microphone(match step {
                                    MicrophoneStep::Stalled => {
                                        "Microphone stalled. Recording stopped."
                                    }
                                    MicrophoneStep::Read | MicrophoneStep::Invalid => {
                                        "Microphone lost. Recording incomplete."
                                    }
                                    MicrophoneStep::Connect => "Cannot connect to sound server.",
                                    MicrophoneStep::Open | MicrophoneStep::List => {
                                        "Microphone unavailable."
                                    }
                                });
                            } else {
                                failure(device, "record", &message);
                            }
                            message
                        }),
                    Err(error) => {
                        issue = Issue::Models;
                        failure(device, "load models", error);
                        Err(error.clone())
                    }
                };
                job.progress
                    .send_replace(Update::Done(result, heard, issue));
            }
        });
        Self {
            jobs: Some(tx),
            thread: Some(thread),
        }
    }

    pub(super) fn prepare(&self, name: String) -> mpsc::Receiver<Result<Voice, String>> {
        let (tx, rx) = mpsc::channel();
        if let Some(j) = &self.jobs {
            drop(j.send(Work::Prepare(name, tx)));
        }
        rx
    }
    pub(super) fn adopt(&self, name: String, voice: Voice) {
        if let Some(j) = &self.jobs {
            drop(j.send(Work::Adopt(name, voice)));
        }
    }
    pub(super) fn start(
        &self,
        control: Arc<Control>,
        device: String,
        language: Language,
        levels: watch::Sender<super::meter::Levels>,
    ) -> watch::Receiver<Update> {
        let (progress, rx) = watch::channel(Update::Starting);
        if let Some(jobs) = &self.jobs {
            let _result = jobs.send(Work::Record(Job {
                device,
                control,
                language,
                progress,
                levels,
            }));
        }
        rx
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            let _result = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_decode_keeps_preview_separate_from_window_error() {
        let mut heard = String::new();
        for (committed, tentative) in [("opaque-first", "opaque-last"), ("", "")] {
            remember_preview(
                &mut heard,
                &Progress::Preview {
                    committed: committed.into(),
                    tentative: tentative.into(),
                },
            );
        }
        let failure = "transcription failed in piece 3: unknown language";
        let (text, reason) = super::super::transcript(Err(failure.into()), heard);
        assert_eq!(text, "opaque-first opaque-last");
        assert_eq!(reason, Some(format!("Dictation stopped: {failure}")));
    }
}
