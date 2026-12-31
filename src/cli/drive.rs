//! One request on the named host. Only the caller reads client.toml.
//! A target can poll its own socket but cannot forward a request again.
//!
//! Drive never starts a server. Whoever can reach the socket, over SSH too, is
//! trusted with it. A send whose delivery is unknown is never sent again: the
//! agent may already be working on it.
mod project;

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shepr_api::MASTER_REPORT_BYTES;
use shepr_api::client::{ApiClient, ApiClientError};
use shepr_api::error::ApiErrorCode;
use shepr_api::schema::drive::valid_prompt;
use shepr_api::schema::{
    Acceptance, DriveAgent, DriveLaunch, DriveList, DrivePrompt, DriveStart, DriveStatus,
    DriveWorkspace, Method, PaneTarget, Request, ResponseResult,
};
use shepr_config::projects::Catalog;
use shepr_launch::limits::{
    DRIVE_ENVELOPE_BYTES, DRIVE_ENVELOPE_TIMEOUT, DRIVE_POLL, DRIVE_WAIT_SECONDS,
};
use shepr_paths::AppPaths;
use shepr_remote::fleet::{DriveReceiver, on_every_machine};

use super::{CliResult, fleet, matches};

pub(crate) enum Command {
    Receive,
    Call {
        machine: Option<String>,
        action: Box<Action>,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Action {
    List,
    Project(String),
    Start(DriveStart),
    Read(PaneTarget),
    Prompt(DrivePrompt),
    Wait {
        target: PaneTarget,
        submission: String,
        seconds: u64,
    },
}

pub(super) fn parse(group: &clap::ArgMatches) -> Option<Command> {
    let (name, args) = group.subcommand()?;
    let arg = |id| matches::try_string(args, id).ok().flatten();
    let pane = || {
        Some(PaneTarget {
            pane_id: arg("pane")?,
        })
    };
    let action = match name {
        shepr_launch::invocation::DRIVE_RECEIVE => return Some(Command::Receive),
        "project" => Action::Project(arg("project")?),
        "list" => Action::List,
        "read" => Action::Read(pane()?),
        "start" => {
            let project = arg("project")?;
            let profile = arg("profile");
            let expected_profile = arg("expected-profile")
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .ok()?;
            Action::Start(DriveStart {
                profile,
                expected_profile,
                project,
                agent: match arg("agent").as_deref() {
                    Some("codex") => DriveAgent::Codex,
                    Some("claude") | None => DriveAgent::Claude,
                    _ => return None,
                },
                text: arg("text")?,
            })
        }
        "prompt" => Action::Prompt(DrivePrompt {
            pane_id: arg("pane")?,
            offer: arg("offer")?,
            text: arg("text")?,
        }),
        "wait" => Action::Wait {
            target: pane()?,
            submission: arg("submission")?,
            seconds: matches::try_value(args, "seconds").ok()??,
        },
        _ => return None,
    };
    Some(Command::Call {
        machine: matches::try_string(args, "machine").ok()?,
        action: Box::new(action),
    })
}

#[derive(Serialize, Deserialize)]
enum Report {
    #[serde(skip)]
    Expired,
    Directory {
        host: String,
        present: bool,
        inventory: Value,
    },
    List(Vec<DriveWorkspace>, Catalog),
    Status(DriveStatus),
    Read(DriveStatus, shepr_protocol::BootId),
    Error {
        unknown: bool,
        message: String,
        login_refused: bool,
    },
}

impl Report {
    fn failed(message: impl Into<String>) -> Self {
        Self::Error {
            login_refused: false,
            unknown: false,
            message: message.into(),
        }
    }

    fn lost(action: &Action, message: impl Into<String>) -> Self {
        Self::Error {
            login_refused: false,
            unknown: action.delivery_at_stake(),
            message: message.into(),
        }
    }

    fn remote_error(error: &std::io::Error, sent: Option<&Action>) -> Self {
        Self::Error {
            unknown: sent.is_some_and(Action::delivery_at_stake),
            login_refused: shepr_launch::EndpointFailure::from_error(error)
                .requires_authentication(),
            message: if sent.is_some() {
                error.to_string()
            } else {
                fleet::failure_label(error)
            },
        }
    }

    fn render(self, label: &str, local: bool) -> (Value, bool) {
        let (mut row, outcome, error) = match self {
            Self::Expired => return Self::failed("wait expired").render(label, local),
            Self::Read(status, boot) => {
                let (mut row, failed) = Self::Status(status).render(label, local);
                row["boot_id"] = json!(boot);
                return (row, failed);
            }
            Self::Directory {
                host,
                present,
                inventory,
            } => (
                json!({"host": host, "present": present,"catalog":inventory}),
                "ok",
                false,
            ),
            Self::List(workspaces, catalog) => {
                let projects = catalog
                    .entries
                    .iter()
                    .filter(|(_, p)| p.present == Some(true))
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>();
                (
                    json!({"workspaces": workspaces,"projects":projects,"catalog":catalog}),
                    "ok",
                    false,
                )
            }
            Self::Status(status) => {
                let failed = status.launch == DriveLaunch::Failed;
                let outcome = if failed {
                    "failed"
                } else if status.acceptance == Acceptance::Accepted && status.submission.is_some() {
                    "accepted"
                } else {
                    "unknown"
                };
                let mut row = json!(status);
                if let Some(profile) = &status.profile {
                    row["description"] = json!(format!(
                        "{} on {label}. {}",
                        status.directory,
                        profile.describe()
                    ));
                }
                (row, outcome, failed)
            }
            Self::Error {
                unknown,
                message,
                login_refused,
            } => (
                if login_refused {
                    json!({"error":message,"login_refused":true})
                } else {
                    json!({"error":message})
                },
                if unknown { "unknown" } else { "failed" },
                true,
            ),
        };
        row["machine"] = json!(label);
        row["local"] = json!(local);
        row["outcome"] = json!(outcome);
        (row, error)
    }
}

#[derive(Serialize, Deserialize)]
struct Delivery {
    build: shepr_protocol::BuildIdentity,
    action: Action,
}

impl Delivery {
    fn checked(self) -> Result<Action, &'static str> {
        if !self.build.is_this_build() {
            return Err("drive receiver build mismatch");
        }
        check_prompt(&self.action)?;
        Ok(self.action)
    }
}

fn envelope_bytes(reader: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    reader
        .take(DRIVE_ENVELOPE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > DRIVE_ENVELOPE_BYTES {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

// A blocking stdin read can outlive the deadline. Only this one-shot CLI
// process owns the reader, and it exits on timeout before dispatch.
fn receive_bytes(
    reader: impl std::io::Read + Send + 'static,
    timeout: Duration,
) -> std::io::Result<Vec<u8>> {
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().spawn(move || {
        // The receiver is gone only after the timeout already ended the call.
        send.send(envelope_bytes(reader)).ok();
    })?;
    receive.recv_timeout(timeout).map_err(|error| match error {
        std::sync::mpsc::RecvTimeoutError::Timeout => std::io::ErrorKind::TimedOut,
        std::sync::mpsc::RecvTimeoutError::Disconnected => std::io::ErrorKind::BrokenPipe,
    })?
}

pub(super) fn read_envelope<T: serde::de::DeserializeOwned>() -> std::io::Result<T> {
    let bytes = receive_bytes(std::io::stdin(), DRIVE_ENVELOPE_TIMEOUT)?;
    serde_json::from_slice(&bytes).map_err(std::io::Error::from)
}

// Refuse a malformed prompt before either fleet lookup or receiver dispatch.
// The server applies the same rule to whatever reaches it.
fn check_prompt(action: &Action) -> Result<(), &'static str> {
    let text = match action {
        Action::Start(start) => &start.text,
        Action::Prompt(prompt) => &prompt.text,
        Action::List | Action::Project(_) | Action::Read(_) | Action::Wait { .. } => {
            return Ok(());
        }
    };
    valid_prompt(text)
        .then_some(())
        .ok_or("invalid drive prompt")
}

pub(super) fn run(command: &Command, pinned: Option<(fleet::Fleet, bool)>) -> CliResult<i32> {
    let Command::Call { machine, action } = command else {
        let delivery: Delivery = read_envelope()?;
        // SSH discards the response on nonzero exit. A pre-dispatch
        // refusal is a complete report, even for a send.
        let result = match delivery.checked() {
            Ok(action) => local(&AppPaths::resolve()?, &action),
            Err(reason) => Report::failed(reason),
        };
        println!("{}", json!(result));
        return Ok(0);
    };
    let action = action.as_ref();
    check_prompt(action).map_err(std::io::Error::other)?;
    let paths = AppPaths::resolve_with_config()?;
    let master = pinned.is_some();
    let show = pinned.as_ref().is_some_and(|(_, show)| *show);
    let fleet = match pinned {
        Some((fleet, _)) => fleet,
        None => fleet::load(&paths)?,
    };
    let here = fleet.local_label.as_str();
    let remote_row = |m: &shepr_config::MachineConfig| {
        let report = remote(&paths, m, action);
        if let (
            Action::Project(name),
            Report::Directory {
                host,
                present,
                inventory,
            },
        ) = (action, &report)
        {
            let (mut row, error) = project::preview(m.label.as_str(), name, host, *present);
            row["catalog"] = inventory.clone();
            return (row, error);
        }
        report.render(m.label.as_str(), false)
    };
    let (output, error) = match machine {
        Some(label) if label == here && matches!(action, Action::Project(_)) => {
            Report::failed("project preview requires a remote machine").render(here, true)
        }
        Some(label) if label == here => local(&paths, action).render(here, true),
        Some(label) => match fleet.machines.iter().find(|m| m.label.as_str() == label) {
            Some(m) => remote_row(m),
            None => Report::failed("unknown machine, use shepr drive list").render(label, false),
        },
        None => {
            let fleet_rows = || on_every_machine(&fleet.machines, remote_row);
            let rows = std::thread::scope(|scope| {
                let remote = std::thread::Builder::new().spawn_scoped(scope, fleet_rows);
                let mut rows = vec![local(&paths, action).render(here, true)];
                rows.extend(match remote {
                    Ok(remote) => remote.join().expect("drive fleet worker"),
                    // Without a thread the machines answer after this host.
                    Err(_) => fleet_rows(),
                });
                rows
            });
            let error = rows.iter().any(|(_, error)| *error);
            let machines: Vec<_> = rows.into_iter().map(|(row, _)| row).collect();
            (json!({"machines": machines}), error)
        }
    };
    let output = if show {
        without_content(output)
    } else if master {
        bounded(output, matches!(action, Action::Read(_)))
    } else {
        output
    };
    println!("{output}");
    Ok(i32::from(error))
}

/// Showing a pane grants no reason to share a reply or a follow-up offer.
fn without_content(mut output: Value) -> Value {
    if let Some(row) = output.as_object_mut() {
        row.remove("last_reply");
        row.remove("reply_omitted");
        row.remove("offer");
    }
    output
}

/// Cuts a reply that would push the report past what Master reads. The receipt,
/// the offer and the pane stay. A read asks for the reply, so it keeps the end,
/// where an agent sums up. Half the budget is spare for the other fields.
fn bounded(mut output: Value, keep_end: bool) -> Value {
    let budget = MASTER_REPORT_BYTES / 2;
    let size = output.to_string().len();
    if size <= budget {
        return output;
    }
    let Some(reply) = output["last_reply"].as_str().map(str::to_owned) else {
        return output;
    };
    let others = size - output["last_reply"].to_string().len();
    output["last_reply"] = if keep_end {
        json!(ending(&reply, budget.saturating_sub(others)))
    } else {
        Value::Null
    };
    output["reply_omitted"] = json!(true);
    output["reply_bytes"] = json!(reply.len());
    output
}

/// The longest end of `text` that takes at most `room` bytes inside a JSON
/// string.
fn ending(text: &str, room: usize) -> &str {
    let mut used = 0;
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| {
            used += match c {
                '"' | '\\' | '\n' | '\r' | '\t' => 2,
                // At most a \u escape.
                c if c.is_ascii_control() => 6,
                c => c.len_utf8(),
            };
            used <= room
        })
        .last()
        .map_or(text.len(), |(index, _)| index);
    &text[start..]
}

fn remote(paths: &AppPaths, machine: &shepr_config::MachineConfig, action: &Action) -> Report {
    let receiver = match DriveReceiver::discover(paths, machine) {
        Ok(receiver) => receiver,
        Err(error) => return Report::remote_error(&error, None),
    };
    let delivery = json!({
        "build": shepr_protocol::BuildIdentity::for_this_build(),
        "action": action,
    });
    match receiver.send(&delivery.to_string(), action.budget()) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Report::lost(action, "invalid remote drive response")),
        Err(error) => Report::remote_error(&error, Some(action)),
    }
}

impl Action {
    fn delivery_at_stake(&self) -> bool {
        matches!(self, Self::Start(_) | Self::Prompt(_) | Self::Wait { .. })
    }

    fn budget(&self) -> Duration {
        match self {
            Self::Wait { seconds, .. } => Duration::from_secs((*seconds).min(DRIVE_WAIT_SECONDS)),
            _ => Duration::ZERO,
        }
    }

    fn method(&self, paths: &AppPaths) -> Result<Method, &'static str> {
        Ok(match self {
            Self::Project(_) => return Err("project check runs outside the server"),
            Self::List => Method::DriveList(DriveList::default()),
            Self::Start(params) => {
                let home = paths.home_dir().ok_or("missing HOME")?;
                let project = project_path(home.as_path(), &params.project)
                    .ok_or("invalid project name or conflicting project paths")?;
                Method::DriveStart(DriveStart {
                    profile: params.profile.clone(),
                    expected_profile: params.expected_profile.clone(),
                    agent: params.agent,
                    project,
                    text: params.text.clone(),
                })
            }
            Self::Prompt(params) => Method::DrivePrompt(params.clone()),
            Self::Read(target) | Self::Wait { target, .. } => Method::DriveRead(target.clone()),
        })
    }
}

fn project_path(home: &std::path::Path, name: &str) -> Option<String> {
    Catalog::local(home)
        .resolve(home, name)?
        .to_str()
        .map(str::to_owned)
}

fn local(paths: &AppPaths, action: &Action) -> Report {
    if let Action::Project(name) = action {
        let Some(home) = paths.home_dir() else {
            return Report::failed("missing HOME");
        };
        let catalog = Catalog::project_inventory(home.as_path(), name);
        let Some(path) = catalog.resolve(home.as_path(), name) else {
            return Report::failed("invalid project name or conflicting project paths");
        };
        let mut report = project::directory(&path);
        if let Report::Directory { inventory, .. } = &mut report {
            *inventory = json!(catalog);
        }
        return report;
    }
    let method = match action.method(paths) {
        Ok(method) => method,
        Err(error) => return Report::failed(error),
    };
    let request = Request {
        id: "cli:drive".to_owned(),
        method,
    };
    let client = ApiClient::local(paths);
    if let Action::Wait { submission, .. } = action {
        return wait(
            action.budget(),
            submission,
            Instant::now,
            std::thread::sleep,
            |deadline| poll(paths, &client, &request, action, Some(deadline)),
        );
    }
    poll(paths, &client, &request, action, None)
}

fn wait(
    budget: Duration,
    submission: &str,
    now: impl Fn() -> Instant,
    sleep: impl Fn(Duration),
    mut poll: impl FnMut(Instant) -> Report,
) -> Report {
    let deadline = now() + budget;
    let mut pending = None;
    while now() < deadline {
        match poll(deadline) {
            Report::Status(status) => {
                if let Some(report) = check(status.clone(), submission, false) {
                    return report;
                }
                pending = Some(Report::Status(status));
            }
            Report::Expired => break,
            error => return error,
        }
        let remaining = deadline.saturating_duration_since(now());
        if !remaining.is_zero() {
            sleep(DRIVE_POLL.min(remaining));
        }
    }
    pending.unwrap_or_else(|| Report::Error {
        login_refused: false,
        unknown: true,
        message: "wait expired before observation".into(),
    })
}

fn poll(
    paths: &AppPaths,
    client: &ApiClient,
    request: &Request,
    action: &Action,
    deadline: Option<Instant>,
) -> Report {
    let ping = match deadline {
        Some(end) => client
            .ping_until(end.min(Instant::now() + shepr_api::client::STATUS_REQUEST_TIMEOUT))
            .map_err(shepr_api::client::ApiClientDeadlineError::into_client_error),
        None => client.ping(),
    };
    let boot = match ping {
        Ok(pong) if !pong.build_id.is_this_build() => {
            return Report::failed("server build mismatch");
        }
        Ok(pong) if pong.stopping || pong.starting => {
            return Report::failed("server is stopping or starting");
        }
        Ok(pong) => pong.boot_id,
        Err(error) => return poll_error(action, deadline, &error, true),
    };
    let observed = request.clone().observed(boot.clone());
    let response = match deadline {
        Some(end) => client.poll_until(&observed, end),
        None => client.request(&observed),
    };
    let result = match response {
        Ok(response) => response.result,
        Err(ApiClientError::ErrorResponse(response))
            if matches!(
                response.error.code,
                ApiErrorCode::InvalidRequest
                    | ApiErrorCode::InvalidPaneId
                    | ApiErrorCode::PaneNotFound
                    | ApiErrorCode::EndpointBusy
            ) && !matches!(action, Action::Wait { .. }) =>
        {
            return Report::failed(response.error.message);
        }
        Err(error) => return poll_error(action, deadline, &error, false),
    };
    match result {
        ResponseResult::DriveList { workspaces } => Report::List(
            workspaces,
            paths.home_dir().map_or_else(
                || Catalog {
                    unknown: vec!["home".into()],
                    ..Catalog::default()
                },
                |home| Catalog::inventory(home.as_path()),
            ),
        ),
        ResponseResult::Drive(status) => {
            if matches!(action, Action::Read(_)) {
                return match client.ping() {
                    Ok(pong)
                        if pong.boot_id == boot
                            && pong.build_id.is_this_build()
                            && !pong.stopping =>
                    {
                        Report::Read(status, boot)
                    }
                    Err(error) => Report::failed(format!("read verification failed: {error}")),
                    _ => Report::failed("server changed during read"),
                };
            }
            Report::Status(status)
        }
        _ => Report::lost(action, "unexpected server response"),
    }
}

fn poll_error(
    action: &Action,
    deadline: Option<Instant>,
    error: &ApiClientError,
    probing: bool,
) -> Report {
    if matches!(error,ApiClientError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut)
        && deadline.is_some_and(|end| Instant::now() >= end)
    {
        return Report::Expired;
    }
    if probing {
        Report::failed(format!("no answering server: {error}"))
    } else {
        Report::lost(action, error.to_string())
    }
}

fn check(status: DriveStatus, submission: &str, expired: bool) -> Option<Report> {
    if status.submission.as_deref() != Some(submission) {
        return Some(Report::Error {
            login_refused: false,
            unknown: true,
            message: "submission no longer current, use read".into(),
        });
    }
    (expired || status.launch == DriveLaunch::Failed || status.acceptance == Acceptance::Accepted)
        .then_some(Report::Status(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_input_requires_eof_within_both_bounds() {
        use std::os::unix::net::UnixStream;
        let (reader, _writer) = UnixStream::pair().expect("local stream");
        let error = receive_bytes(reader, Duration::from_millis(50)).expect_err("open writer");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(envelope_bytes(std::io::repeat(0)).is_err());
    }

    #[test]
    fn both_sends_are_checked_before_routing() {
        for (text, valid) in [("task", true), ("a\rb", false)] {
            for action in [
                Action::Prompt(DrivePrompt {
                    pane_id: "w1:p1".into(),
                    offer: "offer".into(),
                    text: text.into(),
                }),
                Action::Start(DriveStart {
                    profile: None,
                    expected_profile: None,
                    agent: DriveAgent::Claude,
                    project: "shepr".into(),
                    text: text.into(),
                }),
            ] {
                assert_eq!(check_prompt(&action).is_ok(), valid);
            }
        }
        assert!(check_prompt(&Action::List).is_ok());
    }

    #[test]
    fn replacement_receiver_refuses_the_initiating_build() {
        let wire = json!({
            "build": shepr_protocol::BuildIdentity::Unidentifiable,
            "action": Action::Prompt(DrivePrompt {
                pane_id: "w1:p1".into(),
                offer: "offer".into(),
                text: "task".into(),
            }),
        });
        assert!(serde_json::from_value::<Action>(wire.clone()).is_err());
        let delivery: Delivery = serde_json::from_value(wire).expect("delivery");
        let Err(reason) = delivery.checked() else {
            panic!("mismatched receiver accepted a prompt")
        };
        let bytes = serde_json::to_vec(&Report::failed(reason)).expect("encode refusal");
        let received: Report = serde_json::from_slice(&bytes).expect("remote report");
        let (row, failed) = received.render("desk", false);
        assert!(failed);
        assert_eq!(row["outcome"], "failed");
    }

    #[test]
    fn wait_keeps_only_observed_pending_status_at_expiry() {
        use std::cell::Cell;

        let start = Instant::now();
        for stall in [false, true] {
            let time = Cell::new(start);
            let mut calls = 0;
            let result = wait(
                DRIVE_POLL * 2,
                "current",
                || time.get(),
                |delay| time.set(time.get() + delay),
                |deadline| {
                    calls += 1;
                    if stall && calls == 2 {
                        time.set(deadline);
                        return Report::Expired;
                    }
                    Report::Status(observation())
                },
            );
            assert_eq!(calls, 2);
            assert!(matches!(result, Report::Status(_)));
        }
        let missing = wait(DRIVE_POLL, "current", || start, |_| {}, |_| Report::Expired);
        assert!(matches!(missing, Report::Error { unknown: true, .. }));
    }

    #[test]
    fn names_profile_survives_the_target_hop() {
        let file = std::path::Path::new("notes").join("todo.md");
        let text = format!("read {} and get to work on FOO", file.display());
        let task = text.as_str();
        let matches = super::super::spec::drive_command()
            .try_get_matches_from([
                "drive",
                "start",
                "--agent",
                "codex",
                "--profile",
                "write-l4",
                "--",
                "dm6",
                "straumr",
                task,
            ])
            .expect("profile");
        let Some(Command::Call { machine, action }) = parse(&matches) else {
            panic!("start")
        };
        assert_eq!(machine.as_deref(), Some("dm6"));
        let Action::Start(p) = serde_json::from_value(json!(action)).expect("target") else {
            panic!("start")
        };
        assert_eq!(p.project, "straumr");
        assert_eq!(p.profile.as_deref(), Some("write-l4"));
        assert_eq!(p.agent, DriveAgent::Codex);
        assert_eq!(p.text, task);
    }

    #[test]
    fn refusal_survives_discovery_and_unknown_delivery() {
        let refusal = std::io::Error::other(shepr_launch::EndpointFailure::ssh(
            shepr_launch::SshFailureClass::Authentication,
            "login refused",
        ));
        let action = Action::Prompt(DrivePrompt {
            pane_id: "w1:p1".into(),
            offer: "offer".into(),
            text: "task".into(),
        });
        for (sent, expected) in [(None, "failed"), (Some(&action), "unknown")] {
            let (row, failed) = Report::remote_error(&refusal, sent).render("desk", false);
            assert!(failed);
            assert_eq!(row["login_refused"], true);
            assert_eq!(row["outcome"], expected);
        }
        let other = std::io::Error::other("Permission denied (publickey).");
        let (row, _) = Report::remote_error(&other, None).render("desk", false);
        assert!(row.get("login_refused").is_none());
    }

    #[test]
    fn pinned_local_drive_uses_host_registry_and_project_profiles() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let config = env.path().join("config");
        env.set(shepr_core::env::EnvVar::XdgConfigHome, &config);
        for dir in [
            home.join("Programs/oak"),
            home.join("garden"),
            config.join("hrafnar"),
        ] {
            std::fs::create_dir_all(dir).expect("directory");
        }
        let host = shepr_platform::host_names().expect("hostname");
        std::fs::write(
            config.join("hrafnar/config.toml"),
            format!(
                "[_hosts.'{}'.projects]\noak='~/garden'\nmint='~/garden'",
                host.short()
            ),
        )
        .expect("registry");
        std::fs::write(
            home.join("garden/.hrafnar.toml"),
            "[profiles.write.codex]\nmodel='m'",
        )
        .expect("profile");
        let fleet: fleet::Fleet = serde_json::from_value(json!({
            "local_label":"local","machines":[{"label":"away","ssh":"desk","palette":"blue"}]
        }))
        .expect("pinned routes");
        let matches = super::super::spec::drive_command()
            .try_get_matches_from(["drive", "start", "--", "local", "oak", "task"])
            .expect("start");
        let command = parse(&matches).expect("call");
        let (result, output) =
            super::super::output_capture::capture(|| run(&command, Some((fleet, false))));
        assert_ne!(result.expect("dispatch"), 0);
        let row: Value = serde_json::from_slice(&output).expect("report");
        assert_eq!(
            row["error"],
            "invalid project name or conflicting project paths"
        );
        let catalog = Catalog::inventory(&home);
        assert_eq!(catalog.resolve(&home, "oak"), None);
        assert_eq!(catalog.resolve(&home, "mint"), Some(home.join("garden")));
        assert!(
            catalog.entries["mint"]
                .profiles
                .as_ref()
                .is_some_and(|p| p.contains_key("write"))
        );
    }

    #[test]
    fn projects_are_one_name_under_the_target_home() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let home = std::path::Path::new("/home/target");
        assert_eq!(
            project_path(home, "shepr").as_deref(),
            Some("/home/target/Programs/shepr")
        );
        for invalid in ["", ".", "..", "/name", "a/b", "../escape", "a/", "a\nb"] {
            assert_eq!(project_path(home, invalid), None);
        }
    }

    #[test]
    fn read_identifies_the_observed_boot_across_the_remote_hop() {
        let boot = shepr_protocol::BootId::from_process_clock(17, Ok(Duration::ZERO));
        let wire = json!(Report::Read(observation(), boot.clone()));
        let report: Report = serde_json::from_value(wire).expect("remote report");
        let (row, _) = report.render("desk", false);
        assert_eq!(row["boot_id"], boot.as_str());
        assert_eq!(row["machine"], "desk");
    }

    fn observation() -> DriveStatus {
        DriveStatus {
            profile: None,
            agent: None,
            directory: "project".into(),
            origin: None,
            pane_id: "w1:p1".parse().expect("pane"),
            launch: DriveLaunch::Started,
            state: Some(shepr_api::schema::AgentStatus::Idle),
            offer: Some("offer".into()),
            submission: Some("current".into()),
            submission_agent: None,
            acceptance: Acceptance::Unknown,
            last_reply: Some("old".into()),
            reply_omitted: false,
        }
    }

    #[test]
    fn master_preserves_receipts_when_escaped_replies_overflow_the_pipe() {
        let mut status = observation();
        let reply = format!("{}Done.", "\n".repeat(150 * 1024));
        status.last_reply = Some(reply.clone());
        status.acceptance = Acceptance::Accepted;
        let (row, _) = check(status, "current", false)
            .expect("receipt")
            .render("desk", false);
        let shown = without_content(row.clone());
        assert!(shown.get("offer").is_none() && shown.get("last_reply").is_none());
        for keep_end in [false, true] {
            let report = bounded(row.clone(), keep_end);
            assert!(report.to_string().len() < MASTER_REPORT_BYTES);
            assert_eq!(report["submission"], "current");
            assert_eq!(report["outcome"], "accepted");
            assert_eq!(report["offer"], "offer");
            assert_eq!(report["reply_omitted"], true);
            assert_eq!(report["reply_bytes"], reply.len());
            match report["last_reply"].as_str() {
                Some(end) => assert!(keep_end && end.len() > 1024 && reply.ends_with(end)),
                None => assert!(!keep_end),
            }
        }
        let mut short = row;
        short["last_reply"] = json!("done");
        assert_eq!(bounded(short.clone(), true), short);
    }

    #[test]
    fn a_kept_ending_fits_after_escaping_and_never_splits_a_character() {
        let text = "a\u{1}\u{8}\"\\\n\u{f8}\u{7f}z".repeat(4);
        let whole = json!(text).to_string().len();
        for room in 0..whole + 20 {
            let end = ending(&text, room);
            assert!(text.ends_with(end));
            assert!(json!(end).to_string().len() - 2 <= room);
        }
        assert_eq!(ending(&text, text.len() * 6), text);
    }

    #[test]
    fn wait_never_uses_idle_reply_or_another_turn_as_acceptance() {
        let mut status = observation();
        assert!(check(status.clone(), "current", false).is_none());
        let render = |s, id, expired| {
            check(s, id, expired)
                .expect("finished")
                .render("bygg", true)
        };
        let (row, error) = render(status.clone(), "current", true);
        assert!(!error);
        assert_eq!(row["outcome"], "unknown");
        status.acceptance = Acceptance::Accepted;
        assert_eq!(
            render(status.clone(), "current", false).0["outcome"],
            "accepted"
        );
        let (row, error) = render(status, "old", false);
        assert!(error);
        assert_eq!(row["outcome"], "unknown");
        assert!(row.get("acceptance").is_none());
    }

    #[test]
    fn launch_failure_ends_wait_and_lost_send_is_unknown() {
        let mut status = observation();
        status.launch = DriveLaunch::Failed;
        let (row, error) = check(status, "current", false)
            .expect("failed")
            .render("bygg", true);
        assert!(error);
        assert_eq!(row["outcome"], "failed");
        let action = Action::Start(DriveStart {
            profile: None,
            expected_profile: None,
            agent: DriveAgent::Claude,
            project: "shepr".into(),
            text: "private".into(),
        });
        let (row, error) = Report::lost(&action, "disconnected").render("plantasjen", false);
        assert!(error);
        assert_eq!(row["outcome"], "unknown");
        assert!(!row.to_string().contains("private"));
    }
}
