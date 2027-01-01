//! Subscription readings. No provider text, paths or credential identifiers.
use serde::{Deserialize, Serialize};

/// The last check and the public announcement are independent of account
/// limits. A check with no announcement must never mask another host's notice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexReset {
    pub check: ResetCheck,
    pub announcement: Option<Announcement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResetCheck {
    Pending,
    Checked,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Announcement {
    Regular(ResetTime),
    Banked(ResetTime),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResetTime {
    Unspecified,
    /// Whole minutes remaining, rounded up by the reporting host.
    In(std::num::NonZeroU64),
    /// The projected time passed without confirmation of a refill.
    Elapsed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Provider {
    Claude,
    Codex,
    Agy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Health {
    Current,
    Pending,
    Missing,
    LoggedOut,
    Expired,
    Rejected,
    Denied,
    ApiKey,
    Unsupported,
    MissingProfileScope,
    ClaudeHelperFailed,
    AwaitingReply,
    Unreadable,
    InvalidFile,
    Network,
    Timeout,
    InvalidResponse,
    Http(u16),
    Throttled,
    WorkerFailed,
    UpdateAgy,
    InstallAgy,
    KeyringLocked,
    KeyringUnreachable,
    AskAdmin,
    ProbeFailed,
    Stale,
}

/// The sidebar, phone and Master warn at the same boundary. An elapsed
/// window has no percentage left to judge.
pub fn low(left: Option<u8>) -> bool {
    matches!(left, Some(0..=10))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    Main,
    Gemini,
    ThirdParty,
    Opus,
    Sonnet,
    Fable,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// Details only when the provider supplied is_active=false.
    pub inactive: bool,
    /// Unix seconds for a partial update from a Claude reply.
    pub reply_at: Option<u64>,
    pub scope: Scope,
    pub seconds: Option<u64>,
    pub remaining_percent: Option<u8>,
    /// The server projects this deadline onto the whole-minute clock.
    /// Subtract Reading.minute * 60 to get the time left at projection,
    /// rounded up to whole minutes.
    /// An elapsed window says nothing about its successor.
    pub reset_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub provider: Provider,
    /// Digest of the provider's principal and billing context. None never matches.
    pub identity: Option<[u8; 32]>,
    pub health: Health,
    /// Unix seconds on the originating host.
    pub observed_at: Option<u64>,
    /// Server wall clock in whole minutes for countdowns.
    pub minute: u64,
    pub windows: Vec<Window>,
}

impl Window {
    pub fn remaining_minutes(&self, minute: u64) -> Option<u64> {
        self.reset_at
            .map(|at| at.saturating_sub(minute.saturating_mul(60)).div_ceil(60))
    }

    pub fn left(&self, minute: u64) -> Option<u8> {
        self.remaining_percent
            .filter(|_| self.remaining_minutes(minute) != Some(0))
    }
}

impl Reading {
    pub fn missing_percent_reason(&self) -> Option<&'static str> {
        if self.windows.is_empty() {
            Some("no limits reported")
        } else if self.windows.iter().any(|w| w.left(self.minute).is_some()) {
            None
        } else if self
            .windows
            .iter()
            .all(|w| w.remaining_minutes(self.minute) == Some(0))
        {
            Some("reset - awaiting update")
        } else {
            Some("no percentage reported")
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn low_includes_its_boundary() {
        for left in [Some(0), Some(9), Some(10), Some(11), None] {
            assert_eq!(super::low(left), matches!(left, Some(0 | 9 | 10)));
        }
    }
}
