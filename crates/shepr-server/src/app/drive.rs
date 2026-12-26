//! Prompt transport never borrows the pane input stream. A fresh Claude
//! receives argv. An existing Claude must offer its own one-shot Stop hook.
use std::collections::HashMap;

use shepr_agent::Agent;
use shepr_api::error::{ApiError, ApiErrorCode, ApiResult};
use shepr_api::schema::{
    Acceptance, DriveLaunch, DriveObservation, DrivePrompt, DriveStart, DriveStatus, ResponseResult,
};
use shepr_core::{absolute_path::AbsolutePath, layout::PaneId};
use shepr_paths::BuildProfile;
use shepr_platform::unpredictable_token;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::App;
use crate::limits::{DRIVE_IO, DRIVE_PROMPT_BYTES};

#[derive(Default)]
pub(super) struct Sessions(HashMap<PaneId, Session>);

struct Session {
    origin: Option<String>,
    id: String,
    launch: DriveLaunch,
    seq: u64,
    offer: Option<(String, oneshot::Sender<String>)>,
    submission: Option<Submission>,
    reply: Option<String>,
}

struct Submission {
    id: String,
    expected: Option<String>,
}

impl Submission {
    fn new(text: &str) -> Result<Self, ApiError> {
        if text.trim().is_empty()
            || text.len() > DRIVE_PROMPT_BYTES
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
        {
            return Err(invalid("expected nonempty prompt within byte limit"));
        }
        let id = identifier()?;
        Ok(Self {
            expected: Some(format!("[shepr {id}] {text}")),
            id,
        })
    }

    fn message(&self) -> String {
        self.expected
            .clone()
            .expect("new submission has its message")
    }

    fn observe(&mut self, receipt: Option<&str>) {
        if self.expected.as_deref() == receipt {
            self.expected = None;
        }
    }
}

impl Session {
    fn new(id: String) -> Self {
        Self {
            id,
            launch: DriveLaunch::Existing,
            origin: None,
            seq: 0,
            offer: None,
            submission: None,
            reply: None,
        }
    }

    fn offer(&self) -> Option<&String> {
        self.offer
            .as_ref()
            .filter(|(_, tx)| !tx.is_closed())
            .map(|(id, _)| id)
    }
}

impl Sessions {
    pub(super) fn remove(&mut self, pane: PaneId) {
        self.0.remove(&pane);
    }

    pub(super) fn launched(&mut self, pane: PaneId) {
        if let Some(session) = self.0.get_mut(&pane) {
            session.launch = DriveLaunch::Started;
        }
    }
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ApiErrorCode::InvalidRequest, message)
}

fn identifier() -> Result<String, ApiError> {
    uuid().map_err(|_| ApiError::new(ApiErrorCode::ServerUnavailable, "cannot allocate drive id"))
}

/// Claude's session ids are RFC 4122 version 4 UUIDs.
fn uuid() -> std::io::Result<String> {
    let high = unpredictable_token()?;
    let low = unpredictable_token()?;
    Ok(format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0x0fff,
        (low >> 48) & 0x3fff | 0x8000,
        low & 0xffff_ffff_ffff,
    ))
}

impl App {
    pub(super) fn drive_list(&self) -> ResponseResult {
        use shepr_api::schema::{DrivePane, DriveWorkspace};
        let workspaces = self
            .state
            .workspaces()
            .iter()
            .map(|ws| DriveWorkspace {
                workspace_id: ws.id(),
                name: ws.name().to_owned(),
                directory: ws.identity_cwd().as_path().display().to_string(),
                panes: ws
                    .tree()
                    .pane_ids()
                    .into_iter()
                    .filter_map(|id| self.state.pane(id))
                    .map(|pane| {
                        let terminal = pane.terminal();
                        let owner = terminal.ownership();
                        let agent = owner.effective_agent();
                        DrivePane {
                            pane_id: pane.public_id(),
                            label: terminal
                                .manual_label()
                                .or_else(|| terminal.agent_label())
                                .map(str::to_owned),
                            agent,
                            state: agent
                                .map(|_| super::api_helpers::pane_agent_status(owner.state())),
                        }
                    })
                    .collect(),
            })
            .collect();
        ResponseResult::DriveList { workspaces }
    }

    pub(super) fn drive_start(&mut self, params: DriveStart) -> ApiResult {
        let cwd = AbsolutePath::new(params.project)
            .map_err(|_| invalid("expected absolute project path"))?;
        let mut session = Session::new(identifier()?);
        let submission = Submission::new(&params.text)?;
        let mut args = vec!["--session-id".into(), session.id.clone()];
        if BuildProfile::current() == BuildProfile::Dev {
            let hook = shepr_integration::claude_drive_hook(BuildProfile::Dev.marker());
            args.extend([
                "--settings".into(),
                serde_json::json!({"hooks":{"Stop":hook}}).to_string(),
            ]);
        }
        args.extend(["--".into(), submission.message()]);
        let outcome = self
            .create_workspace_with_agent(
                &cwd,
                self.headless_spawn_geometry(),
                Some(("claude", args)),
            )
            .map_err(|_| {
                ApiError::new(ApiErrorCode::ServerUnavailable, "cannot create agent pane")
            })?;
        let pane = outcome.root_pane;
        session.launch = DriveLaunch::Launching;
        session.origin = Some(submission.id.clone());
        session.submission = Some(submission);
        self.drive.0.insert(pane, session);
        let public = self
            .state
            .pane(pane)
            .expect("just committed workspace")
            .public_id();
        self.drive_read(&public.to_string())
    }

    fn claude_session(&self, pane: PaneId) -> Option<String> {
        let session = self
            .state
            .terminal(pane)?
            .ownership()
            .current_session_identity_for_persistence()?;
        (session.agent() == Agent::Claude).then(|| session.session_ref().value_str().to_owned())
    }

    pub(super) fn drive_read(&self, raw: &str) -> ApiResult {
        let (pane_id, pane) = self.json_pane_with_id(raw)?;
        let terminal = self
            .state
            .terminal(pane)
            .ok_or_else(|| invalid("no terminal"))?;
        let owner = terminal.ownership();
        let agent = owner.effective_agent();
        let current = self.claude_session(pane);
        let session = self.drive.0.get(&pane).filter(|s| match &current {
            Some(id) => id == &s.id,
            None => s.launch != DriveLaunch::Existing,
        });
        let submission = session.and_then(|s| s.submission.as_ref());
        Ok(ResponseResult::Drive(DriveStatus {
            directory: self
                .state
                .workspace(pane_id.workspace_id())
                .ok_or_else(|| invalid("missing workspace"))?
                .identity_cwd()
                .as_path()
                .display()
                .to_string(),
            origin: session.and_then(|s| s.origin.clone()),
            pane_id,
            launch: if terminal.start_failure().is_some() {
                DriveLaunch::Failed
            } else {
                session.map_or(DriveLaunch::Existing, |s| s.launch)
            },
            state: agent.map(|_| super::api_helpers::pane_agent_status(owner.state())),
            offer: session
                .filter(|_| {
                    agent == Some(Agent::Claude) && owner.state() == shepr_agent::AgentState::Idle
                })
                .and_then(Session::offer)
                .cloned(),
            submission: submission.map(|s| s.id.clone()),
            acceptance: if submission.is_some_and(|s| s.expected.is_none()) {
                Acceptance::Accepted
            } else {
                Acceptance::Unknown
            },
            last_reply: session.and_then(|s| s.reply.clone()),
        }))
    }

    pub(super) fn drive_prompt(&mut self, params: &DrivePrompt) -> ApiResult {
        let (_, pane) = self.json_pane_with_id(&params.pane_id)?;
        let ResponseResult::Drive(status) = self.drive_read(&params.pane_id)? else {
            unreachable!()
        };
        if status.offer.as_ref() != Some(&params.offer) {
            return Err(invalid("no matching live Claude offer"));
        }
        let submission = Submission::new(&params.text)?;
        let session = self
            .drive
            .0
            .get_mut(&pane)
            .ok_or_else(|| invalid("no session"))?;
        let (_, tx) = session.offer.take().ok_or_else(|| invalid("no offer"))?;
        tx.send(submission.message())
            .map_err(|_| invalid("hook expired"))?;
        session.submission = Some(submission);
        self.drive_read(&params.pane_id)
    }

    pub(super) fn drive_observe(&mut self, report: DriveObservation) -> ApiResult {
        let (_, pane) = self.json_pane_with_id(&report.pane_id)?;
        if report.source != "shepr:claude"
            || report.offer.len() != 32
            || !report.offer.bytes().all(|b| b.is_ascii_hexdigit())
            || self.pane_runtime(pane).is_none()
        {
            return Err(invalid("invalid Claude offer"));
        }
        let current = self.claude_session(pane);
        let known = self.drive.0.get(&pane);
        if current.as_ref().or_else(|| {
            known
                .filter(|s| s.launch != DriveLaunch::Existing)
                .map(|s| &s.id)
        }) != Some(&report.session)
        {
            return Err(invalid("unconfirmed Claude session"));
        }
        let session = self
            .drive
            .0
            .entry(pane)
            .or_insert_with(|| Session::new(report.session.clone()));
        if session.id != report.session {
            *session = Session::new(report.session);
        }
        if report.seq <= session.seq {
            return Err(invalid("stale Claude offer"));
        }
        session.seq = report.seq;
        if let Some(submission) = session.submission.as_mut() {
            submission.observe(report.receipt.as_deref());
        }
        session.reply = report.reply;
        let (tx, rx) = oneshot::channel();
        let address = format!("\0shepr-drive-{}", report.offer);
        session.offer = Some((report.offer, tx));
        tokio::spawn(deliver(address, rx));
        Ok(ResponseResult::Ok {})
    }
}

// The hook binds before reporting. Connect once, check both peer uids and
// hold the connection until one submission, replacement, expiry or pane exit.
// A failed write can never turn into acceptance or trigger a retry.
async fn deliver(address: String, rx: oneshot::Receiver<String>) {
    let Ok(Ok(mut stream)) = timeout(DRIVE_IO, UnixStream::connect(address)).await else {
        return;
    };
    if !stream
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == shepr_platform::effective_uid())
    {
        return;
    }
    tokio::select! {
        _ = stream.read_u8() => {}
        result = rx => {
            let Ok(text) = result else { return };
            let mut line = serde_json::Value::String(text).to_string();
            line.push('\n');
            drop(timeout(DRIVE_IO,stream.write_all(line.as_bytes())).await);
        }

    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;

    #[test]
    fn drive_list_includes_shells_and_uses_the_sidebar_state() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let first = shepr_mux::workspace::Workspace::test_new("first");
        let pane = first.tree().root();
        app.state.test_set_workspaces(vec![
            first,
            shepr_mux::workspace::Workspace::test_new("second"),
        ]);
        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Working);
        let ResponseResult::DriveList { workspaces } = app.drive_list() else {
            panic!("expected listing")
        };
        assert_eq!(workspaces.len(), 2);
        let agent = &workspaces[0].panes[0];
        assert_eq!(agent.agent, Some(Agent::Codex));
        assert_eq!(agent.state, Some(shepr_protocol::AgentStatus::Working));
        assert_eq!(agent.pane_id.workspace_id(), &workspaces[0].workspace_id);
        assert_eq!(workspaces[1].panes[0].agent, None);
        assert_eq!(workspaces[1].panes[0].state, None);
    }

    #[tokio::test]
    async fn a_follow_up_needs_a_live_idle_claude_and_consumes_the_offer_once() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let pane_id = app.state.pane(pane).expect("pane").public_id().to_string();
        let (tx, mut rx) = oneshot::channel();
        let mut session = Session::new("session".into());
        session.launch = DriveLaunch::Started;
        session.offer = Some(("once".into(), tx));
        app.drive.0.insert(pane, session);
        let prompt = DrivePrompt {
            pane_id,
            offer: "once".into(),
            text: "second".into(),
        };
        assert!(app.drive_prompt(&prompt).is_err());
        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Claude), shepr_agent::AgentState::Idle);
        assert!(
            app.drive_prompt(&DrivePrompt {
                offer: "old".into(),
                ..prompt.clone()
            })
            .is_err()
        );
        let response = app.drive_prompt(&prompt).expect("send");
        assert!(matches!(
            response,
            ResponseResult::Drive(DriveStatus {
                acceptance: Acceptance::Unknown,
                offer: None,
                ..
            })
        ));
        assert!(rx.try_recv().expect("one prompt").ends_with("] second"));
        assert!(app.drive_prompt(&prompt).is_err());
    }

    #[test]
    fn only_exact_correlated_conversation_evidence_confirms() {
        let mut prompt = Submission::new("two\nlines").expect("valid prompt");
        let expected = prompt.message();
        for wrong in [
            None,
            Some("two\nlines"),
            Some(expected.trim_end_matches("lines")),
        ] {
            prompt.observe(wrong);
            assert!(prompt.expected.is_some());
        }
        prompt.observe(Some(&expected));
        assert!(prompt.expected.is_none());
        assert!(Submission::new(" ").is_err());
        assert!(Submission::new("nul\0").is_err());
    }
}
