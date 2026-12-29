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
    let task = process
        .spawn()
        .map_err(|_| problem("Required tool unavailable"))?;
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
    let (code, out, err) = tokio::try_join!(task.wait(), drain(stdout), drain(stderr))?;
    Ok(Output {
        code: code.code(),
        out,
        err,
    })
}

// Drain even after the limit. Closing a pipe can interrupt a real deploy.
async fn drain(mut pipe: impl tokio::io::AsyncRead + Unpin) -> io::Result<String> {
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
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn line_id(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn commit(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn published(loc: &Location, home: &Path, entry: &Deployment) -> io::Result<String> {
    let (owner, repo) = entry
        .repo
        .as_deref()
        .and_then(|s| s.split_once('/'))
        .filter(|(a, b)| line_id(a) && line_id(&b.replace('.', "_")))
        .ok_or_else(|| problem("Unsupported repository"))?;
    let branch = entry.branch.as_deref().unwrap_or("HEAD");
    if !branch
        .split('/')
        .all(|s| line_id(&s.replace('.', "_")) && s != "." && s != "..")
    {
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

fn outcome(output: &Output) -> &'static str {
    let errors = format!("{}\n{}", output.err, output.out).to_ascii_lowercase();
    match output.code {
        Some(0) => "succeeded",
        Some(2) => "failed",
        Some(1)
            if ![
                "connection",
                "disconnect",
                "cut short",
                "completion",
                "exit code 255",
                "interrupt",
                "signal",
                "unconfirmed",
                "may still",
                "ssh",
                "transport",
                "timeout",
                "timed out",
                "broken pipe",
                "unknown",
                "lost",
            ]
            .iter()
            .any(|s| errors.contains(s))
                && (errors.contains("error: refus")
                    || errors.contains("nothing was changed")
                    || errors.contains("script for ") && errors.contains("(exit code 1)")
                    || errors.contains("build failed")) =>
        {
            "failed"
        }
        _ => "unknown",
    }
}

// A journal line can contain a complete credential, as can status_command
// and build output. Retain known states and progress, never arbitrary values.
fn tail(output: &Output) -> String {
    let mut lines = Vec::new();
    for line in output.err.lines().chain(output.out.lines()) {
        let text = line.trim();
        if let Some(sha) = text
            .strip_prefix("==> Deploying ")
            .and_then(|s| s.split_once(" at "))
            .map(|(_, sha)| sha)
            .filter(|s| commit(s))
        {
            lines.push(format!("Deploying commit {sha}"));
        } else if let Some(id) = text
            .strip_prefix("commit:")
            .and_then(|s| s.split_whitespace().next())
            .filter(|id| id.len() == 7 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let behind = text
                .split_once(" - ")
                .and_then(|(_, s)| s.split_whitespace().next()?.parse::<usize>().ok());
            let detail = behind.map_or_else(
                || {
                    if text.ends_with("up to date") {
                        " (up to date)".to_owned()
                    } else {
                        String::new()
                    }
                },
                |n| format!(" ({n} behind)"),
            );
            lines.push(format!("Last completed commit {id}{detail}"));
        } else if let Some(state) = [
            "clear (no lock held)",
            "deploy.lock is held",
            "activity.lock is held",
            "stale lock-owner",
            "recovery-required is set",
            "recovery-required flag could not be read",
            "failed before",
            "FAILED before",
            "FAILED during",
            "failed during",
            "cancelled after",
            "in progress",
            "interrupted",
            "not yet deployed",
            "status is unknown",
            "outcome unknown",
            "commits behind",
            "service:  inactive",
            "service:  active",
            "service:  failed",
            "Provisioning...",
            "Running deploy script...",
            "Installing dependencies",
            "Writing systemd service",
            "Deploy FAILED during activation",
            "Build failed",
            "Connection lost",
            "did not report completion",
            "==> Done!",
        ]
        .into_iter()
        .find(|s| text.contains(s))
        {
            lines.push(state.to_string());
        } else {
            let words = text
                .split_whitespace()
                .map(|s| s.trim_matches(&[':', ',', '[', ']', '.'][..]))
                .filter(|s| {
                    matches!(
                        s.to_ascii_lowercase().as_str(),
                        "error"
                            | "failed"
                            | "warn"
                            | "warning"
                            | "info"
                            | "started"
                            | "stopped"
                            | "starting"
                            | "stopping"
                            | "ready"
                            | "running"
                            | "listening"
                            | "timeout"
                            | "panic"
                            | "refused"
                            | "build"
                            | "succeeded"
                            | "complete"
                            | "completed"
                            | "disconnected"
                            | "interrupted"
                            | "unavailable"
                            | "restarted"
                            | "connection"
                            | "lost"
                            | "denied"
                            | "crashed"
                            | "busy"
                    )
                })
                .collect::<Vec<_>>();
            if !words.is_empty() {
                let time = text.split_whitespace().find(|s| {
                    s.len() == 8
                        && s.as_bytes()[2] == b':'
                        && s.as_bytes()[5] == b':'
                        && s.bytes().all(|b| b.is_ascii_digit() || b == b':')
                });
                let summary = words.join(" ");
                lines.push(match time {
                    Some(t) => format!("{t} {summary}"),
                    None => summary,
                });
            }
        }
    }
    let start = lines.len().saturating_sub(crate::limits::DEPLOY_LINES);
    let mut tail = lines[start..].join("\n");
    tail.truncate(tail.floor_char_boundary(MASTER_OUTPUT));
    if tail.is_empty() {
        "No shareable lines.".into()
    } else {
        tail
    }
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
    if operation != DeployOperation::Preview {
        let command = if operation == DeployOperation::Status {
            "status"
        } else if entry.kind == "static" {
            return Err(problem("Static projects have no service journal"));
        } else {
            "logs"
        };
        let output = run(loc, "deploy", &[command, project], &home).await?;
        if operation == DeployOperation::Logs {
            use std::io::Write;
            let mut private = shepr_platform::create_private_file(&record.with_extension("out"))?;
            private.write_all(output.out.as_bytes())?;
            private.write_all(output.err.as_bytes())?;
        }
        let state = if output.code == Some(0) {
            "succeeded"
        } else {
            "returned no reliable result"
        };
        return Ok(Event::Answer {
            text: format!(
                "{project} on {target}. The {command} query {state}. Filtered tail\n{}",
                tail(&output)
            ),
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
    let out = shepr_paths::deploy_tail(record, MASTER_OUTPUT).unwrap_or_default();
    let result = Output {
        code,
        out,
        err: String::new(),
    };
    let state = outcome(&result);
    Event::Answer {
        text: format!(
            "Deploy of {project} to {target} {state}. Filtered tail\n{}{}",
            tail(&result),
            if state == "unknown" {
                "\nCheck deploy status before any further order."
            } else {
                ""
            }
        ),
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
    fn incomplete_attempts_and_filtered_output() {
        for (code, err) in [
            (Some(1), "Build failed. Connection lost"),
            (None, ""),
            (Some(130), "Build failed"),
            (Some(1), "did not report completion"),
        ] {
            let output = Output {
                code,
                out: "sample 12:34:56 event started".into(),
                err: err.into(),
            };
            assert_eq!(outcome(&output), "unknown");
            let visible = tail(&output);
            assert!(visible.contains("12:34:56 started"));
            assert!(!visible.contains("sample"));
        }
    }
}
