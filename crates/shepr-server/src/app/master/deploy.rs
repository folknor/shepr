//! Only a server-produced card can reach the mutating invocation. Tool
//! diagnostics, generated scripts and arbitrary journal text are private: the
//! owner's window may show them, but they never enter chat or model input.
//!
//! A deploy always needs the owner's decision on the displayed card, also in
//! automatic mode, and is never delegated to an agent. The published tip, the
//! tree and the survey are checked again before the one attempt. Deploy fetches
//! by itself, so that check cannot pin the tip. The supervisor outlives this
//! server. Its lock and exit record say how the attempt went, never a PID. An
//! outcome they do not show is unknown, and nothing is ever run again for it.
use shepr_api::schema::master::{Action, DeployOperation, Event};
use shepr_config::projects::{Catalog, Deployment, deployments};
use shepr_core::env::{EnvVar, read_path};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

use super::{Location, process::child};
use crate::limits::{
    DEPLOY_EXIT_BYTES, DEPLOY_POLL, DEPLOY_UNREADABLE, MASTER_OUTPUT, MASTER_STREAM_LINE,
};

fn problem(reason: &str) -> io::Error {
    io::Error::other(reason.to_owned())
}

struct Output {
    code: Option<i32>,
    out: String,
    err: String,
}

async fn run(location: &Location, program: &str, args: &[&str], cwd: &Path) -> io::Result<Output> {
    let mut process = child(location, program);
    if program == "git" {
        shepr_git::probe_environment(process.as_std_mut());
    }
    process.current_dir(cwd).args(args).stderr(Stdio::piped());
    let task = process.spawn().map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => super::failure("Tool or working directory missing"),
        io::ErrorKind::PermissionDenied => super::failure("Tool launch denied"),
        _ => super::failure("Tool launch failed"),
    })?;
    collect(task).await
}

async fn collect(mut task: tokio::process::Child) -> io::Result<Output> {
    let stdout = task
        .stdout
        .take()
        .ok_or_else(|| problem("Missing output"))?;
    let stderr = task
        .stderr
        .take()
        .ok_or_else(|| problem("Missing diagnostics"))?;
    let (code, out, err) = tokio::try_join!(task.wait(), drain_text(stdout), drain_text(stderr))?;
    Ok(Output {
        code: code.code(),
        out: out?,
        err: err?,
    })
}

// Drain even after the limit. Closing a pipe can interrupt a real deploy.
async fn drain_text(pipe: impl tokio::io::AsyncRead + Unpin) -> io::Result<io::Result<String>> {
    // Defer evidence errors until try_join has drained the other pipe too.
    let (bytes, overflow) = drain(pipe).await?;
    if overflow {
        return Ok(Err(problem("Deploy check exceeded the output limit")));
    }
    Ok(String::from_utf8(bytes).map_err(|_| problem("Invalid deploy check encoding")))
}

async fn drain(mut pipe: impl tokio::io::AsyncRead + Unpin) -> io::Result<(Vec<u8>, bool)> {
    let mut bytes = Vec::new();
    let mut overflow = false;
    let mut chunk = [0; crate::limits::DEPLOY_CHUNK];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            return Ok((bytes, overflow));
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > MASTER_STREAM_LINE {
            overflow = true;
            bytes.drain(..MASTER_OUTPUT);
        }
    }
}

pub(super) fn named(text: &str, name: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .any(|s| s.eq_ignore_ascii_case(name))
}

pub(super) fn line_id(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn commit(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn supported_branch(branch: &str) -> bool {
    branch
        .split('/')
        .all(|s| line_id(&s.replace('.', "_")) && s != "." && s != "..")
}

async fn published(loc: &Location, home: &Path, entry: &Deployment) -> io::Result<String> {
    let (owner, repo) = entry
        .repo
        .as_deref()
        .and_then(|s| s.split_once('/'))
        .filter(|(a, b)| line_id(a) && line_id(&b.replace('.', "_")))
        .ok_or_else(|| problem("Unsupported repository"))?;
    let branch = entry.branch.as_deref().unwrap_or("HEAD");
    if !supported_branch(branch) {
        return Err(problem("Unsupported branch"));
    }
    let path = format!("repos/{owner}/{repo}/commits/{branch}");
    let result = run(loc, "gh", &["api", &path, "--jq", ".sha"], home).await?;
    if result.code != Some(0) || !commit(result.out.trim()) {
        return Err(problem("Published commit unknown"));
    }
    Ok(result.out.trim().into())
}

// Approval compares checkout status, not file contents. Edits within a
// dirty tree can pass: deploy builds the published branch and surveys its
// own plan. Keep the displayed status and the recheck on this same basis.
async fn tree(loc: &Location, path: &Path) -> io::Result<String> {
    let result = run(
        loc,
        "git",
        &[
            "--no-optional-locks",
            // Require this directory's own checkout, including linked worktrees.
            "--git-dir=.git",
            "--work-tree=.",
            "status",
            "--untracked-files=normal",
            "--porcelain=v2",
            "--branch",
        ],
        path,
    )
    .await?;
    let lines = result.out.lines();
    let head = lines
        .clone()
        .find_map(|s| s.strip_prefix("# branch.oid "))
        .filter(|s| commit(s));
    let behind = lines.clone().find_map(|s| {
        s.strip_prefix("# branch.ab ")?
            .split_once(" -")?
            .1
            .parse::<usize>()
            .ok()
    });
    let state = if lines.clone().any(|s| !s.starts_with("# ")) {
        "dirty"
    } else {
        "clean"
    };
    match (result.code, head) {
        (Some(0), Some(head)) => Ok(format!(
            "{head}, {state}, {}",
            behind.map_or("behind unknown".into(), |n| format!(
                "{n} behind cached upstream"
            ))
        )),
        _ => Err(problem("Local checkout unknown")),
    }
}

enum ReviewStep {
    Import,
    First,
    Install,
    Keep,
    Seed,
}

impl ReviewStep {
    // Accept only whole diagnostics. A warning needs a reason the owner
    // can review, and arbitrary tool prose cannot go on the card.
    fn parse(line: &str) -> Option<Self> {
        match line.strip_prefix("INFO: ")? {
            "adds the import" => Some(Self::Import),
            "first deploy" => Some(Self::First),
            "installing yours" => Some(Self::Install),
            "keeping the server's" => Some(Self::Keep),
            "seeding missing files" => Some(Self::Seed),
            _ => None,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Import => "add managed Caddy import",
            Self::First => "first deploy",
            Self::Install => "install local config",
            Self::Keep => "keep server copy",
            Self::Seed => "seed missing directory files",
        }
    }
}

fn plan(output: &Output, project: &str, entry: &Deployment) -> io::Result<(String, u64)> {
    let reject = || problem("Deploy refused the preview or returned an unfamiliar plan");
    let mut assignments = output
        .out
        .split_inclusive('\n')
        .filter(|line| line.starts_with("ATTEMPT_ID="));
    let assignment = assignments.next().ok_or_else(reject)?;
    let id = assignment
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("ATTEMPT_ID=\"")
        .and_then(|value| value.strip_suffix('"'))
        .filter(|value| {
            !value.is_empty()
                && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        })
        .ok_or_else(reject)?;
    let (before, after) = output.out.split_once(assignment).ok_or_else(reject)?;
    if assignments.next().is_some() || !before.ends_with('\n') {
        return Err(reject());
    }
    let heading = format!(
        "INFO: Deploying {project} ({}) to {}",
        entry.kind,
        entry.destination().unwrap_or_default()
    );
    if output.code != Some(0)
        || !output.out.starts_with("=== Provision script ===")
        || !output.out.contains("=== Generated deploy script ===")
        || !output.out.trim_end().ends_with("=== End of script ===")
        || !output.err.lines().any(|line| line == heading)
    {
        return Err(reject());
    }
    // Attempt IDs contain wall time and PID. Compare everything else,
    // including staged config digests, without persisting raw scripts.
    let mut hash = DefaultHasher::new();
    // Only the assignment value is volatile. Incidental copies in either
    // stream are evidence, even when they happen to equal today's ID.
    before.hash(&mut hash);
    assignment["ATTEMPT_ID=\"".len() + id.len()..].hash(&mut hash);
    after.hash(&mut hash);
    output.err.hash(&mut hash);
    let mut steps = vec!["Provision, build and activate"];
    if entry.kind != "static" {
        steps.push("start service");
    }
    for line in output.err.lines() {
        if line == heading || line.is_empty() {
            continue;
        }
        let step = ReviewStep::parse(line).ok_or_else(reject)?;
        if steps.contains(&step.label()) {
            return Err(reject());
        }
        steps.push(step.label());
    }
    Ok((steps.join(", "), hash.finish()))
}

// Deploy documents 2 as invalid arguments and 130 as an interrupt between
// steps, before the deploy script. Exit 1 covers a refusal, a failed build
// and a lost connection alike, so it stays unknown here even when the build
// clearly failed. Its log cannot settle it, since remote output shares the
// stream. The status query reads the attempt record that does.
fn outcome(code: Option<i32>) -> &'static str {
    match code {
        Some(0) => "succeeded.",
        Some(2) => "failed. Deploy rejected its arguments and changed nothing.",
        Some(130) => "was stopped before its deploy script ran. Production was not changed.",
        Some(_) => {
            "ended with an error. The remote outcome is unknown.\nCheck deploy status before any further order."
        }
        None => {
            "left no result, so its outcome is unknown.\nCheck deploy status before any further order."
        }
    }
}

// Fixed phrases for the records deploy itself prints between its heading and
// the service line. Everything after that line is status_command output or
// config detail. A static project has no service line, so its status_command
// could imitate a record, but only ever select one of these phrases. Values
// such as the failed command, branch and backup paths never leave here.
fn status_summary(out: &str, heading: &str) -> Option<String> {
    let mut lines = out.lines();
    if lines.next() != Some(heading) {
        return None;
    }
    let mut report = Vec::new();
    for line in lines {
        let Some(text) = line.strip_prefix("  ") else {
            continue;
        };
        if let Some(value) = text.strip_prefix("commit:   ") {
            let id = value.split(' ').next().unwrap_or_default();
            if !(7..=40).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            let age = value.rsplit_once(" - ").map(|(_, age)| age);
            let behind = age
                .and_then(|age| age.split_once(" commit"))
                .filter(|(_, rest)| matches!(*rest, " behind" | "s behind"))
                .and_then(|(count, _)| count.parse::<u64>().ok());
            report.push(match (age, behind) {
                (_, Some(n)) => format!("Last completed deploy {id}, {n} behind."),
                (Some("up to date"), _) => format!("Last completed deploy {id}, up to date."),
                _ => format!("Last completed deploy {id}."),
            });
        } else if text == "not yet deployed" {
            report.push("Not yet deployed.".into());
        } else if let Some(value) = text.strip_prefix("lock:     ") {
            report.push(
                phrase(
                    value,
                    &[
                        ("clear (", "No deploy is running."),
                        (
                            "deploy.lock is held",
                            "A deploy or service operation is in progress.",
                        ),
                        (
                            "activity.lock is held",
                            "A deploy phase may still be running.",
                        ),
                        (
                            "stale lock-owner",
                            "No deploy is running. A stale lock owner remains.",
                        ),
                    ],
                )
                .unwrap_or("Lock state unknown.")
                .into(),
            );
        } else if let Some(value) = text.strip_prefix("WARNING: ") {
            report.push(warning(value).into());
        } else if text.starts_with("  recovery start FAILED") {
            report.push("The previous service was not started again.".into());
        } else if let Some(value) = text.strip_prefix("service:  ") {
            let state = value.split(' ').next().unwrap_or_default();
            let state = ["running", "stopped", "failed", "starting", "stopping"]
                .into_iter()
                .find(|known| *known == state)
                .unwrap_or("unknown");
            report.push(format!("Service {state}."));
            break;
        }
    }
    report.dedup();
    (!report.is_empty()).then(|| report.join("\n"))
}

fn phrase(value: &str, known: &[(&str, &'static str)]) -> Option<&'static str> {
    known
        .iter()
        .find(|(prefix, _)| value.starts_with(prefix))
        .map(|(_, text)| *text)
}

fn warning(value: &str) -> &'static str {
    let attempt = value
        .strip_prefix("last attempt (")
        .and_then(|rest| rest.split_once(") "))
        .map(|(_, ending)| ending);
    let known = if let Some(ending) = attempt {
        phrase(
            ending,
            &[
                (
                    "FAILED before the deploy script ran",
                    "The last attempt failed while uploading. Production was not changed.",
                ),
                (
                    "was CANCELLED by Ctrl-C before",
                    "The last attempt was cancelled. Production was not changed.",
                ),
                (
                    "FAILED before changing production",
                    "The last attempt failed to build. Production was not changed.",
                ),
                (
                    "was REFUSED",
                    "The last attempt was refused over a changed server config file. Production was not changed.",
                ),
                (
                    "FAILED before replacing",
                    "The last attempt failed before replacing anything. Check the service.",
                ),
                (
                    "FAILED during activation",
                    "The last attempt failed during activation and needs recovery.",
                ),
                (
                    "updated the site but failed to finish",
                    "The last attempt updated the site but did not finish.",
                ),
                (
                    "started the service but failed to finish",
                    "The last attempt started the service but did not finish.",
                ),
            ],
        )
    } else if value.starts_with("deploy ") && value.contains(" is in progress, or was ") {
        Some("An attempt is in progress or was interrupted. Its outcome is unknown.")
    } else {
        phrase(
            value,
            &[
                ("recovery-required is set", "Recovery is required."),
                (
                    "the recovery-required flag could not be read",
                    "Whether recovery is required is unknown.",
                ),
                (
                    "could not check the latest commit",
                    "How far behind it is could not be checked.",
                ),
            ],
        )
    };
    known.unwrap_or("Deploy reported another warning. Run deploy status in a terminal.")
}

// Merge at the child so the private suffix preserves write order and bytes.
async fn service_logs(
    loc: &Location,
    project: &str,
    home: &Path,
    record: &Path,
) -> io::Result<Option<i32>> {
    let (reader, writer) = std::io::pipe()?;
    let reader = tokio::net::unix::pipe::Receiver::from_owned_fd(reader.into())?;
    let mut task = child(loc, "deploy")
        .current_dir(home)
        .args(["logs", project])
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .spawn()?;
    let (status, (bytes, _)) = tokio::try_join!(task.wait(), drain(reader))?;
    use std::io::Write;
    let mut private = shepr_platform::create_private_file(&record.with_extension("out"))?;
    private.write_all(&bytes)?;
    Ok(status.code())
}

pub(super) async fn inspect(
    loc: &Location,
    operation: DeployOperation,
    project: &str,
    target: &str,
    record: &Path,
) -> io::Result<Event> {
    let home = read_path(EnvVar::Home)
        .ok()
        .flatten()
        .ok_or_else(|| problem("Missing home"))?;
    let Some((name, entry)) =
        deployments(&home).and_then(|mut entries| entries.remove_entry(project))
    else {
        return Err(problem("Project missing from local deploy checkout"));
    };
    let Some(destination) = entry.target() else {
        return Err(problem("Unknown deploy target"));
    };
    let project = name.as_str();
    if !line_id(project)
        || destination.destination != target
        || entry.kind == "release"
        || Catalog::local(&home).resolve(&home, project).is_none()
    {
        return Err(problem(
            "Check the project and local target. Conflicting paths and release projects are unsupported",
        ));
    }
    let version = run(loc, "deploy", &["--version"], &home).await?;
    if version.code != Some(0) || version.out.trim() != "deploy 0.1.0" {
        return Err(problem("Unsupported deploy version"));
    }
    let list = run(loc, "deploy", &["list"], &home).await?;
    let prefix = format!("  {project} ({}) -> ", entry.kind);
    let suffix = format!(" [host: {}]", entry.destination().unwrap_or_default());
    if list.code != Some(0)
        || !list
            .out
            .lines()
            .any(|s| s.starts_with(&prefix) && s.ends_with(&suffix))
    {
        return Err(problem(
            "Installed deploy list unavailable or disagrees with checkout",
        ));
    }
    if operation == DeployOperation::Status {
        let output = run(loc, "deploy", &["status", project], &home).await?;
        let heading = format!(
            "{project} ({}) on {}",
            entry.kind,
            entry.destination().unwrap_or_default()
        );
        let report = (output.code == Some(0))
            .then(|| status_summary(&output.out, &heading))
            .flatten()
            .unwrap_or_else(|| "The status query returned no reliable result.".into());
        return Ok(Event::Answer {
            text: format!("{project} on {target}.\n{report}"),
        });
    }
    if operation == DeployOperation::Logs {
        if entry.kind == "static" {
            return Err(problem("Static projects have no service journal"));
        }
        // Journal lines are arbitrary text. Even a single familiar word
        // misreads "not ready" or "failed over", so chat gets only the result.
        let state = if service_logs(loc, project, &home, record).await? == Some(0) {
            "succeeded. Read it with Show private output in a window on this host"
        } else {
            "returned no reliable result"
        };
        return Ok(Event::Answer {
            text: format!("{project} on {target}. The logs query {state}."),
        });
    }
    let output = run(loc, "deploy", &["deploy", project, "--dry-run"], &home).await?;
    let (steps, binding) = plan(&output, project, &entry)?;
    let tree = tree(loc, &home.join("Programs").join(project)).await?;
    let sha = published(loc, &home, &entry).await?;
    let steps = format!(
        "{steps}. Deploy fetches again. The branch and server plan may change after the final check."
    );
    let action = Action::Publish {
        project: project.into(),
        target: target.into(),
        sha,
        tree,
        steps,
        binding,
    };
    Ok(Event::Approval { action })
}

// Keep the supervisor independent of shepr binaries and the daemon's
// lifetime. Its stdin owns the attempt lock, never passed to deploy.
// Publish a complete exit record only after the child has exited.
const SUPERVISOR: &str = r#"
import os, subprocess, sys
code = subprocess.call(["deploy", "deploy", sys.argv[1]], stdin=subprocess.DEVNULL)
os.fsync(1)
os.umask(0o077)
with open(sys.argv[2], "x") as f:
    print(code, file=f)
    f.flush()
    os.fsync(f.fileno())
os.replace(sys.argv[2], sys.argv[3])
"#;

pub(super) async fn publish(
    loc: &Location,
    project: &str,
    target: &str,
    progress: &tokio::sync::watch::Sender<String>,
    record: &Path,
) -> io::Result<Event> {
    let home = read_path(EnvVar::Home)
        .ok()
        .flatten()
        .ok_or_else(|| problem("Missing home"))?;
    let lease = shepr_platform::create_private_file(&record.with_extension("running"))?;
    lease
        .try_lock()
        .map_err(|_| problem("Cannot lock deploy record"))?;
    let output = shepr_platform::create_private_file(&record.with_extension("out"))?;
    let mut command = child(loc, "/usr/bin/python3");
    command
        .kill_on_drop(false)
        .current_dir(home)
        .args(["-I", "-c", SUPERVISOR, project])
        .arg(record.with_extension("pending"))
        .arg(record.with_extension("exit"))
        .stdin(lease)
        .stderr(output.try_clone()?)
        .stdout(output);
    shepr_platform::detach_server_daemon_command(command.as_std_mut());
    let mut task = command
        .spawn()
        .map_err(|_| problem("Could not start deploy supervisor"))?;
    drop(command);
    progress.send_replace(format!(
        "Deploy of {project} to {target} is running. Interrupt stops observation only."
    ));
    if let Err(error) = task.wait().await {
        observation_error("wait", record, &error);
    }
    Ok(observe(record, project, target, progress).await)
}

fn observation_error(phase: &'static str, record: &Path, error: &io::Error) {
    shepr_platform::structured_log!(
        WARN, event = persist.master, outcome = Error,
        phase = phase, path = %record.display(), error_kind = ?error.kind(),
        "Cannot observe Master deploy"
    );
}

#[derive(Debug, PartialEq)]
enum Observation {
    Running,
    Completed(i32),
    Absent,
    Unreadable(&'static str, io::ErrorKind),
}

fn inspect_record(record: &Path) -> Observation {
    use std::io::Read;
    match shepr_paths::deploy_running(&record.with_extension("running")) {
        Ok(true) => return Observation::Running,
        Ok(false) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Observation::Unreadable("lock", error.kind()),
    }
    // Python writes a signed process status and a newline.
    let mut bytes = Vec::new();
    let read = std::fs::File::open(record.with_extension("exit")).and_then(|file| {
        file.take(DEPLOY_EXIT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
    });
    match read {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Observation::Absent,
        Err(error) => Observation::Unreadable("exit", error.kind()),
        Ok(count) => std::str::from_utf8(&bytes)
            .ok()
            .filter(|_| count <= DEPLOY_EXIT_BYTES)
            .and_then(|s| s.trim().parse().ok())
            .map_or(
                Observation::Unreadable("exit", io::ErrorKind::InvalidData),
                Observation::Completed,
            ),
    }
}

/// Waits for the outcome. A record that stays unreadable settles as unknown:
/// Master must not stay busy for good over evidence that may never come, and
/// an unknown outcome tells the owner to check before any further order.
pub(super) async fn observe(
    record: &Path,
    project: &str,
    target: &str,
    progress: &tokio::sync::watch::Sender<String>,
) -> Event {
    observe_within(record, project, target, progress, DEPLOY_UNREADABLE).await
}

async fn observe_within(
    record: &Path,
    project: &str,
    target: &str,
    progress: &tokio::sync::watch::Sender<String>,
    patience: Duration,
) -> Event {
    let mut previous = None;
    let mut unreadable = Duration::ZERO;
    let code = loop {
        let state = inspect_record(record);
        if let Observation::Unreadable(phase, kind) = state {
            if unreadable >= patience {
                observation_error(phase, record, &kind.into());
                break None;
            }
            unreadable += DEPLOY_POLL;
        } else {
            unreadable = Duration::ZERO;
        }
        if previous.as_ref() != Some(&state) {
            let message = match state {
                Observation::Completed(code) => break Some(code),
                Observation::Absent => {
                    observation_error("exit", record, &io::ErrorKind::NotFound.into());
                    break None;
                }
                Observation::Running => format!(
                    "Deploy of {project} to {target} is running. Waiting for exit. Interrupt stops observation only."
                ),
                Observation::Unreadable(phase, kind) => {
                    observation_error(phase, record, &kind.into());
                    format!(
                        "Deploy outcome unknown. Cannot read {phase} ({kind}). Checking again. Interrupt stops observation only."
                    )
                }
            };
            progress.send_replace(message);
            previous = Some(state);
        }
        tokio::time::sleep(DEPLOY_POLL).await;
    };
    Event::Answer {
        text: format!("Deploy of {project} to {target} {}", outcome(code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn incomplete_evidence_is_never_a_tail() {
        let mut bytes = vec![b'a'; MASTER_STREAM_LINE as usize];
        assert!(drain_text(bytes.as_slice()).await.expect("read").is_ok());
        bytes.push(b'b');
        assert!(drain_text(bytes.as_slice()).await.expect("read").is_err());
        assert!(drain_text(&[0xff_u8][..]).await.expect("read").is_err());
    }

    #[test]
    fn only_the_assignment_can_vary_without_review() {
        let entry: Deployment = serde_json::from_value(serde_json::json!({
            "type": "rust", "host": "green"
        }))
        .expect("deployment");
        let survey = |id: &str, script: &str, diagnostic: &str| {
            let output = Output {
                code: Some(0),
                out: format!(
                    "=== Provision script ===\nATTEMPT_ID=\"{id}\"\n=== Generated deploy script ===\n{script}\n=== End of script ==="
                ),
                err: format!("INFO: Deploying fern (rust) to green\n{diagnostic}"),
            };
            plan(&output, "fern", &entry)
        };
        let first = survey("a", "a", "").expect("first");
        assert_eq!(first, survey("b", "a", "").expect("new attempt"));
        let changed = survey("b", "b", "").expect("changed script");
        assert_eq!(first.0, changed.0);
        assert_ne!(first.1, changed.1);
        assert!(survey("a", "", "WARNING: first deploy\nWARNING: first deploy").is_err());
        assert!(survey("a", "", "INFO: first deploy\nINFO: first deploy").is_err());
        assert!(survey("a", "", "INFO: attempt a").is_err());
        assert!(survey("b", "", "INFO: attempt b").is_err());
    }

    #[tokio::test]
    async fn project_cannot_borrow_its_parent_head() {
        let dir = shepr_test_support::ScratchDir::new("deploy-root");
        let service = super::super::tests::service(&dir);
        let loc = &service.location;
        let project = dir.path().join("project");
        std::fs::create_dir(&project).expect("project");
        for args in [
            &["init"][..],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.org",
                "commit",
                "--no-gpg-sign",
                "--allow-empty",
                "-m",
                "parent",
            ],
        ] {
            let result = run(loc, "git", args, dir.path()).await.expect("git");
            assert_eq!(result.code, Some(0), "{}", result.err);
        }
        assert!(tree(loc, dir.path()).await.is_ok());
        assert!(tree(loc, &project).await.is_err());
    }

    #[test]
    fn only_documented_exits_settle_the_outcome() {
        assert_eq!(outcome(Some(0)), "succeeded.");
        for code in [None, Some(1), Some(75), Some(-9)] {
            assert!(outcome(code).contains("unknown"), "{code:?}");
        }
        for code in [Some(2), Some(130)] {
            let text = outcome(code);
            assert!(
                !text.contains("unknown") && !text.contains("succeeded"),
                "{text}"
            );
        }
    }

    #[test]
    fn deploy_names_and_abbreviations() {
        assert!(!line_id("app.v2"));
        assert!(supported_branch("release/v1.2"));
        assert!(!supported_branch("release/../next"));
        assert!(named("Deploy fern to private-abcdef", "private-abcdef"));
        assert!(!named("Deploy fern to private-abcdef", "private"));
        let summary = status_summary("fern\n  commit:   abcdef0123 - up to date", "fern");
        assert_eq!(
            summary.as_deref(),
            Some("Last completed deploy abcdef0123, up to date.")
        );
    }

    #[test]
    fn status_reports_only_known_records_in_fixed_words() {
        let heading = "fern (rust) on green";
        let report = "fern (rust) on green\n  last completed deploy:\n  commit:   abcdef1 (sample) - 3 commits behind\n  deployed: sample\n  lock:     clear (no lock held)\n  WARNING: last attempt (deploy A1 from sample) FAILED before changing production: the clone, install or build failed, and the service was not touched.\n    failed at: sample --token sample\n  WARNING: sample\n  service:  running (enabled)\n  service:  failed\n  WARNING: recovery-required is set by attempt sample.\n  sample\n  config:   sample\n";
        assert_eq!(
            status_summary(report, heading).as_deref(),
            Some(
                "Last completed deploy abcdef1, 3 behind.\nNo deploy is running.\nThe last attempt failed to build. Production was not changed.\nDeploy reported another warning. Run deploy status in a terminal.\nService running."
            )
        );
        // A cut head or another project proves nothing.
        assert!(status_summary(report, "fern (rust) on blue").is_none());
        assert!(status_summary("  service:  running (enabled)\n", heading).is_none());
        assert!(status_summary("fern (rust) on green\n", heading).is_none());
    }

    #[test]
    fn exit_record_is_bounded_and_can_recover() {
        let dir = shepr_test_support::ScratchDir::new("deploy-observation");
        let record = dir.path().join("attempt");
        let exit = record.with_extension("exit");
        assert_eq!(inspect_record(&record), Observation::Absent);
        for value in ["private-marker", "0                 "] {
            std::fs::write(&exit, value).expect("exit");
            assert_eq!(
                inspect_record(&record),
                Observation::Unreadable("exit", io::ErrorKind::InvalidData)
            );
        }
        let lock = record.with_extension("running");
        std::os::unix::fs::symlink("attempt.running", &lock).expect("loop");
        std::fs::write(&exit, "0\n").expect("exit");
        assert!(matches!(
            inspect_record(&record),
            Observation::Unreadable("lock", _)
        ));
        std::fs::remove_file(lock).expect("restore");
        assert_eq!(inspect_record(&record), Observation::Completed(0));
    }

    #[tokio::test]
    async fn a_record_that_stays_unreadable_settles_as_unknown() {
        let dir = shepr_test_support::ScratchDir::new("deploy-unreadable");
        let record = dir.path().join("attempt");
        std::fs::write(record.with_extension("exit"), "private-marker").expect("exit");
        let (tx, _) = tokio::sync::watch::channel(String::new());
        let Event::Answer { text } =
            observe_within(&record, "fern", "green", &tx, Duration::ZERO).await
        else {
            panic!("a settled outcome is an answer");
        };
        assert!(text.contains("unknown"), "{text}");
        assert!(!text.contains("private-marker"), "{text}");
    }

    #[tokio::test]
    async fn private_tail_cannot_supply_completion_or_progress() {
        let dir = shepr_test_support::ScratchDir::new("deploy-tail");
        let record = dir.path().join("attempt");
        let (tx, _) = tokio::sync::watch::channel(String::new());
        std::fs::write(record.with_extension("exit"), "1").expect("exit");
        let noise = "x".repeat(MASTER_OUTPUT + 1);
        std::fs::write(
            record.with_extension("out"),
            format!("Connection lost\n{noise}\nBuild failed\nnot ready\nnot running\nno deploy.lock is held"),
        )
        .expect("output");
        let event = observe(&record, "fern", "green", &tx).await;
        assert_eq!(
            event,
            Event::Answer {
                text: "Deploy of fern to green ended with an error. The remote outcome is unknown.\nCheck deploy status before any further order.".into(),
            }
        );
    }
}
