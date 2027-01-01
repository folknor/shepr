//! How a server daemon that ended during startup is told apart by the client
//! that launched it.
//!
//! A serving daemon exits with one of these codes and prints the reason
//! on its stderr; the client reads the code to word its own failure. The
//! printed error stays authoritative: this only names a class, so a server
//! that predates a code, or a daemon killed by a signal, is simply
//! [`DaemonExit::Failed`].

use crate::process_status::ProcessStatus;

/// The class of a server daemon's end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonExit {
    /// The server stopped cleanly.
    Clean,
    /// Another server already holds the socket or the data directory.
    AlreadyRunning,
    /// The configuration or the paths it resolves were refused.
    ConfigRefused,
    /// Any other failure, including a signal.
    Failed,
}

impl DaemonExit {
    /// The class of a process's exit code; `None` (ended by a signal) is
    /// [`DaemonExit::Failed`].
    pub fn from_code(code: Option<i32>) -> Self {
        [Self::Clean, Self::AlreadyRunning, Self::ConfigRefused]
            .into_iter()
            .find(|class| Some(i32::from(class.process_status().code())) == code)
            .unwrap_or(Self::Failed)
    }

    pub const fn process_status(self) -> ProcessStatus {
        match self {
            Self::Clean => ProcessStatus::Success,
            Self::AlreadyRunning => ProcessStatus::AlreadyRunning,
            Self::ConfigRefused => ProcessStatus::ConfigRefused,
            Self::Failed => ProcessStatus::Failed,
        }
    }

    /// A short phrase for a message about a server that ended this way while
    /// starting.
    pub fn describe_boot_end(self) -> &'static str {
        match self {
            Self::Clean => "exited before it was ready",
            Self::AlreadyRunning => "found another server already running",
            Self::ConfigRefused => "refused its configuration",
            Self::Failed => "failed to start",
        }
    }
}

// The local launcher tests script child exits with these two codes.
#[cfg(test)]
pub(crate) const ALREADY_RUNNING_EXIT_CODE: i32 =
    DaemonExit::AlreadyRunning.process_status() as i32;
#[cfg(test)]
pub(crate) const CONFIG_REFUSED_EXIT_CODE: i32 = DaemonExit::ConfigRefused.process_status() as i32;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_class_round_trips_through_its_code() {
        for class in [
            DaemonExit::Clean,
            DaemonExit::AlreadyRunning,
            DaemonExit::ConfigRefused,
            DaemonExit::Failed,
        ] {
            let code = i32::from(class.process_status().code());
            assert_eq!(DaemonExit::from_code(Some(code)), class);
        }
    }

    #[test]
    fn unknown_codes_and_signals_are_plain_failures() {
        assert_eq!(DaemonExit::from_code(Some(2)), DaemonExit::Failed);
        assert_eq!(DaemonExit::from_code(None), DaemonExit::Failed);
    }
}
