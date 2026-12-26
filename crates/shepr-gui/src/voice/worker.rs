//! The microphone and both decoders live off the window thread.
use shepr_core::env;
use shepr_voice::{Control, Language, Outcome, Progress, Voice};
use std::{
    io,
    sync::{Arc, mpsc},
    thread,
};
use tokio::sync::watch;

#[derive(Clone)]
pub(super) enum Update {
    Starting,
    Live(Progress),
    Done(Result<Outcome, String>, String),
}

struct Job {
    device: String,
    control: Arc<Control>,
    language: Language,
    progress: watch::Sender<Update>,
    levels: watch::Sender<super::meter::Levels>,
}

pub(super) struct Worker {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<thread::JoinHandle<()>>,
}

// Only pass diagnostics here. Progress, outcomes and draft text never
// belong in a tracing event.
pub(super) fn failure(device: &str, step: &str, error: &str) {
    use env::EnvVar;
    shepr_platform::structured_log!(
        ERROR, event = client.dictation, outcome = Error,
        device, step, error,
        xdg_runtime_dir = ?env::read_path(EnvVar::XdgRuntimeDir),
        pipewire_runtime_dir = ?env::read_path(EnvVar::PipewireRuntimeDir),
        "dictation failed"
    );
}

fn load() -> Result<Voice, String> {
    let root = env::xdg_config_home_with(|key| env::read_path(key).map_err(io::Error::from))
        .map_err(|e| e.to_string())?
        .join("rost/models");
    Voice::load(&root).map_err(|e| format!(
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

impl Worker {
    pub(super) fn new() -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let thread = thread::spawn(move || {
            let mut voice = load();
            for job in rx {
                if voice.is_err() {
                    voice = load();
                }
                let mut heard = String::new();
                let result = match &mut voice {
                    Ok(engine) => engine
                        .record(&job.device, job.language, &job.control, |p| {
                            if let Progress::Level(level) = p {
                                // Compress peaks and smooth the release. A separate
                                // channel cannot displace a preview or final result.
                                job.levels.send_modify(|history| {
                                    let previous = history[history.len() - 1];
                                    let next = (level * 6.).min(1.).sqrt();
                                    history.rotate_left(1);
                                    history[history.len() - 1] = next.max(previous * 0.82);
                                });
                                return;
                            }
                            remember_preview(&mut heard, &p);
                            job.progress.send_replace(Update::Live(p));
                        })
                        .map_err(|e| {
                            let mut message = format!("{e:#}");
                            let mic = shepr_voice::microphone_error(&e);
                            failure(
                                &job.device,
                                mic.map_or("record", |(call, _)| call),
                                &message,
                            );
                            if matches!(mic, Some((_, io::ErrorKind::NotFound))) {
                                message.push_str(
                                    " Choose another microphone with Mic or Ctrl+Shift+I.",
                                );
                            }
                            message
                        }),
                    Err(error) => {
                        failure(&job.device, "load models", error);
                        Err(error.clone())
                    }
                };
                if let Ok(Outcome::Text(text)) = &result
                    && text.chars().all(|c| c.is_whitespace() || c.is_control())
                {
                    failure(&job.device, "finish dictation", "Empty transcript");
                }
                job.progress.send_replace(Update::Done(result, heard));
            }
        });
        Self {
            jobs: Some(tx),
            thread: Some(thread),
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
            let _result = jobs.send(Job {
                device,
                control,
                language,
                progress,
                levels,
            });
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
        assert_eq!(reason, Some(format!("Recognition stopped: {failure}")));
    }
}
