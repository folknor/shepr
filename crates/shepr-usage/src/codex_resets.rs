//! One anonymous status check for the fleet. An explicit schedule is
//! independent of measured usage. Never infer a refill from the clock.
use crate::{
    limits::{CODEX_RESETS_MIN_INTERVAL, REQUEST_BUDGET, RETRY_AFTER_MAX, USAGE_POLL_CADENCE},
    schedule::{Gate, Timing},
    time::parse_rfc3339,
    transport::{self, RetryAfter},
};
use std::{
    num::NonZeroU16,
    sync::mpsc,
    time::{Duration, Instant, SystemTime},
};

/// The clients link to this site but cannot depend on this crate. Each side
/// checks its own copy against the documented link.
const ORIGIN: &str = "https://codex-resets.com";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub banked: bool,
    pub at: Option<SystemTime>,
}

fn decode(bytes: &[u8]) -> Result<Option<Schedule>, ()> {
    let response: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| ())?;
    if response["meta"]["api_version"] != "v1" {
        return Err(());
    }
    // The other fields include an AI forecast and past events. Neither
    // is an announcement of a pending reset.
    let reset = response["data"].get("scheduled_reset").ok_or(())?;
    if reset.is_null() {
        return Ok(None);
    }
    if reset["status"] != "scheduled" {
        return Err(());
    }
    let banked = match reset["reset_type"].as_str() {
        Some("regular") => false,
        Some("banked") => true,
        _ => return Err(()),
    };
    let at = match reset.get("scheduled_for").ok_or(())? {
        serde_json::Value::Null => None,
        stamp => Some(parse_rfc3339(stamp.as_str().ok_or(())?).ok_or(())?),
    };
    Ok(Some(Schedule { banked, at }))
}

// One shared fleet cache. Shared age wins. Revalidate conflicting directives
// at the first permitted check. No-store also discards the validator.
fn cache_policy(control: &str) -> (Option<Duration>, bool) {
    let mut shared = None;
    let mut general = None;
    let mut validate = false;
    for item in control.split(',') {
        let item = item.trim();
        let (name, value) = item.split_once('=').unwrap_or((item, ""));
        match name.trim().to_ascii_lowercase().as_str() {
            "no-store" => return (Some(Duration::ZERO), false),
            "no-cache" => validate = true,
            key @ ("max-age" | "s-maxage") => {
                let slot = if key == "max-age" {
                    &mut general
                } else {
                    &mut shared
                };
                let value = value.trim();
                let digits = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value);
                let seconds = digits.parse::<u64>().unwrap_or_default();
                if slot.replace(Duration::from_secs(seconds)).is_some() {
                    validate = true;
                }
            }
            _ => {}
        }
    }
    if validate {
        return (Some(Duration::ZERO), true);
    }
    (shared.or(general).map(|d| d.min(RETRY_AFTER_MAX)), true)
}

#[derive(Clone, Default)]
struct Cache {
    schedule: Option<Schedule>,
    etag: Option<String>,
    lifetime: Option<Duration>,
    age: Duration,
}

#[derive(Default, Debug)]
struct Failure {
    kind: FailureKind,
    retry: RetryAfter,
}

#[derive(Default, Debug)]
enum FailureKind {
    #[default]
    Worker,
    Build,
    Transfer,
    Body,
    Decode,
    Status(u16),
    Timeout,
}

impl Failure {
    fn new(kind: FailureKind) -> Self {
        Self {
            kind,
            retry: RetryAfter::None,
        }
    }
}

type Reply = Result<Cache, Failure>;

fn fetch(port: Option<NonZeroU16>, cache: Cache) -> Reply {
    let (url, policy) = transport::target(&format!("{ORIGIN}/api/v1/status"), port);
    let mut get = transport::anonymous(&url)
        .and_then(|r| r.header("Accept", "application/json"))
        .map_err(|_| Failure::new(FailureKind::Build))?;
    if let Some(tag) = &cache.etag {
        get = get
            .header("If-None-Match", tag)
            .map_err(|_| Failure::new(FailureKind::Build))?;
    }
    let response = transport::send(get, policy).map_err(|_| Failure::new(FailureKind::Transfer))?;
    let header = |name: &str| response.headers.get(name).and_then(|v| v.to_str().ok());
    let controls = response
        .headers
        .get_all("Cache-Control")
        .iter()
        .map(|v| v.to_str().unwrap_or("no-store"))
        .collect::<Vec<_>>();
    let (mut lifetime, store) = cache_policy(&controls.join(","));
    if controls.is_empty() {
        lifetime = cache.lifetime.filter(|_| response.status.as_u16() == 304);
    }
    let age = response.headers.get("Age").map_or(Duration::ZERO, |v| {
        Duration::from_secs(
            v.to_str()
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(u64::MAX),
        )
    });
    let etag = header("ETag").filter(|_| store).map(str::to_owned);
    match response.status.as_u16() {
        304 if cache.etag.is_some() => Ok(Cache {
            lifetime,
            age,
            etag: if store { etag.or(cache.etag) } else { None },
            schedule: cache.schedule,
        }),
        200 => {
            if !transport::identity_encoded(&response) {
                return Err(Failure::new(FailureKind::Body));
            }
            let body = response
                .bytes()
                .map_err(|_| Failure::new(FailureKind::Body))?;
            Ok(Cache {
                schedule: decode(&body).map_err(|_| Failure::new(FailureKind::Decode))?,
                etag,
                lifetime,
                age,
            })
        }
        status => Err(Failure {
            kind: FailureKind::Status(status),
            // clock-io-ok: HTTP dates refer to wall time at receipt.
            retry: transport::retry_after(header("Retry-After"), SystemTime::now()),
        }),
    }
}

/// A refresh keeps the last result until it finishes or times out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Pending,
    Checked,
    Failed,
}

/// Driven by the server's existing usage timer. A slow transfer occupies
/// just its own slot and cannot hold up provider readings or the event loop.
pub struct Tracker {
    port: Option<NonZeroU16>,
    cache: Cache,
    check: Check,
    gate: Gate,
    pending: Option<Pending>,
}

struct Pending {
    started: Instant,
    rx: mpsc::Receiver<(Instant, Reply)>,
    expired: bool,
}

impl Tracker {
    pub fn new(port: Option<NonZeroU16>) -> Self {
        Self {
            port,
            cache: Cache::default(),
            check: Check::Pending,
            gate: Gate::default(),
            pending: None,
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.as_ref().is_some_and(|job| !job.expired)
    }

    fn accept(&mut self, now: Instant, finished: Instant, reply: Reply) {
        match reply {
            Ok(cache) => {
                let interval = cache
                    .lifetime
                    .unwrap_or(USAGE_POLL_CADENCE)
                    .saturating_sub(cache.age);
                self.gate
                    .succeeded_after(finished, interval.max(CODEX_RESETS_MIN_INTERVAL));
                self.check = Check::Checked;
                self.cache = cache;
            }
            Err(failure) => {
                self.cache = Cache::default();
                self.check = Check::Failed;
                let backoff = if matches!(failure.kind, FailureKind::Status(429)) {
                    self.gate.throttled(now, &Timing::default(), failure.retry)
                } else {
                    self.gate.failed(now, &Timing::default(), failure.retry)
                };
                shepr_platform::structured_log!(
                    WARN,
                    event = usage.codex_resets,
                    outcome = Error,
                    error = ?failure.kind,
                    retry_seconds = (backoff.retry_at - now).as_secs(),
                    streak = backoff.streak,
                    "Codex reset check failed"
                );
            }
        }
    }

    pub fn poll(&mut self, now: Instant, active: bool) -> (Check, Option<Schedule>) {
        self.advance(now, active);
        (self.check, self.cache.schedule)
    }

    fn advance(&mut self, now: Instant, active: bool) {
        if let Some(mut job) = self.pending.take() {
            let deadline = job.started + REQUEST_BUDGET;
            match job.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    // Keep the only slot until the thread exits, but stop fast polling.
                    if !job.expired && now >= deadline {
                        job.expired = true;
                        self.accept(now, now, Err(Failure::new(FailureKind::Timeout)));
                    }
                    self.pending = Some(job);
                    return;
                }
                _ if job.expired => {}
                Ok((finished, reply)) if finished <= deadline => self.accept(now, finished, reply),
                Ok(_) => self.accept(now, now, Err(Failure::new(FailureKind::Timeout))),
                Err(_) => self.accept(now, now, Err(Failure::default())),
            }
        }
        if self.gate.due_at().is_none_or(|t| t <= now) {
            if !active {
                self.cache = Cache::default();
                self.check = Check::Pending;
                return;
            }
            let (tx, rx) = mpsc::channel();
            let port = self.port;
            let cache = self.cache.clone();
            if std::thread::Builder::new()
                .name("codex-resets".into())
                .spawn(move || {
                    let reply = fetch(port, cache);
                    // clock-io-ok: collection may lag the network worker.
                    let _sent = tx.send((Instant::now(), reply));
                })
                .is_ok()
            {
                self.pending = Some(Pending {
                    started: now,
                    rx,
                    expired: false,
                });
            } else {
                self.accept(now, now, Err(Failure::default()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn reset_links_match_the_anonymous_check() {
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
        for name in ["layout.md", "web.md"] {
            let text = std::fs::read_to_string(docs.join(name)).expect("doc");
            assert!(
                text.contains(&format!("[Codex Resets]({ORIGIN})")),
                "{name}"
            );
        }
    }

    fn status(scheduled: &Value) -> String {
        json!({
            "meta":{"api_version":"v1"},
            "data": {
                "latest_reset":{"reset_type":"regular","announced_at":"2026-12-27T17:00:00Z"},
                "scheduled_reset":scheduled,
                "active_watch":{"level":"strong","reset_chance_percent":100},
                "stats":{"total":80,"avg_interval_days":5.8}
            }
        })
        .to_string()
    }

    #[test]
    fn only_explicit_pending_announcements_count() {
        assert_eq!(decode(status(&Value::Null).as_bytes()), Ok(None));
        let mut pending = json!({"status":"scheduled","reset_type":"banked","scheduled_for":null});
        let parse = |v: &Value| decode(status(v).as_bytes());
        assert_eq!(
            parse(&pending),
            Ok(Some(Schedule {
                banked: true,
                at: None
            }))
        );
        pending["reset_type"] = json!("regular");
        pending["scheduled_for"] = json!("2026-12-28T09:30:00.000+01:00");
        assert_eq!(
            parse(&pending),
            Ok(Some(Schedule {
                banked: false,
                at: parse_rfc3339("2026-12-28T08:30:00Z"),
            }))
        );
        for (key, bad) in [
            ("scheduled_for", "tomorrow"),
            ("status", "completed"),
            ("status", "forecast"),
            ("reset_type", "unknown"),
        ] {
            let mut invalid = pending.clone();
            invalid[key] = json!(bad);
            assert!(parse(&invalid).is_err());
        }
        assert!(decode(b"{}").is_err());
        assert!(decode(b"not json").is_err());
    }

    #[test]
    fn shared_freshness_is_bounded_and_age_precedes_the_poll_floor() {
        assert_eq!(
            cache_policy("max-age=4294967295"),
            (Some(RETRY_AFTER_MAX), true)
        );
        assert_eq!(
            cache_policy("max-age=90, NO-CACHE"),
            (Some(Duration::ZERO), true)
        );
        assert_eq!(
            cache_policy("no-store, s-maxage=90"),
            (Some(Duration::ZERO), false)
        );
        assert_eq!(
            cache_policy("max-age=90,max-age=30"),
            (Some(Duration::ZERO), true)
        );
        let mut tracker = Tracker::new(None);
        let done = Instant::now();
        let cache = Cache {
            lifetime: Some(Duration::from_secs(90)),
            age: Duration::from_secs(89),
            ..Cache::default()
        };
        tracker.accept(done + REQUEST_BUDGET, done, Ok(cache));
        assert_eq!(
            tracker.gate.due_at(),
            Some(done + CODEX_RESETS_MIN_INTERVAL)
        );
    }

    #[test]
    fn timeout_hides_the_notice_and_holds_capacity_until_the_late_reply_is_discarded() {
        let started = Instant::now();
        let mut tracker = Tracker::new(None);
        let (tx, rx) = mpsc::channel();
        tracker.pending = Some(Pending {
            started,
            rx,
            expired: false,
        });
        let schedule = Schedule {
            banked: false,
            at: None,
        };
        tracker.cache.schedule = Some(schedule);
        tracker.check = Check::Checked;
        let deadline = started + REQUEST_BUDGET;
        assert_eq!(
            tracker.poll(started, true),
            (Check::Checked, Some(schedule))
        );
        assert_eq!(tracker.poll(deadline, true), (Check::Failed, None));
        assert!(!tracker.pending());
        let retry = tracker.gate.due_at().expect("backoff");
        assert_eq!(tracker.poll(retry, true), (Check::Failed, None));
        tx.send((
            retry,
            Ok(Cache {
                schedule: Some(schedule),
                ..Cache::default()
            }),
        ))
        .expect("slot held");
        assert_eq!(tracker.poll(retry, false), (Check::Pending, None));
        assert!(tracker.pending.is_none());
        assert!(tracker.cache.schedule.is_none());
    }

    #[test]
    fn public_requests_are_anonymous_and_revalidate_the_shared_schedule() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("loopback");
        let port = NonZeroU16::new(listener.local_addr().expect("address").port()).expect("port");
        let mock = std::thread::spawn(move || {
            let body =
                status(&json!({"status":"scheduled","reset_type":"regular","scheduled_for":null}));
            for (i, (code, headers, data)) in [
                (
                    "200 OK",
                    "ETag: \"v1\"\r\nCache-Control: public, max-age=14400, s-maxage=90",
                    body.as_str(),
                ),
                ("304 Not Modified", "ETag: \"v2\"", ""),
                ("429 Too Many Requests", "Retry-After: 900", ""),
                ("200 OK", "Content-Encoding: gzip", body.as_str()),
            ]
            .into_iter()
            .enumerate()
            {
                let (mut socket, _) = listener.accept().expect("request");
                socket
                    .set_read_timeout(Some(REQUEST_BUDGET))
                    .expect("timeout");
                let request: Vec<_> = BufReader::new(&socket)
                    .lines()
                    .map(|line| line.expect("request line").to_ascii_lowercase())
                    .take_while(|line| !line.is_empty())
                    .collect();
                assert!(request[0].starts_with("get /https://codex-resets.com/api/v1/status "));
                let agent = format!("user-agent: {}", transport::USER_AGENT.to_ascii_lowercase());
                assert!(request.contains(&agent));
                assert!(
                    request
                        .iter()
                        .any(|line| line == "accept-encoding: identity")
                );
                for header in ["authorization:", "cookie:", "chatgpt-account-id:"] {
                    assert!(!request.iter().any(|line| line.starts_with(header)));
                }
                assert_eq!(
                    request
                        .iter()
                        .any(|line| line == &format!("if-none-match: \"v{i}\"")),
                    i == 1 || i == 2
                );
                write!(socket, "HTTP/1.1 {code}\r\n{headers}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{data}", data.len()).expect("reply");
            }
        });
        let mut tracker = Tracker::new(Some(port));
        let start = Instant::now();
        for i in 0..3 {
            let now = start + Duration::from_secs(i * 90);
            let result = fetch(tracker.port, tracker.cache.clone());
            tracker.accept(now, now, result);
            let delay = if i < 2 { 90 } else { 900 };
            assert_eq!(
                tracker.gate.due_at(),
                Some(now + Duration::from_secs(delay))
            );
            assert_eq!(tracker.poll(now, true).1.is_some(), i < 2);
            assert!(!tracker.pending());
        }
        assert!(matches!(
            fetch(Some(port), Cache::default()),
            Err(Failure {
                kind: FailureKind::Body,
                ..
            })
        ));
        mock.join().expect("mock server");
    }

    #[test]
    fn a_new_response_clears_the_schedule_and_a_detached_server_stays_quiet() {
        let mut t = Tracker::new(NonZeroU16::new(1));
        let now = Instant::now();
        assert_eq!(t.poll(now, false), (Check::Pending, None));
        assert!(!t.pending());
        let cache = Cache {
            schedule: Some(Schedule {
                banked: false,
                at: None,
            }),
            lifetime: Some(Duration::ZERO),
            age: Duration::ZERO,
            etag: Some("\"abc\"".into()),
        };
        t.accept(now, now, Ok(cache.clone()));
        assert_eq!(t.gate.due_at(), Some(now + CODEX_RESETS_MIN_INTERVAL));
        assert_eq!(t.poll(now, true), (Check::Checked, cache.schedule));
        t.accept(now, now, Ok(Cache::default()));
        assert_eq!(t.poll(now, true), (Check::Checked, None));
        t.accept(now, now, Ok(cache));
        assert_eq!(
            t.poll(now + CODEX_RESETS_MIN_INTERVAL, false),
            (Check::Pending, None)
        );
        assert!(!t.pending());
        assert!(t.cache.etag.is_none());
    }
}
