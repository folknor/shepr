//! Only allowlisted dimensions leave the worker's host. In particular,
//! provider labels, raw ids, generations and credential paths stay private.
use shepr_protocol::usage::{Health, Provider, Reading, Scope, Window};
use shepr_usage::{
    AccountView, Availability, CodexGroupId, EndpointHealth, Measurement, UsageSnapshot,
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

fn account(a: &AccountView, minute: u64) -> Reading {
    let observed_at = a.measurement.as_ref().and_then(|m| epoch(m.observed_at()));
    let health = match a.usage {
        _ if !a.has_usable_credential => Health::Login,
        EndpointHealth::Pending => Health::Pending,
        EndpointHealth::Failing { .. } => Health::Failed,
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

pub(super) fn project(snapshot: &UsageSnapshot, now: SystemTime) -> Vec<Reading> {
    let minute = epoch(now).unwrap_or_default() / 60;
    // A previous login's cached sample no longer describes this host.
    let mut readings: Vec<_> = snapshot
        .accounts
        .iter()
        .filter(|a| !a.sources.is_empty())
        .map(|a| account(a, minute))
        .collect();
    for source in &snapshot.sources {
        if source.account.is_some() {
            continue;
        }
        let health = match source.availability {
            Availability::Expired | Availability::Rejected | Availability::Denied => Health::Login,
            Availability::Unreadable {
                persistent: true, ..
            } => Health::Failed,
            Availability::Usable { .. } => match source.identity_health {
                Some(EndpointHealth::Throttled { .. }) => Health::Throttled,
                Some(EndpointHealth::Failing { .. }) => Health::Failed,
                _ => Health::Pending,
            },
            _ => continue,
        };
        readings.push(Reading {
            provider: provider(source.locator.provider),
            identity: None,
            health,
            observed_at: None,
            minute,
            windows: vec![],
        });
    }
    readings
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_usage::{AccountKey, CodexGroup, CodexMeasurement, CodexWindow};
    use std::time::Duration;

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
        let r = account(&a, 10);
        assert!(r.identity.is_some());
        assert!(!format!("{r:?}").contains(private));
        assert_eq!(r.windows[0].remaining_percent, Some(81));
        assert_eq!(r.windows[0].seconds, Some(604800));
        assert_eq!(r.windows[0].reset_at, Some(720));
        assert_eq!(account(&a, 12).windows[0].remaining_percent, None);
        assert_eq!(account(&a, 30).health, Health::Stale);
        a.key = AccountKey::Codex {
            principal: private.into(),
            account_id: "another".into(),
        };
        assert_ne!(account(&a, 10).identity, r.identity);
        assert_eq!(remaining(None), None);
        assert_eq!(remaining(Some(-1.0)), None);
        assert_eq!(remaining(Some(101.0)), None);
    }
}
