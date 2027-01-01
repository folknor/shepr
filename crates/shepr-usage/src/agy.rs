//! agy owns Google OAuth. Isolate file renewals, and let agy alone use
//! the desktop login through a noninteractive Secret Service connection.
//!
//! Never contact Google with agy's login, for usage or anything else: its
//! agents are used only through agy or their ACP. Never write a renewal back,
//! copy a rotating refresh grant, read the keyring or start a login. Without a
//! usable login the query is skipped.
mod desktop;
use crate::limits::{
    AGY_CHILD_SLOTS, AGY_LOG_BYTES, AGY_PROBE_TIMEOUT, AGY_STDERR_BYTES, AGY_STDOUT_BYTES,
    MAX_CREDENTIAL_FILE_BYTES, USAGE_POLL_CADENCE,
};
use crate::secret::SecretBuffer;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, Overflow, PreparedChild, StreamReport, StreamSpec, Streams, SupervisedRun,
    run_supervised,
};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const DIRECTORY: &str = ".gemini/antigravity-cli";
const LEGACY: &str = "antigravity-oauth-token";
const UNIFIED: &str = "antigravity-oauth-token-unified";
const MARKER: &str = "antigravity-oauth-token-unified-session";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Locked,
    Unreachable,
    SignIn,
    Update,
    Admin,
    Failed,
    Timeout,
    Changed,
    Install,
}

pub struct Sample {
    pub identity: Option<[u8; 32]>,
    pub at: SystemTime,
    pub buckets: Vec<Bucket>,
}

pub struct Bucket {
    pub family: Family,
    pub remaining: Option<f64>,
    pub seconds: Option<u64>,
    pub reset: Option<SystemTime>,
}

pub enum Family {
    Gemini,
    ThirdParty,
    Other,
}

#[derive(Deserialize)]
struct Output {
    status: String,
    command: Command,
}
#[derive(Deserialize)]
struct Command {
    name: String,
    data: Data,
}
#[derive(Deserialize)]
struct Data {
    groups: Vec<Group>,
}
#[derive(Deserialize)]
struct Group {
    name: Option<String>,
    description: Option<serde_json::Value>,
    #[serde(default)]
    buckets: Vec<Quota>,
}
#[derive(Deserialize)]
struct Quota {
    #[serde(default)]
    id: String,
    window: Option<String>,
    remaining_fraction: Option<f64>,
    reset_time: Option<String>,
}

fn decode(bytes: &[u8]) -> Result<Vec<Bucket>, Problem> {
    let output: Output = serde_json::from_slice(bytes).map_err(|_| Problem::Failed)?;
    if output.status != "SUCCESS" || output.command.name != "usage" {
        return Err(Problem::Failed);
    }
    let mut buckets = Vec::new();
    let mut managed = false;
    for group in output.command.data.groups {
        managed |= group
            .description
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| {
                s.to_ascii_lowercase()
                    .contains("contact your administrator for usage details")
            });
        let name = group.name.unwrap_or_default().to_ascii_lowercase();
        for quota in group.buckets {
            let family = match name.trim() {
                "gemini" | "gemini models" => Family::Gemini,
                "claude and gpt" | "claude and gpt models" => Family::ThirdParty,
                "" if quota.id.starts_with("gemini-") => Family::Gemini,
                "" if quota.id.starts_with("3p-") => Family::ThirdParty,
                _ => Family::Other,
            };
            buckets.push(Bucket {
                family,
                remaining: quota
                    .remaining_fraction
                    .filter(|left| (0.0..=1.0).contains(left))
                    .map(|left| left * 100.0),
                seconds: match quota.window.as_deref() {
                    Some("5h") => Some(18000),
                    Some("weekly") => Some(604800),
                    _ => None,
                },
                reset: quota
                    .reset_time
                    .as_deref()
                    .and_then(crate::time::parse_rfc3339)
                    .filter(|t| *t > UNIX_EPOCH),
            });
        }
    }
    if buckets.is_empty() {
        return Err(if managed {
            Problem::Admin
        } else {
            Problem::Failed
        });
    }
    Ok(buckets)
}

fn identity(log: &[u8]) -> Option<[u8; 32]> {
    let mut emails = std::str::from_utf8(log).ok()?.lines().filter_map(|line| {
        let (_, tail) = line.split_once("server_oauth.go:")?;
        let (line_no, tail) = tail.split_once("] applyAuthResult: email=")?;
        line_no.parse::<u32>().ok()?;
        Some(tail.split_once(", authMethod=")?.0.trim())
    });
    let email = emails.next()?;
    if !email.contains('@') || email.contains(char::is_whitespace) || emails.any(|e| e != email) {
        return None;
    }
    Some(
        Sha256::new()
            .chain_update(b"shepr-agy-v1")
            .chain_update(email)
            .finalize()
            .into(),
    )
}

// The desktop proxy's socket is `agy/<number>/bus` in the runtime directory.
// With at most two digits it is no longer than the server's own `shepr.sock`
// there, whose length the launch checks against the Unix socket limit. Only a
// server on an overridden socket skips that check of the runtime directory.
const PROBES: &str = "agy";
// limits-exempt: two digits, by the path format above.
const MAX_PROBE_ID: u8 = 99;

// Serialize reservation and recovery on the runtime directory. A live
// invocation keeps its own directory locked through child teardown.
struct Home {
    path: PathBuf,
    _lease: fs::File,
}

impl Home {
    fn reserve(runtime: &Path) -> io::Result<Self> {
        let owner = fs::File::open(runtime)?;
        owner.try_lock()?;
        let root = runtime.join(PROBES);
        shepr_platform::create_private_directory_all(&root)?;
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Ok(directory) = fs::File::open(entry.path())
                && directory.try_lock().is_ok()
                && let Err(error) = fs::remove_dir_all(entry.path())
            {
                // The next free number is used instead.
                cleanup_failed(&error);
            }
        }
        for id in 0..=MAX_PROBE_ID {
            let path = root.join(id.to_string());
            match fs::create_dir(&path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                result => result?,
            }
            let lease = fs::File::open(&path)?;
            lease.try_lock()?;
            return Ok(Self {
                path,
                _lease: lease,
            });
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.path) {
            cleanup_failed(&error);
        }
    }
}

fn cleanup_failed(error: &io::Error) {
    shepr_platform::structured_log!(
        WARN,
        event = usage.agy_cleanup,
        outcome = Error,
        error = %error,
        "could not remove disposable agy home"
    );
}

fn read(file: &Path, limit: u64) -> io::Result<SecretBuffer> {
    crate::reader::read_owned(file, limit).map_err(|reason| match reason {
        crate::model::ReadFailure::Io(kind) => kind.into(),
        _ => io::ErrorKind::InvalidData.into(),
    })
}

pub struct Probe {
    pub home: PathBuf,
    pub runtime: PathBuf,
    pub path: OsString,
    pub unified: bool,
    /// Development fixtures only: a stray development setting must never
    /// spend a real login, so only a synthetic login file is ever queried.
    pub synthetic_only: bool,
}

struct FileLogin {
    name: &'static str,
    bytes: SecretBuffer,
}

impl FileLogin {
    fn key(&self) -> [u8; 32] {
        Sha256::new()
            .chain_update(self.name)
            .chain_update(&self.bytes.0)
            .finalize()
            .into()
    }
}

struct Cache {
    file: Option<[u8; 32]>,
    due: Instant,
}

impl Probe {
    fn login(&self) -> io::Result<Option<FileLogin>> {
        let dir = self.home.join(DIRECTORY);
        let name = if self.unified && dir.join(MARKER).try_exists()? {
            UNIFIED
        } else {
            LEGACY
        };
        match read(&dir.join(name), MAX_CREDENTIAL_FILE_BYTES) {
            Ok(bytes) => Ok(Some(FileLogin { name, bytes })),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn run(&self, file: Option<&FileLogin>, deadline: Instant) -> Result<Sample, Problem> {
        static BUDGET: ChildBudget = ChildBudget::new("agy-usage", AGY_CHILD_SLOTS);
        if self.synthetic_only && !file.is_some_and(|login| login.bytes.0.starts_with(b"fixture")) {
            return Err(Problem::SignIn);
        }
        let home = Home::reserve(&self.runtime).map_err(|_| Problem::Failed)?;
        let dir = home.path.join(DIRECTORY);
        let log = home.path.join("usage.log");
        let mut command = shepr_platform::child_command("agy", &home.path);
        command
            .env_clear()
            .env("PATH", &self.path)
            .env("TMPDIR", &home.path)
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .arg("--log-file")
            .arg(&log)
            .args(["usage", "--json"]);
        let mut proxy = if let Some(FileLogin { name, bytes }) = file {
            let setup = || -> io::Result<()> {
                shepr_platform::create_private_directory_all(&dir)?;
                shepr_platform::create_private_file(&dir.join(name))?.write_all(&bytes.0)?;
                if *name == UNIFIED {
                    shepr_platform::create_private_file(&dir.join(MARKER))?;
                }
                Ok(())
            };
            setup().map_err(|_| Problem::Failed)?;
            command
                .env("HOME", &home.path)
                .env("USERPROFILE", &home.path)
                .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
                .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
                .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0")
                .env("AGY_UNIFIED_LOGIN", if self.unified { "1" } else { "0" });
            None
        } else {
            if !std::env::split_paths(&self.path).any(|dir| {
                dir.is_absolute()
                    && shepr_platform::classify_executable(&dir.join("agy"))
                        == shepr_platform::ExecutableStatus::Executable
            }) {
                return Err(Problem::Install);
            }
            Some(self.desktop(&home.path, &mut command, deadline)?)
        };
        let run = SupervisedRun {
            budget: &BUDGET,
            deadline,
            streams: Streams {
                stdout: Some(StreamSpec {
                    cap: AGY_STDOUT_BYTES,
                    overflow: Overflow::Terminate,
                }),
                stderr: Some(StreamSpec {
                    cap: AGY_STDERR_BYTES,
                    overflow: Overflow::Discard,
                }),
                extra: Vec::new(),
            },
        };
        let report = run_supervised(run, move |_| PreparedChild {
            command,
            stdin: None,
        });
        let status = match report.end {
            ChildEnd::Exited(status) => status,
            ChildEnd::Spawn(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Problem::Install);
            }
            ChildEnd::TimedOut => return Err(Problem::Timeout),
            _ => return Err(Problem::Failed),
        };
        if !status.success() {
            let stderr = report
                .streams
                .stderr
                .as_ref()
                .and_then(StreamReport::prefix)
                .unwrap_or_default();
            let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
            if let Some(proxy) = &mut proxy {
                if !proxy.running() {
                    return Err(Problem::Unreachable);
                }
                self.unlocked(deadline)?;
            }
            return Err(
                if text.contains("keyring is locked") || text.contains("collection is locked") {
                    Problem::Locked
                } else if text.contains("please sign in") {
                    Problem::SignIn
                } else if text.contains("unexpected argument \"usage\"")
                    || text.contains("unknown command \"usage\"")
                {
                    Problem::Update
                } else {
                    Problem::Failed
                },
            );
        }
        let stdout = report.streams.complete_stdout().ok_or(Problem::Failed)?;
        let buckets = decode(stdout)?;
        let log = read(&log, AGY_LOG_BYTES).ok();
        Ok(Sample {
            identity: log.as_ref().and_then(|b| identity(&b.0)),
            buckets,
            at: SystemTime::now(),
        })
    }

    // Drop a switched file's figures promptly, but never launch another
    // query before the cadence expires. Desktop switches are observable
    // only through the next agy invocation and its own fresh log.
    fn validate(&self, cache: &mut Option<Cache>) -> io::Result<Option<Result<Sample, Problem>>> {
        let deadline = Instant::now() + AGY_PROBE_TIMEOUT;
        let file = self.login()?;
        let key = file.as_ref().map(FileLogin::key);
        if let Some(previous) = cache
            && Instant::now() < previous.due
        {
            if previous.file != key {
                previous.file = key;
                return Ok(Some(Err(Problem::Changed)));
            }
            return Ok(None);
        }
        let result = self.run(file.as_ref(), deadline);
        if let Err(problem @ (Problem::Locked | Problem::Unreachable | Problem::Failed)) = result {
            shepr_platform::structured_log!(
                WARN,
                event = usage.agy_probe,
                outcome = Error,
                error = ?problem,
                "agy limits unavailable"
            );
        }
        *cache = Some(Cache {
            file: key,
            due: Instant::now() + USAGE_POLL_CADENCE,
        });
        Ok(Some(match self.login() {
            Ok(now) if now.as_ref().map(FileLogin::key) == key => result,
            Ok(_) => Err(Problem::Changed),
            Err(_) => Err(Problem::Failed),
        }))
    }

    pub fn start(self) -> io::Result<Worker> {
        let (wake, ticks) = mpsc::sync_channel(1);
        let (send, results) = mpsc::channel();
        let activation = Arc::new(AtomicU64::new(1));
        let current = Arc::clone(&activation);
        std::thread::Builder::new()
            .name("agy-usage".into())
            .spawn(move || {
                let mut cache = None;
                let mut validated = Err(Problem::Changed);
                let mut checked_epoch = 0;
                while ticks.recv().is_ok() {
                    // Coalesce a queued wake with the latest attachment.
                    let epoch = current.load(Ordering::Acquire);
                    if epoch % 2 == 0 {
                        // Settle the wake, or the next attachment would wait on it.
                        if send.send((epoch, Err(Problem::Changed))).is_err() {
                            break;
                        }
                        continue;
                    }
                    if epoch != checked_epoch {
                        // Desktop identity cannot be checked without running agy.
                        if cache
                            .as_ref()
                            .is_some_and(|entry: &Cache| entry.file.is_none())
                        {
                            validated = Err(Problem::Changed);
                        }
                        checked_epoch = epoch;
                    }
                    let result = match self.validate(&mut cache) {
                        // A failed login check leaves the previous sample available
                        // for validation on the next tick, without another query.
                        Err(_) => Err(Problem::Failed),
                        Ok(Some(result)) => {
                            validated = result.map(Arc::new);
                            validated.clone()
                        }
                        Ok(None) => validated.clone(),
                    };
                    if send.send((epoch, result)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Worker {
            activation,
            wake,
            results,
            next_check: None,
            pending: None,
            latest: Err(Problem::Changed),
        })
    }
}

type Reading = Result<Arc<Sample>, Problem>;

pub struct Worker {
    activation: Arc<AtomicU64>,
    wake: mpsc::SyncSender<()>,
    results: mpsc::Receiver<(u64, Reading)>,
    // Snapshot notifications and reset polls can arrive between checks.
    next_check: Option<Instant>,
    // A blocked filesystem or proxy teardown keeps the only worker slot.
    pending: Option<Instant>,
    latest: Reading,
}

impl Worker {
    pub fn set_active(&mut self, active: bool) {
        let epoch = self.activation.load(Ordering::Relaxed);
        if active != (epoch % 2 == 1) {
            self.activation.store(epoch + 1, Ordering::Release);
            self.latest = Err(Problem::Changed);
            self.next_check = None;
        }
    }

    pub fn tick(&mut self) -> Result<&Sample, Problem> {
        let epoch = self.activation.load(Ordering::Acquire);
        while let Ok((generation, result)) = self.results.try_recv() {
            self.pending = None;
            if generation == epoch {
                self.latest = result;
            }
        }
        if epoch % 2 == 1 {
            if let Some(start) = self.pending {
                if start.elapsed() >= AGY_PROBE_TIMEOUT {
                    return Err(Problem::Timeout);
                }
            } else if self.next_check.is_none_or(|at| Instant::now() >= at) {
                self.wake.try_send(()).map_err(|_| Problem::Failed)?;
                let now = Instant::now();
                self.pending = Some(now);
                self.next_check = Some(now + crate::limits::AGY_CHECK_INTERVAL);
            }
        }
        self.latest.as_deref().map_err(|e| *e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::fixture::{Step, stand_in};
    use shepr_test_support::{IsolatedEnv, ScratchDir};

    impl Probe {
        fn poll(&self, cache: &mut Option<Cache>) -> Option<Result<Sample, Problem>> {
            self.validate(cache).unwrap_or(Some(Err(Problem::Failed)))
        }
    }

    #[test]
    fn fixture_mode_never_queries_a_real_login() {
        let env = IsolatedEnv::new();
        let scratch = ScratchDir::new("agy-synthetic");
        let mut probe = desktop_probe(&env, &scratch);
        probe.synthetic_only = true;
        let deadline = Instant::now();
        assert_eq!(probe.run(None, deadline).err(), Some(Problem::SignIn));
        let real = FileLogin {
            name: LEGACY,
            bytes: SecretBuffer(b"real".to_vec()),
        };
        assert_eq!(
            probe.run(Some(&real), deadline).err(),
            Some(Problem::SignIn)
        );
    }

    #[test]
    fn recovery_skips_live_homes_and_discards_interrupted_ones() {
        let scratch = ScratchDir::new("agy-recovery");
        let live = Home::reserve(&scratch).expect("live");
        let log = live.path.join("usage.log");
        fs::File::create(&log)
            .and_then(|file| file.set_len(AGY_LOG_BYTES + 1))
            .expect("oversized");
        assert!(read(&log, AGY_LOG_BYTES).is_err());
        let stale = scratch.join(PROBES).join("interrupted");
        fs::create_dir(&stale).expect("interrupted");
        let next = Home::reserve(&scratch).expect("restart");
        assert!(live.path.try_exists().expect("stat live"));
        assert_ne!(next.path, live.path);
        assert!(!stale.try_exists().expect("stat stale"));
    }

    #[test]
    fn the_proxy_socket_fits_wherever_the_server_socket_does() {
        let proxy = format!("{PROBES}/{MAX_PROBE_ID}/{}", desktop::SOCKET);
        assert!(proxy.len() <= "shepr.sock".len(), "{proxy}");
    }

    #[test]
    fn detach_discards_completed_and_pending_checks() {
        let (wake, ticks) = mpsc::sync_channel(1);
        let (send, results) = mpsc::channel();
        let mut worker = Worker {
            activation: Arc::new(AtomicU64::new(1)),
            wake,
            results,
            next_check: None,
            pending: None,
            latest: Err(Problem::Locked),
        };
        assert_eq!(worker.tick().err(), Some(Problem::Locked));
        ticks.recv().expect("queued");
        send.send((1, Err(Problem::Locked))).expect("completion");
        assert_eq!(worker.tick().err(), Some(Problem::Locked));
        assert!(ticks.try_recv().is_err());
        worker.pending = Some(Instant::now() - AGY_PROBE_TIMEOUT);
        assert_eq!(worker.tick().err(), Some(Problem::Timeout));
        worker.set_active(false);
        let old = 1;
        assert_ne!(old, worker.activation.load(Ordering::Acquire));
        send.send((old, Err(Problem::Install)))
            .expect("late completion");
        worker.set_active(true);
        assert_eq!(worker.tick().err(), Some(Problem::Changed));
        ticks.recv().expect("new check");
        assert_eq!(worker.activation.load(Ordering::Acquire), 3);
    }

    #[test]
    fn quota_families_and_managed_accounts() {
        let rows=decode(br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"buckets":[{"id":"gemini-a","window":"5h","remaining_fraction":1.2,"reset_time":"1970-01-01T00:00:00Z"}]},
            {"buckets":[{"id":"3p-a","window":"weekly","remaining_fraction":0.25,"reset_time":"2030-01-01T00:00:00Z"},
                {"remaining_fraction":-0.1},{"reset_time":"2030-01-01T00:00:00Z"}]}
        ]}}}"#).expect("quota");
        assert_eq!(rows[0].remaining, None);
        assert_eq!(rows[1].remaining, Some(25.0));
        assert_eq!(rows[2].remaining, None);
        assert_eq!(rows[3].remaining, None);
        assert!(rows[3].reset.is_some());
        assert!(matches!(rows[0].family, Family::Gemini));
        assert!(rows[0].reset.is_none());
        assert_eq!(rows[0].seconds, Some(18000));
        assert!(matches!(rows[1].family, Family::ThirdParty));
        assert!(rows[1].reset.is_some());
        assert_eq!(rows[1].seconds, Some(604800));
        assert!(matches!(
            decode(
                br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"description":"Contact your administrator for usage details","buckets":[]}
        ]}}}"#
            ),
            Err(Problem::Admin)
        ));
    }

    #[test]
    fn agy_discards_private_writes_and_rechecks_login_selection() {
        let env = IsolatedEnv::new();
        let scratch = ScratchDir::new("agy");
        let probe = Probe {
            home: env.home(),
            runtime: scratch.to_path_buf(),
            path: env.home().into_os_string(),
            unified: true,
            synthetic_only: false,
        };
        let dir = env.home().join(DIRECTORY);
        fs::create_dir_all(&dir).expect("profile");
        fs::write(dir.join(LEGACY), "unused").expect("legacy");
        fs::write(dir.join(MARKER), "").expect("select");
        let original = r#"{"id_token_email":"test@example.org"}"#;
        fs::write(dir.join(UNIFIED), original).expect("unified");
        let _cli = stand_in(&env.home(), "agy", &[
            Step::Print(r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"buckets":[{"id":"gemini-test","remaining_fraction":0.5}]}]}}}"#.into()),
            Step::To(Path::new(DIRECTORY).join(UNIFIED)),
            Step::Print("renewed".into()),
        ]);
        let mut cache = None;
        let sample = probe.poll(&mut cache).expect("poll").expect("sample");
        assert!(sample.identity.is_none());
        assert_eq!(
            fs::read_to_string(dir.join(UNIFIED)).expect("source"),
            original
        );
        assert!(probe.poll(&mut cache).is_none());
        let saved = dir.join("saved-login");
        fs::rename(dir.join(UNIFIED), &saved).expect("hold login");
        fs::create_dir(dir.join(UNIFIED)).expect("unreadable login");
        assert!(probe.validate(&mut cache).is_err());
        fs::remove_dir(dir.join(UNIFIED)).expect("remove obstruction");
        fs::rename(saved, dir.join(UNIFIED)).expect("restore login");
        assert!(matches!(probe.validate(&mut cache), Ok(None)));
        fs::remove_file(dir.join(MARKER)).expect("switch");
        assert!(matches!(
            probe.poll(&mut cache),
            Some(Err(Problem::Changed))
        ));
        cache.as_mut().expect("poll time").due = Instant::now();
        let changed = probe.poll(&mut cache).expect("new poll").expect("legacy");
        assert!(changed.identity.is_none());
        assert_eq!(
            fs::read_to_string(dir.join(LEGACY)).expect("legacy"),
            "unused"
        );
        let probes = scratch.join(PROBES);
        assert_eq!(fs::read_dir(probes).expect("runtime").count(), 0);
    }

    fn desktop_probe(env: &IsolatedEnv, scratch: &ScratchDir) -> Probe {
        Probe {
            home: env.home(),
            runtime: scratch.to_path_buf(),
            path: env.home().into_os_string(),
            unified: true,
            synthetic_only: false,
        }
    }

    fn unlocked(home: &Path) {
        let _bus = stand_in(home, "busctl", &[Step::Print("b false\n".into())]);
        let _proxy = stand_in(
            home,
            "xdg-dbus-proxy",
            &[
                Step::Print("1".into()),
                Step::Sleep(std::time::Duration::from_secs(5)),
            ],
        );
    }

    #[test]
    fn desktop_uses_real_home_and_fresh_log_only() {
        let env = IsolatedEnv::new();
        let scratch = ScratchDir::new("agy-desktop");
        let probe = desktop_probe(&env, &scratch);
        unlocked(&probe.home);
        let marker = |name: &str| {
            format!(
                "server_oauth.go:91] applyAuthResult: email={name}@example.org, authMethod=test\n"
            )
        };
        let first = marker("one");
        let second = marker("two");
        assert!(identity(format!("{first}{second}").as_bytes()).is_none());
        let log = probe.home.join("auth");
        let vars = probe.home.join("env");
        let _cli = stand_in(&probe.home, "agy", &[
            Step::Print(r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"a","window":"weekly","remaining_fraction":1},{"id":"b","window":"5h","remaining_fraction":1}]},{"name":"Claude and GPT models","buckets":[{"id":"c","window":"weekly","remaining_fraction":1},{"id":"d","window":"5h","remaining_fraction":1}]}]}}}"#.into()),
            Step::To("usage.log".into()), Step::PrintFile(log.clone()),
            Step::To(vars.clone()), Step::PrintEnv("HOME".into()),
            Step::PrintEnv("SSH_CONNECTION".into()), Step::PrintEnv("SSH_CLIENT".into()),
            Step::PrintEnv("SSH_TTY".into()), Step::PrintEnv("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into()),
            Step::PrintEnv("AGY_UNIFIED_LOGIN".into()), Step::PrintEnv("DBUS_SESSION_BUS_ADDRESS".into()),
        ]);
        let mut cache = None;
        for line in [first, second, String::new()] {
            fs::write(&log, &line).expect("login");
            let sample = probe.poll(&mut cache).expect("poll").expect("sample");
            assert_eq!(sample.identity, identity(line.as_bytes()));
            assert_eq!(sample.identity.is_some(), !line.is_empty());
            assert_eq!(sample.buckets.len(), 4);
            assert!(sample.buckets.iter().all(|b| b.reset.is_none()));
            assert!(probe.poll(&mut cache).is_none());
            cache.as_mut().expect("cadence").due = Instant::now();
        }
        let values = fs::read_to_string(vars).expect("environment");
        assert!(values.starts_with(&format!(
            "{}\n\n\n\n\n\nunix:path={}/",
            probe.home.display(),
            probe.runtime.display()
        )));
        let probes = scratch.join(PROBES);
        assert_eq!(fs::read_dir(probes).expect("runtime").count(), 0);
    }

    #[test]
    fn desktop_requires_a_reachable_unlocked_bus_before_reporting_sign_out() {
        let env = IsolatedEnv::new();
        let scratch = ScratchDir::new("agy-errors");
        let probe = desktop_probe(&env, &scratch);
        let problem = || probe.poll(&mut None).expect("poll").err();
        assert_eq!(problem(), Some(Problem::Install));
        let cli = stand_in(
            &probe.home,
            "agy",
            &[Step::PrintErr("Please sign in".into()), Step::Exit(1)],
        );
        assert_eq!(problem(), Some(Problem::Unreachable));
        let bus = stand_in(&probe.home, "busctl", &[Step::Print("b true\n".into())]);
        assert_eq!(problem(), Some(Problem::Locked));
        fs::remove_file(bus).expect("replace bus");
        unlocked(&probe.home);
        assert_eq!(problem(), Some(Problem::SignIn));
        fs::remove_file(cli).expect("replace agy");
        let _old_cli = stand_in(
            &probe.home,
            "agy",
            &[
                Step::PrintErr("unexpected argument \"usage\"".into()),
                Step::Exit(1),
            ],
        );
        assert_eq!(problem(), Some(Problem::Update));
    }
}
