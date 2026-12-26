//! Lazy local conversation worker. The server loop never waits for disk,
//! model output or a drive command (which may itself call this server).
mod history;
mod policy;
mod process;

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

type Request = (Command, std::sync::mpsc::Sender<ApiResult>);
type Job = BoxFuture<'static, (String, usize, Event, Vec<Action>)>;

struct Location {
    directory: PathBuf,
    socket: PathBuf,
    strict: bool,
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
                strict: self.master_approve_all,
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
        self.master.take();
    }
}

fn unavailable() -> ApiError {
    ApiError::new(
        ApiErrorCode::ServerUnavailable,
        "master unavailable, check storage and restart before sending more orders",
    )
}

struct Service {
    location: Arc<Location>,
    history: History,
    ready: Option<tokio::process::Child>,
    pending: HashMap<String, Event>,
    orders: HashMap<String, Vec<Event>>,
    drafts: HashMap<String, watch::Receiver<String>>,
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
        ready: process::prepare(&location).ok(),
        pending: HashMap::new(),
        orders: HashMap::new(),
        location: Arc::new(location),
        history,
        drafts: HashMap::new(),
        jobs: FuturesUnordered::new(),
    };
    loop {
        let had_ready = service.ready.is_some();
        tokio::select! {
            Some((id, steps, event, orders)) = service.jobs.next(), if !service.jobs.is_empty() => {
                if !orders.is_empty() && let Some(Event::Owner { text }) = service.history.last(&id) {
                    service.orders.insert(id.clone(), policy::freeze(text, &event, &orders));
                }
                if service.finish(&id, steps, event).is_err() { break; }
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
    fn request(&mut self, command: Command) -> io::Result<ApiResult> {
        let (id, revision, event) = match command {
            Command::List => {
                return Ok(Ok(ResponseResult::MasterList {
                    conversations: self.history.list(),
                }));
            }
            Command::Read { id, after } => {
                let summary = self.history.summary(&id);
                if summary.revision == 0 || after > summary.revision {
                    return Ok(invalid("unknown conversation or cursor"));
                }
                let draft = self.drafts.get(&id).map_or_else(String::new, |d| {
                    let text = d.borrow();
                    if text.trim_start().starts_with('{') {
                        String::new()
                    } else {
                        text.clone()
                    }
                });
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
        self.advance(&id, 0, event)?;
        Ok(Ok(ResponseResult::MasterPage(self.history.page(
            &id,
            revision,
            String::new(),
        )?)))
    }

    fn finish(&mut self, id: &str, steps: usize, mut event: Event) -> io::Result<()> {
        // Preflight resumes its exact proposal. Advance the batch only
        // after the send and its receipt wait have both finished.
        let plan = self.pending.remove(id).or_else(|| {
            if let Some(Event::Running { action }) = self.history.last(id)
                && policy::wait(action, &event).is_none()
            {
                return self.orders.get_mut(id)?.pop();
            }
            None
        });
        if let Some(plan) = plan
            && matches!(event, Event::Report { .. })
        {
            self.history.record(id, event)?;
            event = plan;
        } else if !matches!(self.history.last(id), Some(Event::Owner { .. }))
            && let Event::Running {
                action: action @ (Action::Start { .. } | Action::Prompt { .. }),
            } = event
        {
            event = Event::Approval { action };
        }
        if matches!(event, Event::Running { .. } | Event::Approval { .. }) {
            let mut pending = None;
            event = policy::check(
                event,
                &self.history.context(id)?,
                self.location.strict,
                &mut pending,
                self.orders.contains_key(id),
            );
            if let Some(plan) = pending {
                self.pending.insert(id.into(), plan);
            }
        }
        self.advance(id, steps, event)
    }

    fn advance(&mut self, id: &str, steps: usize, event: Event) -> io::Result<()> {
        self.drafts.remove(id);
        if event.state() == State::Idle || matches!(event, Event::Owner { .. }) {
            self.orders.remove(id);
            self.pending.remove(id);
        }
        let wait = match self.history.last(id) {
            Some(Event::Running { action }) => policy::wait(action, &event),
            _ => None,
        };
        self.history.record(id, event)?;
        if let Some(action) = wait {
            self.history.record(id, Event::Running { action })?;
        }
        if self.history.summary(id).state != State::Working {
            return Ok(());
        }
        if steps >= MASTER_STEPS && !self.orders.contains_key(id) {
            return self.history.record(
                id,
                Event::Fault {
                    message: "Action limit reached. Review the latest report.".into(),
                },
            );
        }
        if matches!(self.history.last(id), Some(Event::Report { .. })) {
            self.orders.remove(id);
        }
        let (draft, rx) = watch::channel(String::new());
        self.drafts.insert(id.into(), rx);
        let location = Arc::clone(&self.location);
        let context = self.history.context(id)?;
        let ready = if matches!(context.last(), Some(Event::Running { .. })) {
            None
        } else {
            self.ready.take()
        };
        let id = id.to_owned();
        self.jobs.push(Box::pin(async move {
            let call = async {
                if let Some(Event::Running { action }) = context.last() {
                    process::execute(&location, action.clone()).await.map(|event| (event,vec![]))
                } else {
                    if !context.iter().any(|event| matches!(event, Event::Owner { .. })) {
                        return Ok((Event::Fault { message: "Recent output exceeded the model context. Review it and give a new order.".into() },vec![]));
                    }
                    let child = match ready {
                        Some(mut child) => if child.try_wait()?.is_none() { child } else { process::prepare(&location)? },
                        _ => process::prepare(&location)?,
                    };
                    process::claude(child, serde_json::to_string(&context)?, draft).await
                }
            };
            let (event, orders) = match tokio::time::timeout(MASTER_CALL, call).await {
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
            (id, steps + 1, event, orders)
        }));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
