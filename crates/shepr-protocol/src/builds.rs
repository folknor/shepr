//! What one host's global brokkr lock is doing, for the window's build queue.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Builds {
    /// Not read yet, or brokkr cannot report the lock now.
    #[default]
    Unknown,
    /// brokkr is not installed on the host.
    Missing,
    Queue {
        /// The command that holds the lock, None while it is free.
        holder: Option<Build>,
        /// Waiting commands in order of arrival, which is no promise of who
        /// goes next.
        waiting: Vec<Build>,
        /// Waiting commands left out of `waiting`.
        more: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    /// None outside any project, or when brokkr could not read the record.
    pub project: Option<String>,
    /// The invocation after `brokkr`, possibly cut.
    pub args: String,
    /// The checkout it runs in, possibly cut.
    pub root: String,
    /// When it took the lock or began to wait, on the host's clock.
    pub since_unix_ms: Option<u64>,
}
