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
    Prepare(String, mpsc::Sender<Result<Voice, LoadFailure>>),
    Adopt(String, Voice),
}
struct Job {
    _lease: Arc<shepr_platform::ipc::FlockLock>,
    device: String,
    control: Arc<Control>,
    language: Language,
    progress: watch::Sender<Update>,
    levels: watch::Sender<super::meter::Levels>,
}

pub(super) struct Worker {
    jobs: mpsc::Sender<Work>,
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
#[derive(Clone)]
pub(super) struct LoadFailure {
    pub cause: String,
    pub advice: String,
}

fn load(name: &str) -> Result<Voice, LoadFailure> {
    let root = root().map_err(|cause| LoadFailure {
        cause,
        advice: "Check the configuration directory.".into(),
    })?;
    Voice::load_paths(
        &root.join("stt").join(name),
        &root.join("vad/silero_vad.onnx"),
    )
    .map_err(|error| {
        let file = error.downcast_ref::<shepr_voice::ModelFile>();
        let role = match file {
            Some(shepr_voice::ModelFile::Vad(_)) => "Silero".to_owned(),
            _ => name.to_owned(),
        };
        let advice = match error.downcast_ref::<io::Error>().map(io::Error::kind) {
            Some(io::ErrorKind::NotFound) => format!("{role} is missing."),
            Some(io::ErrorKind::PermissionDenied) => format!("Cannot read {role}."),
            _ => format!("Check {role} for damage and available memory."),
        };
        LoadFailure {
            cause: format!("{error:#}"),
            advice,
        }
    })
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
        // Closing the sender ends the loop. A decoder may still be joining
        // after the window has gone away.
        let _worker = thread::spawn(move || {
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
                if job.control.cancelled() {
                    // A closed channel would read as a stopped worker.
                    job.progress.send_replace(Update::Done(
                        Ok(shepr_voice::Outcome::Cancelled),
                        String::new(),
                        Issue::Temporary,
                    ));
                    continue;
                }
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
                        failure(device, "load models", &error.cause);
                        Err(format!(
                            "{}. {} See reference/voice/install.py.",
                            error.cause, error.advice
                        ))
                    }
                };
                job.progress
                    .send_replace(Update::Done(result, heard, issue));
            }
        });
        Self { jobs: tx }
    }

    pub(super) fn prepare(&self, name: String) -> mpsc::Receiver<Result<Voice, LoadFailure>> {
        let (tx, rx) = mpsc::channel();
        drop(self.jobs.send(Work::Prepare(name, tx)));
        rx
    }
    pub(super) fn adopt(&self, name: String, voice: Voice) {
        drop(self.jobs.send(Work::Adopt(name, voice)));
    }
    pub(super) fn start(
        &self,
        control: Arc<Control>,
        device: String,
        language: Language,
        lease: Arc<shepr_platform::ipc::FlockLock>,
        levels: watch::Sender<super::meter::Levels>,
    ) -> watch::Receiver<Update> {
        let (progress, rx) = watch::channel(Update::Starting);
        drop(self.jobs.send(Work::Record(Job {
            _lease: lease,
            device,
            control,
            language,
            progress,
            levels,
        })));
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_shutdown_does_not_wait_for_a_blocked_loader() {
        let (jobs, commands) = mpsc::channel();
        let worker = Worker { jobs };
        let (release, blocked) = mpsc::channel::<()>();
        let (started, wait) = mpsc::channel();
        let loader = thread::spawn(move || {
            let command = commands.recv().expect("load request");
            started.send(()).expect("started");
            let _released = blocked.recv();
            drop(command);
            assert!(commands.recv().is_err());
        });
        let pending = worker.prepare("blocked".into());
        wait.recv().expect("loader started");
        drop(worker);
        assert!(matches!(pending.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(release);
        loader.join().expect("loader retired");
        assert!(matches!(
            pending.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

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
