//! Interactive pane driving. A successful request alone proves no delivery.
use serde::{Deserialize, Serialize};
use shepr_agent::{Agent, ReportOrigin};
use shepr_protocol::{AgentStatus, PublicPaneId};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriveAgent {
    #[default]
    Claude,
    Codex,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveStart {
    /// The target resolves the name again either way. Settings are a review,
    /// and anything but an exact match with the live ones refuses the launch.
    #[serde(default, skip_serializing_if = "StartProfile::is_unprofiled")]
    pub profile: StartProfile,
    #[serde(default)]
    pub agent: DriveAgent,
    pub project: String,
    pub text: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrivePrompt {
    pub pane_id: String,
    /// Single-use offer from the target's last observed turn.
    pub offer: String,
    pub text: String,
}

/// Whether `text` can be sent to an agent, as a first prompt or a follow-up.
/// The CLI asks before it contacts a host and Master before it shows a
/// proposal. The server asks again for every send, whoever the caller was.
pub fn valid_prompt(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= crate::MAX_DRIVE_PROMPT_BYTES
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

impl super::Request {
    /// Each call has its own connection, including each poll of a wait.
    /// The id labels the caller. The schema names the method and the API
    /// worker distinguishes concurrent calls even with identical ids.
    pub fn drive(method: super::Method) -> Self {
        Self {
            id: "cli:drive".to_owned(),
            method,
        }
    }
}

/// Claude Stop hook or Codex turn completion notification.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveObservation {
    pub pane_id: String,
    pub source: String,
    pub session: String,
    pub offer: String,
    pub seq: u64,
    pub reply: Option<String>,
    /// The turn had a reply that was too large to report.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply_omitted: bool,
    pub receipt: Option<String>,
}

impl DriveObservation {
    /// The Claude listener uses a random token. Codex queue also accepts
    /// names, so require the exact UUIDv7 spelling emitted by notify.
    pub fn reporter(&self) -> Option<Agent> {
        if self.seq == 0
            || self.offer.len() != 2 * shepr_core::limits::DRIVE_OFFER_BYTES
            || !self.offer.bytes().all(lower_hex)
        {
            return None;
        }
        let agent = ReportOrigin::parse(&self.source).ok()?.agent();
        let valid = match agent {
            Agent::Claude => !self.session.trim().is_empty(),
            Agent::Codex => {
                let thread = self.session.as_bytes();
                thread.len() == 36
                    && thread.iter().enumerate().all(|(i, &byte)| match i {
                        8 | 13 | 18 | 23 => byte == b'-',
                        _ => lower_hex(byte),
                    })
                    && uuid_v7(thread[14], thread[19])
                    && uuid_v7(self.offer.as_bytes()[12], self.offer.as_bytes()[16])
            }
            _ => false,
        };
        valid.then_some(agent)
    }
}

fn lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || matches!(byte, b'a'..=b'f')
}

fn uuid_v7(version: u8, variant: u8) -> bool {
    version == b'7' && matches!(variant, b'8' | b'9' | b'a' | b'b')
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<LaunchProfile>,
    pub agent: Option<shepr_agent::Agent>,
    pub directory: String,
    /// Original drive start receipt, stable through follow-ups to that session.
    pub origin: Option<String>,
    pub pane_id: PublicPaneId,
    pub launch: DriveLaunch,
    /// Positive evidence of a setup, directory or exec failure. A failed
    /// pane alone also covers losing the launch status.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub launch_refused: bool,
    pub state: Option<AgentStatus>,
    pub offer: Option<String>,
    /// Compare with the id returned by start or prompt. A later submission
    /// replaces this receipt. Never retry an ambiguous submission.
    pub submission: Option<String>,
    /// The latest submission can outlive the agent's tenure in the pane.
    pub submission_agent: Option<shepr_agent::Agent>,
    /// Local transport of this submission only. Only a receipt proves acceptance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<DriveTransport>,
    pub acceptance: Acceptance,
    /// Last completed assistant text on read, possibly stale. Sends omit it.
    pub last_reply: Option<String>,
    /// The last turn had a reply that was too large to keep.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reply_omitted: bool,
}

/// Submission diagnostics contain no command output, prompt or hook address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveTransport {
    LaunchSetup { errno: Option<i32> },
    LaunchDirectory { errno: Option<i32> },
    LaunchExec { errno: Option<i32> },
    LaunchUnconfirmed,
    Pending,
    HookClosed,
    HookReadFailed,
    WriteFailed,
    WriteTimeout,
    Written,
    SpawnMissing,
    SpawnFailed,
    WaitFailed,
    QueueTimeout,
    QueueExit { code: Option<i32> },
    QueueSucceeded,
}

impl DriveTransport {
    /// Positive pre-exec evidence or a missing queue program. SpawnFailed
    /// and LaunchUnconfirmed can both follow a successful handoff.
    pub const fn never_started(self) -> bool {
        matches!(
            self,
            Self::LaunchSetup { .. }
                | Self::LaunchDirectory { .. }
                | Self::LaunchExec { .. }
                | Self::SpawnMissing
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveLaunch {
    Launching,
    Started,
    Failed,
    Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Acceptance {
    Unknown,
    Accepted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DriveList {}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveWorkspace {
    pub workspace_id: shepr_protocol::WorkspaceId,
    pub name: String,
    pub directory: String,
    pub panes: Vec<DrivePane>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrivePane {
    pub pane_id: PublicPaneId,
    pub label: Option<String>,
    pub agent: Option<shepr_agent::Agent>,
    pub state: Option<AgentStatus>,
}

super::master::opaque!(
    DriveStart,
    DrivePrompt,
    DriveObservation,
    DriveStatus,
    DriveWorkspace,
    DrivePane
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchProfile {
    pub name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub sandbox: Option<String>,
    pub comment: Option<String>,
}
impl LaunchProfile {
    pub fn describe(&self) -> String {
        format!(
            "Profile {}, model {}, effort {}, sandbox {}. {}",
            self.name,
            self.model.as_deref().unwrap_or("agent default"),
            self.effort.as_deref().unwrap_or("agent default"),
            self.sandbox.as_deref().unwrap_or("not applicable"),
            self.comment.as_deref().unwrap_or("")
        )
    }
}

/// The profile of a start, in Master's proposals and on the drive wire alike.
/// Only Master's policy can establish that a proposal's settings match the
/// owner's order and the target catalog, and only the target that they are
/// still current. On the wire these are respectively null or nothing, a name,
/// or the complete settings including their name.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StartProfile {
    #[default]
    Unprofiled,
    Named(String),
    Reviewed(LaunchProfile),
}

impl StartProfile {
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Unprofiled => None,
            Self::Named(name) => Some(name),
            Self::Reviewed(review) => Some(&review.name),
        }
    }

    pub fn is_unprofiled(&self) -> bool {
        matches!(self, Self::Unprofiled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_are_limited_in_utf8_bytes_and_literal_controls() {
        let full = "\u{f8}".repeat(crate::MAX_DRIVE_PROMPT_BYTES / 2);
        assert!(valid_prompt(&full));
        assert!(!valid_prompt(&(full + "a")));
        assert!(valid_prompt("a\n\tb"));
        for refused in ["", " \t", "a\rb", "a\u{1b}b", "a\u{85}b"] {
            assert!(!valid_prompt(refused), "{refused:?}");
        }
    }

    #[test]
    fn reviewed_profile_rejects_unknown_fields() {
        let mut request = serde_json::json!({
            "project": "/fern", "text": "review", "profile": {"name": "light"}
        });
        let parse = |value| serde_json::from_value::<DriveStart>(value);
        let start = parse(request.clone()).expect("review");
        assert!(matches!(start.profile, StartProfile::Reviewed(_)));
        assert_eq!(start.profile.name(), Some("light"));
        request["profile"]["sandox"] = "read-only".into();
        assert!(parse(request.clone()).is_err());

        request["profile"] = "light".into();
        let named = parse(request.clone()).expect("name").profile;
        assert!(named == StartProfile::Named("light".into()));
        request["profile"] = serde_json::Value::Null;
        assert!(parse(request).expect("null").profile.is_unprofiled());
    }

    #[test]
    fn nested_diagnostics_omit_drive_payloads_but_json_keeps_them() {
        use crate::schema::{Request, SuccessResponse};
        use serde_json::json;

        fn check<T: serde::de::DeserializeOwned + Serialize + std::fmt::Debug>(
            wire: &serde_json::Value,
        ) {
            let value: T = T::deserialize(wire).expect("decode");
            assert!(!format!("{value:?} {value:#?}").contains("opaque-"));
            assert_eq!(&serde_json::to_value(value).expect("encode"), wire);
        }

        for (method, params) in [
            (
                "drive.start",
                json!({"agent":"claude", "project":"/project", "text":"opaque-start"}),
            ),
            (
                "drive.prompt",
                json!({"pane_id":"w1:p1", "offer":"opaque-offer", "text":"opaque-prompt"}),
            ),
            (
                "drive.observe",
                json!({
                    "pane_id":"w1:p1", "source":"shepr:claude", "session":"opaque-session",
                    "offer":"opaque-offer", "seq":1, "reply":"opaque-reply", "receipt":"opaque-receipt"
                }),
            ),
        ] {
            check::<Request>(&json!({"id":"drive", "method":method, "params":params}));
        }
        check::<SuccessResponse>(&json!({"id":"drive", "result":{
            "type":"drive_list", "workspaces":[{
                "workspace_id":"w1", "name":"opaque-name", "directory":"/project",
                "panes":[{"pane_id":"w1:p1", "label":"opaque-label", "agent":null, "state":null}]
            }]
        }}));
        check::<SuccessResponse>(&json!({"id":"drive", "result":{
            "type":"drive", "agent":null, "directory":"/project", "pane_id":"w1:p1",
            "launch":"started", "state":null, "acceptance":"accepted",
            "origin":"opaque-origin", "offer":"opaque-offer",
            "submission":"opaque-submission", "submission_agent":"claude", "last_reply":"opaque-reply"
        }}));
    }

    #[test]
    fn an_omitted_reply_is_named_only_when_there_was_one() {
        let mut wire = serde_json::json!({
            "pane_id":"w1:p1", "source":"shepr:claude", "session":"s",
            "offer":"o", "seq":1, "reply":null, "receipt":null
        });
        let parse = |wire| serde_json::from_value::<DriveObservation>(wire).expect("report");
        assert!(!parse(wire.clone()).reply_omitted);
        wire["reply_omitted"] = true.into();
        assert!(parse(wire).reply_omitted);
    }

    #[test]
    fn start_defaults_to_claude_and_rejects_unknown_agents() {
        let mut request = serde_json::json!({"project":"/project","text":"review"});
        let parse = |value| serde_json::from_value::<DriveStart>(value);
        assert_eq!(
            parse(request.clone()).expect("default").agent,
            DriveAgent::Claude
        );
        request["agent"] = "codex".into();
        assert_eq!(
            parse(request.clone()).expect("codex").agent,
            DriveAgent::Codex
        );
        request["agent"] = "other".into();
        assert!(parse(request).is_err());
    }
}
