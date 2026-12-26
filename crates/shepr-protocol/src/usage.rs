//! Subscription readings. No provider text, paths or credential identifiers.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Provider {
    Claude,
    Codex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Health {
    Current,
    Pending,
    Login,
    Throttled,
    Failed,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scope {
    Main,
    Opus,
    Sonnet,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub scope: Scope,
    pub seconds: Option<u64>,
    pub remaining_percent: Option<u8>,
    /// Unix seconds. An elapsed window says nothing about its successor.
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

/// One client's merged view. The entire newest sample wins, including
/// withdrawals. Keep failures on individual machines visible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// Short identity for display, extended when prefixes collide.
    pub label: String,
    pub reading: Reading,
    pub hosts: Vec<(String, Health)>,
}
