use super::*;
use std::collections::VecDeque;

use base64::Engine as _;

/// A double for the filesystem and straumr: credential files by locator, and
/// queued outcomes by URL (the last one repeats).
#[derive(Default)]
struct FakeIo {
    external: bool,
    files: Mutex<HashMap<SourceLocator, Vec<u8>>>,
    outcomes: Mutex<HashMap<&'static str, VecDeque<Outcome>>>,
    requests: Mutex<Vec<SeenRequest>>,
}

#[derive(Debug, Clone)]
struct SeenRequest {
    url: &'static str,
    bearer: Vec<u8>,
    headers: Vec<(&'static str, String)>,
}

impl FakeIo {
    fn write(&self, locator: &SourceLocator, bytes: &[u8]) {
        self.files
            .lock()
            .expect("files")
            .insert(locator.clone(), bytes.to_vec());
    }

    fn respond(&self, url: &'static str, outcomes: Vec<Outcome>) {
        self.outcomes
            .lock()
            .expect("outcomes")
            .insert(url, outcomes.into());
    }

    fn requests(&self) -> Vec<SeenRequest> {
        self.requests.lock().expect("requests").clone()
    }
}

impl UsageIo for FakeIo {
    fn read(&self, locator: &SourceLocator, _deadline: Instant) -> ReadResult {
        if self.external && locator.provider == Provider::Claude {
            return ReadResult::Missing
                .with_login(crate::ClaudeLogin::Token(b"test-external".to_vec()));
        }
        match self.files.lock().expect("files").get(locator) {
            Some(bytes) => match crate::credentials::parse(locator.provider, bytes) {
                Ok(parsed) => ReadResult::Parsed(parsed),
                Err(_) => ReadResult::Failed(ReadFailure::NotJson),
            },
            None => ReadResult::Missing,
        }
    }

    fn fetch(&self, request: Request) -> Outcome {
        self.requests.lock().expect("requests").push(SeenRequest {
            url: request.url,
            bearer: request.bearer.expose().to_vec(),
            headers: request.headers.clone(),
        });
        let mut outcomes = self.outcomes.lock().expect("outcomes");
        let queue = outcomes.entry(request.url).or_default();
        if queue.len() > 1 {
            queue
                .pop_front()
                .unwrap_or(Outcome::Failed(FailureClass::Transport))
        } else {
            queue
                .front()
                .cloned()
                .unwrap_or(Outcome::Failed(FailureClass::Transport))
        }
    }
}

fn fast_timing() -> Timing {
    Timing {
        poll_cadence: Duration::from_millis(300),
        jitter_percent: 0,
        host_spacing: Duration::from_millis(5),
        profile_refresh: Duration::from_secs(3600),
        throttle_ladder: [Duration::from_secs(3600); 5],
        failure_start: Duration::from_secs(3600),
        failure_max: Duration::from_secs(3600),
        reset_follow_up: Duration::from_millis(10),
        reread: Duration::from_millis(40),
        read_deadline: Duration::from_secs(5),
        unreadable_grace: Duration::from_millis(200),
        idle_wake: Duration::from_millis(20),
    }
}

fn start(io: &Arc<FakeIo>) -> UsageWorker {
    let io: Arc<FakeIo> = Arc::clone(io);
    let io: Arc<dyn UsageIo> = io;
    UsageWorker::start_with(io, None, fast_timing(), Box::new(|| {})).expect("worker starts")
}

fn source(provider: Provider, directory: &str) -> DiscoveredSource {
    DiscoveredSource {
        locator: SourceLocator {
            provider,
            directory: PathBuf::from(directory),
        },
        origin: SourceOrigin::Server,
    }
}

fn wait_for(
    worker: &UsageWorker,
    what: &str,
    done: impl Fn(&UsageSnapshot) -> bool,
) -> Arc<UsageSnapshot> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snapshot = worker.snapshot();
        if done(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {snapshot:#?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn jwt(claims: &serde_json::Value) -> String {
    let encode = |value: &serde_json::Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(value).expect("json"))
    };
    format!(
        "{}.{}.sig",
        encode(&serde_json::json!({"alg": "none"})),
        encode(claims)
    )
}

fn codex_file_with_id(user: &str, account: &str, nonce: &str, id_user: &str) -> Vec<u8> {
    let access = jwt(&serde_json::json!({
        "nonce": nonce,
        "https://api.openai.com/auth": {"chatgpt_user_id": user}
    }));
    let id = jwt(&serde_json::json!({
        "https://api.openai.com/auth": {"chatgpt_user_id": id_user},
        "email": format!("{id_user}@example.com")
    }));
    serde_json::to_vec(&serde_json::json!({
        "auth_mode": "chatgpt",
        "tokens": {"access_token": access, "id_token": id, "account_id": account}
    }))
    .expect("json")
}

/// A Codex file whose id token is bound to its access token.
fn codex_file(user: &str, account: &str, nonce: &str) -> Vec<u8> {
    codex_file_with_id(user, account, nonce, user)
}

fn claude_file(token: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "claudeAiOauth": {"accessToken": token, "scopes": ["user:profile", "user:inference"]}
    }))
    .expect("json")
}

fn codex_usage(percent: u32) -> Outcome {
    Outcome::Success(serde_json::json!({
        "rate_limit": {
            "primary_window": {"used_percent": percent, "limit_window_seconds": 18000,
                               "reset_after_seconds": 100, "reset_at": 4_000_000_000_u64}}
    }))
}

#[test]
fn a_codex_source_is_polled_with_its_routing_and_measured() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.respond(codex_api::USAGE_URL, vec![codex_usage(42)]);
    let worker = start(&io);
    worker.set_sources(vec![codex.clone()]);
    worker.set_active(true);

    let snapshot = wait_for(&worker, "a measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    let account = &snapshot.accounts[0];
    assert_eq!(
        account.key,
        AccountKey::Codex {
            principal: "user-1".into(),
            account_id: "acct-1".into()
        }
    );
    assert_eq!(snapshot.sources[0].account.as_ref(), Some(&account.key));
    let Some(measurement) = &account.measurement else {
        panic!("codex measurement");
    };
    let primary = &measurement.limits[0];
    assert_eq!(primary.used_percent, Some(42.0));
    let request = &io.requests()[0];
    assert!(
        request
            .headers
            .iter()
            .any(|(name, value)| *name == codex_api::ACCOUNT_HEADER && value == "acct-1")
    );
}

#[test]
fn claude_identity_comes_from_profile_before_usage_is_asked() {
    let io = Arc::new(FakeIo::default());
    let claude = source(Provider::Claude, "/home/u/.claude");
    io.write(&claude.locator, &claude_file("token-a"));
    io.respond(
        claude_api::PROFILE_URL,
        vec![Outcome::Success(serde_json::json!({
            "account": {"uuid": "acc"},
            "organization": {"uuid": "org"}
        }))],
    );
    io.respond(
        claude_api::USAGE_URL,
        vec![Outcome::Success(serde_json::json!({
            "limits": [{"kind": "session", "percent": 12}]
        }))],
    );
    let worker = start(&io);
    worker.set_sources(vec![claude.clone()]);
    worker.set_active(true);

    let snapshot = wait_for(&worker, "a claude measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    let account = &snapshot.accounts[0];
    assert_eq!(
        account.key,
        AccountKey::Claude {
            account_uuid: "acc".into(),
            organization_uuid: "org".into()
        }
    );
    let urls: Vec<&str> = io.requests().iter().map(|request| request.url).collect();
    assert_eq!(urls[0], claude_api::PROFILE_URL);
    assert!(urls.contains(&claude_api::USAGE_URL));
    for request in io.requests() {
        assert_eq!(request.bearer, b"token-a");
    }

    io.files.lock().expect("files").remove(&claude.locator);
    wait_for(&worker, "the login to disappear", |snapshot| {
        snapshot.accounts.is_empty()
            && matches!(snapshot.sources[0].availability, Availability::Missing)
    });
    io.write(&claude.locator, &claude_file("token-a"));
    wait_for(&worker, "the returning login", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    assert_eq!(
        io.requests()
            .iter()
            .filter(|request| request.url == claude_api::PROFILE_URL)
            .count(),
        1
    );
}

#[test]
fn a_rejected_generation_stops_until_the_token_changes() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.write(&codex.locator, &codex_file("user-1", "acct-1", "old"));
    io.respond(
        codex_api::USAGE_URL,
        vec![Outcome::Status {
            status: 401,
            retry_after: RetryAfter::None,
        }],
    );
    let worker = start(&io);
    worker.set_sources(vec![codex.clone()]);
    worker.set_active(true);

    wait_for(&worker, "the rejection", |snapshot| {
        snapshot.sources.first().map(|view| &view.availability) == Some(&Availability::Rejected)
    });
    let rejected_requests = io.requests().len();
    // Re-reads of the same token keep it suspended.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(io.requests().len(), rejected_requests);

    io.respond(codex_api::USAGE_URL, vec![codex_usage(7)]);
    io.write(&codex.locator, &codex_file("user-1", "acct-1", "renewed"));
    wait_for(&worker, "the renewed token's measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
}

#[test]
fn two_directories_with_one_codex_account_share_one_account_and_one_gate() {
    let io = Arc::new(FakeIo::default());
    let first = source(Provider::Codex, "/srv/codex-a");
    let second = source(Provider::Codex, "/srv/codex-b");
    io.write(&first.locator, &codex_file("user-1", "acct-1", "a"));
    io.write(&second.locator, &codex_file("user-1", "acct-1", "b"));
    io.respond(codex_api::USAGE_URL, vec![codex_usage(5)]);
    let worker = start(&io);
    worker.set_sources(vec![first, second]);
    worker.set_active(true);

    let snapshot = wait_for(&worker, "both sources on one account", |snapshot| {
        snapshot.accounts.len() == 1
            && snapshot
                .sources
                .iter()
                .filter(|s| s.account.is_some())
                .count()
                == 2
            && snapshot.accounts[0].measurement.is_some()
    });
    assert_eq!(snapshot.sources.len(), 2);
    // One poll per cadence, not one per directory.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(io.requests().len(), 1);
}

#[test]
fn an_inactive_worker_reads_and_asks_nothing() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.respond(codex_api::USAGE_URL, vec![codex_usage(1)]);
    let worker = start(&io);
    worker.set_sources(vec![codex]);
    std::thread::sleep(Duration::from_millis(150));
    assert!(io.requests().is_empty());
    let snapshot = worker.snapshot();
    assert!(
        snapshot
            .sources
            .iter()
            .all(|view| view.availability == Availability::NotYetRead)
    );
}

#[test]
fn a_mismatched_id_token_keeps_its_measurement_unmerged() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    let access = jwt(&serde_json::json!({"sub": "user-1"}));
    let id = jwt(&serde_json::json!({"sub": "user-2"}));
    io.write(
        &codex.locator,
        &serde_json::to_vec(&serde_json::json!({
            "tokens": {"access_token": access, "id_token": id, "account_id": "acct-1"}
        }))
        .expect("json"),
    );
    io.respond(codex_api::USAGE_URL, vec![codex_usage(3)]);
    let worker = start(&io);
    worker.set_sources(vec![codex]);
    worker.set_active(true);
    let snapshot = wait_for(&worker, "an unresolved measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    assert!(matches!(
        snapshot.accounts[0].key,
        AccountKey::Unresolved { .. }
    ));
    assert_eq!(
        snapshot.accounts[0].identity_problem,
        Some(IdentityProblem::IdTokenMismatch)
    );
}

#[test]
fn a_torn_read_stops_requests_at_once_and_unbinds_after_the_grace() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.respond(codex_api::USAGE_URL, vec![codex_usage(9)]);
    let worker = start(&io);
    worker.set_sources(vec![codex.clone()]);
    worker.set_active(true);
    wait_for(&worker, "a first measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });

    io.write(&codex.locator, b"{\"tokens\": {\"acc");
    wait_for(&worker, "the source to read as unreadable", |snapshot| {
        matches!(
            snapshot.sources[0].availability,
            Availability::Unreadable {
                reason: ReadFailure::NotJson,
                ..
            }
        )
    });
    let requests = io.requests().len();
    let snapshot = wait_for(&worker, "the grace to pass", |snapshot| {
        matches!(
            snapshot.sources[0].availability,
            Availability::Unreadable {
                persistent: true,
                ..
            }
        )
    });
    assert_eq!(
        io.requests().len(),
        requests,
        "no request during the failing streak"
    );
    assert!(snapshot.accounts.is_empty());
}

#[test]
fn a_codex_credential_without_an_id_token_is_never_merged() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    let access = jwt(&serde_json::json!({
        "https://api.openai.com/auth": {"chatgpt_user_id": "user-1"}
    }));
    io.write(
        &codex.locator,
        &serde_json::to_vec(&serde_json::json!({
            "tokens": {"access_token": access, "account_id": "acct-1"}
        }))
        .expect("json"),
    );
    io.respond(codex_api::USAGE_URL, vec![codex_usage(3)]);
    let worker = start(&io);
    worker.set_sources(vec![codex]);
    worker.set_active(true);
    let snapshot = wait_for(&worker, "an unresolved account", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    assert!(matches!(
        snapshot.accounts[0].key,
        AccountKey::Unresolved { .. }
    ));
    assert_eq!(
        snapshot.accounts[0].identity_problem,
        Some(IdentityProblem::MissingClaims)
    );
}

#[test]
fn binding_is_reconsidered_when_the_id_token_changes_under_the_same_token() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.write(&codex.locator, &codex_file("user-1", "acct-1", "same"));
    io.respond(codex_api::USAGE_URL, vec![codex_usage(3)]);
    let worker = start(&io);
    worker.set_sources(vec![codex.clone()]);
    worker.set_active(true);
    wait_for(&worker, "a resolved source", |snapshot| {
        matches!(
            snapshot
                .sources
                .first()
                .and_then(|view| view.account.as_ref()),
            Some(AccountKey::Codex { .. })
        )
    });
    // Same access token (same generation), id token now names someone else.
    io.write(
        &codex.locator,
        &codex_file_with_id("user-1", "acct-1", "same", "user-2"),
    );
    wait_for(&worker, "the source to become unresolved", |snapshot| {
        matches!(
            snapshot
                .sources
                .first()
                .and_then(|view| view.account.as_ref()),
            Some(AccountKey::Unresolved { .. })
        )
    });
}

#[test]
fn a_rejection_outlives_the_credential_disappearing_and_returning() {
    let io = Arc::new(FakeIo::default());
    let codex = source(Provider::Codex, "/home/u/.codex");
    let file = codex_file("user-1", "acct-1", "old");
    io.write(&codex.locator, &file);
    io.respond(
        codex_api::USAGE_URL,
        vec![Outcome::Status {
            status: 401,
            retry_after: RetryAfter::None,
        }],
    );
    let worker = start(&io);
    worker.set_sources(vec![codex.clone()]);
    worker.set_active(true);
    wait_for(&worker, "the rejection", |snapshot| {
        snapshot.sources.first().map(|view| &view.availability) == Some(&Availability::Rejected)
    });
    let requests = io.requests().len();
    io.files.lock().expect("files").remove(&codex.locator);
    wait_for(&worker, "the file to read as missing", |snapshot| {
        snapshot.sources.first().map(|view| &view.availability) == Some(&Availability::Missing)
    });
    io.write(&codex.locator, &file);
    wait_for(&worker, "the same token, still rejected", |snapshot| {
        snapshot.sources.first().map(|view| &view.availability) == Some(&Availability::Rejected)
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(io.requests().len(), requests);
}

#[test]
fn a_403_from_an_old_generation_leaves_the_account_health_alone() {
    check_generation_refusal(
        Outcome::Status {
            status: 403,
            retry_after: RetryAfter::None,
        },
        &Availability::Denied,
    );
}

#[test]
fn invalid_headers_leave_another_login_usable_without_account_backoff() {
    check_generation_refusal(
        Outcome::Refused(crate::transport::Refusal::InvalidHeaderValue),
        &Availability::Unsupported,
    );
}

fn check_generation_refusal(outcome: Outcome, expected: &Availability) {
    let io = Arc::new(FakeIo::default());
    let first = source(Provider::Codex, "/srv/codex-a");
    let second = source(Provider::Codex, "/srv/codex-b");
    io.write(&first.locator, &codex_file("user-1", "acct-1", "a"));
    io.write(&second.locator, &codex_file("user-1", "acct-1", "b"));
    io.respond(codex_api::USAGE_URL, vec![outcome, codex_usage(4)]);
    let worker = start(&io);
    worker.set_sources(vec![first, second]);
    worker.set_active(true);
    let snapshot = wait_for(&worker, "the other generation's measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    let account = &snapshot.accounts[0];
    assert!(matches!(account.usage, EndpointHealth::Ok));
    assert!(account.has_usable_credential);
    assert!(
        snapshot
            .sources
            .iter()
            .any(|view| view.availability == *expected)
    );
}

/// A double whose reads can be made slow, counting the reads it serves.
struct SlowIo {
    inner: FakeIo,
    delay_ms: std::sync::atomic::AtomicU64,
    reads: std::sync::atomic::AtomicUsize,
}

impl SlowIo {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: FakeIo::default(),
            delay_ms: std::sync::atomic::AtomicU64::new(0),
            reads: std::sync::atomic::AtomicUsize::new(0),
        })
    }
}

impl UsageIo for SlowIo {
    fn read(&self, locator: &SourceLocator, deadline: Instant) -> ReadResult {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let delay = self.delay_ms.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(delay));
        self.inner.read(locator, deadline)
    }
    fn fetch(&self, request: Request) -> Outcome {
        self.inner.fetch(request)
    }
}

#[test]
fn a_read_that_finishes_late_does_not_revive_the_old_credential() {
    let io = SlowIo::new();
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.inner
        .write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.inner.respond(codex_api::USAGE_URL, vec![codex_usage(1)]);
    let timing = Timing {
        read_deadline: Duration::from_millis(60),
        unreadable_grace: Duration::from_millis(300),
        poll_cadence: Duration::from_millis(50),
        ..fast_timing()
    };
    let shared: Arc<SlowIo> = Arc::clone(&io);
    let worker =
        UsageWorker::start_with(shared, None, timing, Box::new(|| {})).expect("worker starts");
    worker.set_sources(vec![codex]);
    worker.set_active(true);
    wait_for(&worker, "a first measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    // Every read from now on overruns its deadline.
    io.delay_ms.store(200, Ordering::SeqCst);
    wait_for(&worker, "a discarded late read", |snapshot| {
        matches!(
            snapshot.sources[0].availability,
            Availability::Unreadable {
                reason: ReadFailure::Stalled,
                ..
            }
        )
    });
    let requests = io.inner.requests().len();
    wait_for(&worker, "late completions keep the streak", |snapshot| {
        matches!(
            snapshot.sources[0].availability,
            Availability::Unreadable {
                persistent: true,
                ..
            }
        )
    });
    assert_eq!(
        io.inner.requests().len(),
        requests,
        "no request rides on a credential no read has confirmed"
    );
}

#[test]
fn the_failed_read_grace_ends_even_while_the_next_read_hangs() {
    let io = SlowIo::new();
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.inner
        .write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.inner.respond(codex_api::USAGE_URL, vec![codex_usage(1)]);
    let timing = Timing {
        unreadable_grace: Duration::from_millis(150),
        read_deadline: Duration::from_millis(300),
        ..fast_timing()
    };
    let shared: Arc<SlowIo> = Arc::clone(&io);
    let worker =
        UsageWorker::start_with(shared, None, timing, Box::new(|| {})).expect("worker starts");
    worker.set_sources(vec![codex.clone()]);
    worker.set_active(true);
    wait_for(&worker, "a first measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    // The first failure is a hang directly after success.
    io.delay_ms.store(60_000, Ordering::SeqCst);
    wait_for(
        &worker,
        "the binding to end without another read",
        |snapshot| snapshot.sources[0].account.is_none() && snapshot.accounts.is_empty(),
    );
    // Past the hung reader's deadline the source shows stalled, and still
    // persistently unreadable: the grace has passed.
    wait_for(&worker, "a persistent stall", |snapshot| {
        snapshot.sources[0].availability
            == Availability::Unreadable {
                reason: ReadFailure::Stalled,
                persistent: true,
            }
    });
}

#[test]
fn a_quick_off_and_on_still_rereads_credentials() {
    let io = SlowIo::new();
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.inner
        .write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.inner.respond(codex_api::USAGE_URL, vec![codex_usage(1)]);
    let timing = Timing {
        reread: Duration::from_secs(3600),
        poll_cadence: Duration::from_secs(3600),
        ..fast_timing()
    };
    let shared: Arc<SlowIo> = Arc::clone(&io);
    let worker =
        UsageWorker::start_with(shared, None, timing, Box::new(|| {})).expect("worker starts");
    worker.set_sources(vec![codex]);
    worker.set_active(true);
    wait_for(&worker, "a first measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    let reads = io.reads.load(Ordering::SeqCst);
    // Coalesced into one control read, but the activation still counts.
    worker.set_active(false);
    io.delay_ms.store(500, Ordering::SeqCst);
    let activation = worker.set_active(true);
    wait_for(&worker, "activation before reconciliation", |snapshot| {
        snapshot.activation == activation
            && snapshot.accounts.is_empty()
            && snapshot.sources.iter().all(|source| {
                source.account.is_none() && source.availability == Availability::NotYetRead
            })
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while io.reads.load(Ordering::SeqCst) == reads {
        assert!(Instant::now() < deadline, "the activation forced no read");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn an_idle_active_worker_does_not_spin() {
    struct CountingIo {
        inner: FakeIo,
        reads: std::sync::atomic::AtomicUsize,
    }
    impl UsageIo for CountingIo {
        fn read(&self, locator: &SourceLocator, deadline: Instant) -> ReadResult {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.read(locator, deadline)
        }
        fn fetch(&self, request: Request) -> Outcome {
            self.inner.fetch(request)
        }
    }
    let io = Arc::new(CountingIo {
        inner: FakeIo::default(),
        reads: std::sync::atomic::AtomicUsize::new(0),
    });
    let codex = source(Provider::Codex, "/home/u/.codex");
    io.inner
        .write(&codex.locator, &codex_file("user-1", "acct-1", "a"));
    io.inner.respond(codex_api::USAGE_URL, vec![codex_usage(1)]);
    let timing = Timing {
        reread: Duration::from_secs(3600),
        poll_cadence: Duration::from_secs(3600),
        idle_wake: Duration::from_secs(3600),
        ..fast_timing()
    };
    let shared: Arc<CountingIo> = Arc::clone(&io);
    let worker =
        UsageWorker::start_with(shared, None, timing, Box::new(|| {})).expect("worker starts");
    worker.set_sources(vec![codex]);
    worker.set_active(true);
    wait_for(&worker, "a measurement", |snapshot| {
        snapshot
            .accounts
            .iter()
            .any(|account| account.measurement.is_some())
    });
    // With nothing due for an hour the worker sleeps: one read, one request.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(io.reads.load(Ordering::SeqCst), 1);
    assert_eq!(io.inner.requests().len(), 1);
}

#[test]
fn throttled_profile_is_visible_before_the_account_is_known() {
    let io = Arc::new(FakeIo::default());
    let claude = source(Provider::Claude, "/home/u/.claude");
    io.write(&claude.locator, &claude_file("example"));
    io.respond(
        claude_api::PROFILE_URL,
        vec![Outcome::Status {
            status: 429,
            retry_after: RetryAfter::None,
        }],
    );
    let worker = start(&io);
    worker.set_sources(vec![claude.clone()]);
    worker.set_active(true);
    let snapshot = wait_for(&worker, "throttled profile", |snapshot| {
        snapshot
            .sources
            .iter()
            .any(|source| matches!(source.identity_health, Some(EndpointHealth::Throttled)))
    });
    assert!(snapshot.accounts.is_empty());
    assert_eq!(io.requests().len(), 1);

    io.files.lock().expect("files").remove(&claude.locator);
    wait_for(&worker, "the login to disappear", |snapshot| {
        snapshot.accounts.is_empty()
            && matches!(snapshot.sources[0].availability, Availability::Missing)
    });
    io.write(&claude.locator, &claude_file("example"));
    wait_for(&worker, "the returning login", |snapshot| {
        matches!(
            snapshot.sources[0].identity_health,
            Some(EndpointHealth::Throttled)
        )
    });
    assert_eq!(
        io.requests()
            .iter()
            .filter(|request| request.url == claude_api::PROFILE_URL)
            .count(),
        1
    );
}

#[test]
fn claude_zero_expiry_and_missing_profile_access_never_poll() {
    let io = Arc::new(FakeIo::default());
    let claude = source(Provider::Claude, "/home/u/.claude");
    io.write(
        &claude.locator,
        br#"{"claudeAiOauth":{"accessToken":"test","expiresAt":0}}"#,
    );
    let worker = start(&io);
    worker.set_sources(vec![claude.clone()]);
    worker.set_active(true);
    let check = |expected| {
        wait_for(&worker, "login problem", |snapshot| {
            snapshot
                .sources
                .first()
                .is_some_and(|s| s.availability == expected)
        });
        assert!(io.requests().is_empty());
    };
    check(Availability::Expired);
    io.write(
        &claude.locator,
        br#"{"claudeAiOauth":{"accessToken":"test","expiresAt":0,"scopes":["user:inference"]}}"#,
    );
    check(Availability::MissingProfileScope);
}

#[test]
fn saved_claude_retries_temporary_usage_throttling() {
    let io = Arc::new(FakeIo::default());
    let claude = source(Provider::Claude, "/home/u/.claude");
    io.write(&claude.locator, &claude_file("fixture"));
    io.respond(
        claude_api::PROFILE_URL,
        vec![Outcome::Success(serde_json::json!({
            "account":{"uuid":"acc"},"organization":{"uuid":"org"}
        }))],
    );
    io.respond(
        claude_api::USAGE_URL,
        vec![
            Outcome::Status {
                status: 429,
                retry_after: RetryAfter::None,
            },
            Outcome::Success(serde_json::json!({"seven_day":{"utilization":92}})),
        ],
    );
    let mut timing = fast_timing();
    timing.throttle_ladder.fill(Duration::from_millis(50));
    let worker = UsageWorker::start_with(Arc::<FakeIo>::clone(&io), None, timing, Box::new(|| {}))
        .expect("start");
    worker.set_sources(vec![claude]);
    worker.set_active(true);
    let snapshot = wait_for(&worker, "retry", |s| {
        s.accounts.iter().any(|a| a.measurement.is_some())
    });
    let Some(sample) = &snapshot.accounts[0].measurement else {
        panic!("Claude sample")
    };
    assert_eq!(sample.limits[0].used_percent, Some(92.0));
    assert!(
        io.requests()
            .iter()
            .filter(|r| r.url == claude_api::USAGE_URL)
            .count()
            >= 2
    );
}

#[test]
fn external_claude_never_polls_and_has_no_fleet_identity() {
    let io = Arc::new(FakeIo {
        external: true,
        ..FakeIo::default()
    });
    let worker = start(&io);
    worker.set_sources(vec![source(Provider::Claude, "/home/u/.claude")]);
    worker.set_active(true);
    let snapshot = wait_for(&worker, "external token", |s| {
        s.accounts
            .iter()
            .any(|a| a.identity_problem == Some(IdentityProblem::ExternalToken))
    });
    assert_eq!(snapshot.accounts.len(), 1);
    assert!(snapshot.accounts[0].key.fingerprint().is_none());
    assert!(io.requests().is_empty());
}

fn isolated_scheduler() -> Worker {
    let (events, _receiver) = mpsc::channel();
    Worker::new(
        Arc::new(FakeIo::default()),
        fast_timing(),
        events,
        Arc::new(ControlShared {
            control: Mutex::new(Control::default()),
            signalled: AtomicBool::new(false),
        }),
        Arc::new(Mutex::new(Arc::new(UsageSnapshot::default()))),
        Box::new(|| {}),
        1,
        None,
        mpsc::channel().0,
    )
}

#[test]
fn profile_refresh_rebinds_the_login_and_schedules_the_new_account() {
    let mut worker = isolated_scheduler();
    let now = worker.last_tick;
    let wall = SystemTime::UNIX_EPOCH;
    let generation = Generation::external_claude(b"fixture");
    let account = |org: &str| AccountKey::Claude {
        account_uuid: "user".into(),
        organization_uuid: org.into(),
    };
    worker.generations.insert(
        generation,
        GenerationState {
            provider: Provider::Claude,
            identity: Identity::Known(account("old")),
            identity_health: EndpointHealth::Pending,
        },
    );
    worker.succeeded(
        &Job::Profile(account("old")),
        generation,
        &serde_json::json!({"account":{"uuid":"user"},"organization":{"uuid":"new"}}),
        wall,
        now,
        wall,
    );
    let new = account("new");
    assert_eq!(
        worker.generations[&generation].identity,
        Identity::Known(new.clone())
    );
    assert!(worker.accounts[&new].measurement.is_none());
    assert_eq!(
        worker.gate(&GateKey::Profile(new)).and_then(Gate::due_at),
        Some(now + worker.timing.profile_refresh)
    );
}

#[test]
fn stopping_waits_for_the_remembered_sources_writer() {
    let scratch = shepr_test_support::ScratchDir::new("usage-writer-end");
    let mut worker = UsageWorker::start_with(
        Arc::new(FakeIo::default()),
        Some(scratch.join("usage-sources.json")),
        fast_timing(),
        Box::new(|| {}),
    )
    .expect("worker");
    let writer = worker
        .writer_end
        .as_ref()
        .expect("a wait")
        .recv_timeout(Duration::ZERO);
    assert_eq!(writer, Err(mpsc::RecvTimeoutError::Timeout));
    let end = worker.stop().expect("first stop");
    assert!(end.wait(Duration::from_secs(30)));
    assert!(worker.stop().is_none());
}

#[test]
fn a_remembered_directory_survives_one_missing_read() {
    let mut worker = isolated_scheduler();
    let now = worker.last_tick;
    let locator = source(Provider::Codex, "/srv/login").locator;
    worker.registry_loaded(Ok(vec![locator.clone()]));
    for attempt in 1..=2 {
        let state = worker.sources.get_mut(&locator).expect("remembered");
        let incarnation = state.incarnation;
        state.reading = Some(ReadAttempt {
            id: attempt,
            started: now,
            epoch: worker.epoch,
        });
        worker.read_done(&locator, incarnation, attempt, ReadResult::Missing, now);
        assert_eq!(worker.remembered.contains(&locator), attempt == 1);
        worker.active_time += worker.timing.unreadable_grace;
    }
    assert!(!worker.sources.contains_key(&locator));
}

#[test]
fn exhausted_slots_age_without_a_first_binding() {
    let mut worker = isolated_scheduler();
    let now = worker.last_tick;
    let wall = SystemTime::now();
    let codex = source(Provider::Codex, "/home/u/.codex");
    worker.discovered = vec![codex.clone()];
    worker.apply_sources();
    worker.active = true;
    worker.readers = MAX_CREDENTIAL_READERS;
    worker.start_reads(now);
    worker.active_time += worker.timing.unreadable_grace;
    worker.start_reads(now);
    let source = &worker.sources[&codex.locator];
    assert_eq!(
        worker.availability(source, now, wall),
        Availability::Unreadable {
            reason: ReadFailure::ReadersExhausted,
            persistent: true,
        }
    );
    assert_eq!(worker.readers, MAX_CREDENTIAL_READERS);
}

#[test]
fn codex_retry_survives_a_binding_change_before_or_after_completion() {
    for changed_in_flight in [false, true] {
        let mut worker = isolated_scheduler();
        let now = worker.last_tick;
        let wall = SystemTime::now();
        let generation = Generation::external_claude(b"same");
        let old = AccountKey::Unresolved {
            provider: Provider::Codex,
            generation,
        };
        let new = AccountKey::Codex {
            principal: "user".into(),
            account_id: "account".into(),
        };
        worker.generations.insert(
            generation,
            GenerationState {
                provider: Provider::Codex,
                identity: Identity::Known(if changed_in_flight {
                    new.clone()
                } else {
                    old.clone()
                }),
                identity_health: EndpointHealth::Pending,
            },
        );
        worker.pending.insert(
            1,
            Pending {
                host: Host::ChatGpt,
                job: Job::Usage(old.clone()),
                generation,
            },
        );
        worker.fetch_done(
            1,
            Outcome::Status {
                status: 429,
                retry_after: RetryAfter::None,
            },
            wall,
            now,
            wall,
        );
        let due = worker.gate(&GateKey::Usage(old)).and_then(Gate::due_at);
        assert_eq!(due, Some(now + worker.timing.throttle_ladder[0]));
        assert_eq!(worker.usage_due(&new, generation), due);
        assert!(!worker.accounts.contains_key(&new));
    }
}

#[test]
fn detached_measurements_expire_independently_of_schedules_and_refusals() {
    let mut worker = isolated_scheduler();
    let now = worker.last_tick;
    let wall = SystemTime::now();
    let Outcome::Success(body) = codex_usage(7) else {
        panic!("expected a measurement");
    };
    let mut held = BTreeSet::new();
    for index in 0..=MAX_GATES {
        let generation = Generation::external_claude(&index.to_le_bytes());
        held.insert(generation);
        worker.rejected.insert(generation, &held);
        let key = AccountKey::Unresolved {
            provider: Provider::Codex,
            generation,
        };
        worker.succeeded(&Job::Usage(key), generation, &body, wall, now, wall);
    }
    assert_eq!(worker.rejected.entries.len(), held.len());
    worker.collect_garbage();
    assert_eq!(worker.rejected.entries.len(), MAX_TOMBSTONES);
    assert_eq!(worker.accounts.len(), MAX_REMEMBERED_SOURCES);
    assert!(worker.build_snapshot(now, wall).accounts.is_empty());
    worker.prune_gates(now);
    assert!(worker.gates_exhausted);
    worker.last_tick += worker.timing.poll_cadence;
    worker.collect_garbage();
    worker.prune_gates(worker.last_tick);
    assert!(worker.accounts.is_empty());
    assert!(worker.gates.is_empty());
    assert!(!worker.gates_exhausted);
}

#[test]
fn scheduler_unwind_marks_the_handle_dead_and_wakes_the_consumer() {
    let (send, notifications) = mpsc::channel();
    let worker = UsageWorker::start_with(
        Arc::new(FakeIo::default()),
        None,
        fast_timing(),
        Box::new(move || {
            send.send(()).expect("wake");
            if !std::thread::panicking() {
                panic!("publication failed");
            }
        }),
    )
    .expect("worker");
    worker.set_active(true);
    notifications
        .recv_timeout(Duration::from_secs(5))
        .expect("publish");
    notifications
        .recv_timeout(Duration::from_secs(5))
        .expect("exit");
    assert!(!worker.running());
}
