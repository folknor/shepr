//! Browser requests never choose a socket, inject readings or forward arbitrary API calls.
use crate::limits;
use serde::Deserialize;
use serde_json::{Value, json};
use shepr_api::{
    client::{ApiClient, ApiClientDeadlineError, ApiClientError},
    schema::{
        Method, Request, ResponseResult,
        master::{Account, Action, Command, Event, State},
    },
};
use shepr_client::MasterPane;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// The browser carries a single-use reference. The report evidence stays
// on this socket, shared only by its Master and fleet workers.
pub(crate) type Ticket = Arc<Mutex<Option<(u64, MasterPane)>>>;

#[derive(Default)]
pub(crate) struct Follow {
    pub(crate) ticket: Ticket,
    serial: u64,
    order: Option<(String, String, usize)>,
    next: usize,
    running: Option<Action>,
    issued: bool,
}

impl Follow {
    fn clear(&mut self) {
        self.order = None;
        self.running = None;
        self.issued = false;
        if let Ok(mut ticket) = self.ticket.lock() {
            *ticket = None;
        }
    }

    // Read can split Running and Report. Keep only the preceding action,
    // indexed by the exact next event. Earlier/Recent never issue tickets.
    fn append(&mut self, start: usize, events: &[Event], rendered: &mut [Value]) {
        let Some((_, _, order)) = self.order else {
            return;
        };
        if start != self.next
            || events
                .iter()
                .enumerate()
                .any(|(i, event)| start + i > order && MasterPane::boundary(event))
        {
            self.clear();
            return;
        }
        self.next += events.len();
        if self.issued {
            return;
        }
        for (i, event) in events.iter().enumerate() {
            let index = start + i;
            if index < order {
                continue;
            }
            if index == order {
                if !matches!(event, Event::Owner { .. }) {
                    self.clear();
                    return;
                }
                continue;
            }
            if let Some(action) = self.running.take() {
                match MasterPane::pair(&action, event) {
                    Ok(None) => {}
                    Err(_) => {
                        self.clear();
                        return;
                    }
                    Ok(Some(link)) => {
                        self.issued = true;
                        self.serial += 1;
                        if let Ok(mut ticket) = self.ticket.lock() {
                            rendered[i]["open"] = json!({
                                "machine":link.machine, "pane_id":link.pane_id.to_string(),
                                "ticket":self.serial
                            });
                            *ticket = Some((self.serial, link));
                        }
                        return;
                    }
                }
            }
            if let Event::Running { action } = event {
                self.running = Some(action.clone());
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    Poll {
        id: String,
        after: usize,
    },
    Earlier {
        id: String,
        before: usize,
    },
    Say {
        id: String,
        revision: usize,
        text: String,
    },
    Decide {
        id: String,
        revision: usize,
        approve: bool,
    },
    Session {
        id: String,
        revision: usize,
        new: bool,
    },
    Interrupt {
        id: String,
        revision: usize,
    },
}

// The build was checked by an earlier ping. Naming its boot keeps a server that
// was replaced in between from taking the command.
fn request(
    api: &ApiClient,
    boot: &shepr_protocol::BootId,
    cmd: Command,
) -> Result<ResponseResult, ApiClientDeadlineError> {
    api.request_until(
        &Request {
            id: "web".into(),
            method: Method::Master(cmd),
        }
        .observed(boot.clone()),
        Instant::now() + limits::WRITE,
    )
    .map(|r| r.result)
}

// The phone requires a tap for Publish. Every new action needs an explicit
// choice here, independent of which actions currently request approval.
fn voice_allowed(action: &Action) -> bool {
    match action {
        Action::Publish { .. } => false,
        Action::Bz { .. }
        | Action::Deployment { .. }
        | Action::Layout { .. }
        | Action::List { .. }
        | Action::Show { .. }
        | Action::Project { .. }
        | Action::Read { .. }
        | Action::Wait { .. }
        | Action::Start { .. }
        | Action::Prompt { .. } => true,
    }
}

#[derive(serde::Serialize)]
struct Report<'a> {
    summary: String,
    submission: Option<&'a str>,
    detail: String,
}

impl<'a> Report<'a> {
    // Drive tools have different shapes. Only text fields make a heading.
    // The open ticket still comes exclusively from MasterPane::pair.
    fn new(output: &'a Value) -> Self {
        let field = |key: &str| output[key].as_str().filter(|s| !s.trim().is_empty());
        let mut summary = ["machine", "pane_id", "outcome", "error"]
            .into_iter()
            .filter_map(field)
            .collect::<Vec<_>>()
            .join(" / ");
        if summary.is_empty() {
            summary.push_str("View report");
        }
        Self {
            summary,
            submission: field("submission"),
            detail: format!("{:#}", Event::without_offer(output)),
        }
    }
}

fn render(events: &[Event]) -> Vec<Value> {
    events
        .iter()
        .map(|event| {
            let mut card = match event {
                Event::Answer { text } => {
                    json!({"kind":"answer","document":shepr_chat::render(text)})
                }
                Event::Running { action } | Event::Approval { action } => {
                    let (description, task) = action.description();
                    let approval = matches!(event, Event::Approval { .. });
                    json!({
                        "kind":if approval { "approval" } else { "running" },
                        "voice":approval && voice_allowed(action),
                        "description":description, "task":task
                    })
                }
                Event::Report { output, .. } => {
                    json!({"kind":"report","report":Report::new(output)})
                }
                _ => json!(event),
            };
            card["title"] = json!(event.title());
            card
        })
        .collect()
}

/// Only the refused stage proves that nothing happened. The code cannot, and
/// the browser unlocks the draft on this reply.
fn refusal(error: ApiClientDeadlineError) -> Option<Value> {
    match error {
        ApiClientDeadlineError::Request(ApiClientError::ErrorResponse(r))
            if r.error.stage == shepr_api::error::FailureStage::Refused =>
        {
            Some(json!({"type":"error","error":r.error.message}))
        }
        _ => None,
    }
}

fn poll(
    follow: &mut Follow,
    api: &ApiClient,
    boot: &shepr_protocol::BootId,
    id: &str,
    after: usize,
) -> Option<Value> {
    let (conversation, runtime) = match request(api, boot, Command::Status) {
        Ok(ResponseResult::MasterStatus {
            conversation,
            runtime,
        }) => (conversation, runtime),
        // A refused Status says why the conversation cannot be read, and the
        // owner has to see it.
        Err(error) => return refusal(error),
        _ => return None,
    };
    let end = conversation.revision;
    let reset = conversation.id != id || after > end;
    if reset
        || follow
            .order
            .as_ref()
            .is_some_and(|(server, chat, _)| server != boot.as_str() || chat != id)
    {
        follow.clear();
    }
    let mut result = json!({"type":"poll","orderBytes":shepr_api::MAX_MASTER_ORDER_BYTES,"orderWarning":shepr_api::schema::master::order_warning(),"conversation":conversation,"expired":runtime.expired,"held":runtime.held.is_some(),"reset":reset,"events":[],"start":if reset{0}else{after},"draft":""});
    if end != 0 && (reset || end != after || conversation.state == State::Working) {
        let cmd = if reset {
            Command::Recent {
                id: conversation.id.clone(),
                before: end,
            }
        } else {
            Command::Read {
                id: conversation.id.clone(),
                after,
            }
        };
        let ResponseResult::MasterPage(page) = request(api, boot, cmd).ok()? else {
            return None;
        };
        if page.conversation.revision != end || page.conversation.id != conversation.id {
            return Some(json!({"type":"retry"}));
        }
        let mut rendered = render(&page.events);
        if !reset {
            follow.append(after, &page.events, &mut rendered);
        }
        result["events"] = Value::Array(rendered);
        result["times"] = json!(page.times);
        if !page.draft.is_empty() {
            result["draft"] = shepr_chat::render(&page.draft);
        }
        if reset {
            result["start"] = json!(end.checked_sub(page.events.len())?);
        }
    }
    Some(result)
}

pub(crate) fn handle(
    follow: &mut Follow,
    api: &ApiClient,
    mut msg: Value,
    accounts: Vec<Account>,
) -> Value {
    let serial = msg["serial"].take();
    let op = msg["op"].clone();
    if let Some(fields) = msg.as_object_mut() {
        fields.remove("serial");
    }
    let mut reply = dispatch(follow, api, msg, accounts);
    reply["serial"] = serial;
    reply["op"] = op;
    reply
}

fn dispatch(follow: &mut Follow, api: &ApiClient, msg: Value, accounts: Vec<Account>) -> Value {
    let offline = || json!({"type":"offline"});
    let Ok(input) = serde_json::from_value::<Input>(msg) else {
        return json!({"type":"invalid"});
    };
    let boot = match api.ping() {
        Ok(s) if s.build_id.is_this_build() && !s.starting && !s.stopping => s.boot_id,
        _ => return offline(),
    };
    let cmd = match input {
        Input::Poll { id, after } => {
            return poll(follow, api, &boot, &id, after).unwrap_or_else(offline);
        }
        Input::Earlier { id, before } => {
            return match request(api, &boot, Command::Recent { id, before }) {
                Ok(ResponseResult::MasterPage(page)) => {
                    json!({"type":"earlier","before":before,"page":{"conversation":page.conversation,"events":render(&page.events),"times":page.times}})
                }
                _ => offline(),
            };
        }
        Input::Say { id, revision, text } => Command::Say {
            id,
            revision,
            text,
            accounts,
        },
        Input::Session { id, revision, new } => Command::Session {
            id,
            revision,
            new,
            accounts,
        },
        Input::Decide {
            id,
            revision,
            approve,
        } => Command::Decide {
            id,
            revision,
            approve,
        },
        Input::Interrupt { id, revision } => Command::Interrupt { id, revision },
    };
    let order = if let Command::Say {
        id, revision, text, ..
    } = &cmd
    {
        follow.clear();
        Some((id.clone(), *revision, text.clone()))
    } else {
        None
    };
    match request(api, &boot, cmd) {
        Ok(ResponseResult::MasterPage(page)) => {
            let index = order.and_then(|(id, revision, text)| {
                let index = MasterPane::acknowledged(&id, revision, &text, &page)?;
                follow.next = revision;
                follow.order = Some((boot.as_str().into(), id, index));
                Some(index)
            });
            json!({"type":"accepted","follow":index})
        }
        Err(ApiClientDeadlineError::Connect(_)) => offline(),
        Err(error) => refusal(error).unwrap_or_else(|| json!({"type":"unknown"})),
        Ok(_) => json!({"type":"unknown"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_refused_stage_releases_an_order() {
        use shepr_api::error::{ApiError, ApiErrorCode};
        use shepr_api::schema::ErrorResponse;
        let reply = |error: ApiError| {
            refusal(ApiClientDeadlineError::Request(
                ApiClientError::ErrorResponse(ErrorResponse {
                    id: None,
                    error: error.into_body(),
                }),
            ))
        };
        for code in [
            ApiErrorCode::InvalidRequest,
            ApiErrorCode::ServerUnavailable,
        ] {
            let error = ApiError::new(code, "reason");
            assert_eq!(reply(error.clone()), None);
            assert_eq!(
                reply(error.refused()),
                Some(json!({"type":"error","error":"reason"}))
            );
        }
    }

    #[test]
    fn transcript_headings_and_report_evidence() {
        let action = Action::List {
            show: false,
            machine: None,
        };
        let text = String::new();
        let events = [
            (Event::Owner { text: text.clone() }, "You"),
            (
                Event::Held { text: text.clone() },
                "Waiting for a session choice",
            ),
            (Event::Answer { text: text.clone() }, "Master"),
            (
                Event::Approval {
                    action: action.clone(),
                },
                "Approval requested",
            ),
            (Event::Running { action }, "Running"),
            (Event::Advisory { text: text.clone() }, "Notice"),
            (Event::Notice { text: text.clone() }, "Notice"),
            (Event::DeployResult { text: text.clone() }, "Deploy"),
            (Event::Fault { message: text }, "Error"),
            (Event::Continued, "Session continued"),
            (Event::NewSession, "New session"),
            (Event::Compacted, "Context compacted"),
            (Event::Recovered, "Session recovered"),
            (Event::Denied, "Denied"),
            (
                Event::Report {
                    output: Value::Null,
                    started: None,
                },
                "Result",
            ),
        ];
        for (event, title) in events {
            assert_eq!(render(&[event])[0]["title"], title);
        }
        let output = json!({
            "machine":"desk", "pane_id":7, "outcome":"unknown", "error":"late",
            "submission":"s", "offer":"private", "extra":[1]
        });
        let report = Report::new(&output);
        assert_eq!(report.summary, "desk / unknown / late");
        assert_eq!(report.submission, Some("s"));
        assert_eq!(
            serde_json::from_str::<Value>(&report.detail).expect("details"),
            Event::without_offer(&output)
        );
        assert_eq!(Report::new(&json!({"error":true})).summary, "View report");
    }

    #[test]
    fn only_explicitly_voice_enabled_proposals_can_be_spoken() {
        use shepr_api::schema::master::{BzTool, DeployOperation, LayoutTool};
        let pane_id = "w2:p1".parse().expect("pane");
        for action in [
            Action::Bz {
                tool: BzTool::Projects {},
            },
            Action::Deployment {
                operation: DeployOperation::Preview,
                project: "p".into(),
                target: "t".into(),
            },
            Action::Layout {
                tool: LayoutTool::Status,
            },
            Action::List {
                show: false,
                machine: None,
            },
            Action::Show {
                machine: "desk".into(),
                pane_id,
            },
            Action::Project {
                machine: "desk".into(),
                project: "p".into(),
            },
            Action::Read {
                machine: "desk".into(),
                pane_id,
            },
            Action::Wait {
                machine: "desk".into(),
                pane_id,
                submission: "s".into(),
            },
            Action::Start {
                profile: None,
                resolved: None,
                show: false,
                agent: Default::default(),
                machine: "desk".into(),
                project: "p".into(),
                text: "task".into(),
            },
            Action::Prompt {
                agent: None,
                directory: "dir".into(),
                machine: "desk".into(),
                pane_id,
                offer: String::new(),
                text: "task".into(),
            },
            Action::Publish {
                project: "p".into(),
                target: "t".into(),
                sha: "sha".into(),
                tree: "tree".into(),
                steps: "steps".into(),
                binding: 1,
            },
        ] {
            let allowed = !matches!(action, Action::Publish { .. });
            let cards = render(&[
                Event::Approval {
                    action: action.clone(),
                },
                Event::Running { action },
            ]);
            assert_eq!(cards[0]["voice"], allowed);
            assert_eq!(cards[1]["voice"], false);
        }
    }

    #[test]
    fn a_split_report_needs_the_senders_unbroken_turn() {
        let first = [
            Event::Owner {
                text: "show".into(),
            },
            Event::Running {
                action: Action::Show {
                    machine: "desk".into(),
                    pane_id: "w2:p1".parse().expect("pane"),
                },
            },
        ];
        let second = [Event::Report {
            started: None,
            output: json!({"machine":"desk","boot_id":"old","pane_id":"w2:p1","agent":"claude"}),
        }];
        for case in ["sender", "reader", "gap", "later"] {
            let mut follow = Follow::default();
            if case != "reader" {
                follow.order = Some(("master".into(), "chat".into(), 0));
            }
            follow.append(0, &first, &mut render(&first));
            let mut events = second.to_vec();
            if case == "later" {
                events.push(Event::NewSession);
            }
            let mut rendered = render(&events);
            follow.append(if case == "gap" { 3 } else { 2 }, &events, &mut rendered);
            let ticket = follow.ticket.lock().expect("ticket");
            assert_eq!(rendered[0]["open"]["ticket"].is_u64(), case == "sender");
            assert_eq!(ticket.is_some(), case == "sender");
            if let Some((_, link)) = ticket.as_ref() {
                assert!(link.probe("old", 1).is_some());
                assert!(link.probe("new", 1).is_none());
            }
        }
    }

    #[test]
    fn only_revision_bound_mutations() {
        for input in [
            json!({"op":"say","id":"a","text":"order"}),
            json!({"op":"session","new":true}),
            json!({"op":"decide","approve":true}),
            json!({"op":"interrupt","id":"a"}),
            json!({"op":"say","id":"a","revision":2,"text":"ok","accounts":[]}),
        ] {
            assert!(serde_json::from_value::<Input>(input).is_err());
        }
    }
}
