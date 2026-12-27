//! Lazy local conversation worker. The server loop never waits for disk,
//! model output or a drive command (which may itself call this server).
mod deploy;
mod history;
mod policy;
mod process;
mod routes;

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt};
use shepr_api::error::{ApiError, ApiErrorCode, ApiResult};
use shepr_api::schema::ResponseResult;
use shepr_api::schema::master::{Action, Command, Event, State};
use tokio::sync::{mpsc, oneshot, watch};

use crate::limits::{MASTER_ACTIVE, MASTER_CALL, MASTER_STEPS};
use history::History;
use shepr_api::schema::master::{ProcessReport, Runtime};

type Request = (Command, std::sync::mpsc::Sender<ApiResult>);
type Job = BoxFuture<'static, (String, Event, Vec<Action>)>;

struct Location {
    limits: super::usage::ReplyLimits,
    drive: fn(&Location) -> io::Result<PathBuf>,
    directory: PathBuf,
    socket: PathBuf,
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
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
    }
}

impl super::App {
    pub(crate) fn master_request(
        &mut self,
        command: Command,
        reply: &std::sync::mpsc::Sender<ApiResult>,
    ) {
        if self.master.is_none() {
            let location = Location {
                limits: self
                    .usage
                    .as_ref()
                    .map_or_else(super::usage::ReplyLimits::default, |u| u.limits.clone()),
                drive: |_| Ok(shepr_platform::launch_executable()?.with_file_name("shepr")),
                strict: self.master_session.master_approve_all,
                model: self.master_session.master_model.clone(),
                effort: self.master_session.master_effort.clone(),
                directory: self.paths.data_dir().join("master"),
                socket: self.paths.server_address().socket().into(),
            };
            let (requests, rx) = mpsc::channel(shepr_api::MAX_APP_REQUESTS_IN_FLIGHT);
            let (stop, stopped) = oneshot::channel();
            let thread = std::thread::Builder::new()
                .name("master".into())
                .spawn(move || {
                    if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        runtime.block_on(async {
                            tokio::select! {
                                biased;
                                _ = stopped => {}
                                _ = serve(location, rx) => {}
                            }
                        });
                    }
                });
            if let Ok(thread) = thread {
                self.master = Some(Worker {
                    requests,
                    stop: Some(stop),
                    thread: Some(thread),
                });
            }
        }
        if self
            .master
            .as_ref()
            .is_none_or(|w| w.requests.try_send((command, reply.clone())).is_err())
        {
            drop(reply.send(Err(unavailable())));
        }
    }

    pub(crate) fn stop_master(&mut self) {
        if let Some(worker) = &mut self.master {
            worker.stop.take();
        }
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        ApiErrorCode::ServerUnavailable,
        "master unavailable, check storage and restart before sending more orders",
    )
}

#[derive(Default)]
struct Turn {
    routes: Arc<routes::Routes>,
    pending: Option<Event>,
    orders: Option<Vec<Event>>,
    draft: Option<watch::Receiver<String>>,
}

struct Service {
    reports: HashMap<String, watch::Receiver<ProcessReport>>,
    location: Arc<Location>,
    history: History,
    ready: Option<tokio::process::Child>,
    turns: HashMap<String, Turn>,
    jobs: FuturesUnordered<Job>,
}

async fn serve(location: Location, mut requests: mpsc::Receiver<Request>) {
    let Ok(history) = History::open(&location.directory) else {
        while let Some((_, reply)) = requests.recv().await {
            drop(reply.send(Err(unavailable())));
        }
        return;
    };
    let mut service = Service {
        reports: HashMap::new(),
        ready: process::prepare(&location).ok(),
        turns: HashMap::new(),
        location: Arc::new(location),
        history,
        jobs: FuturesUnordered::new(),
    };
    service.resume_deploys();
    loop {
        let had_ready = service.ready.is_some();
        tokio::select! {
            Some((id, event, orders)) = service.jobs.next(), if !service.jobs.is_empty() => {
                if service.complete(&id, event, orders).is_err() { break; }
            }
            request = requests.recv() => {
                let Some((command, reply)) = request else { break };
                match service.request(command) {
                    Ok(result) => { drop(reply.send(result)); }
                    Err(_) => {
                        drop(reply.send(Err(unavailable())));
                        break;
                    }
                }
            }
        }
        if had_ready && service.ready.is_none() {
            service.ready = process::prepare(&service.location).ok();
        }
    }
}

fn invalid(reason: &str) -> ApiResult {
    Err(ApiError::new(ApiErrorCode::InvalidRequest, reason))
}

impl Service {
    fn resume_deploys(&mut self) {
        for chat in self.history.list() {
            let Some(Event::Running {
                action: Action::Publish {
                    project, target, ..
                },
            }) = self.history.last(&chat.id).cloned()
            else {
                continue;
            };
            let path =
                shepr_paths::deploy_record(&self.location.directory, &chat.id, chat.revision);
            let (tx, rx) = watch::channel(String::new());
            self.turns.entry(chat.id.clone()).or_default().draft = Some(rx);
            self.jobs.push(Box::pin(async move {
                let event = deploy::observe(&path, &project, &target, &tx).await;
                (chat.id, event, vec![])
            }));
        }
    }

    fn draft(&self, id: &str) -> String {
        self.turns
            .get(id)
            .and_then(|turn| turn.draft.as_ref())
            .map_or_else(String::new, |d| {
                let text = d.borrow();
                if text.trim_start().starts_with('{') {
                    String::new()
                } else {
                    text.clone()
                }
            })
    }

    fn request(&mut self, command: Command) -> io::Result<ApiResult> {
        let (id, revision, event) = match command {
            Command::List => {
                return Ok(Ok(ResponseResult::MasterList {
                    conversations: self.history.list(),
                    runtime: Runtime {
                        directory: self.location.directory.display().to_string(),
                        requested_effort: self.location.effort.clone(),
                        reports: self
                            .reports
                            .iter()
                            .map(|(id, rx)| (id.clone(), rx.borrow().clone()))
                            .collect(),
                    },
                }));
            }
            Command::Recent { id, before } => {
                let conversation = self.history.summary(&id);
                if before == 0 || before > conversation.revision {
                    return Ok(invalid("invalid page"));
                }
                let mut events = self.history.recent(&id, before, 32)?;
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
                        self.history.recent(&id, before - events.len(), 1)?.pop()
                {
                    events.insert(0, proposal);
                }
                let draft = if before == conversation.revision {
                    self.draft(&id)
                } else {
                    String::new()
                };
                return Ok(Ok(ResponseResult::MasterPage(
                    shepr_api::schema::master::Page {
                        conversation,
                        events,
                        draft,
                    },
                )));
            }
            Command::Read { id, after } => {
                let summary = self.history.summary(&id);
                if summary.revision == 0 || after > summary.revision {
                    return Ok(invalid("unknown conversation or cursor"));
                }
                let draft = self.draft(&id);
                return Ok(Ok(ResponseResult::MasterPage(
                    self.history.page(&id, after, draft)?,
                )));
            }
            Command::Say { id, revision, text } => {
                if id.is_empty()
                    || id.len() > 64
                    || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    || text.trim().is_empty()
                    || text.len() > 16384
                {
                    return Ok(invalid("invalid conversation id or order"));
                }
                if self.history.summary(&id).state == State::Blocked {
                    let Some(approve) = shepr_api::schema::master::decision(&text) else {
                        return Ok(invalid("Answer yes, ja, no or nei."));
                    };
                    return self.request(Command::Decide {
                        id,
                        revision,
                        approve,
                    });
                }
                if self.history.summary(&id).state != State::Idle {
                    return Ok(invalid("conversation busy"));
                }
                (id, revision, Event::Owner { text })
            }
            Command::Decide {
                id,
                revision,
                approve,
            } => {
                let Some(Event::Approval { action }) = self.history.last(&id) else {
                    return Ok(invalid("no pending approval"));
                };
                let event = if approve {
                    Event::Running {
                        action: action.clone(),
                    }
                } else {
                    Event::Denied
                };
                (id, revision, event)
            }
        };
        if self.history.summary(&id).revision != revision {
            return Ok(invalid("stale conversation"));
        }
        if self.jobs.len() >= MASTER_ACTIVE && event.state() == State::Working {
            return Ok(invalid("too many active conversations"));
        }
        self.advance(&id, event)?;
        Ok(Ok(ResponseResult::MasterPage(self.history.page(
            &id,
            revision,
            String::new(),
        )?)))
    }

    fn complete(&mut self, id: &str, mut event: Event, orders: Vec<Action>) -> io::Result<()> {
        // A preview or a changed plan returns directly from the server.
        // Only its card may pass to Decide. Model JSON can never mint one.
        if matches!(
            event,
            Event::Approval {
                action: Action::Publish { .. }
            }
        ) && matches!(
            self.history.last(id),
            Some(Event::Running {
                action: Action::Deployment {
                    operation: shepr_api::schema::master::DeployOperation::Preview,
                    ..
                } | Action::Publish { .. }
            })
        ) {
            return self.advance(id, event);
        }
        // Preflight resumes its exact proposal. Advance the batch only
        // after the send and its receipt wait have both finished.
        let turn = self.turns.entry(id.into()).or_default();
        if let Event::Report { output, .. } = &event {
            Arc::make_mut(&mut turn.routes).observe(output);
        }
        if let Event::Running { action } | Event::Approval { action } = &event
            && let Some(text) = std::iter::once(action)
                .chain(&orders)
                .find_map(|a| turn.routes.missing(a))
        {
            return self.advance(id, Event::Answer { text });
        }
        let mut plan = turn.pending.take();
        if plan.is_none()
            && turn.orders.as_ref().is_some_and(|v| !v.is_empty())
            && let Some(Event::Running { action }) = self.history.last(id)
            && policy::wait(action, &event).is_none()
            && matches!(event, Event::Report { .. })
        {
            if !policy::accepted(action, &event) {
                self.history.record(id, event)?;
                return self.advance(id, Event::Fault {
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
                return self.advance(id, event);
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
                return self.advance(id, event);
            }
            self.history.record(id, event)?;
            event = plan;
        }
        if matches!(event, Event::Running { .. } | Event::Approval { .. }) {
            let context = self.history.context(id)?;
            if !resumed {
                let ask = policy::needs_decision(&context);
                if ask
                    && let Event::Running {
                        action: action @ (Action::Start { .. } | Action::Prompt { .. }),
                    } = event
                {
                    event = Event::Approval { action };
                }
                if !orders.is_empty() {
                    turn.orders = Some(
                        orders
                            .into_iter()
                            .map(|action| policy::invoke(action, ask))
                            .collect(),
                    );
                }
            }
            while let Some(explanation) = policy::unavailable(&event, &context, &turn.routes) {
                let Some(next) = turn.orders.as_mut().and_then(Vec::pop) else {
                    return self.advance(id, explanation);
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
        self.advance(id, event)
    }

    fn advance(&mut self, id: &str, event: Event) -> io::Result<()> {
        // Count durable attempts across approvals and restarts. A send
        // reserves the next slot for its implicit wait.
        let event = match &event {
            Event::Running { action } | Event::Approval { action }
                if self.history.attempts(id)
                    + 1
                    + usize::from(matches!(
                        action,
                        Action::Start { .. } | Action::Prompt { .. }
                    ))
                    > MASTER_STEPS =>
            {
                Event::Fault {
                    message: "I reached the action limit for this message. Check what ran before asking for the rest.".into(),
                }
            }
            _ => event,
        };
        if event.state() == State::Idle || matches!(event, Event::Owner { .. }) {
            self.turns.remove(id);
        } else if let Some(turn) = self.turns.get_mut(id) {
            turn.draft = None;
        }
        let check_projects = matches!(event, Event::Report { .. })
            && self.history.attempts(id) < MASTER_STEPS
            && matches!(self.history.last(id),Some(Event::Running{action}) if policy::accepted(action,&event) || matches!(action,Action::Project{..}));
        let wait = match self.history.last(id) {
            Some(Event::Running { action }) => policy::wait(action, &event),
            _ => None,
        };
        self.history.record(id, event)?;
        if let Some(action) = wait {
            self.history.record(id, Event::Running { action })?;
        }
        if check_projects
            && self
                .turns
                .get(id)
                .is_none_or(|turn| turn.routes.can_preview())
            && let Some(project) = policy::preview(&self.history.context(id)?)
        {
            self.history
                .record(id, policy::invoke(project, self.location.strict))?;
        }
        if self.history.summary(id).state != State::Working {
            return Ok(());
        }
        let turn = self.turns.entry(id.into()).or_default();
        if matches!(self.history.last(id), Some(Event::Report { .. })) {
            turn.orders = None;
        }
        let (draft, rx) = watch::channel(String::new());
        turn.draft = Some(rx);
        let location = Arc::clone(&self.location);
        let context = self.history.context(id)?;
        let model_call = if matches!(context.last(), Some(Event::Running { .. })) {
            None
        } else {
            let (report, rx) = watch::channel(ProcessReport::default());
            self.reports.insert(id.to_owned(), rx);
            Some((self.ready.take(), report))
        };
        let routes = Arc::clone(&turn.routes);
        let record =
            shepr_paths::deploy_record(&location.directory, id, self.history.summary(id).revision);
        let id = id.to_owned();
        self.jobs.push(Box::pin(async move {
            let call = async {
                if let Some(Event::Running { action }) = context.last() {
                    process::execute(&location, action.clone(), &routes, &draft, &record).await.map(|event| (event,vec![]))
                } else {
                    if !context.iter().any(|event| matches!(event, Event::Owner { .. })) {
                        return Ok((Event::Fault { message: "Recent output exceeded the model context. Review it and give a new order.".into() },vec![]));
                    }
                    let (ready, report) = model_call.ok_or_else(|| io::Error::other("missing model call"))?;
                    let child = match ready {
                        Some(mut child) => if child.try_wait()?.is_none() { child } else { process::prepare(&location)? },
                        _ => process::prepare(&location)?,
                    };
                    let mut input = serde_json::to_value(&context)?;
                    if let Some(owner)=input.as_array_mut().and_then(|rows|rows.iter_mut().rev().find(|e|e["kind"]=="owner")) {
                        owner["machines"]=routes.labels()?;
                    }
                    process::claude(child, input.to_string(), draft, report, &location.limits).await
                }
            };
            let result=if matches!(context.last(),Some(Event::Running{action:Action::Publish{..}})){
                Ok(call.await)
            }else{tokio::time::timeout(MASTER_CALL,call).await};
            let (event, orders) = match result {
                Ok(Ok(event)) => event,
                Ok(Err(error)) => (Event::Fault {
                    message: format!(
                        "Master call failed ({error}). Any unconfirmed delivery remains unknown."
                    ),
                },vec![]),
                Err(_) => (Event::Fault {
                    message: "Timed out. Any unconfirmed delivery remains unknown.".into(),
                },vec![]),
            };
            (id, event, orders)
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
