//! Prompt transport never borrows the pane input stream. Fresh agents get argv.
//! Follow-ups use Claude Stop feedback or the bound Codex thread queue.
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use shepr_agent::Agent;
use shepr_api::error::{ApiError, ApiErrorCode, ApiResult};
use shepr_api::schema::drive::LaunchProfile;
use shepr_api::schema::{
    Acceptance, DriveAgent, DriveLaunch, DriveObservation, DrivePrompt, DriveStart, DriveStatus,
    ResponseResult,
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
    profile: Option<LaunchProfile>,
    origin: Option<String>,
    agent: Agent,
    id: Option<String>,
    launch: DriveLaunch,
    /// The newest completion: its hook clock and offer id.
    latest: Option<(u64, String)>,
    ready: Arc<AtomicBool>,
    conflicting_notify: bool,
    offer: Option<(String, oneshot::Sender<String>)>,
    submission: Option<Submission>,
    reply: Option<String>,
    reply_omitted: bool,
}

struct Submission {
    id: String,
    expected: Option<String>,
}

/// Whether `text` can be sent to an agent. Master asks before it shows a
/// proposal, so nothing is approved that the send would refuse.
pub(super) fn valid_prompt(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= DRIVE_PROMPT_BYTES
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

impl Submission {
    fn new(text: &str) -> Result<Self, ApiError> {
        if !valid_prompt(text) {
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
    fn new(agent: Agent, id: Option<String>) -> Self {
        Self {
            profile: None,
            agent,
            id,
            launch: DriveLaunch::Existing,
            origin: None,
            latest: None,
            ready: Arc::new(AtomicBool::new(true)),
            conflicting_notify: false,
            offer: None,
            submission: None,
            reply: None,
            reply_omitted: false,
        }
    }

    // Both hooks stamp the host's monotonic clock when they start, which is
    // after their turn ended. Turns in one conversation are serial and last
    // seconds, a hook starts in a fraction of one, so an earlier stamp is an
    // older turn that was reported late. It acknowledges its submission and
    // leaves the newer reply and offer alone. Equal stamps need two hooks in
    // one nanosecond. They prove no order, so neither reply nor offer stays.
    // Accepted: a hook delayed past the whole of the next turn is taken for
    // the newer one, and shows a stale reply until the turn after.
    //
    // Only the newest id is kept to refuse a replay. A replayed older report
    // carries its older stamp and changes nothing.
    fn completion(
        &mut self,
        offer: &str,
        seq: u64,
        receipt: Option<&str>,
    ) -> Result<bool, ApiError> {
        if let Some(submission) = self.submission.as_mut() {
            submission.observe(receipt);
        }
        let last = self.latest.as_ref();
        if last.is_some_and(|(_, id)| id == offer) {
            return Err(invalid("duplicate completion"));
        }
        let last = last.map(|(stamp, _)| *stamp);
        if last.is_some_and(|last| seq < last) {
            return Ok(false);
        }
        self.offer = None;
        self.reply = None;
        self.reply_omitted = false;
        self.latest = Some((seq, offer.to_owned()));
        Ok(last != Some(seq))
    }

    fn codex_turn(&mut self, report: DriveObservation) -> Result<(), ApiError> {
        if self.agent != Agent::Codex || report.source != "shepr:codex" || !report.valid_identity()
        {
            return Err(invalid("unexpected Codex turn"));
        }
        // Auxiliary turns can notify too. Retire the old queue capability
        // without rebinding or discarding exact historical receipts.
        if self.id.as_ref().is_some_and(|id| id != &report.session) {
            self.conflicting_notify = true;
            let (last, id) = self.latest.take().unwrap_or_default();
            self.latest = Some((last.max(report.seq), id));
            self.offer = None;
            return Err(invalid("different Codex thread"));
        }
        let submission = self
            .submission
            .as_mut()
            .ok_or_else(|| invalid("no submission"))?;
        if self.id.is_none() {
            submission.observe(report.receipt.as_deref());
            if submission.expected.is_some() {
                return Err(invalid("unconfirmed Codex launch"));
            }
            self.id = Some(report.session.clone());
        }
        if !self.completion(&report.offer, report.seq, report.receipt.as_deref())? {
            return Ok(());
        }
        self.conflicting_notify = false;
        let submission = self.submission.as_ref().expect("checked above");
        self.reply = report.reply;
        self.reply_omitted = report.reply_omitted;
        // An owner turn can finish before queue pickup. Its reply is
        // current, but the outstanding send still has no receipt.
        if submission.expected.is_some() {
            return Ok(());
        }
        let (tx, rx) = oneshot::channel();
        self.offer = Some((report.offer, tx));
        tokio::spawn(queue_codex(report.session, rx));
        Ok(())
    }

    /// Whether the thread shown in the pane may still be the one this session
    /// can reach. Only Codex needs the question: its queue takes a thread id
    /// and accepts it whichever thread the pane shows.
    ///
    /// `session_hooks` is true where the server installs them, in a release
    /// build. Their SessionStart names the thread before its first turn ends
    /// and again on a switch, so silence there means the hook did not run and
    /// nothing vouches for the pane.
    ///
    /// Accepted for dev builds, which install no hooks: a switched thread is
    /// noticed only when it completes a turn and notifies. Until then an offer
    /// can still queue to the original thread. Demanding the hook would end
    /// Codex follow-ups in dev altogether.
    fn shows_bound_thread(&self, live: Option<&str>, session_hooks: bool) -> bool {
        self.agent != Agent::Codex
            || match live {
                Some(id) => self.id.as_deref() == Some(id),
                None => !session_hooks && !self.conflicting_notify,
            }
    }

    fn offer(&self) -> Option<&String> {
        self.offer
            .as_ref()
            .filter(|(_, tx)| self.ready.load(Ordering::Acquire) && !tx.is_closed())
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

    pub(crate) fn drive_start(
        &mut self,
        params: DriveStart,
        profile: Option<LaunchProfile>,
        geometry: super::SpawnGeometry,
    ) -> ApiResult {
        if params.profile.as_deref() != profile.as_ref().map(|p| p.name.as_str())
            || params
                .expected_profile
                .as_ref()
                .is_some_and(|p| Some(p) != profile.as_ref())
        {
            return Err(invalid("missing or changed profile"));
        }
        let cwd = AbsolutePath::new(params.project)
            .map_err(|_| invalid("expected absolute project path"))?;
        let submission = Submission::new(&params.text)?;
        let (mut session, mut args) = launch_arguments(params.agent, profile, &submission)?;
        let program = if session.agent == Agent::Claude {
            args.insert(0, crate::claude::LAUNCH.into());
            self.claude_launcher
                .as_deref()
                .ok_or_else(|| invalid("cannot locate Claude launcher"))?
                .to_owned()
        } else {
            session.agent.executable().to_owned()
        };
        let outcome = self
            .create_workspace_with_agent(&cwd, geometry, Some((&program, args)))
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
        self.drive_status(&public.to_string(), false)
    }

    /// The session the pane's agent last reported. Not only hook authority:
    /// that also claims a state, which Claude's hook never does and Codex's
    /// does only once a turn starts. A switch or an exit replaces or clears
    /// the reported session.
    fn drive_identity(&self, pane: PaneId) -> Option<(Agent, String)> {
        let session = self
            .state
            .terminal(pane)?
            .ownership()
            .current_session_identity_for_persistence()?;
        Some((
            session.agent(),
            session.session_ref().value_str().to_owned(),
        ))
    }

    pub(crate) fn drive_read(&self, raw: &str) -> ApiResult {
        self.drive_status(raw, true)
    }

    fn drive_status(&self, raw: &str, include_reply: bool) -> ApiResult {
        let (pane_id, pane) = self.json_pane_with_id(raw)?;
        let terminal = self
            .state
            .terminal(pane)
            .ok_or_else(|| invalid("no terminal"))?;
        let owner = terminal.ownership();
        let agent = owner.effective_agent();
        let current = self.drive_identity(pane);
        let session = self.drive.0.get(&pane).filter(|s| {
            if agent.is_some_and(|detected| detected != s.agent) {
                return false;
            }
            match &current {
                Some((active, id)) => {
                    *active == s.agent && s.id.as_ref().is_none_or(|known| known == id)
                }
                None => s.launch != DriveLaunch::Existing && !s.conflicting_notify,
            }
        });
        // A launch can be opened before its first receipt, so its origin shows
        // while the thread is unbound. A hook id alone cannot bind that
        // pending launch or authorize a queue.
        let bound = session.filter(|s| {
            s.shows_bound_thread(
                current.as_ref().map(|(_, id)| id.as_str()),
                BuildProfile::current() == BuildProfile::Release,
            )
        });
        let submission = session.and_then(|s| s.submission.as_ref());
        Ok(ResponseResult::Drive(DriveStatus {
            profile: session.and_then(|s| s.profile.clone()),
            agent: session.map(|s| s.agent).or(agent),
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
            offer: bound
                .filter(|s| {
                    agent == Some(s.agent) && owner.state() == shepr_agent::AgentState::Idle
                })
                .and_then(Session::offer)
                .cloned(),
            submission: submission.map(|s| s.id.clone()),
            acceptance: if submission.is_some_and(|s| s.expected.is_none()) {
                Acceptance::Accepted
            } else {
                Acceptance::Unknown
            },
            last_reply: session
                .filter(|_| include_reply)
                .and_then(|s| s.reply.clone()),
            reply_omitted: include_reply && session.is_some_and(|s| s.reply_omitted),
        }))
    }

    pub(super) fn drive_prompt(&mut self, params: &DrivePrompt) -> ApiResult {
        let (_, pane) = self.json_pane_with_id(&params.pane_id)?;
        if self
            .state
            .terminal(pane)
            .is_some_and(|terminal| terminal.agent_resume().waiting_agent().is_some())
        {
            return Err(invalid("pane is waiting for a restore choice"));
        }
        let ResponseResult::Drive(status) = self.drive_status(&params.pane_id, false)? else {
            unreachable!()
        };
        if status.offer.as_ref() != Some(&params.offer) {
            return Err(invalid("no matching idle agent offer"));
        }
        let submission = Submission::new(&params.text)?;
        let session = self
            .drive
            .0
            .get_mut(&pane)
            .ok_or_else(|| invalid("no session"))?;
        let (_, tx) = session.offer.take().ok_or_else(|| invalid("no offer"))?;
        tx.send(submission.message())
            .map_err(|_| invalid("offer expired"))?;
        session.submission = Some(submission);
        self.drive_status(&params.pane_id, false)
    }

    pub(super) fn drive_observe(&mut self, report: DriveObservation) -> ApiResult {
        let (_, pane) = self.json_pane_with_id(&report.pane_id)?;
        if self.pane_runtime(pane).is_none() {
            return Err(invalid("invalid drive offer"));
        }
        let current = self.drive_identity(pane);
        let known = self.drive.0.get(&pane);
        if report.source == "shepr:codex" {
            if current.is_some_and(|(agent, id)| agent != Agent::Codex || id != report.session) {
                return Err(invalid("different active session"));
            }
            let session = self
                .drive
                .0
                .get_mut(&pane)
                .ok_or_else(|| invalid("no drive launch"))?;
            session.codex_turn(report)?;
            return Ok(ResponseResult::Ok {});
        }
        // The launch names the session only while no agent has reported one,
        // as in dev. Once another agent owns the pane, a late Stop from the
        // launched Claude must not open a delivery.
        let expected = match current.as_ref() {
            Some((agent, id)) => (*agent == Agent::Claude).then_some(id),
            None => known
                .filter(|s| s.agent == Agent::Claude && s.launch != DriveLaunch::Existing)
                .and_then(|s| s.id.as_ref()),
        };
        if !report.valid_identity() || expected != Some(&report.session) {
            return Err(invalid("unconfirmed Claude session"));
        }
        let session = self
            .drive
            .0
            .entry(pane)
            .or_insert_with(|| Session::new(Agent::Claude, Some(report.session.clone())));
        if session.agent != Agent::Claude || session.id.as_ref() != Some(&report.session) {
            *session = Session::new(Agent::Claude, Some(report.session));
        }
        if !session.completion(&report.offer, report.seq, report.receipt.as_deref())? {
            return Ok(ResponseResult::Ok {});
        }
        session.reply = report.reply;
        session.reply_omitted = report.reply_omitted;
        let (tx, rx) = oneshot::channel();
        let address = format!("\0shepr-drive-{}", report.offer);
        session.offer = Some((report.offer, tx));
        // Each generation owns its flag and channel. A late handshake
        // cannot publish into a replacement session or revive an old offer.
        session.ready = Arc::new(AtomicBool::new(false));
        tokio::spawn(deliver(address, rx, Arc::clone(&session.ready)));
        Ok(ResponseResult::Ok {})
    }
}

// Queue insertion can succeed before the TUI picks it up, even if it
// exits. Never resume a thread, infer acceptance from exit or retry.
async fn queue_codex(thread: String, rx: oneshot::Receiver<String>) {
    use std::process::Stdio;
    let Ok(message) = rx.await else { return };
    let command = shepr_platform::child_command("codex", std::path::Path::new("/"));
    let mut command = tokio::process::Command::from(command);
    command
        .args(["queue", "--thread", &thread, "--message", &message])
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    drop(timeout(DRIVE_IO, command.status()).await);
}

// The hook binds before reporting. Connect once, check both peer uids and
// hold the connection until one submission, replacement, expiry or pane exit.
// A failed write can never turn into acceptance or trigger a retry.
async fn deliver(address: String, rx: oneshot::Receiver<String>, ready: Arc<AtomicBool>) {
    let Ok(Ok(mut stream)) = timeout(DRIVE_IO, UnixStream::connect(address)).await else {
        return;
    };
    if !stream
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == shepr_platform::effective_uid())
    {
        return;
    }
    // The hook accepts only after drive.observe has been acknowledged.
    if !matches!(timeout(DRIVE_IO, stream.read_u8()).await, Ok(Ok(b'R'))) {
        return;
    }
    ready.store(true, Ordering::Release);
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

fn profile_args(agent: DriveAgent, p: &LaunchProfile, args: &mut Vec<String>) {
    if agent == DriveAgent::Codex {
        args.extend(
            [
                "-c",
                "approval_policy=\"never\"",
                "-c",
                "model_reasoning_summary=\"detailed\"",
            ]
            .map(String::from),
        );
        // Interactive Codex rejects exec's --ignore-user-config and
        // --ignore-rules. Select the sandbox explicitly so a user setting
        // cannot supersede a read-only default_permissions profile.
        args.extend([
            "--sandbox".into(),
            p.sandbox.as_deref().unwrap_or("read-only").into(),
        ]);
    }
    if let Some(model) = &p.model {
        args.extend([
            if agent == DriveAgent::Codex {
                "-m"
            } else {
                "--model"
            }
            .into(),
            model.clone(),
        ]);
    }
    if let Some(effort) = &p.effort {
        if agent == DriveAgent::Codex {
            args.extend([
                "-c".into(),
                format!("model_reasoning_effort={}", serde_json::json!(effort)),
            ]);
        } else {
            args.extend(["--effort".into(), effort.clone()]);
        }
    }
    if p.sandbox.as_deref() == Some("workspace-write") {
        args.extend([
            "-c".into(),
            "sandbox_workspace_write.network_access=true".into(),
        ]);
    }
}

fn launch_arguments(
    agent: DriveAgent,
    profile: Option<LaunchProfile>,
    submission: &Submission,
) -> Result<(Session, Vec<String>), ApiError> {
    let (mut session, mut args) = match agent {
        DriveAgent::Claude => {
            let id = identifier()?;
            let mut args = vec!["--session-id".into(), id.clone()];
            if BuildProfile::current() == BuildProfile::Dev {
                let hook = shepr_integration::claude_drive_hook(BuildProfile::Dev.marker());
                args.extend([
                    "--settings".into(),
                    serde_json::json!({"hooks":{"Stop":hook}}).to_string(),
                ]);
            }
            (Session::new(Agent::Claude, Some(id)), args)
        }
        // Keep notifications in this pane's environment.
        DriveAgent::Codex => (
            Session::new(Agent::Codex, None),
            vec![
                "--no-daemon".into(),
                "-c".into(),
                shepr_integration::codex_drive_notify(),
            ],
        ),
    };
    if let Some(p) = &profile {
        profile_args(agent, p, &mut args);
    }
    session.profile = profile;
    args.extend(["--".into(), submission.message()]);
    Ok((session, args))
}
pub(crate) fn resolve_profile(
    c: &shepr_config::projects::Catalog,
    p: &DriveStart,
) -> Result<LaunchProfile, String> {
    let profiles = c
        .effective_profiles(std::path::Path::new(&p.project))
        .ok_or("Unknown project or unreadable or conflicting profiles")?;
    let name = p.profile.as_deref().ok_or("Missing profile")?;
    let codex = p.agent == DriveAgent::Codex;
    let available = profiles
        .iter()
        .filter(|(_, v)| {
            if codex {
                v.codex.is_some()
            } else {
                v.claude.is_some()
            }
        })
        .map(|(n, _)| n.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let Some((profile, s)) = profiles.get(name).and_then(|v| {
        Some((
            v,
            if codex {
                v.codex.as_ref()?
            } else {
                v.claude.as_ref()?
            },
        ))
    }) else {
        return Err(format!(
            "Unknown profile for {:?}. Available: {available}. agy launches are unsupported.",
            p.agent
        ));
    };
    if [&s.model, &s.effort, &s.sandbox]
        .into_iter()
        .flatten()
        .any(|s| s.is_empty() || s.starts_with('-') || s.contains(char::is_control))
        || (!codex && s.sandbox.is_some())
    {
        return Err("Invalid profile settings".into());
    }
    Ok(LaunchProfile {
        name: name.into(),
        model: s.model.clone(),
        effort: s.effort.clone(),
        sandbox: s
            .sandbox
            .clone()
            .or_else(|| codex.then(|| "read-only".into())),
        comment: profile.comment.clone(),
    })
}

#[cfg(test)]
pub(super) fn test_arguments(
    p: &DriveStart,
    c: &shepr_config::projects::Catalog,
) -> (String, Vec<String>) {
    let selected = resolve_profile(c, p).expect("target profile");
    assert_eq!(p.expected_profile.as_ref(), Some(&selected));
    let submission = Submission::new(&p.text).expect("submission");
    let (_, args) = launch_arguments(p.agent, Some(selected), &submission).expect("launch");
    (submission.id, args)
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
            shepr_mux::workspace::Workspace::test_new("first"),
        ]);
        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Working);
        let ResponseResult::DriveList { workspaces } = app.drive_list() else {
            panic!("expected listing")
        };
        assert_eq!(workspaces.len(), 2);
        assert_eq!(workspaces[0].name, workspaces[1].name);
        assert_ne!(workspaces[0].workspace_id, workspaces[1].workspace_id);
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
        let mut session = Session::new(Agent::Claude, Some("session".into()));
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
    fn readiness_belongs_to_one_connection() {
        let mut session = Session::new(Agent::Claude, None);
        let (tx, rx) = oneshot::channel();
        session.offer = Some(("new".into(), tx));
        let old = Arc::clone(&session.ready);
        session.ready = Arc::new(AtomicBool::new(false));
        old.store(true, Ordering::Release);
        assert!(session.offer().is_none());
        session.ready.store(true, Ordering::Release);
        assert!(session.offer().is_some());
        drop(rx);
        assert!(session.offer().is_none());
    }

    #[test]
    fn a_late_older_completion_leaves_the_newer_one_and_a_tie_clears_it() {
        for (seq, older) in [(9, true), (10, false)] {
            let mut session = Session::new(Agent::Claude, None);
            let pending = Submission::new("next").expect("submission");
            let message = pending.message();
            session.submission = Some(pending);
            assert!(session.completion("a", 10, None).expect("first"));
            let (tx, _rx) = oneshot::channel();
            session.offer = Some(("a".into(), tx));
            session.reply = Some("previous".into());
            assert!(session.completion("a", 11, None).is_err());
            assert!(session.offer().is_some());
            assert!(
                !session
                    .completion("b", seq, Some(&message))
                    .expect("receipt")
            );
            assert_eq!(session.offer().is_some(), older);
            assert_eq!(session.reply.is_some(), older);
            assert!(session.completion("c", 11, None).expect("next turn"));
            assert!(session.submission.expect("send").expected.is_none());
        }
    }

    #[tokio::test]
    async fn embedded_notify_binds_through_the_observation_api() {
        let _env = IsolatedEnv::new();
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        app.insert_test_runtime(
            pane,
            shepr_mux::pane::PaneRuntime::test_with_screen_bytes(80, 24, b""),
        );
        let start = Submission::new("first").expect("first");
        let event = serde_json::json!({
            "client": "codex-tui", "type": "agent-turn-complete",
            "thread-id": "01a2b2f9-731d-7382-af7c-6d9f0c9193c5",
            "turn-id": "01a2b2f9-731d-7382-af7c-6d9f0c9193c6",
            "input-messages": [start.message()], "last-assistant-message": "done"
        });
        let mut session = Session::new(Agent::Codex, None);
        session.submission = Some(start);
        app.drive.0.insert(pane, session);
        let notify = shepr_integration::codex_drive_notify();
        let argv: Vec<String> =
            serde_json::from_str(notify.strip_prefix("notify=").expect("notify")).expect("argv");
        // host-program-ok: capture the embedded notifier's actual request before transport.
        let output = shepr_test_support::command_in_scratch("python3", "drive-notify")
            .args(["-I", "-c"])
            .arg(
                r#"import socket, sys
class Capture:
    def __enter__(self): return self
    def __exit__(self, *args): pass
    def settimeout(self, seconds): pass
    def connect(self, path): pass
    def sendall(self, data):
        sys.stdout.buffer.write(data)
        raise SystemExit(0)
socket.socket = lambda family: Capture()
exec(sys.argv.pop(1))
"#,
            )
            .arg(argv.last().expect("code"))
            .arg(event.to_string())
            .env("SHEPR_ENV", "1")
            .env("SHEPR_PANE_ID", public)
            .env("SHEPR_SOCKET_PATH", "unused")
            .output()
            .expect("notify");
        let request: shepr_api::schema::Request =
            serde_json::from_slice(&output.stdout).expect("hook request");
        let shepr_api::schema::Method::DriveObserve(report) = request.method else {
            panic!("expected observation")
        };
        app.drive_observe(report).expect("observe");
        let session = &app.drive.0[&pane];
        assert_eq!(session.id.as_deref(), event["thread-id"].as_str());
        assert_eq!(
            session.offer().map(String::as_str),
            Some("01a2b2f9731d7382af7c6d9f0c9193c6")
        );
    }

    #[tokio::test]
    async fn codex_binds_on_exact_launch_and_requires_the_same_thread_for_later_turns() {
        let mut session = Session::new(Agent::Codex, None);
        let start = Submission::new("first").expect("first");
        let mut turn = DriveObservation {
            pane_id: "w1:p1".into(),
            source: "shepr:codex".into(),
            session: "01a2b2f9-731d-7382-af7c-6d9f0c9193c5".into(),
            offer: "01a2b2f9731d7382af7c6d9f0c9193c1".into(),
            seq: 1,
            reply: Some("reply".into()),
            reply_omitted: false,
            receipt: Some(format!("generate a title for {}", start.message())),
        };
        let first = start.message();
        session.submission = Some(start);
        assert!(session.codex_turn(turn.clone()).is_err());
        assert!(session.id.is_none() && session.reply.is_none());
        turn.receipt = Some(first);
        for id in [
            turn.session.to_uppercase(),
            turn.session.replace("-7", "-4"),
            turn.session.replace("-af", "-ff"),
        ] {
            let mut bad = turn.clone();
            bad.session = id.clone();
            assert!(session.codex_turn(bad).is_err());
            let mut bad = turn.clone();
            bad.offer = id.replace('-', "");
            assert!(session.codex_turn(bad).is_err());
        }
        assert!(session.id.is_none());
        assert!(
            session
                .submission
                .as_ref()
                .expect("pending")
                .expected
                .is_some()
        );
        session.codex_turn(turn.clone()).expect("bind");
        assert_eq!(session.offer(), Some(&turn.offer));
        assert!(session.codex_turn(turn.clone()).is_err());
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        session.launch = DriveLaunch::Started;
        session.origin = Some(session.submission.as_ref().expect("launch").id.clone());
        session.reply = Some("x".repeat(150 * 1024));
        app.drive.0.insert(pane, session);
        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Idle);
        let ResponseResult::Drive(sent) = app.drive_status(&public, false).expect("send") else {
            panic!("expected send status")
        };
        assert!(sent.submission.is_some() && sent.last_reply.is_none());
        let ResponseResult::Drive(status) = app.drive_read(&public).expect("read") else {
            panic!("expected drive status")
        };
        assert_eq!(status.acceptance, Acceptance::Accepted);
        assert_eq!(
            status.offer.is_some(),
            BuildProfile::current() == BuildProfile::Dev
        );
        let mut session = app.drive.0.remove(&pane).expect("launch");
        let mut other = turn.clone();
        other.session = "01a2b2f9-731d-7382-af7c-6d9f0c9193c6".into();
        other.offer = "01a2b2f9731d7382af7c6d9f0c9193c4".into();
        other.seq = 2;
        assert!(session.codex_turn(other).is_err());
        assert!(session.offer().is_none());
        assert!(session.conflicting_notify);
        assert!(
            session
                .submission
                .as_ref()
                .expect("receipt")
                .expected
                .is_none()
        );
        app.drive.0.insert(pane, session);
        let ResponseResult::Drive(status) = app.drive_read(&public).expect("switched") else {
            panic!("expected drive status")
        };
        assert!(status.origin.is_none() && status.offer.is_none());
        assert!(status.submission.is_none() && status.last_reply.is_none());
        let mut session = app.drive.0.remove(&pane).expect("historical launch");
        let next = Submission::new("next").expect("next");
        let message = next.message();
        session.submission = Some(next);
        turn.seq = 3;
        turn.offer = "01a2b2f9731d7382af7c6d9f0c9193c2".into();
        turn.reply = Some("owner turn".into());
        session.codex_turn(turn.clone()).expect("unrelated reply");
        assert_eq!(session.reply.as_deref(), Some("owner turn"));
        turn.seq = 4;
        turn.offer = "01a2b2f9731d7382af7c6d9f0c9193c3".into();
        turn.receipt = Some(message);
        for other in ["name", "01a2b2f9-731d-7382-af7c-6d9f0c9193c6"] {
            assert!(
                session
                    .codex_turn(DriveObservation {
                        session: other.into(),
                        offer: "01a2b2f9731d7382af7c6d9f0c9193c5".into(),
                        seq: 5,
                        ..turn.clone()
                    })
                    .is_err()
            );
        }
        assert!(session.offer().is_none());
        assert!(
            session
                .submission
                .as_ref()
                .expect("pending")
                .expected
                .is_some()
        );
        turn.seq = 6;
        turn.reply = None;
        turn.reply_omitted = true;
        session.codex_turn(turn.clone()).expect("second");
        assert_eq!(session.offer(), Some(&turn.offer));
        assert!(session.reply.is_none() && session.reply_omitted);
    }

    /// The reports are what the installed release hook sends for SessionStart
    /// (the asset itself is replayed by the agent integration contract tests).
    #[tokio::test]
    async fn a_session_hook_carries_a_codex_offer_and_a_switch_withdraws_it() {
        const FIRST: &str = "01a2b2f9-731d-7382-af7c-6d9f0c9193c5";
        const SECOND: &str = "01a2b2f9-731d-7382-af7c-6d9f0c9193c6";
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Idle);
        let mut session = Session::new(Agent::Codex, Some(FIRST.into()));
        session.launch = DriveLaunch::Started;
        session.origin = Some("start".into());
        let (tx, _rx) = oneshot::channel();
        session.offer = Some(("offer".into(), tx));
        // Release demands the report. Dev has no hook to send one.
        assert!(!session.shows_bound_thread(None, true));
        assert!(session.shows_bound_thread(None, false));
        app.drive.0.insert(pane, session);

        for (id, start, seq, reachable) in
            [(FIRST, "startup", 1_u64, true), (SECOND, "clear", 2, false)]
        {
            let report = serde_json::from_value(serde_json::json!({
                "pane_id": public, "source": "shepr:codex", "agent_session_id": id,
                "session_start_source": start, "seq": seq,
            }))
            .expect("hook report");
            app.handle_pane_report_agent_session(report)
                .expect("reported");
            assert_eq!(
                app.drive_identity(pane),
                Some((Agent::Codex, id.to_owned()))
            );
            for hooks in [true, false] {
                assert_eq!(
                    app.drive.0[&pane].shows_bound_thread(Some(id), hooks),
                    reachable
                );
            }
            let ResponseResult::Drive(status) = app.drive_read(&public).expect("read") else {
                panic!("expected drive status")
            };
            assert_eq!(status.offer.is_some(), reachable);
            assert_eq!(status.origin.is_some(), reachable);
        }
    }

    /// Claude's hook reports a session and no state.
    #[tokio::test]
    async fn a_claude_started_by_hand_can_still_offer_a_follow_up() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Claude), shepr_agent::AgentState::Idle);
        let report = serde_json::from_value(serde_json::json!({
            "pane_id": public, "source": "shepr:claude", "agent_session_id": "by-hand",
            "session_start_source": "startup", "seq": 1,
        }))
        .expect("hook report");
        app.handle_pane_report_agent_session(report)
            .expect("reported");
        assert_eq!(
            app.drive_identity(pane),
            Some((Agent::Claude, "by-hand".to_owned()))
        );
        let (tx, _rx) = oneshot::channel();
        let mut session = Session::new(Agent::Claude, Some("by-hand".into()));
        session.offer = Some(("offer".into(), tx));
        app.drive.0.insert(pane, session);
        let ResponseResult::Drive(status) = app.drive_read(&public).expect("read") else {
            panic!("expected drive status")
        };
        assert_eq!(status.offer.as_deref(), Some("offer"));
    }

    #[tokio::test]
    async fn a_late_stop_from_a_launched_claude_is_refused_once_another_agent_owns_the_pane() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        app.insert_test_runtime(
            pane,
            shepr_mux::pane::PaneRuntime::test_with_screen_bytes(80, 24, b""),
        );
        let mut session = Session::new(Agent::Claude, Some("launched".into()));
        session.launch = DriveLaunch::Started;
        app.drive.0.insert(pane, session);
        let stop = |offer: char, seq| DriveObservation {
            pane_id: public.clone(),
            source: "shepr:claude".into(),
            session: "launched".into(),
            offer: offer.to_string().repeat(32),
            seq,
            reply: None,
            reply_omitted: false,
            receipt: None,
        };
        app.drive_observe(stop('a', 1)).expect("unreported launch");

        app.state
            .terminal_mut(pane)
            .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Idle);
        let report = serde_json::from_value(serde_json::json!({
            "pane_id": public, "source": "shepr:codex",
            "agent_session_id": "01a2b2f9-731d-7382-af7c-6d9f0c9193c5",
            "session_start_source": "startup", "seq": 1,
        }))
        .expect("hook report");
        app.handle_pane_report_agent_session(report)
            .expect("reported");
        assert_eq!(
            app.drive_identity(pane).map(|(agent, _)| agent),
            Some(Agent::Codex)
        );
        assert!(app.drive_observe(stop('b', 2)).is_err());
    }

    #[test]
    fn only_exact_correlated_conversation_evidence_confirms() {
        let mut prompt = Submission::new("two\nlines").expect("valid prompt");
        let expected = prompt.message();
        let other = Submission::new("two\nlines")
            .expect("another send")
            .message();
        for wrong in [
            Some(other.as_str()),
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
