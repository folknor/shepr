//! Only allowlisted dimensions leave the worker's host. In particular,
//! provider labels, raw ids, generations and credential paths stay private.
use shepr_protocol::usage::{Health, Provider, Reading, Scope, Window};
use shepr_usage::{
    AccountView, Availability, CodexGroupId, EndpointHealth, FailureClass, Measurement,
    ReadFailure, SourceView, UsageSnapshot,
};
use std::time::{SystemTime, UNIX_EPOCH};

fn epoch(time: SystemTime) -> Option<u64> {
    Some(time.duration_since(UNIX_EPOCH).ok()?.as_secs())
}

fn provider(value: shepr_usage::Provider) -> Provider {
    match value {
        shepr_usage::Provider::Claude => Provider::Claude,
        shepr_usage::Provider::Codex => Provider::Codex,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rounded remaining percentage is bounded to 0..=100"
)]
fn remaining(used: Option<f64>) -> Option<u8> {
    let used = used?;
    (0.0..=100.0)
        .contains(&used)
        .then(|| (100.0 - used).round() as u8)
}

fn windows(measurement: &Measurement) -> Vec<Window> {
    match measurement {
        Measurement::Claude(m) => m
            .limits
            .iter()
            .map(|limit| {
                let scope = match limit.model.as_deref() {
                    Some(name) if name.eq_ignore_ascii_case("opus") => Scope::Opus,
                    Some(name) if name.eq_ignore_ascii_case("sonnet") => Scope::Sonnet,
                    None if limit.surface.is_none()
                        && matches!(
                            limit.kind.as_str(),
                            "session" | "weekly_all" | "five_hour" | "seven_day"
                        ) =>
                    {
                        Scope::Main
                    }
                    _ => Scope::Other,
                };
                Window {
                    scope,
                    seconds: limit.duration.map(|d| d.as_secs()),
                    remaining_percent: remaining(limit.used_percent),
                    reset_at: limit.resets_at.and_then(epoch),
                }
            })
            .collect(),
        Measurement::Codex(m) => m
            .groups
            .iter()
            .flat_map(|g| {
                let scope = if g.id == CodexGroupId::Main {
                    Scope::Main
                } else {
                    Scope::Other
                };
                g.primary.iter().chain(&g.secondary).map(move |w| Window {
                    scope,
                    seconds: w.limit_window.map(|d| d.as_secs()),
                    remaining_percent: remaining(w.used_percent),
                    reset_at: w.resets_at(m.observed_at).and_then(epoch),
                })
            })
            .collect(),
    }
}

fn failure_health(failure: FailureClass) -> Health {
    match failure {
        FailureClass::Timeout => Health::Timeout,
        FailureClass::Response => Health::InvalidResponse,
        FailureClass::Status(code) => Health::Http(code),
        FailureClass::Dns | FailureClass::Connect | FailureClass::Tls | FailureClass::Transport => {
            Health::Network
        }
    }
}

fn source_health(source: &SourceView) -> Health {
    match source.availability {
        Availability::HelperFailed => Health::ClaudeHelperFailed,
        Availability::TokenRefused => Health::TokenRefused,
        Availability::Expired => Health::Expired,
        Availability::Rejected => Health::Rejected,
        Availability::Denied => Health::Denied,
        Availability::LoggedOut => Health::LoggedOut,
        Availability::ApiKey => Health::ApiKey,
        Availability::Unsupported => Health::Unsupported,
        Availability::MissingProfileScope => Health::MissingProfileScope,
        Availability::Missing => Health::Missing,
        Availability::Unreadable {
            persistent: true,
            reason: ReadFailure::NotJson,
        } => Health::InvalidFile,
        Availability::Unreadable {
            persistent: true, ..
        } => Health::Unreadable,
        Availability::NotYetRead
        | Availability::Unreadable {
            persistent: false, ..
        } => Health::Pending,
        Availability::Usable { .. } => match source.identity_health {
            Some(EndpointHealth::Throttled { .. }) => Health::Throttled,
            Some(EndpointHealth::Failing { failure, .. }) => failure_health(failure),
            _ => Health::Pending,
        },
    }
}

fn account(a: &AccountView, minute: u64, sources: &[SourceView]) -> Reading {
    let observed_at = a.measurement.as_ref().and_then(|m| epoch(m.observed_at()));
    let health = match a.usage {
        _ if !a.has_usable_credential => sources
            .iter()
            .filter(|s| s.account.as_ref() == Some(&a.key))
            .map(source_health)
            .find(|h| *h != Health::Pending)
            .unwrap_or(Health::Pending),
        EndpointHealth::Pending => Health::Pending,
        EndpointHealth::Failing { failure, .. } => failure_health(failure),
        EndpointHealth::Throttled { .. } => Health::Throttled,
        EndpointHealth::Ok { .. }
            if observed_at.is_none_or(|at| {
                minute.saturating_sub(at / 60) >= crate::limits::USAGE_STALE_MINUTES
            }) =>
        {
            Health::Stale
        }
        EndpointHealth::Ok { .. } => Health::Current,
    };
    let mut windows = a.measurement.as_ref().map_or_else(Vec::new, windows);
    windows.sort_by_key(|w| (w.scope != Scope::Main, w.seconds));
    for window in &mut windows {
        if window.reset_at.is_some_and(|at| at <= minute * 60) {
            window.remaining_percent = None;
        }
    }
    Reading {
        provider: provider(a.key.provider()),
        identity: a.key.fingerprint(),
        health,
        observed_at,
        minute,
        windows,
    }
}

const fn unavailable(provider: Provider, health: Health, minute: u64) -> Reading {
    Reading {
        provider,
        identity: None,
        health,
        observed_at: None,
        minute,
        windows: vec![],
    }
}

pub(super) static WORKER_FAILED: [Reading; 3] = [
    unavailable(Provider::Agy, Health::WorkerFailed, 0),
    unavailable(Provider::Claude, Health::WorkerFailed, 0),
    unavailable(Provider::Codex, Health::WorkerFailed, 0),
];

pub(super) fn agy(worker: Option<&mut shepr_usage::agy::Worker>, now: SystemTime) -> Reading {
    use shepr_usage::agy::{Family, Problem};
    let minute = epoch(now).unwrap_or_default() / 60;
    let Some(worker) = worker else {
        return unavailable(Provider::Agy, Health::WorkerFailed, minute);
    };
    let sample = match worker.tick() {
        Ok(sample) => sample,
        Err(problem) => {
            return unavailable(
                Provider::Agy,
                match problem {
                    Problem::Missing => Health::Missing,
                    Problem::SignIn => Health::LoggedOut,
                    Problem::Update => Health::UpdateAgy,
                    Problem::Install => Health::InstallAgy,
                    Problem::Admin => Health::AskAdmin,
                    Problem::Failed => Health::ProbeFailed,
                    Problem::Changed => Health::Pending,
                    Problem::Timeout => Health::Timeout,
                },
                minute,
            );
        }
    };
    let observed_at = epoch(sample.at);
    let stale = observed_at
        .is_none_or(|at| minute.saturating_sub(at / 60) >= crate::limits::USAGE_STALE_MINUTES);
    let windows = sample
        .buckets
        .iter()
        .map(|b| {
            let reset_at = b.reset.and_then(epoch);
            Window {
                scope: match b.family {
                    Family::Gemini => Scope::Gemini,
                    Family::ThirdParty => Scope::ThirdParty,
                    Family::Other => Scope::Other,
                },
                seconds: b.seconds,
                reset_at,
                remaining_percent: remaining(Some(100. - b.remaining))
                    .filter(|_| reset_at.is_none_or(|at| at > minute * 60)),
            }
        })
        .collect();
    Reading {
        provider: Provider::Agy,
        identity: sample.identity,
        health: if stale {
            Health::Stale
        } else {
            Health::Current
        },
        observed_at,
        minute,
        windows,
    }
}

pub(super) fn project(snapshot: &UsageSnapshot, now: SystemTime) -> Vec<Reading> {
    let minute = epoch(now).unwrap_or_default() / 60;
    // A previous login's cached sample no longer describes this host.
    let mut readings: Vec<_> = snapshot
        .accounts
        .iter()
        .filter(|a| !a.sources.is_empty())
        .map(|a| account(a, minute, &snapshot.sources))
        .collect();
    for source in &snapshot.sources {
        if source.account.is_some() {
            continue;
        }
        // An unused default directory beside a configured login is not
        // another account. Report missing files once per absent provider.
        if source.availability != Availability::Missing {
            readings.push(unavailable(
                provider(source.locator.provider),
                source_health(source),
                minute,
            ));
        }
    }
    for kind in [Provider::Claude, Provider::Codex] {
        if !readings.iter().any(|r| r.provider == kind) {
            let health = if snapshot.revision == 0 {
                Health::Pending
            } else {
                Health::Missing
            };
            readings.push(unavailable(kind, health, minute));
        }
    }
    readings
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_usage::{AccountKey, CodexGroup, CodexMeasurement, CodexWindow};
    use std::time::Duration;

    #[test]
    fn missing_default_does_not_hide_or_duplicate_a_login_problem() {
        let source = |dir: &str, availability| SourceView {
            locator: shepr_usage::SourceLocator {
                provider: shepr_usage::Provider::Claude,
                directory: dir.into(),
            },
            origin: shepr_usage::SourceOrigin::Server,
            availability,
            identity_health: None,
            account: None,
        };
        let mut snapshot = UsageSnapshot {
            revision: 1,
            sources: vec![
                source("default", Availability::Missing),
                source("override", Availability::MissingProfileScope),
            ],
            ..UsageSnapshot::default()
        };
        assert_eq!(
            project(&snapshot, UNIX_EPOCH),
            [
                unavailable(Provider::Claude, Health::MissingProfileScope, 0),
                unavailable(Provider::Codex, Health::Missing, 0),
            ]
        );
        for (problem, message) in [
            (Availability::TokenRefused, "limits denied for token"),
            (Availability::HelperFailed, "token command failed"),
        ] {
            snapshot.sources[1].availability = problem;
            assert_eq!(project(&snapshot, UNIX_EPOCH)[0].health.message(), message);
        }
        snapshot.sources[1].availability = Availability::Usable { expires_at: None };
        snapshot.sources[1].identity_health = Some(EndpointHealth::Failing {
            failure: FailureClass::Status(503),
            retry_at: UNIX_EPOCH,
            streak: 1,
        });
        assert_eq!(project(&snapshot, UNIX_EPOCH)[0].health, Health::Http(503));
    }

    #[test]
    fn usage_projection_uses_real_duration_relative_reset_and_whitelisted_data() {
        let at = UNIX_EPOCH + Duration::from_secs(600);
        let private = "private@example.org";
        let mut a = AccountView {
            key: AccountKey::Codex {
                principal: private.into(),
                account_id: "acct".into(),
            },
            plan: Default::default(),
            measurement: Some(Measurement::Codex(CodexMeasurement {
                observed_at: at,
                plan_type: Some(private.into()),
                reached_type: None,
                groups: vec![CodexGroup {
                    id: CodexGroupId::Main,
                    allowed: None,
                    limit_reached: None,
                    primary: Some(CodexWindow {
                        limit_window: Some(Duration::from_secs(604800)),
                        used_percent: Some(19.0),
                        reset_at: None,
                        reset_after: Some(Duration::from_secs(120)),
                    }),
                    secondary: None,
                }],
            })),
            has_usable_credential: true,
            usage: EndpointHealth::Ok { at },
            profile: None,
            sources: vec![],
            identity_problem: None,
        };
        let r = account(&a, 10, &[]);
        assert!(r.identity.is_some());
        assert!(!format!("{r:?}").contains(private));
        assert_eq!(r.windows[0].remaining_percent, Some(81));
        assert_eq!(r.windows[0].seconds, Some(604800));
        assert_eq!(r.windows[0].reset_at, Some(720));
        let reset = account(&a, 12, &[]);
        assert_eq!(reset.windows[0].remaining_percent, None);
        assert_eq!(
            reset.missing_percent_reason(),
            Some("reset - awaiting update")
        );
        assert_eq!(account(&a, 30, &[]).health, Health::Stale);
        a.key = AccountKey::Codex {
            principal: private.into(),
            account_id: "another".into(),
        };
        assert_ne!(account(&a, 10, &[]).identity, r.identity);
        assert_eq!(remaining(None), None);
        assert_eq!(remaining(Some(-1.0)), None);
        assert_eq!(remaining(Some(101.0)), None);
    }
}
