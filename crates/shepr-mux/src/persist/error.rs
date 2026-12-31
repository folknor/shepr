use std::io;

/// Why a save job did not run. Only an overlapping submission is temporary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveRefusal {
    Unavailable,
    Busy,
    StoppedAfterPanic,
    Retired,
}

/// The outcome of a session save.
#[derive(Debug)]
pub enum SaveError {
    /// The live workspace tree could not be captured consistently. No save
    /// job was produced, so the previous session file is still authoritative.
    /// Retryable: the tree lives in memory, and a later mutation (closing the
    /// workspace, for one) can make the next capture consistent again.
    CaptureInconsistent {
        workspace: String,
        detail: &'static str,
    },
    /// The original session file could not be preserved in the recovery
    /// copy required before replacing it, for a reason that will not pass by
    /// itself. The operator must fix the reported cause and restart this
    /// server before saves can resume.
    BlockedOnBackup(io::Error),
    /// A retryable failure before the required recovery copy was confirmed.
    Backup(io::Error),
    /// The requested replacement or clear failed before publication.
    Apply(io::Error),
    /// The requested state is visible but its durability is unconfirmed.
    DirectorySync(io::Error),
    /// The blocking waiter failed, leaving the writer's result unknown.
    Wait(tokio::task::JoinError),
    /// The worker ended before it reported this job's result.
    Abandoned,
    /// The persister did not accept this job.
    Refused(SaveRefusal),
}

impl SaveError {
    /// Whether a later attempt on this persister can plausibly succeed.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Refused(SaveRefusal::Busy)
                | Self::CaptureInconsistent { .. }
                | Self::Backup(_)
                | Self::Apply(_)
                | Self::DirectorySync(_)
        )
    }

    /// Whether a lasting failure of the required backup ended saving.
    pub fn is_blocked_on_backup(&self) -> bool {
        matches!(self, Self::BlockedOnBackup(_))
    }
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CaptureInconsistent { workspace, detail } => {
                write!(
                    f,
                    "cannot capture inconsistent workspace {workspace}: {detail}"
                )
            }
            Self::BlockedOnBackup(error) | Self::Backup(error) => {
                write!(f, "cannot make the required session backup: {error}")
            }
            Self::Apply(error) => std::fmt::Display::fmt(error, f),
            Self::DirectorySync(error) => {
                write!(f, "directory sync failed, durability unconfirmed: {error}")
            }
            Self::Wait(error) => write!(f, "waiting for the session writer failed: {error}"),
            Self::Abandoned => f.write_str("session persister ended before finishing the save"),
            Self::Refused(SaveRefusal::Unavailable) => {
                f.write_str("session persister failed to start")
            }
            Self::Refused(SaveRefusal::Busy) => {
                f.write_str("session persister already has a save in flight")
            }
            Self::Refused(SaveRefusal::StoppedAfterPanic) => {
                f.write_str("session persister stopped after a save panicked; no further saves run")
            }
            Self::Refused(SaveRefusal::Retired) => {
                f.write_str("session persister has been retired")
            }
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BlockedOnBackup(error)
            | Self::Backup(error)
            | Self::Apply(error)
            | Self::DirectorySync(error) => Some(error),
            Self::Wait(error) => Some(error),
            Self::CaptureInconsistent { .. } | Self::Abandoned | Self::Refused(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A capture inconsistency wrote nothing and may clear with the next
    /// mutation, so the saver retries it; a lasting backup failure blocks
    /// saves until the operator fixes it. Only a busy writer can accept a retry.
    #[test]
    fn capture_inconsistencies_are_retried_and_backup_blocks_are_not() {
        let capture = SaveError::CaptureInconsistent {
            workspace: "w1".into(),
            detail: "layout and pane records disagree",
        };
        assert!(capture.is_retryable());
        assert!(!capture.is_blocked_on_backup());

        let blocked = SaveError::BlockedOnBackup(io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(!blocked.is_retryable());
        assert!(blocked.is_blocked_on_backup());

        assert!(SaveError::Refused(SaveRefusal::Busy).is_retryable());
        assert!(!SaveError::Refused(SaveRefusal::Unavailable).is_retryable());
        assert!(!SaveError::Refused(SaveRefusal::Retired).is_retryable());
    }
}
