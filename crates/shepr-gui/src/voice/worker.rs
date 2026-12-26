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
    Done(Result<Outcome, String>),
}

struct Job {
    control: Arc<Control>,
    language: Language,
    progress: watch::Sender<Update>,
}

pub(super) struct Worker {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<thread::JoinHandle<()>>,
}

fn load() -> Result<Voice, String> {
    let root = env::xdg_config_home_with(|key| env::read_path(key).map_err(io::Error::from))
        .map_err(|e| e.to_string())?
        .join("rost/models");
    Voice::load(&root).map_err(|e| format!(
        "{e:#}. From the shepr checkout run python3 reference/voice/install.py for NbAiLab Whisper (Hugging Face, 175 MB) and Silero (GitHub, 2.3 MB)."
    ))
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
                let result = match &mut voice {
                    Ok(engine) => engine
                        .record("default", job.language, &job.control, |p| {
                            job.progress.send_replace(Update::Live(p));
                        })
                        .map_err(|e| {
                            format!("{e:#}. Check the default microphone in system sound settings.")
                        }),
                    Err(error) => Err(error.clone()),
                };
                job.progress.send_replace(Update::Done(result));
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
        language: Language,
    ) -> watch::Receiver<Update> {
        let (progress, rx) = watch::channel(Update::Starting);
        if let Some(jobs) = &self.jobs {
            let _result = jobs.send(Job {
                control,
                language,
                progress,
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
