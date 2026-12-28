//! Browser requests never choose a socket, inject readings or forward arbitrary API calls.
use crate::limits;
use serde::Deserialize;
use serde_json::{Value, json};
use shepr_api::{
    client::{ApiClient, ApiClientDeadlineError, ApiClientError},
    schema::{
        Method, Request, ResponseResult,
        master::{Account, Command, Event, State},
    },
};
use std::time::Instant;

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

fn request(api: &ApiClient, cmd: Command) -> Result<ResponseResult, ApiClientDeadlineError> {
    api.request_until(
        &Request {
            id: "web".into(),
            method: Method::Master(cmd),
        },
        Instant::now() + limits::WRITE,
    )
    .map(|r| r.result)
}
// Both presentations share Markdown semantics, copy text and action wording.
// Keep only the routing fields needed to verify a live open-pane request.
fn render(events: &[Event]) -> Vec<Value> {
    events
        .iter()
        .map(|event| match event {
            Event::Answer { text } => json!({"kind":"answer","document":shepr_chat::render(text)}),
            Event::Running { action } | Event::Approval { action } => {
                let (description, task) = action.description();
                let mut value = json!(event);
                value["description"] = json!(description);
                value["task"] = json!(task);
                if let Some(fields) = value["action"].as_object_mut() {
                    fields.retain(|k, _| {
                        matches!(k.as_str(), "drive" | "machine" | "pane_id" | "show")
                    });
                }
                value
            }
            _ => json!(event),
        })
        .collect()
}

fn poll(api: &ApiClient, id: &str, after: usize) -> Option<Value> {
    let ResponseResult::MasterStatus {
        conversation,
        runtime,
    } = request(api, Command::Status).ok()?
    else {
        return None;
    };
    let end = conversation.revision;
    let reset = conversation.id != id || after > end;
    let mut result = json!({"type":"poll","conversation":conversation,"expired":runtime.expired,"held":runtime.held.is_some(),"reset":reset,"events":[],"start":if reset{0}else{after},"draft":""});
    if end != 0 && (reset || end != after || conversation.state == State::Working) {
        let cmd = if reset {
            Command::Recent {
                id: conversation.id,
                before: end,
            }
        } else {
            Command::Read {
                id: conversation.id,
                after,
            }
        };
        let ResponseResult::MasterPage(page) = request(api, cmd).ok()? else {
            return None;
        };
        if page.conversation.revision != end {
            return Some(json!({"type":"retry"}));
        }
        result["events"] = json!(render(&page.events));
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

pub(crate) fn handle(api: &ApiClient, msg: Value, accounts: Vec<Account>) -> Value {
    let offline = || json!({"type":"offline","error":"Master unavailable on speilegg. Check the server and build."});
    let Ok(input) = serde_json::from_value::<Input>(msg) else {
        return json!({"type":"error","error":"Invalid request"});
    };
    if !api
        .ping()
        .is_ok_and(|s| s.build_id.is_this_build() && !s.starting && !s.stopping)
    {
        return offline();
    }
    let cmd = match input {
        Input::Poll { id, after } => return poll(api, &id, after).unwrap_or_else(offline),
        Input::Earlier { id, before } => {
            return match request(api, Command::Recent { id, before }) {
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
    let order = if let Command::Say { revision, .. } = &cmd {
        Some(*revision)
    } else {
        None
    };
    match request(api, cmd) {
        Ok(ResponseResult::MasterPage(page)) => {
            let follow = order.and_then(|index| match page.events.first() {
                Some(Event::Owner { .. }) => Some(index),
                Some(Event::Held { .. }) => index.checked_add(2),
                _ => None,
            });
            json!({"type":"accepted","follow":follow})
        }
        Err(ApiClientDeadlineError::Request(ApiClientError::ErrorResponse(r)))
            if r.error.code == shepr_api::error::ApiErrorCode::InvalidRequest =>
        {
            json!({"type":"error","error":r.error.message})
        }
        _ => {
            json!({"type":"error","unknown":true,"error":"Delivery unknown. Check the transcript before sending anything else."})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
