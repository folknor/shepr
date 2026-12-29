//! Only a server-produced card can reach the mutating invocation. Tool
//! diagnostics, generated scripts and arbitrary journal text are private.
use shepr_api::schema::master::{Action, DeployOperation, Event};
use shepr_config::projects::{Catalog, Deployment, deployments};
use shepr_core::env::{EnvVar, read_path};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::Path,
    process::Stdio,
};
use tokio::io::AsyncReadExt;

use super::{Location, process::child};
use crate::limits::{MASTER_OUTPUT, MASTER_STREAM_LINE};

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
        out,
        err,
    })
}

// Drain even after the limit. Closing a pipe can interrupt a real deploy.
async fn drain_text(pipe: impl tokio::io::AsyncRead + Unpin) -> io::Result<String> {
    Ok(String::from_utf8_lossy(&drain(pipe).await?).into_owned())
}

async fn drain(mut pipe: impl tokio::io::AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; crate::limits::DEPLOY_CHUNK];
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > MASTER_STREAM_LINE {
            bytes.drain(..MASTER_OUTPUT);
        }
    }
    Ok(bytes)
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

fn plan(output: &Output, project: &str, entry: &Deployment) -> io::Result<(String, u64)> {
    let reject = || problem("Deploy refused the preview or returned an unfamiliar plan");
    let id = output
        .out
        .lines()
        .find_map(|s| s.strip_prefix("ATTEMPT_ID=\"")?.strip_suffix('"'))
        .filter(|s| !s.is_empty())
        .ok_or_else(reject)?;
    if output.code != Some(0)
        || !output.out.starts_with("=== Provision script ===")
        || !output.out.contains("=== Generated deploy script ===")
        || !output.out.trim_end().ends_with("=== End of script ===")
        || !output.err.lines().any(|s| {
            s == format!(
                "INFO: Deploying {project} ({}) to {}",
                entry.kind,
                entry.destination().unwrap_or_default()
            )
        })
    {
        return Err(reject());
    }
    // Attempt IDs contain wall time and PID. Compare everything else,
    // including staged config digests, without persisting raw scripts.
    let mut hash = DefaultHasher::new();
    output.out.replace(id, "<attempt>").hash(&mut hash);
    output.err.hash(&mut hash);
    let mut steps = vec!["Provision, build and activate".to_string()];
    if entry.kind != "static" {
        steps.push("start service".into());
    }
    for line in output.err.lines() {
        if line.contains("adds the import") {
            steps.push("add managed Caddy import".into());
        }
        if line.contains("first deploy") {
            steps.push("first deploy".into());
        }
        if line.contains("installing yours") {
            steps.push("install local config".into());
        }
        if line.contains("keeping the server's") {
            steps.push("keep server copy".into());
        }
        if line.contains("seeding missing files") {
            steps.push("seed missing directory files".into());
        }
        if line.starts_with("WARNING:") {
            steps.push("deploy reported a warning".into());
        }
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
    let (status, bytes) = tokio::try_join!(task.wait(), drain(reader))?;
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
    progress.send_replace(format!("Deploy of {project} to {target} is running."));
    let _wait = task.wait().await;
    Ok(observe(record, project, target, progress).await)
}

pub(super) async fn observe(
    record: &Path,
    project: &str,
    target: &str,
    progress: &tokio::sync::watch::Sender<String>,
) -> Event {
    let lock = record.with_extension("running");
    if shepr_paths::deploy_running(&lock).unwrap_or(false) {
        progress.send_replace(format!("Deploy of {project} to {target} is running."));
        while shepr_paths::deploy_running(&lock).unwrap_or(false) {
            tokio::time::sleep(crate::limits::DEPLOY_POLL).await;
        }
    }
    let code = std::fs::read_to_string(record.with_extension("exit"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    Event::Answer {
        text: format!("Deploy of {project} to {target} {}", outcome(code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
