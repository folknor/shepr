//! The submitter knows the job, its purpose and the session path. The writer
//! reports how far it got. Join those facts here for both the completion log
//! and the stop answer. A successful stop can also mean no job was submitted.

use std::path::PathBuf;

use shepr_mux::persist::{PersistJob, SaveError};
use shepr_platform::Outcome;

use super::{App, HostCheckpointOutcome};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FrozenCheckpoint {
    pub(super) generation: Option<u64>,
    pub(super) outcome: HostCheckpointOutcome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveOperation {
    Capture,
    Replace(usize),
    Clear,
}

impl SaveOperation {
    pub(super) fn for_job(job: &PersistJob) -> Self {
        match job {
            PersistJob::Clear => Self::Clear,
            PersistJob::Save(bundle) => Self::Replace(bundle.snapshot.workspaces.len()),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Capture => "capture",
            Self::Replace(_) => "replace",
            Self::Clear => "clear",
        }
    }
}

#[derive(Debug)]
pub(crate) struct SaveFailure {
    pub(super) operation: SaveOperation,
    pub(super) path: PathBuf,
    pub(super) cause: SaveError,
}

impl SaveFailure {
    fn stage(&self) -> &'static str {
        match self.cause {
            SaveError::CaptureInconsistent { .. } => "capture",
            SaveError::Backup(_) | SaveError::BlockedOnBackup(_) => "backup",
            SaveError::Apply(_) => self.operation.name(),
            SaveError::DirectorySync(_) => "directory_sync",
            SaveError::Wait(_) | SaveError::Abandoned => "completion",
            SaveError::Refused(_) => "worker",
        }
    }
}

impl std::fmt::Display for SaveFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path.display();
        if matches!(self.cause, SaveError::DirectorySync(_)) {
            let action = match self.operation {
                SaveOperation::Clear => "cleared",
                SaveOperation::Replace(_) => "replaced",
                SaveOperation::Capture => "captured",
            };
            write!(f, "session {path} was {action} but {}", self.cause)
        } else {
            write!(
                f,
                "cannot {} session {path}: {}",
                self.operation.name(),
                self.cause
            )
        }
    }
}

impl std::error::Error for SaveFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.cause)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SaveOutcome {
    Durable(SaveOperation),
    KeptCheckpoint,
    Frozen(FrozenCheckpoint),
    Stopped(Option<FrozenCheckpoint>),
    BlockedOnBackup(Option<FrozenCheckpoint>),
}

pub(crate) type SaveResult = Result<SaveOutcome, SaveFailure>;

impl App {
    pub(super) fn save_result(
        &self,
        operation: SaveOperation,
        result: Result<(), SaveError>,
    ) -> SaveResult {
        match result {
            Ok(()) => Ok(SaveOutcome::Durable(operation)),
            Err(cause) => Err(SaveFailure {
                operation,
                path: shepr_mux::persist::session_path(self.paths.data_dir()),
                cause,
            }),
        }
    }

    pub(crate) fn log_final_save(&self, result: &SaveResult, duration_ms: u128) {
        self.log_save(result, "final", None, Some(duration_ms));
    }

    pub(super) fn log_save(
        &self,
        result: &SaveResult,
        kind: &str,
        generation: Option<u64>,
        duration_ms: Option<u128>,
    ) {
        let (outcome, frozen) = match result {
            Err(error) => {
                shepr_platform::structured_log!(
                    ERROR, event = persist.save, outcome = Error,
                    kind, generation, duration_ms, path = %error.path.display(),
                    operation = error.operation.name(), stage = error.stage(), %error,
                    "session save failed"
                );
                return;
            }
            Ok(SaveOutcome::Durable(operation)) => {
                let workspaces = match operation {
                    SaveOperation::Replace(count) => Some(*count),
                    _ => None,
                };
                shepr_platform::structured_log!(
                    INFO, event = persist.save, outcome = Ok,
                    kind, generation, duration_ms,
                    path = %shepr_mux::persist::session_path(self.paths.data_dir()).display(),
                    operation = operation.name(), workspaces, "session save completed"
                );
                return;
            }
            Ok(SaveOutcome::KeptCheckpoint) => {
                shepr_platform::structured_log!(
                    WARN, event = persist.save, outcome = Unchanged,
                    kind, duration_ms,
                    path = %shepr_mux::persist::session_path(self.paths.data_dir()).display(),
                    "could not pair fresh cwd probes with the saved pane-exit layout; keeping the durable checkpoint"
                );
                return;
            }
            Ok(SaveOutcome::Frozen(checkpoint)) => (Outcome::Frozen, Some(*checkpoint)),
            Ok(SaveOutcome::Stopped(checkpoint)) => (Outcome::Stopped, *checkpoint),
            Ok(SaveOutcome::BlockedOnBackup(checkpoint)) => (Outcome::BlockedOnBackup, *checkpoint),
        };
        shepr_platform::structured_log!(
            INFO,
            event = persist.save,
            outcome = (outcome),
            kind,
            duration_ms,
            generation = frozen.and_then(|checkpoint| checkpoint.generation),
            host_checkpoint = frozen.map(|checkpoint| match checkpoint.outcome {
                HostCheckpointOutcome::Saved => "saved",
                HostCheckpointOutcome::Unsaved => "unsaved",
            }),
            "final session save skipped"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::log_capture::Capture;
    use std::sync::{Arc, Mutex};

    #[test]
    fn final_failure_logs_one_completion_with_the_stop_answer_and_stage() {
        let app = App::new(&shepr_config::ServerConfig::default());
        let path = shepr_mux::persist::session_path(app.paths.data_dir());
        for (operation, name, past) in [
            (SaveOperation::Clear, "clear", "cleared"),
            (SaveOperation::Replace(1), "replace", "replaced"),
        ] {
            for (cause, stage) in [
                (SaveError::Apply(std::io::Error::other("disk full")), name),
                (
                    SaveError::DirectorySync(std::io::Error::other("disk full")),
                    "directory_sync",
                ),
            ] {
                let result = app.save_result(operation, Err(cause));
                let events = Arc::new(Mutex::new(Vec::new()));
                tracing::subscriber::with_default(Capture(Arc::clone(&events)), || {
                    app.log_final_save(&result, 17);
                });
                let answer = result.expect_err("failed save").to_string();
                assert!(answer.contains(&path.display().to_string()));
                assert!(answer.contains("disk full"));
                if stage == "directory_sync" {
                    assert!(answer.contains(&format!("was {past}")));
                    assert!(answer.contains("durability unconfirmed"));
                } else {
                    assert!(answer.contains(&format!("cannot {name}")));
                }
                let events = events.lock().expect("capture");
                assert_eq!(events.len(), 1);
                let event = &events[0];
                assert!(event.contains(r#"event="persist.save""#));
                assert!(event.contains(r#"kind="final""#));
                assert!(event.contains(r#"outcome="error""#));
                assert!(event.contains("duration_ms=17"));
                assert!(event.contains(&format!("path={}", path.display())));
                assert!(event.contains(&format!("operation={name:?}")));
                assert!(event.contains(&format!("stage={stage:?}")));
                assert!(event.contains(&format!("error={answer}")));
            }
        }
    }

    #[test]
    fn retry_records_policy_separately_from_the_failed_attempt() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let completion = app.session_saver.hold_test_save_in_flight();
        completion.complete(Err(SaveError::Apply(std::io::Error::other("disk full"))));
        let events = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Capture(Arc::clone(&events)), || {
            assert!(app.reap_finished_session_save());
        });
        let events = events.lock().expect("capture");
        let saves: Vec<_> = events
            .iter()
            .filter(|event| event.contains(r#"event="persist.save""#))
            .collect();
        assert_eq!(saves.len(), 1);
        assert!(saves[0].contains(r#"kind="autosave""#));
        assert!(saves[0].contains("disk full"));
        assert_eq!(events.iter().filter(|e| e.contains("disk full")).count(), 1);
        assert!(events.iter().any(|event| {
            event.contains(r#"event="persist.policy""#) && event.contains(r#"outcome="retry""#)
        }));
    }

    #[test]
    fn a_stopped_writer_keeps_the_unsaved_warning_in_the_final_record() {
        let app = App::new(&shepr_config::ServerConfig::default());
        let result = Ok(SaveOutcome::Stopped(Some(FrozenCheckpoint {
            generation: Some(7),
            outcome: HostCheckpointOutcome::Unsaved,
        })));
        let events = Arc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Capture(Arc::clone(&events)), || {
            app.log_final_save(&result, 0);
        });
        let events = events.lock().expect("capture");
        assert_eq!(events.len(), 1);
        assert!(events[0].contains(r#"outcome="stopped""#));
        assert!(events[0].contains(r#"host_checkpoint="unsaved""#));
        assert!(events[0].contains("generation=7"));
    }
}
