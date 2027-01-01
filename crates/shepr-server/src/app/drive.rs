//! Prompt transport never borrows the pane input stream. Fresh agents get argv.
//! Follow-ups use Claude Stop feedback or the bound Codex thread queue.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use shepr_agent::Agent;
use shepr_api::error::{ApiError, ApiErrorCode, ApiResult};
use shepr_api::schema::drive::{DriveTransport, LaunchProfile, StartProfile, valid_prompt};
use shepr_api::schema::{
    Acceptance, DriveAgent, DriveLaunch, DriveObservation, DrivePrompt, DriveStart, DriveStatus,
    ResponseResult,
};
use shepr_config::projects::{Profile, Profiles, Settings};
use shepr_core::{absolute_path::AbsolutePath, layout::PaneId};
use shepr_mux::terminal::PaneStartFailure;
use shepr_paths::BuildProfile;
use shepr_platform::unpredictable_token;
use tokio::sync::oneshot;

use super::api::EndpointEffects;
use super::creation::CreationFailure;
use super::{App, Outcome};

mod record;
mod transport;
use record::{Record, View};
use shepr_detect::pane_owner::{AgentProcess, Peer};
use shepr_mux::{
    events::RuntimeGeneration,
    pane::{OwnerObservation, ReportEvidence},
};

#[derive(Default)]
pub(super) struct Sessions(HashMap<PaneId, Record>);

struct Prompt {
    id: String,
    expected: Option<String>,
    // The consumed offer and its task share one slot. A late result has
    // no way to reach a replacement submission, even in the same pane.
    transport: Option<Arc<OnceLock<DriveTransport>>>,
}

impl Prompt {
    fn new(text: &str) -> Result<Self, ApiError> {
        Self::allocate(text, identifier)
    }

    fn allocate(
        text: &str,
        next_id: impl FnOnce() -> Result<String, ApiError>,
    ) -> Result<Self, ApiError> {
        if !valid_prompt(text) {
            return Err(ApiError::new(
                ApiErrorCode::InvalidPrompt,
                "expected nonempty prompt within byte limit",
            ));
        }
        let id = next_id()?;
        Ok(Self {
            transport: None,
            expected: Some(shepr_integration::tagged_prompt(&id, text)),
            id,
        })
    }

    fn transport(&self) -> Option<DriveTransport> {
        self.transport
            .as_ref()
            .map(|slot| slot.get().copied().unwrap_or(DriveTransport::Pending))
    }

    fn message(&self) -> String {
        self.expected
            .clone()
            .expect("new submission has its message")
    }
}

impl Sessions {
    pub(super) fn reconcile(&mut self, state: &super::AppState, pane: PaneId) {
        if let Some(record) = self.0.get_mut(&pane)
            && let Some(applied) = state
                .terminal(pane)
                .and_then(shepr_mux::terminal::TerminalState::owner_observation)
        {
            record.reconcile(applied);
        }
    }

    pub(super) fn remove(&mut self, pane: PaneId) {
        self.0.remove(&pane);
    }

    pub(super) fn launched(&mut self, pane: PaneId) {
        if let Some(launch) = self.0.get_mut(&pane).and_then(|r| r.launch.as_mut()) {
            launch.phase = DriveLaunch::Started;
        }
    }
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ApiErrorCode::InvalidRequest, message)
}

fn identifier() -> Result<String, ApiError> {
    let token = || {
        unpredictable_token().map_err(|error| {
            shepr_platform::structured_log!(
                WARN, event = agent.drive_transport, outcome = Error,
                stage = "identifier", %error, "cannot allocate drive id"
            );
            ApiError::new(ApiErrorCode::ServerUnavailable, "cannot allocate drive id")
        })
    };
    Ok(uuid(token()?, token()?))
}

/// Claude's session ids are RFC 4122 version 4 UUIDs.
fn uuid(high: u64, low: u64) -> String {
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0x0fff,
        (low >> 48) & 0x3fff | 0x8000,
        low & 0xffff_ffff_ffff,
    )
}

fn creation_error(failure: CreationFailure) -> ApiError {
    let code = ApiErrorCode::ServerUnavailable;
    match failure {
        CreationFailure::NoId => ApiError::new(code, "workspace ID space exhausted").refused(),
        CreationFailure::Launch(error) => {
            let stage = shepr_mux::pane::PaneLauncher::failure_stage(&error);
            ApiError::new(
                code,
                format!("agent pane {stage} failed ({:?})", error.kind()),
            )
        }
        CreationFailure::Commit => {
            ApiError::new(code, "workspace commit refused after pane launch")
        }
    }
}

fn launch_failure(failure: &PaneStartFailure) -> Option<DriveTransport> {
    use PaneStartFailure as Failure;
    Some(match failure {
        Failure::DirectoryUnavailable { error, .. }
        | Failure::DirectoryUnreadable { error, .. } => DriveTransport::LaunchDirectory {
            errno: error.raw_os_error(),
        },
        Failure::ShellStartFailed { error, .. } => {
            match shepr_pty::launch::child_setup_cause(error) {
                Some(cause) => DriveTransport::LaunchSetup {
                    errno: cause.raw_os_error(),
                },
                None => DriveTransport::LaunchExec {
                    errno: error.raw_os_error(),
                },
            }
        }
        Failure::LaunchUnobservable { .. } => DriveTransport::LaunchUnconfirmed,
        Failure::ResumeFailed { .. } | Failure::ResumeUnavailable { .. } => return None,
    })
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

    /// A status failure after creation still owes the workspace effects.
    pub(crate) fn drive_start(
        &mut self,
        params: DriveStart,
        profile: Option<LaunchProfile>,
        geometry: super::SpawnGeometry,
    ) -> (Outcome, EndpointEffects) {
        let (creation, view_changed) = self
            .observe_projection_change(|app| app.create_drive_workspace(params, profile, geometry));
        let effects = creation
            .as_ref()
            .map_or_else(|_| EndpointEffects::default(), EndpointEffects::from);
        let response = creation.and_then(|outcome| {
            let public = self
                .state
                .pane(outcome.root_pane)
                .expect("just committed workspace")
                .public_id();
            self.drive_status(&public.to_string(), false)
        });
        (
            Outcome {
                response,
                view_changed,
            },
            effects,
        )
    }

    fn create_drive_workspace(
        &mut self,
        params: DriveStart,
        profile: Option<LaunchProfile>,
        geometry: super::SpawnGeometry,
    ) -> Result<super::actions::WorkspaceCreationOutcome, ApiError> {
        check_review(&params, profile.as_ref()).map_err(ApiError::refused)?;
        let cwd = AbsolutePath::new(params.project)
            .map_err(|_| invalid("expected absolute project path").refused())?;
        let submission = Prompt::new(&params.text).map_err(ApiError::refused)?;
        let (agent, conversation, args) =
            launch_arguments(params.agent, profile.as_ref(), &submission)
                .map_err(ApiError::refused)?;
        let (program, args) =
            crate::claude::pane_command(&self.claude_launcher, agent, agent.executable(), args)
                .map_err(|error| {
                    ApiError::new(ApiErrorCode::LauncherUnavailable, error).refused()
                })?;
        let outcome = self
            .create_workspace_with_agent(&cwd, geometry, Some((&program, args)))
            .map_err(creation_error)?;
        let pane = outcome.root_pane;
        let runtime = self.pane_runtime(pane).expect("just installed runtime");
        let record = Record::started(
            runtime.generation(),
            runtime.report_target().map(|t| t.root_pid()),
            agent,
            conversation,
            profile,
            submission,
        );
        self.drive.0.insert(pane, record);
        Ok(outcome)
    }

    fn drive_view(&self, pane: PaneId) -> View {
        let terminal = self.state.terminal(pane).expect("resolved pane");
        let owner = self.pane_runtime(pane).and_then(|runtime| {
            let published = active_owner(runtime)?;
            terminal
                .owner_observation()
                .filter(|o| o.same_tenure(published))
        });
        let session = terminal
            .ownership()
            .reported_session()
            .map(|s| (s.agent(), s.session_ref().value_str().to_owned()));
        View {
            owner,
            session,
            release: BuildProfile::current() == BuildProfile::Release,
        }
    }

    pub(crate) fn drive_read(&self, raw: &str) -> ApiResult {
        self.drive_status(raw, true).map_err(ApiError::refused)
    }

    fn drive_status(&self, raw: &str, include_reply: bool) -> ApiResult {
        let (pane_id, pane) = self.json_pane_with_id(raw)?;
        let terminal = self
            .state
            .terminal(pane)
            .ok_or_else(|| invalid("no terminal"))?;
        let owner = terminal.ownership();
        let agent = owner.effective_agent();
        let view = self.drive_view(pane);
        let record = self
            .drive
            .0
            .get(&pane)
            .filter(|r| match self.pane_runtime(pane) {
                Some(runtime) => runtime.generation() == r.runtime,
                None => terminal.start_failure().is_some(),
            });
        let launch = record
            .and_then(|r| r.launch.as_ref())
            .filter(|l| agent.is_none_or(|a| a == l.agent) && l.visible(&view));
        let live = record.and_then(|r| r.current(&view));
        // A different dev thread displaces the launch and retires the
        // offer. Wait still reads the exact receipt from this runtime's
        // latest submission, independently of both visibility checks.
        let latest = record.and_then(|r| r.latest.as_ref());
        let submission = latest.map(|s| &s.prompt);
        let failure = terminal.start_failure().and_then(launch_failure);
        Ok(ResponseResult::Drive(DriveStatus {
            launch_refused: failure.is_some_and(DriveTransport::never_started),
            profile: launch.and_then(|s| s.profile.clone()),
            agent: launch.map(|s| s.agent).or(agent),
            directory: self
                .state
                .workspace(pane_id.workspace_id())
                .ok_or_else(|| invalid("missing workspace"))?
                .identity_cwd()
                .as_path()
                .display()
                .to_string(),
            origin: launch.map(|s| s.origin.clone()),
            pane_id,
            launch: if terminal.start_failure().is_some() {
                DriveLaunch::Failed
            } else {
                launch.map_or(DriveLaunch::Existing, |s| s.phase)
            },
            state: agent.map(|_| super::api_helpers::pane_agent_status(owner.state())),
            offer: live
                .filter(|s| {
                    agent == Some(s.peer.agent) && owner.state() == shepr_agent::AgentState::Idle
                })
                .and_then(|s| s.available(&view))
                .cloned(),
            transport: latest.and_then(|s| match &s.target {
                record::Target::Launch => failure,
                record::Target::Followup(..) => s.prompt.transport(),
            }),
            submission_agent: record.and_then(Record::submission_agent),
            submission: submission.map(|s| s.id.clone()),
            acceptance: if submission.is_some_and(|s| s.expected.is_none()) {
                Acceptance::Accepted
            } else {
                Acceptance::Unknown
            },
            last_reply: live.filter(|_| include_reply).and_then(|s| s.reply.clone()),
            reply_omitted: include_reply && live.is_some_and(|s| s.reply_omitted),
        }))
    }

    pub(super) fn drive_prompt(&mut self, params: &DrivePrompt) -> ApiResult {
        self.handoff_prompt(params).map_err(ApiError::refused)?;
        self.drive_status(&params.pane_id, false)
    }

    // Record::send only fails before the offer channel takes the message.
    fn handoff_prompt(&mut self, params: &DrivePrompt) -> Result<(), ApiError> {
        let (_, pane) = self.json_pane_with_id(&params.pane_id)?;
        if self
            .state
            .terminal(pane)
            .is_some_and(|terminal| terminal.agent_resume().waiting_agent().is_some())
        {
            return Err(ApiError::new(
                ApiErrorCode::RestorePending,
                "pane is waiting for a restore choice",
            ));
        }
        let ResponseResult::Drive(status) = self.drive_status(&params.pane_id, false)? else {
            unreachable!()
        };
        if status.offer.as_ref() != Some(&params.offer) {
            return Err(ApiError::new(
                ApiErrorCode::StaleOffer,
                "no matching idle agent offer",
            ));
        }
        let submission = Prompt::new(&params.text)?;
        let runtime = self
            .terminal_runtimes
            .get(&pane)
            .ok_or_else(|| invalid("no runtime"))?;
        self.drive
            .0
            .get_mut(&pane)
            .ok_or_else(|| invalid("no drive record"))?
            .send(submission, || active_owner(runtime))
    }

    pub(super) fn drive_observe(
        &mut self,
        report: DriveObservation,
        evidence: Option<&ReportEvidence>,
    ) -> ApiResult {
        let (_, pane) = self.json_pane_with_id(&report.pane_id)?;
        let evidence = evidence.ok_or_else(|| invalid("missing drive evidence"))?;
        let runtime = self
            .pane_runtime(pane)
            .ok_or_else(|| invalid("no runtime"))?;
        if runtime.generation() != evidence.observation.runtime {
            return Err(invalid("drive runtime changed"));
        }
        let view = self.drive_view(pane);
        self.drive
            .0
            .entry(pane)
            .or_insert_with(|| Record::empty(evidence.observation.runtime))
            .observe(report, evidence, &view)?;
        Ok(ResponseResult::Ok {})
    }
}

fn active_owner(runtime: &shepr_mux::pane::PaneRuntime) -> Option<OwnerObservation> {
    if runtime.detector_observations_ended() {
        return None;
    }
    runtime.owner_watch().current()
}

fn profile_args(
    agent: DriveAgent,
    p: &LaunchProfile,
    args: &mut Vec<String>,
) -> Result<(), ApiError> {
    let workspace_write = if agent == DriveAgent::Codex {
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
        let sandbox = p
            .sandbox
            .as_deref()
            .ok_or_else(|| ApiError::new(ApiErrorCode::InvalidProfile, "missing Codex sandbox"))?;
        args.extend(["--sandbox".into(), sandbox.into()]);
        sandbox == "workspace-write"
    } else {
        false
    };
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
    if workspace_write {
        args.extend([
            "-c".into(),
            "sandbox_workspace_write.network_access=true".into(),
        ]);
    }
    Ok(())
}

fn launch_arguments(
    agent: DriveAgent,
    profile: Option<&LaunchProfile>,
    submission: &Prompt,
) -> Result<(Agent, Option<String>, Vec<String>), ApiError> {
    let (kind, conversation, mut args) = match agent {
        DriveAgent::Claude => {
            let id = identifier()?;
            let mut args = vec!["--session-id".into(), id.clone()];
            if BuildProfile::current() == BuildProfile::Dev {
                let hook = shepr_integration::claude_drive_hook(BuildProfile::Dev);
                args.extend([
                    "--settings".into(),
                    serde_json::json!({"hooks":{"Stop":hook}}).to_string(),
                ]);
            }
            (Agent::Claude, Some(id), args)
        }
        // Keep notifications in this pane's environment.
        DriveAgent::Codex => (
            Agent::Codex,
            None,
            vec![
                "--no-daemon".into(),
                "-c".into(),
                shepr_integration::codex_drive_notify(),
            ],
        ),
    };
    if let Some(p) = profile {
        profile_args(agent, p, &mut args)?;
    }
    args.extend(["--".into(), submission.message()]);
    Ok((kind, conversation, args))
}

pub(crate) fn resolve_profile(
    c: &shepr_config::projects::Catalog,
    p: &DriveStart,
) -> Result<LaunchProfile, String> {
    let profiles = c
        .effective_profiles(std::path::Path::new(&p.project))
        .ok_or("Unknown project or unreadable or conflicting profiles")?;
    let name = p.profile.name().ok_or("Missing profile")?;
    select_profile(&profiles, p.agent, name).map_err(|error| error.to_string())
}

#[derive(Debug)]
pub(super) enum ProfileError {
    Unavailable(DriveAgent, Vec<String>),
    Invalid,
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(agent, names) => write!(
                f,
                "Unknown profile for {agent:?}. Available: {}.",
                names.join(", ")
            ),
            Self::Invalid => f.write_str("Invalid profile settings"),
        }
    }
}

/// Both the listed inventory and the target's fresh lookup use this selection.
/// Unprofiled starts bypass it and keep the agent's own defaults.
pub(super) fn select_profile(
    profiles: &Profiles,
    agent: DriveAgent,
    name: &str,
) -> Result<LaunchProfile, ProfileError> {
    let harness: fn(&Profile) -> Option<&Settings> = match agent {
        DriveAgent::Codex => |p| p.codex.as_ref(),
        DriveAgent::Claude => |p| p.claude.as_ref(),
    };
    let Some((profile, settings)) = profiles.get(name).and_then(|p| Some((p, harness(p)?))) else {
        let names = profiles
            .iter()
            .filter(|(_, p)| harness(p).is_some())
            .map(|(name, _)| name.clone())
            .collect();
        return Err(ProfileError::Unavailable(agent, names));
    };
    if name.is_empty()
        || name.contains('/')
        || name.contains(char::is_control)
        || [&settings.model, &settings.effort]
            .into_iter()
            .flatten()
            .any(|s| {
                s.is_empty()
                    || s.starts_with('-')
                    || s.contains(char::is_whitespace)
                    || s.contains(char::is_control)
            })
    {
        return Err(ProfileError::Invalid);
    }
    let sandbox = match (agent, settings.sandbox.as_deref()) {
        (DriveAgent::Claude, None) => None,
        (DriveAgent::Codex, None) => Some("read-only".into()),
        (
            DriveAgent::Codex,
            Some(mode @ ("read-only" | "workspace-write" | "danger-full-access")),
        ) => Some(mode.into()),
        _ => return Err(ProfileError::Invalid),
    };
    Ok(LaunchProfile {
        name: name.into(),
        model: settings.model.clone(),
        effort: settings.effort.clone(),
        sandbox,
        comment: profile.comment.clone(),
    })
}

pub(super) fn check_review(
    params: &DriveStart,
    live: Option<&LaunchProfile>,
) -> Result<(), ApiError> {
    match (&params.profile, live) {
        (StartProfile::Unprofiled, None) => Ok(()),
        (StartProfile::Named(name), Some(p)) if name == &p.name => Ok(()),
        (StartProfile::Reviewed(review), Some(p)) if review == p => Ok(()),
        _ => Err(ApiError::new(
            ApiErrorCode::ProfileChanged,
            "missing or changed profile",
        )),
    }
}

#[cfg(test)]
pub(super) fn test_arguments(
    p: &DriveStart,
    c: &shepr_config::projects::Catalog,
) -> (String, Vec<String>) {
    let selected = resolve_profile(c, p).expect("target profile");
    check_review(p, Some(&selected)).expect("review");
    let submission = Prompt::new(&p.text).expect("submission");
    let (_, _, args) = launch_arguments(p.agent, Some(&selected), &submission).expect("launch");
    (submission.id, args)
}
#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn codex_sandbox_and_approval_switches_belong_to_profiles() {
    let submission = Prompt::new("review").expect("submission");
    let notify = shepr_integration::codex_drive_notify();
    let message = submission.message();
    let argv = |profile: Option<&LaunchProfile>| {
        launch_arguments(DriveAgent::Codex, profile, &submission)
            .expect("launch")
            .2
    };
    assert_eq!(argv(None), ["--no-daemon", "-c", &notify, "--", &message]);

    for (sandbox, expected) in [
        (None, "read-only"),
        (Some("workspace-write"), "workspace-write"),
    ] {
        let profiles = Profiles::from([(
            "review".into(),
            Profile {
                comment: None,
                claude: None,
                codex: Some(Settings {
                    model: None,
                    effort: None,
                    sandbox: sandbox.map(String::from),
                }),
                grok: None,
                maki: None,
                agy: None,
            },
        )]);
        let selected = select_profile(&profiles, DriveAgent::Codex, "review").expect("profile");
        let mut args = vec![
            "--no-daemon",
            "-c",
            &notify,
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "model_reasoning_summary=\"detailed\"",
            "--sandbox",
            expected,
        ];
        if sandbox.is_some() {
            args.extend(["-c", "sandbox_workspace_write.network_access=true"]);
        }
        args.extend(["--", message.as_str()]);
        assert_eq!(argv(Some(&selected)), args);
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use crate::test_support::WorkspaceFixture;

    #[test]
    fn unknown_profile_names_only_the_requested_agent() {
        let error = ProfileError::Unavailable(DriveAgent::Claude, vec!["read".into()]);
        assert_eq!(
            error.to_string(),
            "Unknown profile for Claude. Available: read."
        );
    }

    #[test]
    fn creation_errors_keep_the_stage_without_echoing_launcher_details() {
        use shepr_api::error::FailureStage;
        let allocation = creation_error(CreationFailure::NoId).into_body();
        assert_eq!(allocation.stage, FailureStage::Refused);
        let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "private");
        let launch = creation_error(CreationFailure::Launch(error)).into_body();
        assert_eq!(launch.stage, FailureStage::Unconfirmed);
        assert!(launch.message.contains("PermissionDenied"));
        assert!(!launch.message.contains("private"));
        let commit = creation_error(CreationFailure::Commit).into_body();
        assert_eq!(commit.stage, FailureStage::Unconfirmed);
        assert!(commit.message.contains("commit"));
    }

    #[test]
    fn lost_launch_status_is_not_an_exec_refusal() {
        let cause = std::io::Error::other("launch");
        for (failure, refused) in [
            (PaneStartFailure::launch_unobservable(&cause), false),
            (PaneStartFailure::shell_start_failed(&cause), true),
        ] {
            let mut app = App::new(&shepr_config::ServerConfig::default());
            let workspace = shepr_mux::workspace::Workspace::test_new("drive");
            let pane = workspace.tree().root();
            app.state.test_set_workspaces(vec![workspace]);
            let id = app.state.pane(pane).expect("pane").public_id().to_string();
            app.state.record_pane_start_failure(pane, failure);
            let ResponseResult::Drive(status) = app.drive_read(&id).expect("read") else {
                panic!("drive status")
            };
            assert_eq!(status.launch, DriveLaunch::Failed);
            assert_eq!(status.launch_refused, refused);
        }
    }

    #[test]
    fn missing_pane_refuses_prompt_before_handoff() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let error = app
            .drive_prompt(&DrivePrompt {
                pane_id: "w999:p1".into(),
                offer: "gone".into(),
                text: "private".into(),
            })
            .expect_err("missing pane")
            .into_body();
        assert_eq!(error.stage, shepr_api::error::FailureStage::Refused);
        assert_eq!(error.code, ApiErrorCode::PaneNotFound);
        assert!(!error.message.contains("private"));
    }
}
