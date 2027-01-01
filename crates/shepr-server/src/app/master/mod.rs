//! Lazy local conversation worker. The server loop never waits for disk,
//! model output or a drive command (which may itself call this server).
//!
//! There is one Master, on the host the API schema names, shared by every
//! client. A client that cannot reach it says so and keeps the draft. It never
//! opens a conversation of its own instead. The transcript outlives a session,
//! but a new session gets no orders or evidence from before it. Decisions and
//! session choices hold only for the revision that was on screen.
mod bz;
mod deploy;
mod history;
mod policy;
mod process;
mod readings;
mod routes;

use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use shepr_api::error::{ApiError, ApiErrorCode, ApiResult};
use shepr_api::schema::ResponseResult;
use shepr_api::schema::master::{Action, Command, Event, State};
use tokio::sync::{mpsc, oneshot, watch};

use crate::limits::{MASTER_CALL, MASTER_STEPS};
use history::History;
use shepr_api::schema::master::{ProcessReport, Runtime};

type Request = (Command, Box<dyn FnOnce(ApiResult) + Send>);
type Job = BoxFuture<'static, (Event, Vec<Action>)>;

#[derive(Debug)]
struct CallFailure(String);

impl std::fmt::Display for CallFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CallFailure {}

fn failure(message: &'static str) -> io::Error {
    io::Error::other(CallFailure(message.into()))
}

fn safe_reason(error: &io::Error) -> Option<&str> {
    error
        .get_ref()?
        .downcast_ref::<CallFailure>()
        .map(|e| e.0.as_str())
}

pub(super) fn owns_master(host: Option<&shepr_platform::HostNames>) -> bool {
    host.is_some_and(|h| {
        h.short()
            .eq_ignore_ascii_case(shepr_api::schema::master::HOST)
    })
}

struct Location {
    client_config: Option<PathBuf>,
    limits: super::usage::ReplyLimits,
    drive: fn(&Location) -> io::Result<PathBuf>,
    directory: PathBuf,
    socket: PathBuf,
    ttl: u32,
    strict: bool,
    model: Option<String>,
    effort: Option<String>,
}

pub(super) struct Worker {
    requests: mpsc::Sender<Request>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            shepr_platform::structured_log!(
                ERROR,
                event = persist.master,
                outcome = Error,
                phase = "join",
                error_kind = "panic",
                "Master worker panicked"
            );
        }
    }
}

fn worker_error(
    phase: &'static str,
    directory: &std::path::Path,
    revision: usize,
    error: &io::Error,
) {
    shepr_platform::structured_log!(
        ERROR, event = persist.master, outcome = Error,
        phase = phase, path = %directory.display(), revision = revision,
        error_kind = ?error.kind(), "Master worker failure"
    );
}

impl super::App {
    pub(crate) fn master_request(
        &mut self,
        command: Command,
        reply: impl FnOnce(ApiResult) + Send + 'static,
    ) {
        let Some(session) = &self.master_session else {
            reply(Err(ApiError::new(
                ApiErrorCode::ServerUnavailable,
                format!("Master runs only on {}", shepr_api::schema::master::HOST),
            )));
            return;
        };
        if self.master.is_none() {
            let location = Location {
                client_config: self.paths.client_config_file(),
                limits: self
                    .usage
                    .as_ref()
                    .map_or_else(super::usage::ReplyLimits::default, |u| u.limits.clone()),
                drive: |_| Ok(shepr_platform::launch_executable()?.with_file_name("shepr")),
                ttl: session.master_session_ttl_minutes,
                strict: session.master_approve_all,
                model: session.master_model.clone(),
                effort: session.master_effort.clone(),
                directory: self.paths.data_dir().join("master"),
                socket: self.paths.server_address().socket().into(),
            };
            let (requests, rx) = mpsc::channel(shepr_api::MAX_APP_REQUESTS_IN_FLIGHT);
            let (stop, stopped) = oneshot::channel();
            let directory = location.directory.clone();
            let thread = std::thread::Builder::new()
                .name("master".into())
                .spawn(move || {
                    match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(runtime) => runtime.block_on(async {
                            tokio::select! {
                                biased;
                                _ = stopped => {}
                                _ = serve(location, rx) => {}
                            }
                        }),
                        Err(error) => worker_error("runtime", &location.directory, 0, &error),
                    }
                });
            let thread = match thread {
                Ok(thread) => thread,
                Err(error) => {
                    worker_error("spawn", &directory, 0, &error);
                    reply(Err(ApiError::new(
                        ApiErrorCode::ServerUnavailable,
                        "Could not start Master worker",
                    )));
                    return;
                }
            };
            self.master = Some(Worker {
                requests,
                stop: Some(stop),
                thread: Some(thread),
            });
        }
        if let Some(worker) = &self.master {
            enqueue(&worker.requests, (command, Box::new(reply)));
        } else {
            reply(Err(unavailable()));
        }
    }

    pub(crate) fn stop_master(&mut self) {
        if let Some(worker) = &mut self.master {
            worker.stop.take();
        }
    }
}

fn enqueue(requests: &mpsc::Sender<Request>, request: Request) {
    match requests.try_send(request) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full((_, reply))) => {
            reply(Err(ApiError::new(
                ApiErrorCode::EndpointBusy,
                "Master request queue is full",
            )));
        }
        Err(mpsc::error::TrySendError::Closed((_, reply))) => reply(Err(unavailable())),
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        ApiErrorCode::ServerUnavailable,
        "Master worker stopped. Check server logs and history before sending more orders. Restart the server to reconnect.",
    )
}

#[derive(Default)]
struct Turn {
    interrupt: Option<oneshot::Sender<()>>,
    routes: Option<Arc<routes::Routes>>,
    pending: Option<Event>,
    orders: Option<Vec<Event>>,
    draft: Option<watch::Receiver<String>>,
}

struct Service {
    readings: readings::Readings,
    report: Option<watch::Receiver<process::Call>>,
    location: Arc<Location>,
    history: History,
    turn: Turn,
    job: Option<Job>,
}

/// Opens the conversation, or tells every client why it cannot until it can.
/// The file stays as it is, and the owner can repair or move it without
/// restarting the server and its panes. `None` once nobody can ask any more.
async fn opened(
    directory: &std::path::Path,
    requests: &mut mpsc::Receiver<Request>,
) -> Option<History> {
    let mut last_error = None;
    loop {
        let error = match History::open(directory) {
            Ok(history) => return Some(history),
            Err(error) => error,
        };
        let message = error.kind();
        if last_error.as_ref() != Some(&message) {
            shepr_platform::structured_log!(
                ERROR, event = persist.master, outcome = Error,
                path = %directory.display(), error_kind = ?message, "cannot open Master conversation"
            );
            last_error = Some(message);
        }
        // Clients show the text of an invalid request, and rightly read it as
        // proof that nothing was sent.
        let reason = format!(
            "Can't open the saved conversation: {error}. Nothing was sent and {} is kept. Repair or move conversation.jsonl there. Master tries again by itself.",
            directory.display()
        );
        // clock-io-ok: spaces attempts to open a real file.
        let retry = tokio::time::Instant::now() + crate::limits::MASTER_REOPEN;
        while tokio::time::Instant::now() < retry {
            let (_, reply) = requests.recv().await?;
            reply(invalid(&reason));
        }
    }
}

async fn serve(location: Location, mut requests: mpsc::Receiver<Request>) {
    let Some(history) = opened(&location.directory, &mut requests).await else {
        return;
    };
    let mut service = Service {
        readings: Default::default(),
        report: None,
        turn: Turn::default(),
        location: Arc::new(location),
        history,
        job: None,
    };
    service.resume_deploy();
    loop {
        tokio::select! {
            Some((event, orders)) = service.run_job(), if service.job.is_some() => {
                if let Err(error) = service.complete(event, orders) {
                    worker_error("complete", &service.location.directory, service.history.summary().revision, &error);
                    break;
                }
            }
            request = requests.recv() => {
                let Some((command, reply)) = request else { break };
                match service.dispatch(command).await {
                    Ok(result) => { reply(result); }
                    Err(error) => {
                        worker_error("dispatch", &service.location.directory, service.history.summary().revision, &error);
                        reply(Err(unavailable()));
                        break;
                    }
                }
            }
        }
    }
}

fn invalid(reason: &str) -> ApiResult {
    Err(ApiError::new(ApiErrorCode::InvalidRequest, reason))
}

fn skipped(order: &Event, reason: &str) -> Event {
    let (Event::Running { action } | Event::Approval { action }) = order else {
        unreachable!("only sends are frozen in a batch");
    };
    let (description, task) = action.description();
    let mut text = format!("Skipped batch entry. {reason}\n{description}");
    if let Some(task) = task {
        text.push('\n');
        text.push_str(task);
    }
    Event::Advisory { text }
}

impl Service {
    async fn run_job(&mut self) -> Option<(Event, Vec<Action>)> {
        let result = self.job.as_mut()?.await;
        self.job = None;
        Some(result)
    }

    fn resume_deploy(&mut self) {
        let chat = self.history.summary();
        let Some(Event::Running {
            action: Action::Publish {
                project, target, ..
            },
        }) = self.history.last().cloned()
        else {
            return;
        };
        let path = shepr_paths::deploy_record(&self.location.directory, &chat.id, chat.revision);
        let (tx, rx) = watch::channel(String::new());
        self.turn.draft = Some(rx);
        self.job = Some(Box::pin(async move {
            let event = deploy::observe(&path, &project, &target, &tx).await;
            (process::deploy_result(event), vec![])
        }));
    }

    fn draft(&self) -> String {
        self.turn.draft.as_ref().map_or_else(String::new, |d| {
            let text = d.borrow();
            if text.trim_start().starts_with('{') {
                String::new()
            } else {
                text.clone()
            }
        })
    }

    async fn dispatch(&mut self, command: Command) -> io::Result<ApiResult> {
        let Command::Interrupt { id, revision } = command else {
            return self.request(command);
        };
        let current = self.history.summary();
        if current.id != id || current.revision != revision {
            return Ok(invalid("stale conversation"));
        }
        if self.history.held().is_some() {
            return Ok(invalid("Master is waiting for a session choice"));
        }
        if current.state == State::Blocked {
            return Ok(invalid("Master is waiting for approval"));
        }
        if current.state != State::Working || self.job.is_none() {
            return Ok(invalid("Master is idle"));
        }

        // Only a model call has a stop channel. Never pass its result to
        // complete: even a proposal racing the stop must not be acted on.
        if let Some(stop) = self.turn.interrupt.take()
            && stop.send(()).is_ok()
        {
            let _ = self.run_job().await;
        }
        // Dropping a drive call abandons the observation. A detached deploy
        // supervisor owns its own lifetime and record.
        self.job = None;
        self.turn = Turn::default();
        let mut session = self.history.session().clone();
        if let Some(rx) = self.report.take() {
            let call = rx.borrow();
            if call.replayed && !call.refused && call.id.is_some() {
                session.id = call.id.clone();
                session.report = call.report.clone();
            }
        }
        // Send the stop notice on the next step, never the stopped order.
        session.cursor = revision;
        // Stopped before a replacement session existed. A checkpoint would
        // end the recovery and the next order would start without a recap.
        if session.id.is_some() || !self.history.recovering() {
            self.history.stage_session(history::Update::Stop(session));
        }
        let text = match self.history.last() {
            Some(Event::Running {
                action: Action::Publish { .. },
            }) => {
                "Stopped by the owner. Any detached deploy continues independently. Its result is unknown."
            }
            Some(Event::Running { .. }) => {
                "Stopped by the owner. Any unconfirmed action or delivery remains unknown. Nothing will be retried."
            }
            _ => "Stopped by the owner.",
        };
        self.history.record(Event::Notice { text: text.into() })?;
        Ok(Ok(ResponseResult::MasterPage(
            self.history.page(revision, String::new())?,
        )))
    }

    fn request(&mut self, command: Command) -> io::Result<ApiResult> {
        let conversation = self.history.summary();
        let expired = self.history.expired(self.location.ttl, history::now());
        let id = match &command {
            Command::Status => {
                return Ok(Ok(ResponseResult::MasterStatus {
                    conversation,
                    runtime: Runtime {
                        expired,
                        held: self.history.held().map(str::to_owned),
                        directory: self.location.directory.display().to_string(),
                        requested_effort: self.location.effort.clone(),
                        report: self.report.as_ref().map_or_else(
                            || self.history.session().report.clone(),
                            |rx| {
                                let call = rx.borrow();
                                let previous = &self.history.session().report;
                                call.live_report(previous)
                            },
                        ),
                    },
                }));
            }
            Command::Interrupt { .. } => unreachable!("handled by dispatch"),
            Command::Session { id, .. }
            | Command::Turns { id, .. }
            | Command::Recent { id, .. }
            | Command::Read { id, .. }
            | Command::Say { id, .. }
            | Command::Decide { id, .. } => id,
        };
        if *id != conversation.id {
            return Ok(invalid("conversation changed"));
        }
        let (revision, event) = match command {
            Command::Status | Command::Interrupt { .. } => unreachable!(),
            Command::Session {
                revision,
                new,
                accounts,
                ..
            } => {
                if conversation.state != State::Idle
                    || revision != conversation.revision
                    || (!new && !expired)
                {
                    return Ok(invalid("Session changed or busy"));
                }
                if new {
                    self.readings.delivered = None;
                }
                let choice = if new {
                    Event::NewSession
                } else {
                    Event::Continued
                };
                if let Some(text) = self.history.held().map(str::to_owned) {
                    self.readings
                        .receive(self.history.held_accounts(history::now()));
                    self.history.stage(choice);
                    (revision, Event::Owner { text })
                } else {
                    self.readings.receive(accounts);
                    (revision, choice)
                }
            }
            Command::Turns { after, before, .. } => {
                if after > before
                    || before > conversation.revision
                    || shepr_api::schema::master::turn_end(after, before) != before
                {
                    return Ok(invalid("invalid turn range"));
                }
                return Ok(Ok(ResponseResult::MasterTurns {
                    rows: self.history.owners(after, before)?,
                }));
            }
            Command::Recent { before, .. } => {
                if before == 0 || before > conversation.revision {
                    return Ok(invalid("invalid page"));
                }
                let mut events = self
                    .history
                    .recent(before, crate::limits::MASTER_RECENT_EVENTS)?;
                // The window folds a report into its action and a receipt into
                // its send. Leave a split group for the preceding page. If a
                // group alone exceeds the byte budget, still advance the cursor.
                if let Some(first) = events.iter().position(|event| {
                    !matches!(
                        event,
                        Event::Report { .. }
                            | Event::Running {
                                action: Action::Wait { .. }
                            }
                    )
                }) {
                    events.drain(..first);
                }
                // Keep a decision with the proposal it answers, including
                // when the page boundary falls just after the approval.
                if before > events.len()
                    && matches!(events.first(), Some(Event::Denied | Event::Running { .. }))
                    && let Some(proposal @ Event::Approval { .. }) =
                        self.history.recent(before - events.len(), 1)?.pop()
                {
                    events.insert(0, proposal);
                }
                let draft = if before == conversation.revision {
                    self.draft()
                } else {
                    String::new()
                };
                return Ok(Ok(ResponseResult::MasterPage(
                    shepr_api::schema::master::Page {
                        conversation,
                        times: self.history.times(before, events.len())?,
                        events,
                        draft,
                    },
                )));
            }
            Command::Read { after, .. } => {
                let summary = conversation;
                if after > summary.revision {
                    return Ok(invalid("unknown conversation or cursor"));
                }
                let draft = self.draft();
                return Ok(Ok(ResponseResult::MasterPage(
                    self.history.page(after, draft)?,
                )));
            }
            Command::Say {
                id,
                revision,
                text,
                accounts,
            } => {
                if text.trim().is_empty() || text.len() > shepr_api::MAX_MASTER_ORDER_BYTES {
                    return Ok(invalid("invalid order"));
                }
                if conversation.state == State::Blocked {
                    let Some(approve) = shepr_api::schema::master::decision(&text) else {
                        return Ok(invalid("Answer yes, ja, no or nei."));
                    };
                    return self.request(Command::Decide {
                        id,
                        revision,
                        approve,
                    });
                }
                if conversation.state != State::Idle {
                    return Ok(invalid("conversation busy"));
                }
                if self.history.held().is_some() {
                    return Ok(invalid("Choose Continue or New session first"));
                }
                if revision != conversation.revision {
                    return Ok(invalid("stale conversation"));
                }
                if expired {
                    self.history.hold(text, readings::usable(accounts))?;
                    return Ok(Ok(ResponseResult::MasterPage(
                        self.history.page(revision, String::new())?,
                    )));
                }
                self.readings.receive(accounts);
                (revision, Event::Owner { text })
            }
            Command::Decide {
                revision, approve, ..
            } => {
                let Some(Event::Approval { action }) = self.history.last() else {
                    return Ok(invalid("no pending approval"));
                };
                let event = if approve {
                    Event::Running {
                        action: action.clone(),
                    }
                } else {
                    Event::Denied
                };
                (revision, event)
            }
        };
        if conversation.revision != revision {
            return Ok(invalid("stale conversation"));
        }
        self.advance(event)?;
        Ok(Ok(ResponseResult::MasterPage(
            self.history.page(revision, String::new())?,
        )))
    }

    fn complete(&mut self, mut event: Event, mut orders: Vec<Action>) -> io::Result<()> {
        self.turn.interrupt = None;
        if let Some(rx) = self.report.take() {
            let call = rx.borrow().clone();
            if call.refused
                && !call.replayed
                && !call.finished
                && self.history.session().id.is_some()
            {
                return self.advance(Event::Recovered);
            }
            if call.finished
                && let Some(snapshot) = call.snapshot
            {
                self.readings.delivered = Some(snapshot);
            }
            if call.compacted {
                self.readings.delivered = None;
                self.history.stage(Event::Compacted);
            }
            if call.finished {
                let session = history::Session {
                    id: call.id,
                    reply: history::now(),
                    report: call.report,
                    cursor: self.history.summary().revision,
                };
                self.history.stage_session(history::Update::Model(session));
            }
        }
        // A preview or a changed plan returns directly from the server.
        // Only its card may pass to Decide. Model JSON can never mint one.
        if matches!(
            event,
            Event::Approval {
                action: Action::Publish { .. }
            }
        ) && matches!(
            self.history.last(),
            Some(Event::Running {
                action: Action::Deployment {
                    operation: shepr_api::schema::master::DeployOperation::Preview,
                    ..
                } | Action::Publish { .. }
            })
        ) {
            return self.advance(event);
        }
        if event.state() == State::Idle {
            return self.advance(event);
        }
        let turn = &mut self.turn;
        let Some(routes) = &mut turn.routes else {
            return self.advance(Event::Fault {
                message: "Missing pinned machine routes. Give a new order.".into(),
            });
        };
        if let Event::Report { output, .. } = &event {
            Arc::make_mut(routes).observe(output);
        }
        if let Event::Running { action } | Event::Approval { action } = &event
            && let Some(text) = std::iter::once(action)
                .chain(&orders)
                .find_map(|a| routes.missing(a))
        {
            return self.advance(Event::Notice { text });
        }
        if let Event::Running { action } | Event::Approval { action } = &event {
            let proposed = std::iter::once(action).chain(&orders);
            if proposed.clone().any(|a| match a {
                Action::Start { .. } | Action::Prompt { .. } => !policy::valid_send(a),
                Action::Project { project, .. } => {
                    !shepr_config::projects::valid_project_name(project)
                }
                _ => false,
            }) {
                return self.advance(Event::Fault {
                    message: "Expected valid project names and nonblank drive prompts within the byte limit, with only tabs and newlines as controls.".into(),
                });
            }
            if !orders.is_empty()
                && !Self::fits(&self.history, std::iter::once(action).chain(&orders))
            {
                return self.advance(Event::Fault {
                    message: "The proposed sends and receipt waits exceed the remaining action budget. Ask for a smaller batch.".into(),
                });
            }
        }
        // Preflight resumes its exact proposal. Advance the batch only
        // after the send and its receipt wait have both finished.
        let mut plan = turn.pending.take();
        if plan.is_none()
            && turn.orders.as_ref().is_some_and(|v| !v.is_empty())
            && let Some(Event::Running { action }) = self.history.last()
            && policy::wait(action, &event).is_none()
            && matches!(event, Event::Report { .. })
        {
            if !policy::accepted(action, &event) {
                self.history.record(event)?;
                return self.advance(Event::Fault {
                    message: "I couldn't confirm the last delivery, so I stopped the batch. Check the pane before sending anything again.".into(),
                });
            }
            plan = turn.orders.as_mut().and_then(Vec::pop);
        }
        let resumed = plan.is_some();
        if let Some(plan) = plan
            && let Event::Report { output, .. } = &event
        {
            if output["outcome"] == "failed" && turn.orders.as_ref().is_none_or(Vec::is_empty) {
                // No send was attempted. Let the model explain the failed
                // lookup or use another healthy row.
                return self.advance(event);
            }
            // Give the model the real choices if it skipped discovery
            // and supplied a transcription absent from this machine.
            if let Event::Running {
                action: Action::Start { project, .. },
            }
            | Event::Approval {
                action: Action::Start { project, .. },
            } = &plan
                && let Some(names) = output["projects"].as_array()
                && !names.iter().any(|name| name == project)
            {
                if let Some(rest) = turn.orders.take() {
                    self.history.record(event)?;
                    for order in rest.iter().rev() {
                        self.history
                            .record(skipped(order, "The batch stopped at an unlisted project."))?;
                    }
                    return self
                        .advance(skipped(&plan, "The project isn't listed on this machine."));
                }
                return self.advance(event);
            }
            self.history.record(event)?;
            event = plan;
        }
        if matches!(event, Event::Running { .. } | Event::Approval { .. }) {
            let context = self.history.context()?;
            if !resumed {
                if let Event::Approval { action } | Event::Running { action } = &mut event {
                    let mut allowed = policy::allow_show(&context);
                    for next in std::iter::once(action).chain(orders.iter_mut().rev()) {
                        match next {
                            Action::Show { .. } if !allowed => {
                                return self.advance(Event::Notice {
                                    text: "Please ask me directly to open that pane.".into(),
                                });
                            }
                            Action::List { show, .. } => *show &= allowed,
                            Action::Start { show, .. } if *show => {
                                *show = allowed;
                                allowed = false;
                            }
                            _ => {}
                        }
                    }
                }
                let ask = policy::needs_decision(&context);
                if ask
                    && let Event::Running {
                        action: action @ (Action::Start { .. } | Action::Prompt { .. }),
                    } = event
                {
                    event = Event::Approval { action };
                }
                // Check every position against attempts before this proposal.
                // Only siblings frozen together may repeat after acceptance.
                turn.orders = None;
                if !orders.is_empty() {
                    if let Event::Running { action } | Event::Approval { action } = &event
                        && std::iter::once(action)
                            .chain(&orders)
                            .any(|next| policy::repeated(next, &context))
                    {
                        return self.advance(policy::duplicate_batch());
                    }
                    turn.orders = Some(
                        orders
                            .into_iter()
                            .map(|action| policy::invoke(action, ask))
                            .collect(),
                    );
                }
            }
            while let Some(explanation) = policy::unavailable(&event, &context, routes) {
                if turn.orders.is_some()
                    && let Event::Notice { text } = &explanation
                {
                    self.history.record(skipped(&event, text))?;
                }
                let Some(next) = turn.orders.as_mut().and_then(Vec::pop) else {
                    return self.advance(explanation);
                };
                event = next;
            }
            event = policy::check(
                event,
                &context,
                self.location.strict,
                &mut turn.pending,
                turn.orders.is_some(),
            );
        }
        if let Event::Running { action } | Event::Approval { action } = &event
            && self.turn.orders.is_some()
            && !Self::fits(&self.history, std::iter::once(action))
        {
            // The event can be the lookup for a send that waits behind it.
            let next = self.turn.pending.take().unwrap_or_else(|| event.clone());
            let rest = self.turn.orders.take().unwrap_or_default();
            for order in std::iter::once(&next).chain(rest.iter().rev()) {
                self.history
                    .record(skipped(order, "The action limit was reached."))?;
            }
        }
        self.advance(event)
    }

    // A batch is admitted by its sends and waits alone. Lookups it needs on the
    // way are not reserved, so they can use up the steps and leave the last
    // sends unsent. Accepted: which lookups are needed is known only as the
    // batch runs. One listing serves every start on its machine, and one may
    // already be in the turn, so reserving for each send would refuse batches
    // that finish. Stopping partway is safe. Each send has its receipt before
    // the next, and `complete` records every unsent one for the owner.
    fn fits<'a>(history: &History, actions: impl Iterator<Item = &'a Action>) -> bool {
        let cost: usize = actions
            .map(|action| match action {
                Action::Start { .. } | Action::Prompt { .. } => 2,
                _ => 1,
            })
            .sum();
        history.attempts() + cost <= MASTER_STEPS
    }

    fn advance(&mut self, event: Event) -> io::Result<()> {
        // Count durable attempts across approvals and restarts. A send
        // reserves the next slot for its implicit wait.
        let event = match &event {
            Event::Running { action } | Event::Approval { action }
                if !Self::fits(&self.history, std::iter::once(action)) =>
            {
                Event::Fault {
                    message: "I reached the action limit for this message. Check what ran before asking for the rest.".into(),
                }
            }
            _ => event,
        };
        let new_order = matches!(event, Event::Owner { .. });
        if event.state() == State::Idle || new_order {
            self.turn = Turn::default();
        } else {
            self.turn.draft = None;
        }
        let check_projects = matches!(event, Event::Report { .. })
            && matches!(self.history.last(),Some(Event::Running{action}) if policy::accepted(action,&event) || matches!(action,Action::Project{..}));
        let wait = match self.history.last() {
            Some(Event::Running { action }) => policy::wait(action, &event),
            _ => None,
        };
        if let Event::Approval { action } | Event::Running { action } = &event
            && !matches!(self.history.last(), Some(Event::Approval { .. }))
            && let Some(text) = self.readings.warning(action)
        {
            self.history.stage(Event::Advisory { text });
        }
        self.history.record(event)?;
        if new_order {
            let routes = self
                .location
                .client_config
                .as_deref()
                .ok_or_else(|| failure("Cannot locate client.toml for machine routes"))
                .and_then(routes::Routes::load);
            match routes {
                Ok(routes) => self.turn.routes = Some(Arc::new(routes)),
                Err(error) => {
                    return self.advance(Event::Fault {
                        message: safe_reason(&error)
                            .unwrap_or("Cannot read machine routes")
                            .into(),
                    });
                }
            }
        }
        if let Some(action) = wait {
            return self.advance(Event::Running { action });
        }
        if check_projects
            && self.turn.routes.as_ref().is_some_and(|r| r.can_preview())
            && let Some(project) = policy::preview(&self.history.context()?)
        {
            if Self::fits(&self.history, std::iter::once(&project)) {
                return self.advance(policy::invoke(project, self.location.strict));
            }
            self.history.record(Event::Advisory {
                text: "Action limit reached. Remaining project freshness checks skipped.".into(),
            })?;
        }
        if self.history.summary().state != State::Working {
            return Ok(());
        }
        let turn = &mut self.turn;
        let Some(routes) = turn.routes.clone() else {
            return self.advance(Event::Fault {
                message: "Missing pinned machine routes. Give a new order.".into(),
            });
        };
        if matches!(self.history.last(), Some(Event::Report { .. })) {
            turn.orders = None;
        }
        let (draft, rx) = watch::channel(String::new());
        turn.draft = Some(rx);
        let location = Arc::clone(&self.location);
        let context = self.history.context()?;
        let model_call = if matches!(context.last(), Some(Event::Running { .. })) {
            None
        } else {
            let session = self.history.session();
            let resume = session.id.clone();
            let recovering = self.history.recovering();
            let count = self
                .history
                .summary()
                .revision
                .saturating_sub(session.cursor);
            // A compaction drops the delivered limits, so the next call repeats
            // them. After a restart there are none to repeat, and an empty
            // list would tell the model that every machine is unknown.
            let lost = self.readings.received.is_some() && self.readings.delivered.is_none();
            let readings = (lost
                || matches!(context.last(), Some(Event::Owner { .. } | Event::Recovered)))
            .then(|| self.readings.clone());
            let (report, rx) = watch::channel(process::Call {
                id: resume.clone(),
                ..Default::default()
            });
            self.report = Some(rx);
            let (stop, cancel) = oneshot::channel();
            turn.interrupt = Some(stop);
            Some((resume, recovering, count, report, readings, cancel))
        };
        let record = shepr_paths::deploy_record(
            &location.directory,
            &self.history.summary().id,
            self.history.summary().revision,
        );

        let remaining = MASTER_STEPS.saturating_sub(self.history.attempts());
        self.job = Some(Box::pin(async move {
            let call = async {
                if let Some(Event::Running { action }) = context.last() {
                    process::execute(&location, action.clone(), &routes, &draft, &record)
                        .await
                        .map(|event| (event, vec![]))
                } else {
                    let (resume, recovering, count, report, readings, mut cancel) =
                        model_call.ok_or_else(|| io::Error::other("missing model call"))?;
                    if cancel.try_recv().is_ok() {
                        return Err(io::Error::from(io::ErrorKind::Interrupted));
                    }
                    let labels = routes.labels();
                    let mut extra = serde_json::json!({"actions_remaining":remaining});
                    let refused = routes.refused_labels();
                    if !refused.is_empty() {
                        extra["login_refused"] = serde_json::json!(refused);
                    }
                    if let Some(readings) = readings {
                        readings.attach(&mut extra, &labels, resume.is_none());
                        if extra.get("limits").is_some() {
                            let snapshot = (readings.current, labels.clone());
                            report.send_modify(|r| r.snapshot = Some(snapshot));
                        }
                    }
                    let input = model_input(&context, count, recovering, labels, &extra)?;
                    process::claude(&location, resume.as_deref(), input, draft, report, cancel)
                        .await
                }
            };
            let result = if matches!(
                context.last(),
                Some(Event::Running {
                    action: Action::Publish { .. }
                })
            ) {
                Ok(call.await)
            } else {
                tokio::time::timeout(MASTER_CALL, call).await
            };
            let (event, orders) = match result {
                Ok(Ok(event)) => event,
                Ok(Err(error)) => {
                    let phase = match context.last() {
                        Some(Event::Running {
                            action: Action::Start { .. } | Action::Prompt { .. },
                        }) => "Could not confirm delivery",
                        Some(Event::Running { .. }) => "Could not complete the tool call",
                        _ => "Claude call failed",
                    };
                    let reason =
                        safe_reason(&error).map_or_else(|| error.kind().to_string(), String::from);
                    (
                        Event::Fault {
                            message: format!(
                                "{phase} ({reason}). Any unconfirmed delivery remains unknown."
                            ),
                        },
                        vec![],
                    )
                }
                Err(_) => (
                    Event::Fault {
                        message: "Timed out. Any unconfirmed delivery remains unknown.".into(),
                    },
                    vec![],
                ),
            };
            (event, orders)
        }));
        Ok(())
    }
}

fn model_input(
    context: &[Event],
    count: usize,
    recovering: bool,
    machines: serde_json::Value,
    extra: &serde_json::Value,
) -> io::Result<String> {
    let owner = context
        .iter()
        .rposition(|e| matches!(e, Event::Owner { .. }))
        .ok_or_else(|| io::Error::other("missing order"))?;
    let mut rows = Vec::new();
    let start = if recovering {
        let mut recap = context[..owner]
            .iter()
            .rev()
            .filter_map(|e| match e {
                Event::Owner { text } => Some(("owner", text)),
                Event::Answer { text } => Some(("answer", text)),
                Event::Notice { text } => Some(("server", text)),
                Event::DeployResult { text } => Some(("deploy", text)),
                _ => None,
            })
            .take(crate::limits::MASTER_RECAP_MESSAGES)
            .map(|(speaker, text)| {
                (
                    speaker,
                    text.chars()
                        .take(crate::limits::MASTER_RECAP_CHARS)
                        .collect::<String>(),
                )
            })
            .collect::<Vec<_>>();
        recap.reverse();
        rows.push(serde_json::json!({"kind":"recap","background":recap}));
        owner
    } else {
        let start = context.len().saturating_sub(count);
        // A fault or restart can leave the checkpoint behind an abandoned order.
        // Without one, keep what precedes this order: it can be a stop notice.
        let abandoned = context
            .get(start..owner)
            .is_some_and(|rows| rows.iter().any(|e| matches!(e, Event::Owner { .. })));
        if abandoned { owner } else { start }
    };
    for e in &context[start..] {
        if matches!(
            e,
            Event::Held { .. } | Event::Continued | Event::Compacted | Event::Recovered
        ) {
            continue;
        }
        // The started link belongs to navigation. Show already loses reply
        // content at the CLI before the report reaches the ledger.
        let mut row = match e {
            Event::Report { output, .. } => {
                serde_json::json!({"kind":"report","output":Event::without_offer(output)})
            }
            _ => serde_json::to_value(e)?,
        };
        if matches!(e, Event::Running { .. } | Event::Approval { .. }) {
            row["action"] = Event::without_offer(&row["action"]);
        }
        if matches!(e, Event::Owner { .. }) {
            row["machines"] = machines.clone();
            if let (Some(target), Some(data)) = (row.as_object_mut(), extra.as_object()) {
                target.extend(data.clone());
            }
        }
        rows.push(row);
    }
    if let Some(row) = rows.last_mut()
        && let Some(remaining) = extra.get("actions_remaining")
    {
        row["actions_remaining"] = remaining.clone();
        if let Some(refused) = extra.get("login_refused") {
            // A resumed call may receive only the new report.
            row["machines"] = machines;
            row["login_refused"] = refused.clone();
        }
    }
    Ok(serde_json::to_string(&rows)?)
}

#[cfg(test)]
impl super::App {
    /// Puts the test in the place of the conversation worker. Dropping a
    /// received order is what a worker does that stops on a failed write.
    pub(crate) fn test_vanishing_master(&mut self) -> mpsc::Receiver<Request> {
        let (requests, orders) = mpsc::channel(1);
        self.master_session = Some(shepr_config::ValidatedSessionConfig {
            master_session_ttl_minutes: 1,
            master_approve_all: false,
            master_model: None,
            master_effort: None,
        });
        self.master = Some(Worker {
            requests,
            stop: None,
            thread: None,
        });
        orders
    }
}

#[cfg(test)]
mod tests;
