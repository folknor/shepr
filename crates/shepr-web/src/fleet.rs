//! A browser has one observer. It subscribes to snapshots everywhere but
//! requests text only while looking at a pane. Even during takeover it never
//! presents a desktop surface, changes focus or sends a resize.
use serde_json::{Value, json};
use shepr_client::{ClientEndpointStatus, MachineState, MasterPane, WindowSession, WindowTarget};
use shepr_protocol::{
    ClientKeyCode as Key, ClientKeyKind, ClientPaneInputEvent as Input, ContentRevision,
    MAX_INPUT_PAYLOAD, PublicPaneId, WireModifiers,
    command::{CommandKind, Observation, ObserverAction, ObserverRequest},
    names,
};
use std::sync::Arc;
use tokio::{sync::mpsc, time::Instant};

use crate::limits::READ as READ_LIMIT;

/// A held first frame leaves the original evidence in place. Only a text
/// reply can bind the revision and enable takeover.
enum Cursor {
    Open,
    Follow(MasterPane),
    Pinned {
        runtime: u64,
        revision: ContentRevision,
    },
}

struct View {
    id: u64,
    target: WindowTarget,
    pane: PublicPaneId,
    cursor: Cursor,
    control: bool,
    intent: u64,
    read: Option<(u64, Instant)>,
    pending: Vec<(u64, u64)>,
}

// MachineState::label describes a sidebar action. The phone only observes
// these endpoints and cannot start, restart or authenticate a server.
fn status_label(status: ClientEndpointStatus, machine: Option<MachineState>) -> &'static str {
    match machine {
        Some(MachineState::Connecting) => "Connecting",
        Some(MachineState::NotRunning) => "Server not running",
        Some(MachineState::Starting) => "Starting",
        Some(MachineState::Stopping) => "Stopping",
        Some(MachineState::Foreign(_)) => "Different build",
        Some(MachineState::Restarting) => "Restarting",
        Some(MachineState::Offline) => "Offline",
        Some(MachineState::NeedsLogin) => "SSH login required",
        Some(MachineState::HostKey) => "Host key unverified",
        Some(MachineState::Unavailable) => "Unavailable",
        None => match status {
            ClientEndpointStatus::Connecting => "Connecting",
            ClientEndpointStatus::Online => "Online",
            ClientEndpointStatus::Reconnecting => "Reconnecting",
            ClientEndpointStatus::Attention => "Needs attention",
        },
    }
}

fn list(session: &WindowSession) -> Value {
    let machines = session.endpoints().map(|e| {
        let mut panes = Vec::new();
        if let (Some(_), Some(s)) = (&e.target,e.snapshot) {
            let agents = s.agents.iter().map(|a|(a.pane_id,a)).collect::<std::collections::HashMap<_,_>>();
            let labels = s.workspaces.iter().map(|w|(w.workspace_id,&w.label)).collect::<std::collections::HashMap<_,_>>();
            for p in &s.panes {
                let a = agents.get(&p.pane_id);
                let id = p.pane_id.workspace_id();
                let workspace = labels.get(id).filter(|s| !s.is_empty())
                    .map_or_else(|| id.to_string(), |s| s.to_string());
                panes.push(json!({
                    "id": p.pane_id.to_string(), "label": p.display_label(),
                    "workspace": workspace,
                    "agent": a.map(|a| a.agent.label()),
                    "state": a.map(|a| json!({
                        "kind":a.agent_status, "label":a.agent_status.label(),
                        "blocked":a.agent_status == shepr_protocol::AgentStatus::Blocked
                    }))
                }));
            }
        }
        let status = status_label(e.status, e.machine);
        json!({"label":e.label, "boot":e.target.as_ref().map(WindowTarget::boot_id),"connection":e.target.as_ref().map(|t|t.connection_generation().to_string()), "status":status,"panes":panes})
    }).collect::<Vec<_>>();
    json!({"type":"fleet","op":"list","machines":machines})
}

fn open(session: &WindowSession, msg: &Value, ticket: &crate::master::Ticket) -> Option<View> {
    let endpoint = session.endpoints().find(|e| msg["machine"] == e.label)?;
    let target = endpoint.target?;
    let pane = msg["pane"].as_str()?.parse().ok()?;
    if msg["boot"] != target.boot_id()
        || msg["connection"] != target.connection_generation().to_string()
        || !endpoint.snapshot?.panes.iter().any(|p| p.pane_id == pane)
    {
        return None;
    }
    let cursor = if msg["link"].is_null() {
        Cursor::Open
    } else {
        let serial = msg["link"].as_u64()?;
        let mut pending = ticket.lock().ok()?;
        let (issued, link) = pending.as_ref()?;
        if *issued != serial
            || link.pane_id != pane
            || !link.machine.eq_ignore_ascii_case(endpoint.label)
        {
            return None;
        }
        Cursor::Follow(pending.take()?.1)
    };
    Some(View {
        id: msg["view"].as_u64()?,
        target,
        pane,
        cursor,
        control: false,
        intent: 0,
        read: None,
        pending: Vec::new(),
    })
}

impl View {
    fn live(&self, session: &WindowSession) -> bool {
        session.endpoints().any(|e| {
            e.target.as_ref() == Some(&self.target)
                && e.snapshot
                    .is_some_and(|s| s.panes.iter().any(|p| p.pane_id == self.pane))
        })
    }

    fn send(&self, session: &mut WindowSession, id: u64, input: Option<Input>) -> bool {
        let (runtime, action) = match (&self.cursor, input) {
            (Cursor::Pinned { runtime, .. }, Some(event)) => {
                (Some(*runtime), ObserverAction::Input(event))
            }
            (_, Some(_)) => return false,
            (Cursor::Open, None) => (None, ObserverAction::Read(None)),
            (Cursor::Follow(evidence), None) => {
                return evidence
                    .probe(self.target.boot_id(), id)
                    .is_some_and(|q| session.observe(&self.target, q));
            }
            (Cursor::Pinned { runtime, revision }, None) => {
                (Some(*runtime), ObserverAction::Read(Some(*revision)))
            }
        };
        session.observe(
            &self.target,
            ObserverRequest {
                id,
                pane_id: self.pane,
                runtime,
                action,
            },
        )
    }

    fn reply(&mut self, id: u64, result: Result<Observation, String>) -> Option<Value> {
        let view = self.id;
        if self.read.is_some_and(|(n, _)| n == id) {
            self.read = None;
            match result {
                Ok(Observation::Text {
                    runtime,
                    revision,
                    text,
                }) => {
                    self.cursor = Cursor::Pinned { runtime, revision };
                    Some(
                        json!({"type":"fleet","op":"text","runtime":runtime.to_string(),"view":view,"text":text}),
                    )
                }
                // Also a first answer: a pane inside a synchronized update has
                // no text to show for a moment. The next refresh asks again,
                // with the same evidence, and the page gives the whole open 10
                // seconds before it closes the view.
                Ok(Observation::Unchanged) => None,
                Ok(_) => Some(error(view, "Unexpected pane read reply. Open it again.")),
                Err(message) => Some(error(view, &message)),
            }
        } else {
            let i = self.pending.iter().position(|(n, _)| *n == id)?;
            let (_, input) = self.pending.swap_remove(i);
            Some(input_reply(view, input, result))
        }
    }

    /// The reply to a dispatched request will never come. A read changes
    /// nothing, so the next refresh asks again. An input may have arrived,
    /// which ends the view: the page then keeps its words as unconfirmed.
    fn lose(&mut self, id: u64) -> Option<Value> {
        lost_input(&mut self.read, &self.pending, id)
            .then(|| error(self.id, "The pane did not answer. Open it again."))
    }
}

fn input_reply(view: u64, input: u64, result: Result<Observation, String>) -> Value {
    let failure = match result {
        Ok(Observation::Queued) => None,
        Err(message) => Some(message),
        Ok(_) => {
            return error(
                view,
                "Unexpected input reply. Check delivery before repeating.",
            );
        }
    };
    json!({"type":"fleet","op":"input","view":view,"id":input,"error":failure})
}

fn expired(read: Option<(u64, Instant)>, now: Instant) -> bool {
    read.is_some_and(|(_, deadline)| now >= deadline)
}

/// Whether the lost request was an input. A lost read is cleared.
fn lost_input(read: &mut Option<(u64, Instant)>, pending: &[(u64, u64)], id: u64) -> bool {
    if read.is_some_and(|(n, _)| n == id) {
        *read = None;
    }
    pending.iter().any(|(input, _)| *input == id)
}

fn error(view: u64, message: &str) -> Value {
    json!({"type":"fleet","op":"error","view":view,"error":message})
}

pub(crate) const NAMED_KEYS: &[(&str, Key)] = &[
    ("Enter", Key::Enter),
    ("Escape", Key::Esc),
    ("Backspace", Key::Backspace),
    ("Tab", Key::Tab),
    ("ArrowLeft", Key::Left),
    ("ArrowRight", Key::Right),
    ("ArrowUp", Key::Up),
    ("ArrowDown", Key::Down),
    ("Delete", Key::Delete),
    ("Home", Key::Home),
    ("End", Key::End),
    ("PageUp", Key::PageUp),
    ("PageDown", Key::PageDown),
];

fn input(msg: &Value) -> Option<Input> {
    match msg["kind"].as_str()? {
        "paste" | "dictation" => {
            let text = msg["text"].as_str()?;
            if text.is_empty() || text.len() > MAX_INPUT_PAYLOAD {
                return None;
            }
            if msg["kind"] == "paste" {
                Some(Input::Paste(text.to_owned()))
            } else {
                Some(Input::Dictation(text.to_owned()))
            }
        }
        "key" => {
            let key = msg["key"].as_str()?;
            let code = match NAMED_KEYS.iter().find(|(name, _)| *name == key) {
                Some((_, code)) => code.clone(),
                None => {
                    let mut chars = key.chars();
                    let c = chars.next()?;
                    if chars.next().is_some() || c.is_control() {
                        return None;
                    }
                    Key::Char(c)
                }
            };
            let mut modifiers = WireModifiers::NONE;
            for (field, flag) in [
                ("ctrl", WireModifiers::CONTROL),
                ("alt", WireModifiers::ALT),
                ("shift", WireModifiers::SHIFT),
            ] {
                if msg[field] == true {
                    modifiers |= flag;
                }
            }
            Some(Input::Key {
                code,
                modifiers,
                kind: ClientKeyKind::Press,
                shifted_codepoint: None,
                generated_text: None,
            })
        }
        _ => None,
    }
}

fn names(
    session: &mut WindowSession,
    view: Option<&View>,
    msg: &Value,
    sequence: u64,
    id: u64,
) -> Option<Lookup> {
    let (target, context) = if msg["view"].is_null() {
        (
            session
                .endpoints()
                .find(|e| {
                    e.label
                        .eq_ignore_ascii_case(shepr_api::schema::master::HOST)
                })?
                .target?,
            names::Context::Host,
        )
    } else {
        let v = view.filter(|v| v.control && msg["view"] == v.id && v.live(session))?;
        (v.target.clone(), names::Context::Pane(v.pane))
    };
    let heard = msg["text"].as_str()?;
    let query = names::Query {
        id: sequence,
        context,
        operation: names::Operation::Match {
            text: heard.to_owned(),
            triggers: names::triggers(),
        },
    };
    session.names(&target, query).then(|| Lookup {
        sequence,
        id,
        view: msg["view"].as_u64(),
        heard: heard.to_owned(),
    })
}

fn correction(id: u64, view: Option<u64>, text: Option<&str>) -> Value {
    let op = if view.is_some() {
        "pane-names"
    } else {
        "names"
    };
    json!({"type":"fleet","op":op,"id":id,"view":view,"text":text})
}

pub(crate) fn miss(msg: &Value) -> Value {
    correction(
        msg["id"].as_u64().unwrap_or_default(),
        msg["view"].as_u64(),
        None,
    )
}

struct Lookup {
    sequence: u64,
    id: u64,
    view: Option<u64>,
    heard: String,
}

#[derive(Default)]
struct Browser {
    view: Option<View>,
    sequence: u64,
    lookups: [Option<Lookup>; 2],
}

impl Browser {
    fn finish(&mut self, sequence: u64, result: names::ResultData) -> Option<Value> {
        let lookup = self
            .lookups
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|l| l.sequence == sequence))?
            .take()?;
        let words = names::corrected(&lookup.heard, result, lookup.view.is_none());
        Some(correction(
            lookup.id,
            lookup.view,
            words.as_ref().map(|(text, _)| text.as_str()),
        ))
    }

    fn close(&mut self, session: &mut WindowSession) {
        if let Some(v) = self.view.take() {
            for (id, _) in v.pending {
                session.forget_reply(CommandKind::Observe, id);
            }
            if let Some((read, _)) = v.read {
                session.forget_reply(CommandKind::Observe, read);
            }
        }
    }

    fn command(
        &mut self,
        session: &mut WindowSession,
        msg: &Value,
        ticket: &crate::master::Ticket,
    ) -> Option<Value> {
        let op = msg["op"].as_str()?;
        let id = msg["view"].as_u64().unwrap_or_default();
        match op {
            "names" => {
                let id = msg["id"].as_u64()?;
                let slot = &mut self.lookups[usize::from(msg["view"].is_u64())];
                *slot = names(session, self.view.as_ref(), msg, self.sequence, id);
                return slot.is_none().then(|| miss(msg));
            }
            "open" => {
                self.close(session);
                self.view = open(session, msg, ticket);
                return self
                    .view
                    .is_none()
                    .then(|| error(id, "Pane unavailable. Refresh the fleet."));
            }
            "close" => {
                if self.view.as_ref().is_some_and(|v| v.id == id) {
                    self.close(session);
                }
                return None;
            }
            _ => {}
        }
        let v = self.view.as_mut().filter(|v| {
            v.id == id && v.live(session) && matches!(v.cursor, Cursor::Pinned { .. })
        })?;
        if op == "take" {
            let intent = msg["intent"].as_u64().filter(|n| *n > v.intent)?;
            v.intent = intent;
            v.control = msg["on"] == true;
            return Some(json!({
                "type":"fleet","op":"take","view":id,"on":v.control,"intent":intent
            }));
        }
        if op != "input" {
            return None;
        }
        let input_id = msg["id"].as_u64()?;
        if v.control
            && v.pending.len() < crate::limits::PANE_INPUTS
            && let Some(event) = input(msg)
            && v.send(session, self.sequence, Some(event))
        {
            v.pending.push((self.sequence, input_id));
            return None;
        }
        Some(
            json!({"type":"fleet","op":"input","view":id,"id":input_id,"error":"Input not queued"}),
        )
    }

    fn poll(&mut self, session: &mut WindowSession) -> Option<Value> {
        let v = self.view.as_mut()?;
        if expired(v.read, Instant::now()) {
            let id = v.id;
            self.close(session);
            return Some(error(id, "Pane read unanswered. Open it again."));
        }
        if !v.live(session) || (v.read.is_none() && !v.send(session, self.sequence, None)) {
            let id = v.id;
            self.close(session);
            return Some(error(id, "Pane disconnected. Open it again."));
        }
        v.read
            .get_or_insert_with(|| (self.sequence, Instant::now() + READ_LIMIT));
        None
    }
}

pub(crate) async fn run(
    mut rx: mpsc::Receiver<Value>,
    tx: mpsc::Sender<Value>,
    config: Arc<shepr_config::ValidatedClientConfig>,
    accounts: tokio::sync::watch::Sender<Vec<shepr_api::schema::master::Account>>,
    ticket: crate::master::Ticket,
) -> anyhow::Result<()> {
    let mut session = match WindowSession::observer(&config) {
        Ok(session) => session,
        Err(error) => {
            // Keep the command receiver alive for this socket. Master can
            // still run and name lookups receive an immediate miss.
            drop(accounts);
            let failure = json!({
                "type":"fleet", "op":"unavailable", "error":format!("Fleet unavailable. {error}")
            });
            if tx.send(failure).await.is_ok() {
                while let Some(msg) = rx.recv().await {
                    if msg["op"] == "names" && tx.send(miss(&msg)).await.is_err() {
                        break;
                    }
                }
            }
            return Ok(());
        }
    };
    let mut browser = Browser::default();
    let mut tick = tokio::time::interval(crate::limits::PANE_REFRESH);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut previous = Value::Null;
    let mut previous_usage = None;
    let result = 'observe: loop {
        browser.sequence = browser.sequence.wrapping_add(1);
        let mut messages = Vec::new();
        tokio::select! {
            ()=tx.closed()=>break Ok(()),
            command=rx.recv()=>{
                let Some(msg)=command else {break Ok(())};
                if rx.is_closed() || tx.is_closed() {break Ok(());}
                messages.extend(browser.command(&mut session,&msg,&ticket));
            }
            _=tick.tick(), if browser.view.is_some()=>{
                messages.extend(browser.poll(&mut session));
            }
            update=session.next_update()=>{
                let update = match update {
                    Ok(Some(update)) => update,
                    Ok(None) => break Err(anyhow::anyhow!("Fleet observer ended")),
                    Err(error) => break Err(error.into()),
                };
                if update.redraw {
                    let current = (session.usage(), session.codex_reset());
                    if previous_usage.as_ref() != Some(&current) {
                        accounts.send_replace(shepr_client::usage::master_accounts(&current.0));
                        messages.push(crate::usage::snapshot(&current.0, current.1));
                        previous_usage = Some(current);
                    }
                    let next=list(&session);
                    if next!=previous{
                        previous=next.clone();
                        messages.push(next);
                    }
                }
                for (kind,id) in update.lost_replies {
                    match kind {
                        CommandKind::Observe => if let Some(message)=browser.view.as_mut().and_then(|v|v.lose(id)) {
                            browser.close(&mut session);
                            messages.push(message);
                        },
                        CommandKind::Names => {
                            messages.extend(browser.finish(id, names::ResultData::Unavailable));
                        }
                        _ => {}
                    }
                }
                for answer in update.names {
                    messages.extend(browser.finish(answer.id, answer.result));
                }
                for answer in update.observed {
                    if let Some(v)=&mut browser.view && let Some(message)=v.reply(answer.id,answer.result){
                        if message["op"]=="error" {browser.close(&mut session);}
                        messages.push(message);
                    }
                }
            }
        }
        for message in messages {
            if tx.send(message).await.is_err() {
                break 'observe Ok(());
            }
        }
    };
    session.detach();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_machines_describe_the_obstacle() {
        use ClientEndpointStatus::{Attention, Reconnecting};
        assert_eq!(status_label(Reconnecting, None), "Reconnecting");
        for (state, label) in [
            (MachineState::Offline, "Offline"),
            (MachineState::NotRunning, "Server not running"),
            (MachineState::NeedsLogin, "SSH login required"),
            (MachineState::HostKey, "Host key unverified"),
            (MachineState::Unavailable, "Unavailable"),
        ] {
            assert_eq!(status_label(Attention, Some(state)), label);
        }
    }

    #[test]
    fn independent_name_answers_settle_once() {
        let lookup = |sequence, view, heard: &str| {
            Some(Lookup {
                sequence,
                id: 1,
                view,
                heard: heard.into(),
            })
        };
        let mut browser = Browser {
            lookups: [lookup(3, None, "other"), lookup(4, Some(9), "lib")],
            ..Browser::default()
        };
        let answer = names::ResultData::Match {
            original: "lib".into(),
            text: "lib.rs".into(),
            spans: vec![names::Span {
                start: 0,
                end: 3,
                replacement: Some("lib.rs".into()),
                profile: false,
            }],
        };
        assert_eq!(browser.finish(2, answer.clone()), None);
        assert_eq!(
            browser.finish(4, answer.clone()),
            Some(correction(1, Some(9), Some("lib.rs")))
        );
        assert_eq!(browser.finish(4, answer.clone()), None);
        assert_eq!(browser.finish(3, answer), Some(correction(1, None, None)));
    }

    #[test]
    fn a_lost_read_is_asked_again_and_a_lost_input_is_unknown() {
        let now = Instant::now();
        let mut read = Some((4, now + READ_LIMIT));
        assert!(!expired(read, now));
        assert!(expired(read, now + READ_LIMIT));
        let pending = [(5, 1), (6, 2)];
        assert!(!lost_input(&mut read, &pending, 3));
        assert_eq!(read, Some((4, now + READ_LIMIT)));
        assert!(!lost_input(&mut read, &pending, 4));
        assert_eq!(read, None);
        assert!(lost_input(&mut read, &pending, 6));
    }

    #[test]
    fn only_queued_confirms_input() {
        assert_eq!(input_reply(2, 3, Ok(Observation::Unchanged))["op"], "error");
        assert!(input_reply(2, 3, Ok(Observation::Queued))["error"].is_null());
    }

    #[test]
    fn paste_and_dictation_have_distinct_wire_events() {
        assert_eq!(
            input(&json!({"kind":"paste","text":"hello"})),
            Some(Input::Paste("hello".into()))
        );
        assert_eq!(
            input(&json!({"kind":"dictation","text":"hello"})),
            Some(Input::Dictation("hello".into()))
        );
        assert_eq!(input(&json!({"kind":"key","key":"\u{1b}"})), None);
        assert!(matches!(
            input(&json!({"kind":"key","key":"c","ctrl":true})),
            Some(Input::Key {
                code: Key::Char('c'),
                modifiers: WireModifiers::CONTROL,
                ..
            })
        ));
    }
}
