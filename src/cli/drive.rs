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
use shepr_api::client::{ApiClient, ApiClientDeadlineError, ApiClientError};
use shepr_api::error::{ApiErrorCode, FailureStage};
use shepr_api::schema::drive::{DriveTransport, LaunchProfile, StartProfile, valid_prompt};
use shepr_api::schema::{
    Acceptance, DriveAgent, DriveLaunch, DriveList, DrivePrompt, DriveStart, DriveStatus,
    DriveWorkspace, ErrorBody, Method, PaneTarget, Request, ResponseResult,
};
use shepr_config::projects::Catalog;
use shepr_launch::limits::{
    DRIVE_ENVELOPE_BYTES, DRIVE_ENVELOPE_TIMEOUT, DRIVE_POLL, DRIVE_WAIT_SECONDS,
};
use shepr_paths::AppPaths;
use shepr_remote::fleet::{DriveReceiver, on_every_machine};

use super::{CliResult, ParseError, fleet, matches};

pub(crate) enum Command {
    Receive,
    ListAll,
    Call {
        machine: String,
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

pub(super) fn parse(group: &clap::ArgMatches) -> Result<Command, ParseError> {
    let (name, args) = group.subcommand().ok_or(ParseError::Mismatch)?;
    let arg = |id| matches::try_string(args, id)?.ok_or(ParseError::Mismatch);
    let pane = || -> Result<_, ParseError> {
        Ok(PaneTarget {
            pane_id: arg("pane")?,
        })
    };
    let action = match name {
        shepr_launch::invocation::DRIVE_RECEIVE => return Ok(Command::Receive),
        "project" => Action::Project(arg("project")?),
        "list" => Action::List,
        "read" => Action::Read(pane()?),
        "start" => {
            let project = arg("project")?;
            // A review travels beside the name it must be for.
            let review = matches::try_string(args, "expected-profile")?
                .map(|s| serde_json::from_str::<LaunchProfile>(&s))
                .transpose()
                .map_err(|_| ParseError::InvalidReview)?;
            let profile = match (matches::try_string(args, "profile")?, review) {
                (None, None) => StartProfile::Unprofiled,
                (Some(name), None) => StartProfile::Named(name),
                (Some(name), Some(review)) if name == review.name => StartProfile::Reviewed(review),
                _ => {
                    return Err(ParseError::Conflict(
                        "expected profile must match the named profile",
                    ));
                }
            };
            Action::Start(DriveStart {
                profile,
                project,
                agent: match arg("agent")?.as_str() {
                    "codex" => DriveAgent::Codex,
                    "claude" => DriveAgent::Claude,
                    _ => return Err(ParseError::Mismatch),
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
            seconds: matches::try_value(args, "seconds")?.ok_or(ParseError::Mismatch)?,
        },
        _ => return Err(ParseError::Mismatch),
    };
    let Some(machine) = matches::try_string(args, "machine")? else {
        return matches!(action, Action::List)
            .then_some(Command::ListAll)
            .ok_or(ParseError::Mismatch);
    };
    Ok(Command::Call {
        machine,
        action: Box::new(action),
    })
}

#[derive(Serialize, Deserialize)]
enum Report {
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
        failure: ErrorBody,
        login_refused: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum Receipt {
    Pending,
    Accepted,
    LaunchFailed,
    Superseded,
    Unavailable(ApiErrorCode),
}

impl Receipt {
    // Polling and rendering use the same evidence, including after SSH.
    // Check identity before either positive or negative launch evidence.
    fn observe(status: &DriveStatus, action: &Action) -> Self {
        if matches!(action, Action::List | Action::Project(_))
            || action.pane().is_some_and(|id| {
                id.parse::<shepr_protocol::PublicPaneId>().ok().as_ref() != Some(&status.pane_id)
            })
        {
            return Self::Unavailable(ApiErrorCode::InvalidResponse);
        }
        let submission = status.submission.as_deref().filter(|id| !id.is_empty());
        if let Action::Wait {
            submission: expected,
            ..
        } = action
            && submission != Some(expected.as_str())
        {
            return Self::Superseded;
        }
        if status.launch_refused && status.launch != DriveLaunch::Failed {
            return Self::Unavailable(ApiErrorCode::InvalidResponse);
        }
        if submission.is_none()
            && (status.acceptance == Acceptance::Accepted || !matches!(action, Action::Read(_)))
        {
            return Self::Unavailable(ApiErrorCode::InvalidResponse);
        }
        match (status.launch, status.acceptance) {
            (DriveLaunch::Failed, Acceptance::Accepted) => {
                Self::Unavailable(ApiErrorCode::InvalidResponse)
            }
            (DriveLaunch::Failed, _) if status.launch_refused => Self::LaunchFailed,
            (DriveLaunch::Failed, _) => Self::Unavailable(ApiErrorCode::LaunchUnconfirmed),
            (_, Acceptance::Accepted) => Self::Accepted,
            (_, Acceptance::Unknown) => Self::Pending,
        }
    }
}

impl Report {
    fn failed(message: impl Into<String>) -> Self {
        Self::failure(ApiErrorCode::InvalidRequest, FailureStage::Refused, message)
    }

    fn failure(code: ApiErrorCode, stage: FailureStage, message: impl Into<String>) -> Self {
        Self::Error {
            login_refused: false,
            failure: ErrorBody {
                code,
                stage,
                message: message.into(),
                pane_id: None,
            },
        }
    }

    fn invalid_response() -> Self {
        Self::failure(
            ApiErrorCode::InvalidResponse,
            FailureStage::Unconfirmed,
            "unexpected drive response",
        )
    }

    fn remote_error(error: &std::io::Error, stage: FailureStage) -> Self {
        let endpoint = shepr_launch::EndpointFailure::from_error(error);
        Self::Error {
            login_refused: endpoint.requires_authentication(),
            failure: ErrorBody {
                code: ApiErrorCode::TransportError,
                stage,
                pane_id: None,
                message: match stage {
                    FailureStage::Refused => {
                        fleet::compact_failure(endpoint.disposition(), endpoint.message())
                    }
                    // After send, shell diagnostics may quote the request. Keep
                    // only the typed cause, even for errors outside ssh's exit path.
                    FailureStage::Unconfirmed => fleet::compact_failure(
                        endpoint.disposition(),
                        &"remote drive reply unconfirmed",
                    ),
                },
            },
        }
    }

    fn render(self, action: &Action, label: &str, local: bool) -> (Value, bool) {
        let (report, boot) = match (self, action) {
            (Self::Read(status, boot), Action::Read(_)) => (Self::Status(status), Some(boot)),
            (Self::Status(_), Action::Read(_)) => (Self::invalid_response(), None),
            (report, _) => (report, None),
        };
        let (mut row, outcome, error) = match report {
            Self::Expired if matches!(action, Action::Wait { .. }) => (json!({}), "unknown", false),
            Self::Directory {
                host,
                present,
                inventory,
            } if matches!(action, Action::Project(_)) => (
                json!({"host": host, "present": present,"catalog":inventory}),
                "ok",
                false,
            ),
            Self::List(workspaces, catalog) if matches!(action, Action::List) => {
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
                let (outcome, failed) = match Receipt::observe(&status, action) {
                    Receipt::Accepted => ("accepted", false),
                    Receipt::Pending => ("unknown", false),
                    Receipt::LaunchFailed => ("failed", true),
                    Receipt::Superseded => {
                        return Self::failure(
                            ApiErrorCode::SubmissionReplaced,
                            FailureStage::Unconfirmed,
                            "submission no longer current, use read",
                        )
                        .render(action, label, local);
                    }
                    // A read describes the pane, whatever became of its launch.
                    Receipt::Unavailable(ApiErrorCode::LaunchUnconfirmed)
                        if matches!(action, Action::Read(_)) =>
                    {
                        ("failed", true)
                    }
                    Receipt::Unavailable(ApiErrorCode::LaunchUnconfirmed) => {
                        return Self::Error {
                            login_refused: false,
                            failure: ErrorBody {
                                code: ApiErrorCode::LaunchUnconfirmed,
                                stage: FailureStage::Unconfirmed,
                                message: "could not confirm agent launch".into(),
                                // The owner has to look at that pane.
                                pane_id: Some(status.pane_id.to_string()),
                            },
                        }
                        .render(action, label, local);
                    }
                    Receipt::Unavailable(_) => {
                        return Self::invalid_response().render(action, label, local);
                    }
                };
                let mut row = json!(status);
                if let Some(boot) = boot {
                    row["boot_id"] = json!(boot);
                }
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
                failure,
                login_refused,
            } => {
                // A refusal for another pane cannot rule out this send.
                if let (Some(expected), Some(actual)) = (action.pane(), failure.pane_id.as_deref())
                    && expected != actual
                {
                    return Self::invalid_response().render(action, label, local);
                }
                // Refusing an observation says nothing about the earlier send.
                let outcome = match action {
                    Action::Wait { .. } => "unknown",
                    Action::Start(_) | Action::Prompt(_)
                        if failure.stage == FailureStage::Unconfirmed =>
                    {
                        "unknown"
                    }
                    _ => "failed",
                };
                let mut row = json!({
                    "error": failure.message, "code": failure.code, "stage": failure.stage,
                });
                if let Some(id) = failure.pane_id {
                    row["pane_id"] = json!(id);
                }
                if login_refused {
                    row["login_refused"] = json!(true);
                }
                (row, outcome, true)
            }
            _ => return Self::invalid_response().render(action, label, local),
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
    let call = match command {
        Command::Receive => return receive(),
        Command::ListAll => None,
        Command::Call { machine, action } => {
            check_prompt(action).map_err(std::io::Error::other)?;
            Some((machine.as_str(), action.as_ref()))
        }
    };
    let paths = AppPaths::resolve_with_config()?;
    let master = pinned.is_some();
    let show = pinned.as_ref().is_some_and(|(_, show)| *show);
    let fleet = match pinned {
        Some((fleet, _)) => fleet,
        None => fleet::load(&paths)?,
    };
    let Some((label, action)) = call else {
        return list_all(&paths, &fleet);
    };
    let here = fleet.local_label.as_str();
    let (output, error) = if label == here {
        if matches!(action, Action::Project(_)) {
            Report::failed("project preview requires a remote machine").render(action, here, true)
        } else {
            local(&paths, action).render(action, here, true)
        }
    } else if let Some(m) = fleet.machines.iter().find(|m| m.label.as_str() == label) {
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
            let (mut row, error) = project::preview(label, name, host, *present);
            row["catalog"] = inventory.clone();
            (row, error)
        } else {
            report.render(action, label, false)
        }
    } else {
        Report::failed("unknown machine, use shepr drive list").render(action, label, false)
    };
    let output = if show {
        without_content(output)
    } else if master {
        bounded(output, matches!(action, Action::Read(_)))
    } else {
        output
    };
    write_report(&output)?;
    Ok(i32::from(error))
}

fn receive() -> CliResult<i32> {
    let delivery: Delivery = read_envelope()?;
    // SSH discards the response on nonzero exit. A pre-dispatch
    // refusal is a complete report, even for a send.
    let result = match delivery.checked() {
        Ok(action) => match AppPaths::resolve() {
            Ok(paths) => local(&paths, &action),
            Err(_) => Report::failure(
                ApiErrorCode::ServerUnavailable,
                FailureStage::Refused,
                "cannot resolve receiver paths",
            ),
        },
        Err(reason) => Report::failed(reason),
    };
    write_report(&json!(result))?;
    Ok(0)
}

// Fleet dispatch takes no action from the caller. Only list can fan out.
fn list_all(paths: &AppPaths, fleet: &fleet::Fleet) -> CliResult<i32> {
    let action = &Action::List;
    let fleet_rows = || {
        on_every_machine(&fleet.machines, |machine| {
            remote(paths, machine, action).render(action, machine.label.as_str(), false)
        })
    };
    let rows = std::thread::scope(|scope| {
        let remote = std::thread::Builder::new().spawn_scoped(scope, fleet_rows);
        let mut rows = vec![local(paths, action).render(action, fleet.local_label.as_str(), true)];
        rows.extend(match remote {
            Ok(remote) => remote.join().expect("drive fleet worker"),
            // Without a thread the machines answer after this host.
            Err(_) => fleet_rows(),
        });
        rows
    });
    let error = rows.iter().any(|(_, error)| *error);
    let machines: Vec<_> = rows.into_iter().map(|(row, _)| row).collect();
    write_report(&json!({"machines": machines}))?;
    Ok(i32::from(error))
}

// Never replace a lost report with a refusal, including on the SSH receiver.
fn write_report(output: &Value) -> CliResult<()> {
    super::write_cli_output(format_args!("{output}\n")).map_err(|error| {
        super::CliError::Message(format!(
            "cannot write drive report: {error}. Delivery may be unknown. Do not resend."
        ))
    })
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
        Err(error) => return Report::remote_error(&error, FailureStage::Refused),
    };
    let delivery = json!({
        "build": shepr_protocol::BuildIdentity::for_this_build(),
        "action": action,
    });
    match receiver.send(&delivery.to_string(), action.budget()) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| Report::invalid_response()),
        Err(error) => Report::remote_error(&error, FailureStage::Unconfirmed),
    }
}

impl Action {
    fn pane(&self) -> Option<&str> {
        match self {
            Self::Prompt(p) => Some(&p.pane_id),
            Self::Wait { target, .. } | Self::Read(target) => Some(&target.pane_id),
            Self::Start(_) | Self::List | Self::Project(_) => None,
        }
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
    let request = Request::drive(method);
    let client = ApiClient::local(paths);
    if matches!(action, Action::Wait { .. }) {
        return wait(
            action.budget(),
            action,
            Instant::now,
            std::thread::sleep,
            |deadline| poll(paths, &client, &request, action, Some(deadline)),
        );
    }
    poll(paths, &client, &request, action, None)
}

fn wait(
    budget: Duration,
    action: &Action,
    now: impl Fn() -> Instant,
    sleep: impl Fn(Duration),
    mut poll: impl FnMut(Instant) -> Report,
) -> Report {
    let deadline = now() + budget;
    let mut pending = None;
    while now() < deadline {
        match poll(deadline) {
            Report::Status(status) => {
                // A queue program that is not there can never bring a receipt.
                // The report stays unknown, and nothing is sent again.
                if Receipt::observe(&status, action) != Receipt::Pending
                    || status.transport.is_some_and(DriveTransport::never_started)
                {
                    return Report::Status(status);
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
    pending.unwrap_or(Report::Expired)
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
            .map_err(ApiClientDeadlineError::into_client_error),
        None => client.ping(),
    };
    let boot = match ping {
        Ok(pong) if !pong.build_id.is_this_build() => {
            return Report::failure(
                ApiErrorCode::ServerUnavailable,
                FailureStage::Refused,
                "server build mismatch",
            );
        }
        Ok(pong) if pong.stopping || pong.starting => {
            return Report::failure(
                ApiErrorCode::ServerUnavailable,
                FailureStage::Refused,
                "server is stopping or starting",
            );
        }
        Ok(pong) => pong.boot_id,
        Err(error) => return poll_error(deadline, error, FailureStage::Refused),
    };
    let observed = request.clone().observed(boot.clone());
    let result = match client.poll(&observed, deadline) {
        Ok(response) => response.result,
        Err(ApiClientDeadlineError::Connect(error)) => {
            return poll_error(deadline, ApiClientError::Io(error), FailureStage::Refused);
        }
        Err(ApiClientDeadlineError::Request(error)) => {
            return poll_error(deadline, error, FailureStage::Unconfirmed);
        }
    };
    server_report(action, result, paths, |status| match client.ping() {
        Ok(pong) if pong.boot_id == boot && pong.build_id.is_this_build() && !pong.stopping => {
            Report::Read(status, boot)
        }
        Err(error) => poll_error(None, error, FailureStage::Unconfirmed),
        _ => Report::failure(
            ApiErrorCode::ServerUnavailable,
            FailureStage::Unconfirmed,
            "server changed during read",
        ),
    })
}

// Check the socket result before loading a catalog or forwarding over SSH.
// Rendering checks the report again against the caller's original action.
fn server_report(
    action: &Action,
    result: ResponseResult,
    paths: &AppPaths,
    confirm_read: impl FnOnce(DriveStatus) -> Report,
) -> Report {
    match (action, result) {
        (Action::List, ResponseResult::DriveList { workspaces }) => Report::List(
            workspaces,
            paths.home_dir().map_or_else(Catalog::missing_home, |home| {
                Catalog::inventory(home.as_path())
            }),
        ),
        (Action::Read(_), ResponseResult::Drive(status)) => confirm_read(status),
        (
            Action::Start(_) | Action::Prompt(_) | Action::Wait { .. },
            ResponseResult::Drive(status),
        ) => Report::Status(status),
        _ => Report::invalid_response(),
    }
}

fn poll_error(deadline: Option<Instant>, error: ApiClientError, stage: FailureStage) -> Report {
    if matches!(&error, ApiClientError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut)
        && deadline.is_some_and(|end| Instant::now() >= end)
    {
        return Report::Expired;
    }
    match error {
        ApiClientError::ErrorResponse(response) => {
            let mut failure = response.error;
            // An error answering the probe precedes the drive request.
            if stage == FailureStage::Refused {
                failure.stage = stage;
            }
            Report::Error {
                failure,
                login_refused: false,
            }
        }
        ApiClientError::Io(error) => {
            let code = if error.kind() == std::io::ErrorKind::TimedOut {
                ApiErrorCode::Timeout
            } else {
                ApiErrorCode::TransportError
            };
            Report::failure(code, stage, error.to_string())
        }
        _ => Report::failure(
            ApiErrorCode::InvalidResponse,
            stage,
            "no valid server response",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_untargeted_list_selects_the_fleet() {
        let parse_args = |args: &[&str]| {
            let matches = super::super::spec::drive_command()
                .try_get_matches_from(args.iter().copied())
                .ok()?;
            parse(&matches).ok()
        };
        assert!(matches!(
            parse_args(&["drive", "list"]),
            Some(Command::ListAll)
        ));
        assert!(matches!(
            parse_args(&["drive", "list", "desk"]),
            Some(Command::Call { machine, action })
                if machine == "desk" && matches!(*action, Action::List)
        ));
        assert!(parse_args(&["drive", "start", "oak", "task"]).is_none());
        assert!(parse_args(&["drive", "prompt", "w1:p1", "offer", "task"]).is_none());
    }

    #[test]
    fn swapped_socket_results_and_remote_reports_cannot_confirm_a_send() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = AppPaths::resolve().expect("paths");
        let prompt = Action::Prompt(DrivePrompt {
            pane_id: target().pane_id,
            offer: "offer".into(),
            text: "task".into(),
        });
        let list = ResponseResult::DriveList { workspaces: vec![] };
        let status = ResponseResult::Drive(observation());
        for (action, result) in [(&prompt, list), (&Action::List, status)] {
            let report = server_report(action, result, &paths, |_| panic!("unexpected read"));
            assert!(matches!(report, Report::Error { .. }));
            let (row, error) = report.render(action, "desk", true);
            assert!(error);
            assert_eq!(row["code"], "invalid_response");
        }

        let mut malformed = observation();
        malformed.acceptance = Acceptance::Accepted;
        malformed.submission = None;
        let wrong_pane = shepr_api::error::ApiError::pane_not_found("w1:p2").refused();
        let refusal = Report::Error {
            failure: wrong_pane.into_body(),
            login_refused: false,
        };
        let list = Report::List(vec![], Catalog::missing_home());
        let read = Action::Read(target());
        for (action, report, outcome) in [
            (&prompt, list, "unknown"),
            (&prompt, Report::Expired, "unknown"),
            (&prompt, Report::Status(malformed), "unknown"),
            (&prompt, refusal, "unknown"),
            (&Action::List, Report::Status(observation()), "failed"),
            (&read, Report::Status(observation()), "failed"),
        ] {
            let wire = serde_json::to_vec(&report).expect("encode report");
            let report: Report = serde_json::from_slice(&wire).expect("decode report");
            let (row, error) = report.render(action, "desk", false);
            assert!(error);
            assert_eq!(row["code"], "invalid_response");
            assert_eq!(row["outcome"], outcome);
            assert_eq!(row["stage"], "unconfirmed");
            assert!(row.get("acceptance").is_none());
        }
    }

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
                    profile: StartProfile::Unprofiled,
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
        let action: Action = serde_json::from_value(wire["action"].clone()).expect("action");
        let delivery: Delivery = serde_json::from_value(wire).expect("delivery");
        let Err(reason) = delivery.checked() else {
            panic!("mismatched receiver accepted a prompt")
        };
        let bytes = serde_json::to_vec(&Report::failed(reason)).expect("encode refusal");
        let received: Report = serde_json::from_slice(&bytes).expect("remote report");
        let (row, failed) = received.render(&action, "desk", false);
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
                &waiting("current"),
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
        let action = waiting("current");
        let missing = wait(DRIVE_POLL, &action, || start, |_| {}, |_| Report::Expired);
        let (row, failed) = missing.render(&action, "desk", true);
        assert!(!failed);
        assert_eq!(row["outcome"], "unknown");
        assert!(row.get("error").is_none());
    }

    #[test]
    fn wait_ends_early_only_when_the_transport_never_started() {
        use std::cell::Cell;

        let start = Instant::now();
        for (transport, expected) in [
            (DriveTransport::SpawnMissing, 1),
            (DriveTransport::SpawnFailed, 2),
            (DriveTransport::QueueExit { code: Some(7) }, 2),
            (DriveTransport::HookClosed, 2),
            (DriveTransport::Pending, 2),
        ] {
            let time = Cell::new(start);
            let mut calls = 0;
            let action = waiting("current");
            let report = wait(
                DRIVE_POLL * 2,
                &action,
                || time.get(),
                |delay| time.set(time.get() + delay),
                |_| {
                    calls += 1;
                    let mut status = observation();
                    status.transport = Some(transport);
                    Report::Status(status)
                },
            );
            assert_eq!(calls, expected, "{transport:?}");
            let (row, failed) = report.render(&action, "desk", true);
            assert!(!failed);
            assert_eq!(row["outcome"], "unknown");
        }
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
        let Ok(Command::Call { machine, action }) = parse(&matches) else {
            panic!("start")
        };
        assert_eq!(machine, "dm6");
        let Action::Start(p) = serde_json::from_value(json!(action)).expect("target") else {
            panic!("start")
        };
        assert_eq!(p.project, "straumr");
        assert!(p.profile == StartProfile::Named("write-l4".into()));
        assert_eq!(p.agent, DriveAgent::Codex);
        assert_eq!(p.text, task);
    }

    #[test]
    fn a_review_must_be_for_the_named_profile() {
        for (reviewed, accepted) in [("write-l4", true), ("light", false)] {
            let matches = super::super::spec::drive_command()
                .try_get_matches_from([
                    "drive",
                    "start",
                    "--profile=write-l4",
                    &format!("--expected-profile={}", json!({"name": reviewed})),
                    "--",
                    "dm6",
                    "straumr",
                    "task",
                ])
                .expect("profile");
            let parsed = parse(&matches);
            assert_eq!(parsed.is_ok(), accepted);
            if !accepted {
                assert!(matches!(&parsed, Err(ParseError::Conflict(_))));
            }
            if let Ok(Command::Call { action, .. }) = parsed {
                let Action::Start(start) = *action else {
                    panic!("start")
                };
                assert!(matches!(start.profile, StartProfile::Reviewed(_)));
            }
        }
    }

    #[test]
    fn malformed_review_is_distinct_from_a_schema_error_and_never_quoted() {
        let matches = super::super::spec::drive_command()
            .try_get_matches_from([
                "drive",
                "start",
                "--profile=test",
                r#"--expected-profile="private-value""#,
                "desk",
                "project",
                "task",
            ])
            .expect("syntactically valid options");
        let Err(error) = parse(&matches) else {
            panic!("invalid review accepted");
        };
        assert_eq!(error, ParseError::InvalidReview);
        assert_eq!(error.to_string(), "invalid expected profile JSON");
        let wrong_type = clap::Command::new("drive")
            .subcommand(
                clap::Command::new("list").arg(
                    clap::Arg::new("machine")
                        .action(clap::ArgAction::SetTrue)
                        .long("machine"),
                ),
            )
            .try_get_matches_from(["drive", "list", "--machine"])
            .expect("test schema");
        assert!(matches!(parse(&wrong_type), Err(ParseError::Mismatch)));
    }

    #[test]
    fn refusal_survives_discovery_and_unknown_delivery() {
        let refusal = std::io::Error::other(shepr_launch::EndpointFailure::ssh(
            shepr_launch::SshFailureClass::Authentication,
            "private-diagnostic",
        ));
        let action = Action::Prompt(DrivePrompt {
            pane_id: "w1:p1".into(),
            offer: "offer".into(),
            text: "task".into(),
        });
        for (stage, expected) in [
            (FailureStage::Refused, "failed"),
            (FailureStage::Unconfirmed, "unknown"),
        ] {
            let (row, failed) =
                Report::remote_error(&refusal, stage).render(&action, "desk", false);
            let (wait, error) =
                Report::remote_error(&refusal, stage).render(&waiting("current"), "desk", false);
            assert!(error);
            assert_eq!(wait["outcome"], "unknown");
            assert!(failed);
            assert_eq!(row["login_refused"], true);
            assert!(
                row["error"]
                    .as_str()
                    .is_some_and(|s| s.contains("SSH login"))
            );
            assert_eq!(
                row.to_string().contains("private-diagnostic"),
                stage == FailureStage::Refused
            );
            assert_eq!(row["outcome"], expected);
        }
        let other = std::io::Error::other("Permission denied (publickey).");
        let (row, _) =
            Report::remote_error(&other, FailureStage::Refused).render(&action, "desk", false);
        assert!(row.get("login_refused").is_none());
        let (row, _) =
            Report::remote_error(&other, FailureStage::Unconfirmed).render(&action, "desk", false);
        assert!(row.get("login_refused").is_none());
        assert!(!row.to_string().contains("Permission denied"));
    }

    #[test]
    fn private_machine_names_stay_out_of_the_whole_catalog() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let config = env.path().join("config");
        env.set(shepr_core::env::EnvVar::XdgConfigHome, &config);
        for dir in [
            home.join("Programs/deploy"),
            home.join("Programs/cowbell"),
            config.join("hrafnar"),
        ] {
            std::fs::create_dir_all(dir).expect("directory");
        }
        std::fs::write(
            config.join("hrafnar/config.toml"),
            "[_hosts.'Green.Example']",
        )
        .expect("registry");
        std::fs::write(
            home.join("Programs/cowbell/cowbell.toml"),
            "root='/garden'
user='x'
hosts=['green.example']
repos=['fern']
[build]
install=['fern']",
        )
        .expect("cowbell");
        std::fs::write(
            home.join("Programs/deploy/deploy.toml"),
            "[defaults]
host='Green.Example'
[projects.fern]
type='rust'",
        )
        .expect("deploy");
        let catalog = json!(Catalog::inventory(&home));
        assert!(
            !catalog
                .to_string()
                .to_ascii_lowercase()
                .contains("green.example")
        );
        let label = "private-v1-5caa27947a6160d8";
        assert_eq!(catalog["machines"], json!([label]));
        assert_eq!(catalog["fleet"]["fern"]["checkouts"], json!([label]));
        assert_eq!(catalog["fleet"]["fern"]["builds"], json!([label]));
        assert_eq!(catalog["entries"]["fern"]["deploy"]["destination"], label);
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
        let (row, _) = report.render(&Action::Read(target()), "desk", false);
        assert_eq!(row["boot_id"], boot.as_str());
        assert_eq!(row["machine"], "desk");
    }

    #[test]
    fn read_still_describes_a_pane_whose_launch_was_lost() {
        let boot = shepr_protocol::BootId::from_process_clock(17, Ok(Duration::ZERO));
        let mut status = observation();
        status.launch = DriveLaunch::Failed;
        status.submission = None;
        let (row, failed) =
            Report::Read(status, boot).render(&Action::Read(target()), "desk", false);
        assert!(failed);
        assert_eq!(row["outcome"], "failed");
        assert_eq!(row["directory"], "project");
        assert_eq!(row["pane_id"], "w1:p1");
    }

    fn target() -> PaneTarget {
        PaneTarget {
            pane_id: "w1:p1".into(),
        }
    }

    fn waiting(id: &str) -> Action {
        Action::Wait {
            target: target(),
            submission: id.into(),
            seconds: 1,
        }
    }

    fn observation() -> DriveStatus {
        DriveStatus {
            profile: None,
            agent: None,
            directory: "project".into(),
            origin: None,
            pane_id: "w1:p1".parse().expect("pane"),
            launch: DriveLaunch::Started,
            launch_refused: false,
            state: Some(shepr_api::schema::AgentStatus::Idle),
            offer: Some("offer".into()),
            submission: Some("current".into()),
            submission_agent: None,
            transport: None,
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
        let (row, _) = Report::Status(status).render(&waiting("current"), "desk", false);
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
        assert_eq!(
            Receipt::observe(&status, &waiting("current")),
            Receipt::Pending
        );
        let render = |s, id| Report::Status(s).render(&waiting(id), "bygg", true);
        let (row, error) = render(status.clone(), "current");
        assert!(!error);
        assert_eq!(row["outcome"], "unknown");
        status.acceptance = Acceptance::Accepted;
        assert_eq!(render(status.clone(), "current").0["outcome"], "accepted");
        let (row, error) = render(status, "old");
        assert!(error);
        assert_eq!(row["outcome"], "unknown");
        assert_eq!(row["code"], "submission_replaced");
        assert!(row.get("acceptance").is_none());
    }

    #[test]
    fn only_a_refusal_can_rule_out_a_send_and_never_an_earlier_send() {
        use shepr_api::error::FailureStage::{Refused, Unconfirmed};

        let start = Action::Start(DriveStart {
            profile: StartProfile::Unprofiled,
            agent: DriveAgent::Claude,
            project: "shepr".into(),
            text: "private".into(),
        });
        let prompt = Action::Prompt(DrivePrompt {
            pane_id: target().pane_id,
            offer: "offer".into(),
            text: "private".into(),
        });
        for (action, refused, lost) in [
            (start, "failed", "unknown"),
            (prompt, "failed", "unknown"),
            (waiting("current"), "unknown", "unknown"),
            (Action::Read(target()), "failed", "failed"),
            (Action::List, "failed", "failed"),
            (Action::Project("oak".into()), "failed", "failed"),
        ] {
            let timeout = || ApiClientError::Io(std::io::ErrorKind::TimedOut.into());
            let refusal = shepr_api::error::ApiError::pane_not_found("w1:p1").refused();
            let reply = |error: shepr_api::error::ApiError| {
                ApiClientError::ErrorResponse(shepr_api::schema::ErrorResponse {
                    id: None,
                    error: error.into_body(),
                })
            };
            let dropped =
                shepr_api::error::ApiError::new(ApiErrorCode::ServerUnavailable, "lost reply");
            for (report, outcome, stage) in [
                (poll_error(None, timeout(), Refused), refused, "refused"),
                (
                    poll_error(None, reply(refusal), Unconfirmed),
                    refused,
                    "refused",
                ),
                (
                    poll_error(None, reply(dropped), Unconfirmed),
                    lost,
                    "unconfirmed",
                ),
                (
                    poll_error(None, timeout(), Unconfirmed),
                    lost,
                    "unconfirmed",
                ),
                (Report::invalid_response(), lost, "unconfirmed"),
            ] {
                let report: Report = serde_json::from_value(json!(report)).expect("remote hop");
                let (row, error) = report.render(&action, "desk", false);
                assert!(error);
                assert_eq!(row["outcome"], outcome);
                assert_eq!(row["stage"], stage);
                assert!(!row.to_string().contains("private"));
                if row["code"] == "pane_not_found" {
                    assert_eq!(row["pane_id"], "w1:p1");
                }
            }
            if matches!(
                action,
                Action::Start(_) | Action::Prompt(_) | Action::Wait { .. }
            ) {
                let mut status = observation();
                status.launch = DriveLaunch::Failed;
                let render = |s| Report::Status(s).render(&action, "desk", true);
                let (row, error) = render(status.clone());
                assert!(error);
                assert_eq!(row["outcome"], "unknown");
                assert_eq!(row["code"], "launch_unconfirmed");
                assert_eq!(row["pane_id"], "w1:p1");
                status.launch_refused = true;
                let (row, error) = render(status.clone());
                assert!(error);
                assert_eq!(row["outcome"], "failed");
                status.acceptance = Acceptance::Accepted;
                assert_eq!(render(status.clone()).0["outcome"], "unknown");
                status.launch = DriveLaunch::Started;
                status.launch_refused = false;
                status.submission = None;
                assert_eq!(render(status).0["outcome"], "unknown");
            }
        }
    }

    #[test]
    fn a_different_pane_or_submission_cannot_confirm_even_launch_failure() {
        for launch in [DriveLaunch::Started, DriveLaunch::Failed] {
            let mut status = observation();
            status.launch = launch;
            let action = waiting("current");
            status.launch_refused = launch == DriveLaunch::Failed;
            status.submission = Some("new".into());
            assert_eq!(Receipt::observe(&status, &action), Receipt::Superseded);
            status.submission = Some("current".into());
            status.pane_id = "w1:p2".parse().expect("pane");
            assert_eq!(
                Receipt::observe(&status, &action),
                Receipt::Unavailable(ApiErrorCode::InvalidResponse)
            );
        }
    }
}
