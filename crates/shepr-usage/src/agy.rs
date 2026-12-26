//! Google OAuth only. As in t3code, agy can renew its access token inside a
//! disposable home. Never write back over a concurrently changed login.
use crate::limits::{MAX_CREDENTIAL_FILE_BYTES, MAX_RESPONSE_BODY_BYTES, USAGE_POLL_CADENCE};
use crate::secret::SecretBuffer;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, ChildStream, Overflow, PreparedChild, StreamSpec, SupervisedRun,
    run_supervised,
};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const DIRECTORY: &str = ".gemini/antigravity-cli";
const LEGACY: &str = "antigravity-oauth-token";
const UNIFIED: &str = "antigravity-oauth-token-unified";
const MARKER: &str = "antigravity-oauth-token-unified-session";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Missing,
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
    pub remaining: f64,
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
            let Some(left) = quota.remaining_fraction else {
                continue;
            };
            let family = match name.trim() {
                "gemini" | "gemini models" => Family::Gemini,
                "claude and gpt" | "claude and gpt models" => Family::ThirdParty,
                "" if quota.id.starts_with("gemini-") => Family::Gemini,
                "" if quota.id.starts_with("3p-") => Family::ThirdParty,
                _ => Family::Other,
            };
            buckets.push(Bucket {
                family,
                remaining: left.clamp(0., 1.) * 100.,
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

#[derive(Deserialize)]
struct Login {
    id_token_email: Option<String>,
}

fn identity(log: &[u8], login: &[u8]) -> Option<[u8; 32]> {
    let saved = serde_json::from_slice::<Login>(login).ok();
    let email = std::str::from_utf8(log)
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let (_, tail) = line.split_once("server_oauth.go:")?;
                let (line_no, tail) = tail.split_once("] applyAuthResult: email=")?;
                line_no.parse::<u32>().ok()?;
                Some(tail.split_once(", authMethod=")?.0)
            })
        })
        .or_else(|| saved.as_ref()?.id_token_email.as_deref())?
        .trim();
    if !email.contains('@') || email.contains(char::is_whitespace) {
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

struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            shepr_platform::structured_log!(
                WARN,
                event = usage.agy_cleanup,
                outcome = Error,
                error = %error,
                "could not remove disposable agy home"
            );
        }
    }
}

fn read(file: &Path, limit: u64) -> io::Result<SecretBuffer> {
    let mut buf = SecretBuffer(Vec::new());
    shepr_platform::open_regular_file(file)?
        .map_err(|_| io::ErrorKind::InvalidData)?
        .take(limit + 1)
        .read_to_end(&mut buf.0)?;
    if buf.0.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(buf)
}

pub struct Probe {
    pub home: PathBuf,
    pub runtime: PathBuf,
    pub path: OsString,
    pub unified: bool,
}

impl Probe {
    fn login(&self) -> io::Result<(&'static str, SecretBuffer)> {
        let dir = self.home.join(DIRECTORY);
        let name = if self.unified && dir.join(MARKER).try_exists()? {
            UNIFIED
        } else {
            LEGACY
        };
        Ok((name, read(&dir.join(name), MAX_CREDENTIAL_FILE_BYTES)?))
    }

    fn run(&self, name: &str, bytes: &[u8], deadline: Instant) -> Result<Sample, Problem> {
        static BUDGET: ChildBudget = ChildBudget::new("agy-usage", 1);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = self
            .runtime
            .join(format!("agy-{}-{stamp}", std::process::id()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .map_err(|_| Problem::Failed)?;
        let home = Home(root);
        let dir = home.0.join(DIRECTORY);
        let log = home.0.join("usage.log");
        let setup = || -> io::Result<()> {
            shepr_platform::create_private_directory_all(&dir)?;
            shepr_platform::create_private_file(&dir.join(name))?.write_all(bytes)?;
            if name == UNIFIED {
                shepr_platform::create_private_file(&dir.join(MARKER))?;
            }
            Ok(())
        };
        setup().map_err(|_| Problem::Failed)?;
        let mut command = shepr_platform::child_command("agy", &home.0);
        command
            .env_clear()
            .env("PATH", &self.path)
            .env("HOME", &home.0)
            .env("USERPROFILE", &home.0)
            .env("TMPDIR", &home.0)
            .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1")
            .env("AGY_ACP_FORCE_FILE_STORAGE", "1")
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .env("SSH_CONNECTION", "127.0.0.1 0 127.0.0.1 0")
            .env("AGY_UNIFIED_LOGIN", if self.unified { "1" } else { "0" })
            .arg("--log-file")
            .arg(&log)
            .args(["usage", "--json"]);
        let run = SupervisedRun {
            budget: &BUDGET,
            extra_pipes: 0,
            deadline,
            streams: vec![
                StreamSpec {
                    stream: ChildStream::Stdout,
                    cap: 262144,
                    overflow: Overflow::Terminate,
                },
                StreamSpec {
                    stream: ChildStream::Stderr,
                    cap: 16384,
                    overflow: Overflow::Discard,
                },
            ],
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
            let text = String::from_utf8_lossy(&report.streams[1].bytes).to_ascii_lowercase();
            return Err(if text.contains("please sign in") {
                Problem::SignIn
            } else if text.contains("unexpected argument \"usage\"") {
                Problem::Update
            } else {
                Problem::Failed
            });
        }
        let buckets = decode(&report.streams[0].bytes)?;
        let log = read(&log, MAX_RESPONSE_BODY_BYTES).ok();
        Ok(Sample {
            identity: identity(log.as_ref().map_or(&[], |b| b.0.as_slice()), bytes),
            buckets,
            at: SystemTime::now(),
        })
    }

    // Recheck the selector and file on every active tick. Only the digest
    // stays on this thread between ticks. No cached quota survives a switch.
    fn poll(&self, cache: &mut Option<([u8; 32], Instant)>) -> Option<Result<Sample, Problem>> {
        let deadline = Instant::now() + crate::limits::AGY_PROBE_TIMEOUT;
        for _ in 0..2 {
            let (name, login) = match self.login() {
                Ok(login) => login,
                Err(e) => {
                    *cache = None;
                    return Some(Err(if e.kind() == io::ErrorKind::NotFound {
                        Problem::Missing
                    } else {
                        Problem::Failed
                    }));
                }
            };
            let key = Sha256::new()
                .chain_update(name)
                .chain_update(&login.0)
                .finalize()
                .into();
            if cache.is_some_and(|(old, due)| old == key && Instant::now() < due) {
                return None;
            }
            *cache = None;
            let result = self.run(name, &login.0, deadline);
            if self
                .login()
                .is_ok_and(|(now, bytes)| now == name && bytes.0 == login.0)
            {
                *cache = Some((key, Instant::now() + USAGE_POLL_CADENCE));
                return Some(result);
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        Some(Err(Problem::Changed))
    }

    pub fn start(self) -> io::Result<Worker> {
        let (wake, ticks) = mpsc::sync_channel(1);
        let (send, results) = mpsc::channel();
        std::thread::Builder::new()
            .name("agy-usage".into())
            .spawn(move || {
                let mut cache = None;
                while ticks.recv().is_ok() {
                    if let Some(result) = self.poll(&mut cache)
                        && send.send(result).is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Worker {
            wake,
            results,
            latest: Err(Problem::Changed),
        })
    }
}

pub struct Worker {
    wake: mpsc::SyncSender<()>,
    results: mpsc::Receiver<Result<Sample, Problem>>,
    latest: Result<Sample, Problem>,
}

impl Worker {
    pub fn tick(&mut self) -> Result<&Sample, Problem> {
        if let Ok(result) = self.results.try_recv() {
            self.latest = result;
        }
        if let Err(mpsc::TrySendError::Disconnected(())) = self.wake.try_send(()) {
            return Err(Problem::Failed);
        }
        self.latest.as_ref().map_err(|e| *e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::fixture::{Step, stand_in};
    use shepr_test_support::{IsolatedEnv, ScratchDir};

    #[test]
    fn quota_families_and_managed_accounts() {
        let rows=decode(br#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"buckets":[{"id":"gemini-a","window":"5h","remaining_fraction":1.2,"reset_time":"1970-01-01T00:00:00Z"}]},
            {"buckets":[{"id":"3p-a","window":"weekly","remaining_fraction":0.25,"reset_time":"2030-01-01T00:00:00Z"}]}
        ]}}}"#).expect("quota");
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
        assert!(sample.identity.is_some());
        assert_eq!(
            fs::read_to_string(dir.join(UNIFIED)).expect("source"),
            original
        );
        assert!(probe.poll(&mut cache).is_none());
        fs::remove_file(dir.join(MARKER)).expect("switch");
        let changed = probe.poll(&mut cache).expect("new poll").expect("legacy");
        assert!(changed.identity.is_none());
        assert_eq!(
            fs::read_to_string(dir.join(LEGACY)).expect("legacy"),
            "unused"
        );
        assert_eq!(fs::read_dir(scratch.path()).expect("runtime").count(), 0);
    }
}
