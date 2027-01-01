//! What the worker publishes: accounts with their latest measurement and the
//! health of polling them, and every source with what its credentials say.
//! Nothing here holds a credential, and every time is a wall-clock instant,
//! so freshness is read at display time from `observed_at` and `resets_at`.

use std::time::{Duration, SystemTime};

use crate::credentials::Generation;
use crate::source::Provider;

/// One published state of the worker. `incarnation` changes when a worker is
/// replaced, `revision` with every change within one.
#[derive(Clone, Default, PartialEq)]
pub struct UsageSnapshot {
    pub incarnation: u64,
    pub activation: u64,
    pub revision: u64,
    pub accounts: Vec<AccountView>,
    pub sources: Vec<SourceView>,
    /// Whether remembered sources reach disk.
    pub registry: RegistryHealth,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RegistryHealth {
    /// No registry file is configured.
    #[default]
    Disabled,
    Ok,
    /// The last write failed; remembered sources live only in memory.
    WriteFailed,
    /// The file could not be read at start; it is rewritten on the next
    /// change.
    ReadFailed,
}

/// Who a measurement belongs to.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AccountKey {
    /// From an authenticated `/profile`, with the same token as `/usage`.
    Claude {
        account_uuid: String,
        organization_uuid: String,
    },
    /// The principal the access token names and the selected account.
    Codex {
        principal: String,
        account_id: String,
    },
    /// A credential whose account could not be established; its measurements
    /// are never merged with another's.
    Unresolved {
        provider: Provider,
        generation: Generation,
    },
}

impl AccountKey {
    pub fn provider(&self) -> Provider {
        match self {
            Self::Claude { .. } => Provider::Claude,
            Self::Codex { .. } => Provider::Codex,
            Self::Unresolved { provider, .. } => *provider,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct AccountView {
    pub key: AccountKey,
    pub measurement: Option<Measurement>,
    /// Whether any source supplies a credential that may serve a request now.
    /// Independent of `usage`: an account can have a usable credential and be
    /// throttled, or lose its credentials with its last failure still shown.
    pub has_usable_credential: bool,
    /// How polling usage went. Credential-specific refusals (401, 403) show
    /// on the source, never here.
    pub usage: EndpointHealth,
    /// Why the account could not be established, for an
    /// [`AccountKey::Unresolved`] account.
    pub identity_problem: Option<IdentityProblem>,
}

/// A response replaces all earlier limits, including on withdrawal.
/// Resolve provider labels and relative deadlines once in the adapters.
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub observed_at: SystemTime,
    pub limits: Vec<Limit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitScope {
    Main,
    Opus,
    Sonnet,
    Fable,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Limit {
    pub scope: LimitScope,
    pub duration: Option<Duration>,
    pub used_percent: Option<f64>,
    pub resets_at: Option<SystemTime>,
    /// Claude's explicit is_active=false keeps this window in details
    /// while excluding it from the sidebar and Master decisions.
    pub inactive: bool,
}

/// How polling one endpoint of an account is going.
#[derive(Debug, Clone, PartialEq)]
pub enum EndpointHealth {
    /// Not polled yet.
    Pending,
    /// The last poll succeeded.
    Ok,
    Throttled,
    Failing {
        failure: FailureClass,
    },
}

/// Why a poll failed, without any response or error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureClass {
    Connect,
    Tls,
    Timeout,
    /// A status other than the ones classified elsewhere.
    Status(u16),
    /// The response could not be used: oversize, bad framing, unexpected
    /// encoding, or a body that is not the expected JSON.
    Response,
    /// The request failed in some other way.
    Transport,
}

/// Every discovered source and what its credentials say.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceView {
    pub provider: Provider,
    pub availability: Availability,
    /// Health of the initial profile lookup while account identity is pending.
    pub identity_health: Option<EndpointHealth>,
    /// The account its current credential supplies, once known.
    pub account: Option<AccountKey>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Availability {
    NotYetRead,
    Usable,
    /// The access token's expiry has passed; the agent renews it when it runs.
    Expired,
    /// The provider rejected this credential (401); waiting for it to change.
    Rejected,
    /// Refused for this credential (403); waiting for it to change.
    Denied,
    LoggedOut,
    /// An API-key login, which has no subscription limits.
    ApiKey,
    /// A credential shape or token kind this cannot use.
    Unsupported,
    MissingProfileScope,
    HelperFailed,
    /// No credentials file.
    Missing,
    /// The file could not be read or parsed. Requests stopped at the first
    /// failure; `persistent` once the grace has passed.
    Unreadable {
        reason: ReadFailure,
        persistent: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadFailure {
    NotRegular,
    WrongOwner,
    TooLarge,
    Io(std::io::ErrorKind),
    NotJson,
    /// The read has not finished within its deadline.
    Stalled,
    /// Every reader slot is taken by reads still running.
    ReadersExhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityProblem {
    /// Codex: the token claims name no principal or account.
    MissingClaims,
    /// Codex: the id token names a different principal from the access token.
    IdTokenMismatch,
    /// Claude: `/profile` lacked the account or organization uuid.
    ProfileIncomplete,
    /// External OAuth has no verified profile. Only matching reply events count.
    ExternalToken,
}

impl AccountKey {
    /// Stable across hosts and token rotations. Never export the unresolved
    /// generation, even hashed: it is derived from a credential.
    pub fn fingerprint(&self) -> Option<[u8; 32]> {
        use sha2::{Digest as _, Sha256};
        let (principal, context) = match self {
            Self::Claude {
                account_uuid,
                organization_uuid,
            } => (account_uuid, organization_uuid),
            Self::Codex {
                principal,
                account_id,
            } => (principal, account_id),
            Self::Unresolved { .. } => return None,
        };
        let mut hash = Sha256::new();
        hash.update(b"shepr-account-v1");
        for field in [self.provider().tag(), principal, context] {
            if field.trim().is_empty() {
                return None;
            }
            hash.update(u64::try_from(field.len()).ok()?.to_be_bytes());
            hash.update(field.as_bytes());
        }
        Some(hash.finalize().into())
    }
}

private_debug!(UsageSnapshot);

private_debug!(AccountKey);

private_debug!(AccountView);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_omits_account_identifiers() {
        let key = AccountKey::Claude {
            account_uuid: "private-sentinel".into(),
            organization_uuid: "private-sentinel".into(),
        };
        assert!(!format!("{key:?}").contains("private-sentinel"));
    }
}
