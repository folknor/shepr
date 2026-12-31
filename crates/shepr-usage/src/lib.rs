//! Subscription usage of the Claude and Codex accounts on this host: the
//! remaining five-hour and weekly limits, read from the providers' usage
//! endpoints with the credentials the agents themselves keep.
//!
//! For Claude and Codex it never refreshes a token, logs in or writes an
//! agent file. A credential that expires or is rejected stops being used
//! until the agent renews it. Requests use straumr.
//!
//! The owner accepts old or missing figures. Never prompt a model to measure
//! its limits, since that spends what is being measured, and never send a value
//! derived from a credential to a client or another host.
//!
//! Only the server links this crate; it knows nothing of
//! panes, workspaces or clients. The server hands it discovered sources and
//! whether anyone is attached, and reads back [`UsageSnapshot`]s.
//!
//! The account endpoints are undocumented. Every shape is read leniently and every
//! missing value stays unknown: a missing percent is never zero, a missing
//! flag is never false, and a window absent from a newer response is
//! withdrawn rather than carried over.

/// Antigravity quota requires the CLI, which may renew Google access
/// inside a private copy of the selected file login.
pub mod agy;
// Keep equality diagnostics available without dumping private payloads.
macro_rules! private_debug {
    ($name:ident) => {
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(concat!(stringify!($name), "(redacted)"))
            }
        }
    };
}

mod claude_api;
mod codex_api;
/// Public, scheduled Codex resets, independent of account credentials.
pub mod codex_resets;
mod credentials;
mod limits;
mod model;
mod reader;
mod registry;
mod schedule;
mod secret;
mod source;
mod time;
mod transport;
mod worker;

pub use credentials::Generation;
pub use model::{
    AccountKey, AccountView, Availability, ClaudeLimit, ClaudeMeasurement, CodexGroup,
    CodexGroupId, CodexMeasurement, CodexWindow, EndpointHealth, FailureClass, IdentityProblem,
    Measurement, Plan, ReadFailure, RegistryHealth, SourceView, UsageSnapshot,
};
pub use reader::{ClaudeLogin, SavedLogin, active_claude_login};
pub use schedule::retry_delay;
pub use source::{
    DiscoveredSource, Provider, SourceLocator, SourceOrigin, Unresolved, resolve_config_directory,
};
pub use worker::{ClaudeSelector, OnUnwind, UsageConfig, UsageWorker, WriterEnd};
