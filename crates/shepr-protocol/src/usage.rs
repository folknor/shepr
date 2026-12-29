//! Subscription readings. No provider text, paths or credential identifiers.
use serde::{Deserialize, Serialize};

/// An announced, still pending reset for Codex. This is fleet-wide,
/// independent of a particular subscription's reported limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexReset {
    pub banked: bool,
    /// Whole minutes remaining, rounded up by the reporting host. None
    /// means no time was given. Zero means the projected time has passed.
    pub minutes: Option<u64>,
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

impl Health {
    /// Short enough for the default terminal sidebar. The heading names the host.
    pub fn message(self) -> String {
        match self {
            Self::Current => "",
            Self::Pending => "checking usage",
            Self::Missing => "no login file - sign in",
            Self::LoggedOut => "signed out - sign in",
            Self::Expired => "expired - sign in again",
            Self::Rejected => "rejected - sign in again",
            Self::Denied => "denied - check access",
            Self::ApiKey => "API key - no subscription",
            Self::Unsupported => "unsupported login format",
            Self::MissingProfileScope => "no profile for limits",
            Self::ClaudeHelperFailed => "token command failed",
            Self::AwaitingReply => "no Claude reply limits yet",
            Self::Unreadable => "cannot read login file",
            Self::InvalidFile => "invalid login file",
            Self::Network => "check network - retrying",
            Self::Timeout => "timed out - retrying",
            Self::InvalidResponse => "bad response - retrying",
            Self::Http(code) => return format!("HTTP {code} - retrying"),
            Self::Throttled => "rate limited - waiting",
            Self::InstallAgy => "install agy",
            Self::KeyringLocked => "keyring locked",
            Self::KeyringUnreachable => "keyring unreachable",
            Self::UpdateAgy => "update agy to 1.5.22+",
            Self::AskAdmin => "ask admin for quota",
            Self::ProbeFailed => "check agy usage --json",
            Self::WorkerFailed => "check server log",
            Self::Stale => "stale - awaiting update",
        }
        .into()
    }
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
