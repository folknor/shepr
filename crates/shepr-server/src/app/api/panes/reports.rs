use super::*;
use shepr_agent::resume::ReportedSessionStart;

use shepr_detect::pane_owner::Peer;
use shepr_mux::pane::{OwnerObservation, ReportEvidence};

struct ReportOwner(shepr_agent::Agent);

impl ReportOwner {
    // A later revision confirming this same tenure is harmless. Even a
    // return to the identical process after another tenure is a new owner.
    fn confirm(
        evidence: &ReportEvidence,
        applied: OwnerObservation,
        published: OwnerObservation,
    ) -> Option<Self> {
        let Peer::Sole(peer) = evidence.peer else {
            return None;
        };
        let observed = evidence.observation;
        (observed.owner == Some(peer)
            && observed.same_tenure(applied)
            && observed.same_tenure(published))
        .then_some(Self(peer.agent))
    }
}

impl App {
    fn report_owner(&self, pane: PaneId, evidence: Option<&ReportEvidence>) -> Option<ReportOwner> {
        let evidence = evidence?;
        let runtime = self.pane_runtime(pane)?;
        if runtime.generation() != evidence.observation.runtime
            || runtime.detector_observations_ended()
        {
            return None;
        }
        let applied = self.state.terminal(pane)?.owner_observation()?;
        let published = runtime.owner_watch().current()?;
        let owner = ReportOwner::confirm(evidence, applied, published);
        if owner.is_none() {
            tracing::debug!(%pane, ?evidence, ?applied, ?published, "hook reporter does not own pane");
        }
        owner
    }

    pub(in crate::app::api) fn handle_claude_limits(
        &self,
        params: shepr_api::schema::ClaudeLimits,
        evidence: Option<&ReportEvidence>,
        login: Option<shepr_usage::Generation>,
    ) -> shepr_api::error::ApiResult {
        let pane = self.json_pane(&params.pane_id)?;
        let owner = self.report_owner(pane, evidence);
        let (Some(ReportOwner(shepr_agent::Agent::Claude)), Some(login), Some(usage)) =
            (owner, login, &self.usage)
        else {
            return failure(ApiErrorCode::InvalidAgent, "no owning Claude login");
        };
        if params.source != "shepr:claude" {
            return failure(ApiErrorCode::InvalidAgent, "invalid Claude source");
        }
        usage.limits.status(login, params, self.clock.wall_now);
        Ok(ResponseResult::Ok {})
    }

    pub(in crate::app::api) fn handle_pane_report_agent(
        &mut self,
        params: PaneReportAgentParams,
        evidence: Option<&ReportEvidence>,
    ) -> shepr_api::error::ApiResult {
        let pane_id = self.json_pane(&params.pane_id)?;
        let owner = self.report_owner(pane_id, evidence);
        self.apply_report_state(pane_id, params, owner)
    }

    fn apply_report_state(
        &mut self,
        pane_id: PaneId,
        params: PaneReportAgentParams,
        owner: Option<ReportOwner>,
    ) -> shepr_api::error::ApiResult {
        let (origin, session_ref) = Self::parse_agent_report_identity(
            owner,
            &params.source,
            params.agent_session_id,
            params.agent_session_path,
        )?;
        let sample = self.hook_clock_sample();
        self.handle_api_report(crate::app::events::ApiReport::hook_state(
            pane_id,
            sample,
            origin,
            detect_state_from_api(params.state),
            params.seq,
            session_ref,
        ));

        // Acknowledgement is for delivery to the owner's arbitration.
        // Stale sequences and pending state are routine outcomes there.
        Ok(ResponseResult::Ok {})
    }

    pub(in crate::app::api) fn handle_pane_report_agent_session(
        &mut self,
        params: PaneReportAgentSessionParams,
        evidence: Option<&ReportEvidence>,
    ) -> shepr_api::error::ApiResult {
        let pane_id = self.json_pane(&params.pane_id)?;
        let owner = self.report_owner(pane_id, evidence);
        self.apply_report_session(pane_id, params, owner)
    }

    fn apply_report_session(
        &mut self,
        pane_id: PaneId,
        params: PaneReportAgentSessionParams,
        owner: Option<ReportOwner>,
    ) -> shepr_api::error::ApiResult {
        let (origin, session_ref) = Self::parse_agent_report_identity(
            owner,
            &params.source,
            params.agent_session_id,
            params.agent_session_path,
        )?;
        // The report's own source was validated above. An unknown session
        // start source from that integration keeps the report: its session
        // identity is what resume on restore needs, and agents can send new
        // start values before shepr knows them. It is not an omitted start
        // either; the policy never lets it replace a session
        // (`ReportedSessionStart`).
        let session_start_source = match params.session_start_source {
            Some(Ok(source)) => ReportedSessionStart::Known(source),
            Some(Err(_)) => {
                // Unknown hook text and session references can contain private paths.
                shepr_platform::structured_log!(
                    WARN, event = agent.session_start, outcome = Refused,
                    pane = %pane_id,
                    public_pane_id = %params.pane_id,
                    agent = %origin.agent(),
                    reported_start_source = "unrecognized",
                    seq = ?params.seq,
                    session_ref_kind = ?session_ref
                        .as_ref()
                        .map(shepr_agent::resume::AgentSessionRef::kind),
                    "agent integration reported an unknown session start source; \
                     recording the session without letting it replace one"
                );
                ReportedSessionStart::Unrecognized
            }
            None => ReportedSessionStart::Omitted,
        };
        let sample = self.hook_clock_sample();
        self.handle_api_report(crate::app::events::ApiReport::agent_session(
            pane_id,
            sample,
            origin,
            params.seq,
            session_ref,
            session_start_source,
        ));

        Ok(ResponseResult::Ok {})
    }

    /// The server clock a hook report is admitted at, as the event path
    /// samples it for queued reports.
    fn hook_clock_sample(&self) -> shepr_detect::ownership::HookClockSample {
        self.clock.hook_sample()
    }

    /// Decode the wire identity once; internal events carry its resolved owner.
    fn parse_agent_report_identity(
        owner: Option<ReportOwner>,
        source_text: &str,
        id: Option<String>,
        path: Option<String>,
    ) -> Result<
        (
            shepr_agent::ReportOrigin,
            Option<shepr_agent::resume::AgentSessionRef>,
        ),
        shepr_api::error::ApiError,
    > {
        let origin = match shepr_agent::ReportOrigin::parse(source_text) {
            Ok(origin) => origin,
            Err(shepr_agent::ReportOriginError::UnsupportedSource) => {
                return failure(
                    ApiErrorCode::InvalidAgent,
                    "report source is not a bundled shepr integration",
                );
            }
        };
        let session_ref = parse_origin_session_ref(&origin, id, path)?;
        if owner.is_none_or(|owner| owner.0 != origin.agent()) {
            return failure(
                ApiErrorCode::InvalidAgent,
                "hook reporter is not the current pane owner",
            );
        }
        Ok((origin, session_ref))
    }
}

/// Raw JSON options stop here. A supplied reference must select one kind.
fn parse_origin_session_ref(
    origin: &shepr_agent::ReportOrigin,
    id: Option<String>,
    path: Option<String>,
) -> Result<Option<shepr_agent::resume::AgentSessionRef>, shepr_api::error::ApiError> {
    use shepr_agent::resume::{AgentSessionRef, session_ref_for_agent_report};

    let selected = match (id, path) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => {
            return failure(
                ApiErrorCode::InvalidRequest,
                "supply either agent_session_id or agent_session_path, not both",
            );
        }
        (Some(id), None) => AgentSessionRef::id(id),
        (None, Some(path)) => AgentSessionRef::path(path),
    };
    let Some(selected) = selected else {
        return failure(
            ApiErrorCode::InvalidRequest,
            "invalid agent session reference",
        );
    };
    let Some(session_ref) = session_ref_for_agent_report(origin.agent(), selected) else {
        return failure(
            ApiErrorCode::InvalidRequest,
            "invalid agent session reference",
        );
    };
    Ok(Some(session_ref))
}

#[cfg(test)]
impl ReportOwner {
    fn fixture(source: &str) -> Option<Self> {
        shepr_agent::ReportOrigin::parse(source)
            .ok()
            .map(|o| Self(o.agent()))
    }
}
#[cfg(test)]
impl App {
    pub(crate) fn test_report_state(
        &mut self,
        params: PaneReportAgentParams,
    ) -> shepr_api::error::ApiResult {
        let pane_id = self.json_pane(&params.pane_id)?;
        let owner = ReportOwner::fixture(&params.source);
        self.apply_report_state(pane_id, params, owner)
    }

    pub(crate) fn test_report_session(
        &mut self,
        params: PaneReportAgentSessionParams,
    ) -> shepr_api::error::ApiResult {
        let pane_id = self.json_pane(&params.pane_id)?;
        let owner = ReportOwner::fixture(&params.source);
        self.apply_report_session(pane_id, params, owner)
    }
}

#[cfg(test)]
fn parse_report_session_ref(
    source: &str,
    id: Option<String>,
    path: Option<String>,
) -> Result<Option<shepr_agent::resume::AgentSessionRef>, shepr_api::error::ApiError> {
    let (_, session) =
        App::parse_agent_report_identity(ReportOwner::fixture(source), source, id, path)?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use crate::test_support::{IsolatedEnv, ScratchDir};
    use shepr_api::schema::{Method, Request};

    #[test]
    fn only_the_sole_owner_in_the_applied_and_published_tenure_can_report() {
        use shepr_agent::Agent;
        use shepr_detect::pane_owner::AgentProcess;
        use shepr_mux::events::RuntimeGeneration;
        let process = |start_ticks| AgentProcess {
            agent: Agent::Claude,
            process: shepr_platform::ProcessInstance {
                pid: shepr_platform::Pid::new(42).expect("pid"),
                start_ticks,
            },
        };
        let observation = OwnerObservation {
            runtime: RuntimeGeneration::alloc(),
            revision: 1,
            tenure: 1,
            owner: Some(process(1)),
            observed_at: std::time::Instant::now(),
        };
        let evidence = ReportEvidence {
            observation,
            peer: Peer::Sole(process(1)),
        };
        let later = OwnerObservation {
            revision: 4,
            ..observation
        };
        let owner = || ReportOwner::confirm(&evidence, later, later);
        assert!(
            App::parse_agent_report_identity(owner(), "shepr:claude", Some("valid".into()), None)
                .is_ok()
        );
        for proof in [owner(), None] {
            assert_eq!(
                App::parse_agent_report_identity(proof, "shepr:codex", Some("wrong".into()), None)
                    .expect_err("unattributed")
                    .code,
                ApiErrorCode::InvalidAgent
            );
        }
        for stale in [
            OwnerObservation {
                runtime: RuntimeGeneration::alloc(),
                ..later
            },
            OwnerObservation { tenure: 3, ..later },
            OwnerObservation {
                owner: None,
                ..later
            },
            OwnerObservation {
                owner: Some(process(2)),
                ..later
            },
        ] {
            assert!(ReportOwner::confirm(&evidence, stale, later).is_none());
            assert!(ReportOwner::confirm(&evidence, later, stale).is_none());
        }
        for peer in [
            Peer::Nested,
            Peer::Outside,
            Peer::NoAgent,
            Peer::Gone,
            Peer::Undecided,
            Peer::Sole(process(2)),
        ] {
            assert!(
                ReportOwner::confirm(&ReportEvidence { observation, peer }, later, later).is_none()
            );
        }
    }

    #[test]
    fn neither_report_method_can_fall_back_to_the_detected_agent() {
        use crate::test_support::WorkspaceFixture as _;
        use shepr_agent::Agent;
        let _env = IsolatedEnv::new();
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("no-evidence");
        let pane = workspace.tree().root();
        app.test_state_mut().test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        app.insert_idle_test_runtime(pane);
        let event = app.test_owner_event(pane, Some(Agent::Codex), 1, std::time::Instant::now());
        app.handle_internal_event(event);
        let session = serde_json::from_value(serde_json::json!({
            "pane_id":public,"source":"shepr:codex","agent_session_id":"unconfirmed","seq":1
        }))
        .expect("session params");
        let state = serde_json::from_value(serde_json::json!({
            "pane_id":public,"source":"shepr:codex","agent_session_id":"unconfirmed","seq":2,"state":"working"
        })).expect("state params");
        for result in [
            app.handle_pane_report_agent_session(session, None),
            app.handle_pane_report_agent(state, None),
        ] {
            assert_eq!(
                result.expect_err("missing evidence").code,
                ApiErrorCode::InvalidAgent
            );
        }
        let ownership = app.state.terminal(pane).expect("pane").ownership();
        assert_eq!(ownership.effective_agent(), Some(Agent::Codex));
        assert!(
            ownership
                .current_session_identity_for_persistence()
                .is_none()
        );
        assert!(ownership.hook_authority().is_none());
    }

    #[test]
    fn an_unknown_start_logs_categories_without_the_source_or_session_path() {
        use crate::test_support::WorkspaceFixture as _;
        use std::sync::Arc;

        let _env = IsolatedEnv::new();
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("unknown-start");
        let pane = workspace.tree().root();
        app.test_state_mut().test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        let params = serde_json::from_value(serde_json::json!({
            "pane_id": public,
            "source": "shepr:pi",
            "agent_session_path": "/sessions/private-path.jsonl",
            "session_start_source": "private-start"
        }))
        .expect("session params");
        let logs = Arc::default();
        let capture = crate::server::log_capture::Capture(Arc::clone(&logs));
        tracing::subscriber::with_default(capture, || {
            app.test_report_session(params).expect("report accepted");
        });
        let logs = logs.lock().expect("capture").join("\n");
        assert!(logs.contains("unrecognized"));
        assert!(logs.contains("Path"));
        assert!(!logs.contains("private-start"));
        assert!(!logs.contains("private-path"));
    }

    #[test]
    fn hook_reports_distinguish_malformed_and_missing_pane_ids() {
        let _env = IsolatedEnv::new();
        let app = App::new(&shepr_config::ServerConfig::default());
        assert_eq!(
            app.json_pane("bad").expect_err("malformed pane id").code,
            ApiErrorCode::InvalidPaneId,
        );
        assert_eq!(
            app.json_pane("w99:p99").expect_err("missing pane").code,
            ApiErrorCode::PaneNotFound,
        );
    }

    #[test]
    fn a_report_cannot_select_two_session_reference_kinds() {
        let error = App::parse_agent_report_identity(
            None,
            "shepr:pi",
            Some("session-id".into()),
            Some("/sessions/pi.jsonl".into()),
        )
        .expect_err("ambiguous reference");
        assert_eq!(error.code, ApiErrorCode::InvalidRequest);
    }

    #[test]
    fn unsupported_sources_fail_before_dispatch() {
        for source in ["shepr:claud", "custom:status", "custom:pi", "myagent"] {
            let error = App::parse_agent_report_identity(None, source, Some("id".into()), None)
                .expect_err("only bundled integrations report");
            assert_eq!(error.code, ApiErrorCode::InvalidAgent, "{source}");
            assert!(
                error
                    .into_message()
                    .contains("not a bundled shepr integration"),
                "{source}"
            );
        }
    }

    #[test]
    fn missing_session_ref_is_distinct_from_invalid_supplied_ref() {
        assert!(
            parse_report_session_ref("shepr:kimi", None, None)
                .expect("state-only report")
                .is_none()
        );
        assert!(parse_report_session_ref("shepr:kimi", Some(String::new()), None).is_err());
        assert!(
            parse_report_session_ref("shepr:kimi", None, Some("/session.jsonl".into())).is_err()
        );
    }

    #[test]
    fn official_report_accepts_a_supported_path_session() {
        let session_ref =
            parse_report_session_ref("shepr:pi", None, Some("/sessions/pi.jsonl".into()))
                .expect("supported path session")
                .expect("report carries a session reference");

        assert_eq!(
            session_ref.kind(),
            shepr_agent::resume::AgentSessionRefKind::Path
        );
        assert_eq!(session_ref.value_str(), "/sessions/pi.jsonl");
    }

    #[test]
    fn broken_agent_asset_is_rejected_by_the_report_handler() {
        let _environment = IsolatedEnv::new();
        let scratch = ScratchDir::new("agent-report-handler-mutation");
        let asset = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../shepr-integration/src/assets/claude/shepr-agent-state.sh");
        let source = std::fs::read_to_string(&asset).expect("read Claude integration asset");
        let broken = source.replacen("SOURCE = \"shepr:claude\"", "SOURCE = \"custom:claude\"", 1);
        assert_ne!(broken, source, "mutation probe must change the asset");
        let broken_path = scratch.join("broken-claude-state.sh");
        std::fs::write(&broken_path, broken).expect("write broken asset copy in scratch");

        let detected = shepr_detect::ownership::HookClockSample {
            monotonic: std::time::Instant::now(),
            wall: std::time::SystemTime::now(),
        };
        let mut app = crate::agent_report_test_support::AgentReportHarness::new(
            scratch.path(),
            shepr_agent::Agent::Claude,
            detected,
        )
        .expect("build report handler App");
        let request = capture_broken_asset_request(&broken_path, &scratch, app.pane_id());
        std::fs::remove_file(&broken_path).expect("remove broken asset copy");
        let request: Request = serde_json::from_value(request).expect("parse captured API request");
        assert!(matches!(&request.method, Method::PaneReportAgentSession(_)));

        let error = app
            .apply_request(
                request,
                shepr_detect::ownership::HookClockSample {
                    monotonic: detected.monotonic + std::time::Duration::from_millis(1),
                    wall: detected.wall + std::time::Duration::from_millis(1),
                },
            )
            .expect_err("report handler rejects an unsupported source");
        assert_eq!(error.code, ApiErrorCode::InvalidAgent);
        assert!(error.into_message().contains("not a bundled"));
        assert!(
            app.terminal_state()
                .expect("the test pane keeps its terminal")
                .ownership()
                .current_session_identity_for_persistence()
                .is_none()
        );
    }

    fn capture_broken_asset_request(
        script: &Path,
        scratch: &ScratchDir,
        pane_id: &str,
    ) -> serde_json::Value {
        let socket_path = scratch.join("report-handler.sock");
        // host-program-ok: the shipped agent hook is the shell script under test.
        let mut command = shepr_test_support::command_in_scratch("sh", "agent-report-handler");
        // Hook assets report only from panes of a release server.
        command
            .arg(script)
            .arg("session")
            .env("SHEPR_BUILD_PROFILE", "release");
        let mut input = serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": "claude-contract-session",
            "source": "startup",
        })
        .to_string()
        .into_bytes();
        input.push(b'\n');
        let output = shepr_test_support::capture_hook(command, &socket_path, pane_id, &input);
        assert!(
            output.status.success(),
            "broken Claude asset exited unsuccessfully"
        );
        let line = output
            .requests
            .into_iter()
            .next()
            .expect("broken asset sent a request");
        serde_json::from_str(&line).expect("decode captured API request")
    }
}
