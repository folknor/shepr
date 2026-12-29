//! Only allowlisted dimensions leave the worker's host. In particular,
//! provider labels, raw ids, generations and credential paths stay private.
use crate::limits::USAGE_STALE_SECONDS;
use shepr_protocol::usage::{CodexReset, Health, Provider, Reading, Scope, Window};
use shepr_usage::{
    AccountView, Availability, CodexGroupId, EndpointHealth, FailureClass, Measurement,
    ReadFailure, SourceView, UsageSnapshot,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Project a pending announcement and the delay to its next displayed
/// minute. Crossing zero never changes the account or clears the notice.
pub(super) fn codex_reset(
    schedule: shepr_usage::codex_resets::Schedule,
    now: SystemTime,
) -> (CodexReset, Option<Duration>) {
    let left = schedule
        .at
        .map(|at| at.duration_since(now).unwrap_or_default());
    let minutes = left.map(|d| {
        d.as_secs()
            .saturating_add(u64::from(d.subsec_nanos() > 0))
            .div_ceil(60)
    });
    let next = left.zip(minutes).and_then(|(d, m)| {
        let following = m.checked_sub(1)?;
        Some(d - Duration::from_secs(following * 60))
    });
    (
        CodexReset {
            banked: schedule.banked,
            minutes,
        },
        next,
    )
}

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
fn rounded_remaining(left: f64) -> Option<u8> {
    (0.0..=100.0).contains(&left).then(|| left.round() as u8)
}

fn remaining(used: Option<f64>) -> Option<u8> {
    let used = used?;
    if !(0.0..=100.0).contains(&used) {
        return None;
    }
    rounded_remaining(100.0 - used)
}

/// Tells the server loop that figures changed on another thread, so its next
/// usage pass reads them at once instead of at the next scheduled look.
#[derive(Clone, Default)]
pub(super) struct Refresh {
    due: std::sync::Arc<std::sync::atomic::AtomicBool>,
    wake: std::sync::Arc<tokio::sync::Notify>,
}

impl Refresh {
    pub(super) fn new(wake: std::sync::Arc<tokio::sync::Notify>) -> Self {
        Self {
            due: std::sync::Arc::default(),
            wake,
        }
    }

    /// Call after storing what changed. Several calls before the loop looks
    /// are one refresh.
    pub(super) fn request(&self) {
        self.due.store(true, std::sync::atomic::Ordering::Release);
        self.wake.notify_one();
    }

    pub(super) fn take(&self) -> bool {
        self.due.swap(false, std::sync::atomic::Ordering::Acquire)
    }
}

/// The periods Claude's replies report, by name and length in seconds.
const REPLY_PERIODS: [(&str, u64); 2] = [("five_hour", 18000), ("seven_day", 604800)];

/// In-memory only. At most one window per period and launch generation, including
/// replies that arrive before the credential reader or while detached.
#[derive(Clone, Default)]
pub(in crate::app) struct ReplyLimits(std::sync::Arc<ReplyCache>);

#[derive(Default)]
struct ReplyCache {
    windows: std::sync::Mutex<Vec<ReplyWindow>>,
    refresh: Refresh,
}

#[derive(Clone, Copy)]
enum Observation {
    MasterReply,
    StatusLine,
}

struct ReplyWindow {
    digest: [u8; 32],
    window: Window,
    used: f64,
}

impl ReplyLimits {
    pub(super) fn new(refresh: Refresh) -> Self {
        Self(std::sync::Arc::new(ReplyCache {
            refresh,
            ..ReplyCache::default()
        }))
    }

    pub(in crate::app) fn record(
        &self,
        digest: [u8; 32],
        info: &serde_json::Value,
        now: SystemTime,
    ) {
        let Some(at) = epoch(now) else { return };
        // As in t3code's claudeUsageLimits.ts (MIT), only stream events
        // use fractions. get_usage and direct responses use percentages.
        for (kind, seconds) in REPLY_PERIODS {
            let parse = |v: &serde_json::Value| {
                let fraction = v["utilization"].as_f64()?;
                let reset = v["resetsAt"].as_u64()?;
                if !(0.0..=1.0).contains(&fraction) || reset <= at || reset - at > seconds {
                    return None;
                }
                Some((fraction * 100.0, reset))
            };
            let Some((used, reset)) = parse(&info["unifiedWindows"][kind]).or_else(|| {
                (info["rateLimitType"] == kind)
                    .then(|| parse(info))
                    .flatten()
            }) else {
                continue;
            };
            self.observe(digest, at, seconds, used, reset, Observation::MasterReply);
        }
    }

    pub(in crate::app) fn status(
        &self,
        login: shepr_usage::Generation,
        params: shepr_api::schema::ClaudeLimits,
        now: SystemTime,
    ) {
        let Some(at) = epoch(now) else { return };
        for ((_, seconds), sample) in REPLY_PERIODS
            .into_iter()
            .zip([params.five_hour, params.seven_day])
        {
            if let Some(sample) = sample {
                self.observe(
                    login.local_digest(),
                    at,
                    seconds,
                    sample.used_percentage,
                    sample.resets_at,
                    Observation::StatusLine,
                );
            }
        }
    }

    fn observe(
        &self,
        digest: [u8; 32],
        at: u64,
        seconds: u64,
        used: f64,
        reset: u64,
        source: Observation,
    ) {
        if reset <= at || reset - at > seconds {
            return;
        }
        if !(0.0..=100.0).contains(&used) {
            return;
        }
        // Converting stream fractions to percentages can put 0.29 just
        // below the status line's 29. Compare at a millionth of a point.
        let used = (used * 1e6).round() / 1e6;
        let window = Window {
            inactive: false,
            reply_at: Some(at),
            scope: Scope::Main,
            seconds: Some(seconds),
            remaining_percent: remaining(Some(used)),
            reset_at: Some(reset),
        };
        let mut cache = self
            .0
            .windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Idle panes redraw old replies. No sequence is available across
        // panes, so retain the highest observed use for a given reset.
        if let Some(entry) = cache
            .iter_mut()
            .find(|entry| entry.digest == digest && entry.window.seconds == Some(seconds))
        {
            if entry.window.reset_at > Some(reset) || entry.window.reply_at > Some(at) {
                return;
            }
            if entry.window.reset_at == Some(reset) && entry.used >= used {
                // Only the stream can confirm an unchanged level with a fresh reply.
                if matches!(source, Observation::MasterReply)
                    && entry.used.total_cmp(&used).is_eq()
                    && entry.window.reply_at < Some(at)
                {
                    entry.window.reply_at = Some(at);
                    self.0.refresh.request();
                }
                return;
            }
        }
        cache.retain(|entry| {
            entry.window.reset_at > Some(at)
                && !(entry.digest == digest && entry.window.seconds == Some(seconds))
        });
        cache.push(ReplyWindow {
            digest,
            window,
            used,
        });
        if cache.len() > crate::limits::REPLY_LIMIT_ACCOUNTS * REPLY_PERIODS.len() {
            cache.remove(0);
        }
        self.0.refresh.request();
    }

    fn windows(&self, digest: [u8; 32], now: u64) -> Vec<Window> {
        let mut cache = self
            .0
            .windows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.retain(|entry| entry.window.reset_at > Some(now));
        let mut result: Vec<_> = cache
            .iter()
            .filter(|entry| entry.digest == digest)
            .map(|entry| entry.window.clone())
            .collect();
        result.sort_by_key(|w| w.seconds);
        result
    }
}

fn windows(measurement: &Measurement) -> Vec<Window> {
    match measurement {
        Measurement::Claude(m) => m
            .limits
            .iter()
            .map(|limit| {
                let scope = match limit.model.as_deref() {
                    Some(name) if name.eq_ignore_ascii_case("fable") => Scope::Fable,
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
                    inactive: limit.is_active == Some(false),
                    reply_at: None,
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
                    inactive: false,
                    reply_at: None,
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

/// Keep the wire clock in whole minutes. Anchor each countdown to that
/// clock only after subtracting the actual time. The cache keeps absolute
/// deadlines so each projection can start afresh after a wall-clock jump.
pub(super) fn project_clocks(readings: &mut [Reading], now: SystemTime) -> Option<Duration> {
    let seconds = epoch(now)?;
    let mut next = None;
    let mut wake = |at: u64| {
        if let Some(time) = UNIX_EPOCH.checked_add(Duration::from_secs(at))
            && let Ok(delay) = time.duration_since(now)
            && !delay.is_zero()
        {
            next = Some(next.map_or(delay, |old: Duration| old.min(delay)));
        }
    };
    for reading in readings {
        if reading.health == Health::Current
            && let Some(at) = reading.observed_at
            && reading.windows.iter().all(|w| w.reply_at.is_none())
        {
            wake(at.saturating_add(USAGE_STALE_SECONDS));
        }
        for window in &mut reading.windows {
            let Some(reset) = window.reset_at else {
                continue;
            };
            let left = reset.saturating_sub(seconds);
            // Whole minutes keep the reading equal until its text changes.
            // Anything finer would republish the shell on every poll.
            window.reset_at = Some(
                (seconds / 60)
                    .saturating_add(left.div_ceil(60))
                    .saturating_mul(60),
            );
            if left == 0 {
                window.remaining_percent = None;
            } else {
                // Count backwards from reset in whole minutes to
                // find the first boundary strictly after now.
                let until_change = (left - 1) % 60 + 1;
                wake(seconds + until_change);
            }
        }
    }
    next
}

fn stale(observed: Option<u64>, now: u64) -> bool {
    observed.is_none_or(|at| now.saturating_sub(at) >= USAGE_STALE_SECONDS)
}

fn account(a: &AccountView, now: u64, sources: &[SourceView]) -> Reading {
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
        EndpointHealth::Ok { .. } if stale(observed_at, now) => Health::Stale,
        EndpointHealth::Ok { .. } => Health::Current,
    };
    let mut windows = a.measurement.as_ref().map_or_else(Vec::new, windows);
    windows.sort_by_key(|w| (w.scope != Scope::Main, w.seconds));
    for window in &mut windows {
        if window.reset_at.is_some_and(|at| at <= now) {
            window.remaining_percent = None;
        }
    }
    Reading {
        provider: provider(a.key.provider()),
        identity: a.key.fingerprint(),
        health,
        observed_at,
        minute: now / 60,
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
    let seconds = epoch(now).unwrap_or_default();
    let minute = seconds / 60;
    let Some(worker) = worker else {
        return unavailable(Provider::Agy, Health::WorkerFailed, minute);
    };
    let sample = match worker.tick() {
        Ok(sample) => sample,
        Err(problem) => {
            return unavailable(
                Provider::Agy,
                match problem {
                    Problem::Locked => Health::KeyringLocked,
                    Problem::Unreachable => Health::KeyringUnreachable,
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
    let windows = sample
        .buckets
        .iter()
        .map(|b| {
            let reset_at = b.reset.and_then(epoch);
            Window {
                inactive: false,
                reply_at: None,
                scope: match b.family {
                    Family::Gemini => Scope::Gemini,
                    Family::ThirdParty => Scope::ThirdParty,
                    Family::Other => Scope::Other,
                },
                seconds: b.seconds,
                reset_at,
                remaining_percent: b
                    .remaining
                    .and_then(rounded_remaining)
                    .filter(|_| reset_at.is_none_or(|at| at > seconds)),
            }
        })
        .collect();
    Reading {
        provider: Provider::Agy,
        identity: sample.identity,
        health: if stale(observed_at, seconds) {
            Health::Stale
        } else {
            Health::Current
        },
        observed_at,
        minute,
        windows,
    }
}

pub(super) fn project(
    snapshot: &UsageSnapshot,
    now: SystemTime,
    replies: &ReplyLimits,
) -> Vec<Reading> {
    let seconds = epoch(now).unwrap_or_default();
    let minute = seconds / 60;
    // A previous login's cached sample no longer describes this host.
    let mut readings: Vec<_> = snapshot
        .accounts
        .iter()
        .filter(|a| !a.sources.is_empty())
        .map(|a| {
            let mut reading = account(a, seconds, &snapshot.sources);
            if a.has_usable_credential
                && a.identity_problem == Some(shepr_usage::IdentityProblem::ExternalToken)
                && let shepr_usage::AccountKey::Unresolved { generation, .. } = a.key
            {
                reading.windows = replies.windows(generation.local_digest(), seconds);
                reading.observed_at = reading.windows.iter().filter_map(|w| w.reply_at).max();
                reading.health = if reading.windows.is_empty() {
                    Health::AwaitingReply
                } else {
                    Health::Current
                };
            }
            reading
        })
        .collect();
    for source in &snapshot.sources {
        if let Some(key) = &source.account {
            // A verified host sample comes first. Further rows for that
            // fingerprint carry only distinct problems with other logins.
            let health = source_health(source);
            if health != Health::Pending
                && let Some(identity) = key.fingerprint()
                && !readings.iter().any(|r| {
                    r.provider == provider(key.provider())
                        && r.identity == Some(identity)
                        && r.health == health
                })
            {
                let mut problem = unavailable(provider(key.provider()), health, minute);
                problem.identity = Some(identity);
                readings.push(problem);
            }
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

    #[test]
    fn codex_reset_counts_down_on_each_minute_boundary_and_stops_at_zero() {
        let at = UNIX_EPOCH + Duration::from_secs(9000);
        let schedule = shepr_usage::codex_resets::Schedule {
            banked: true,
            at: Some(at),
        };
        for (before, minutes, delay) in [
            (5400, 90, Some(60)),
            (61, 2, Some(1)),
            (60, 1, Some(60)),
            (1, 1, Some(1)),
            (0, 0, None),
        ] {
            let (reset, next) = codex_reset(schedule, at - Duration::from_secs(before));
            assert!(reset.banked);
            assert_eq!(reset.minutes, Some(minutes));
            assert_eq!(next, delay.map(Duration::from_secs));
        }
        let fraction = Duration::from_nanos(1);
        let (reset, next) = codex_reset(schedule, at - fraction);
        assert_eq!((reset.minutes, next), (Some(1), Some(fraction)));
        let (reset, next) = codex_reset(schedule, at + Duration::from_secs(60));
        assert_eq!((reset.minutes, next), (Some(0), None));
        let unknown = shepr_usage::codex_resets::Schedule {
            at: None,
            ..schedule
        };
        let (reset, next) = codex_reset(unknown, at);
        assert_eq!((reset.minutes, next), (None, None));
    }

    #[test]
    fn reply_windows_match_only_the_launch_generation_and_expire_independently() {
        use serde_json::json;
        let refresh = Refresh::default();
        let replies = ReplyLimits::new(refresh.clone());
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        let generation = shepr_usage::Generation::external_claude(b"fixture");
        let digest = generation.local_digest();
        let snapshot = UsageSnapshot {
            accounts: vec![AccountView {
                key: AccountKey::Unresolved {
                    provider: shepr_usage::Provider::Claude,
                    generation,
                },
                plan: Default::default(),
                measurement: None,
                has_usable_credential: true,
                usage: EndpointHealth::Pending,
                profile: None,
                sources: vec![shepr_usage::SourceLocator {
                    provider: shepr_usage::Provider::Claude,
                    directory: "fixture".into(),
                }],
                identity_problem: Some(shepr_usage::IdentityProblem::ExternalToken),
            }],
            ..Default::default()
        };
        let read = |seconds| project(&snapshot, at(seconds), &replies).remove(0);
        let weekly = json!({"status":"allowed_warning","rateLimitType":"seven_day",
            "utilization":0.92, "resetsAt":5001,
            "unifiedWindows":{"seven_day":{"utilization":0.92,"resetsAt":5001,"status":"allowed_warning"}}});
        replies.record([1; 32], &weekly, at(20));
        assert_eq!(read(30).health, Health::AwaitingReply);
        replies.record(digest, &weekly, at(60));
        assert!(futures_util::FutureExt::now_or_never(refresh.wake.notified()).is_some());
        assert!(refresh.take());
        assert!(!refresh.take());
        let first = read(60);
        assert_eq!(first.identity, None);
        assert_eq!(first.windows.len(), 1);
        assert_eq!(first.windows[0].remaining_percent, Some(8));
        replies.record(
            digest,
            &json!({"rateLimitType":"five_hour","utilization":1,"resetsAt":301}),
            at(120),
        );
        replies.record(
            digest,
            &json!({"unifiedWindows":{"seven_day":{"utilization":92,"resetsAt":5001}}}),
            at(180),
        );
        let both = read(300);
        assert_eq!(both.windows.len(), 2);
        assert_eq!(both.windows[0].remaining_percent, Some(0));
        assert_eq!(both.windows[0].reply_at, Some(120));
        assert_eq!(both.windows[1].reply_at, Some(60));
        assert_eq!(read(301).windows, first.windows);
        assert_eq!(read(4900).health, Health::Current);
        assert_eq!(read(5001).health, Health::AwaitingReply);
        assert!(read(5001).windows.is_empty());
    }

    #[test]
    fn status_windows_ignore_redraws_and_expire_by_login_and_period() {
        let replies = ReplyLimits::default();
        let login = shepr_usage::Generation::external_claude(b"fixture");
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        let send = |time, weekly: Option<f64>, short: Option<f64>| {
            let window = |used_percentage, resets_at| shepr_api::schema::ClaudeWindow {
                used_percentage,
                resets_at,
            };
            replies.status(
                login,
                shepr_api::schema::ClaudeLimits {
                    pane_id: "w1:p1".into(),
                    source: "shepr:claude".into(),
                    five_hour: short.map(|used| window(used, 300)),
                    seven_day: weekly.map(|used| window(used, 5000)),
                },
                at(time),
            );
        };
        send(60, Some(95.), None);
        send(80, Some(95.), Some(180.));
        send(100, Some(80.), Some(12.5));
        let read = |time| replies.windows(login.local_digest(), time);
        assert!(replies.windows([0; 32], 100).is_empty());
        let both = read(100);
        assert_eq!(both.len(), 2);
        assert_eq!(both[1].remaining_percent, Some(5));
        assert_eq!(both[1].reply_at, Some(60));
        assert_eq!(both[0].reply_at, Some(100));
        send(140, None, Some(50.));
        assert_eq!(read(140)[0].remaining_percent, Some(50));
        assert_eq!(read(300), both[1..]);
        assert!(read(5000).is_empty());
    }

    #[test]
    fn only_a_fresh_stream_confirmation_renews_an_unchanged_level() {
        let refresh = Refresh::default();
        let cache = ReplyLimits::new(refresh.clone());
        let login = shepr_usage::Generation::external_claude(b"fixture");
        let digest = login.local_digest();
        let sample = |time, used, source| cache.observe(digest, time, 18000, used, 5000, source);
        sample(10, 50., Observation::StatusLine);
        assert!(refresh.take());
        sample(20, 50., Observation::MasterReply);
        assert!(refresh.take());
        sample(30, 50., Observation::StatusLine);
        sample(40, 49., Observation::MasterReply);
        sample(15, 50., Observation::MasterReply);
        assert!(!refresh.take());
        let windows = cache.windows(digest, 40);
        assert_eq!(windows[0].reply_at, Some(20));
        assert_eq!(windows[0].remaining_percent, Some(50));
        sample(50, 90., Observation::StatusLine);
        assert!(refresh.take());
        assert_eq!(cache.windows(digest, 50)[0].reply_at, Some(50));
    }

    #[test]
    fn stream_fractions_and_status_percentages_confirm_the_same_level() {
        let login = shepr_usage::Generation::external_claude(b"fixture");
        let at = |time| UNIX_EPOCH + Duration::from_secs(time);
        for (stream, status) in [(10, 20), (20, 10)] {
            let cache = ReplyLimits::default();
            let record = || {
                cache.record(
                    login.local_digest(),
                    &serde_json::json!({
                        "rateLimitType":"seven_day","utilization":0.29,"resetsAt":5000
                    }),
                    at(stream),
                );
            };
            let redraw = || {
                cache.status(
                    login,
                    shepr_api::schema::ClaudeLimits {
                        pane_id: "w1:p1".into(),
                        source: "shepr:claude".into(),
                        five_hour: None,
                        seven_day: Some(shepr_api::schema::ClaudeWindow {
                            used_percentage: 29.,
                            resets_at: 5000,
                        }),
                    },
                    at(status),
                );
            };
            if stream < status {
                record();
                redraw();
            } else {
                redraw();
                record();
            }
            let windows = cache.windows(login.local_digest(), 20);
            assert_eq!(windows[0].reply_at, Some(stream));
            assert_eq!(windows[0].remaining_percent, Some(71));
        }
    }

    #[test]
    fn fable_and_activity_survive_provider_projection() {
        let limits = [None, Some(false), Some(true)].map(|is_active| shepr_usage::ClaudeLimit {
            kind: "weekly_scoped".into(),
            model: Some("Fable".into()),
            surface: None,
            duration: Some(Duration::from_secs(604800)),
            used_percent: Some(0.),
            resets_at: None,
            is_active,
            legacy: false,
        });
        let rows = windows(&Measurement::Claude(shepr_usage::ClaudeMeasurement {
            observed_at: UNIX_EPOCH,
            limits: limits.into(),
        }));
        assert!(rows.iter().all(|w| w.scope == Scope::Fable));
        assert_eq!(
            rows.iter().map(|w| w.inactive).collect::<Vec<_>>(),
            [false, true, false]
        );
    }

    #[test]
    fn unified_windows_take_priority_and_omit_unusable_figures() {
        let cache = ReplyLimits::default();
        let event = serde_json::json!({
            "rateLimitType":"seven_day","utilization":0.3,"resetsAt":901,
            "unifiedWindows":{
                "seven_day":{"utilization":0.4,"resetsAt":901},
                "five_hour":{"utilization":0.0,"resetsAt":201},
                "other":{"utilization":0.8,"resetsAt":201}
            }
        });
        cache.record([1; 32], &event, UNIX_EPOCH);
        let windows = cache.windows([1; 32], 0);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].remaining_percent, Some(100));
        assert_eq!(windows[1].remaining_percent, Some(60));
        cache.record(
            [1; 32],
            &serde_json::json!({"unifiedWindows":{
                "seven_day":{"utilization":0.3},"five_hour":{"resetsAt":400}
            }}),
            UNIX_EPOCH,
        );
        assert_eq!(windows, cache.windows([1; 32], 0));
    }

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
            project(&snapshot, UNIX_EPOCH, &ReplyLimits::default()),
            [
                unavailable(Provider::Claude, Health::MissingProfileScope, 0),
                unavailable(Provider::Codex, Health::Missing, 0),
            ]
        );
        snapshot.sources[1].availability = Availability::HelperFailed;
        assert_eq!(
            project(&snapshot, UNIX_EPOCH, &ReplyLimits::default())[0].health,
            Health::ClaudeHelperFailed
        );
        snapshot.sources[1].availability = Availability::Usable { expires_at: None };
        snapshot.sources[1].identity_health = Some(EndpointHealth::Failing {
            failure: FailureClass::Status(503),
            retry_at: UNIX_EPOCH,
            streak: 1,
        });
        assert_eq!(
            project(&snapshot, UNIX_EPOCH, &ReplyLimits::default())[0].health,
            Health::Http(503)
        );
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
        let r = account(&a, 600, &[]);
        assert!(r.identity.is_some());
        assert!(!format!("{r:?}").contains(private));
        let login = |dir: &str, availability| SourceView {
            locator: shepr_usage::SourceLocator {
                provider: shepr_usage::Provider::Codex,
                directory: dir.into(),
            },
            origin: shepr_usage::SourceOrigin::Agent,
            availability,
            identity_health: None,
            account: Some(a.key.clone()),
        };
        let mut snapshot = UsageSnapshot {
            sources: vec![
                login("/good", Availability::Usable { expires_at: None }),
                login("/bad", Availability::Rejected),
                login("/also-bad", Availability::Rejected),
            ],
            accounts: vec![a.clone()],
            ..Default::default()
        };
        snapshot.accounts[0].sources = snapshot.sources.iter().map(|s| s.locator.clone()).collect();
        for _ in 0..2 {
            let rows: Vec<_> = project(&snapshot, at, &ReplyLimits::default())
                .into_iter()
                .filter(|row| row.provider == Provider::Codex)
                .collect();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0], r);
            assert_eq!(rows[1].identity, r.identity);
            assert_eq!(rows[1].health, Health::Rejected);
            assert!(rows[1].windows.is_empty());
            assert!(!format!("{rows:?}").contains("/bad"));
            snapshot.sources.reverse();
        }
        assert_eq!(r.windows[0].remaining_percent, Some(81));
        assert_eq!(r.windows[0].seconds, Some(604800));
        assert_eq!(r.windows[0].reset_at, Some(720));
        assert_eq!(account(&a, 719, &[]).windows[0].remaining_percent, Some(81));
        assert_eq!(account(&a, 720, &[]).windows[0].remaining_percent, None);
        assert!(!stale(Some(659), 659 + USAGE_STALE_SECONDS - 1));
        assert!(stale(Some(659), 659 + USAGE_STALE_SECONDS));
        assert!(!stale(Some(659), 500));
        let mut early = account(&a, 650, &[]);
        early.windows[0].reset_at = Some(651);
        let delay = project_clocks(
            std::slice::from_mut(&mut early),
            UNIX_EPOCH + Duration::from_secs(650),
        );
        assert_eq!(delay, Some(Duration::from_secs(1)));
        assert_eq!(early.windows[0].remaining_minutes(early.minute), Some(1));
        assert_eq!(early.windows[0].left(early.minute), Some(81));
        let projected = |now: u64| {
            let mut reading = account(&a, now, &[]);
            reading.windows[0].reset_at = Some(1000);
            project_clocks(
                std::slice::from_mut(&mut reading),
                UNIX_EPOCH + Duration::from_secs(now),
            );
            reading
        };
        // 1000 is 40 seconds past a minute, so the text changes at 640 and 700.
        assert_eq!(projected(641), projected(655));
        assert_ne!(projected(639), projected(640));
        let mut reset = account(&a, 750, &[]);
        reset.windows[0].reset_at = Some(721);
        reset.windows[0].remaining_percent = Some(3);
        let next = project_clocks(
            std::slice::from_mut(&mut reset),
            UNIX_EPOCH + Duration::from_secs(750),
        );
        assert_eq!(
            next,
            Some(Duration::from_secs(600 + USAGE_STALE_SECONDS - 750))
        );
        assert_eq!(reset.windows[0].remaining_percent, None);
        assert_eq!(
            reset.missing_percent_reason(),
            Some("reset - awaiting update")
        );
        assert_eq!(account(&a, 1800, &[]).health, Health::Stale);
        a.key = AccountKey::Codex {
            principal: private.into(),
            account_id: "another".into(),
        };
        assert_ne!(account(&a, 600, &[]).identity, r.identity);
        assert_eq!(rounded_remaining(10.49), Some(10));
        assert_eq!(rounded_remaining(10.5), Some(11));
        assert_eq!(remaining(None), None);
        assert_eq!(remaining(Some(-1.0)), None);
        assert_eq!(remaining(Some(101.0)), None);
    }
}
