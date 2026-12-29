//! Interactive pane driving. A successful request alone proves no delivery.
use serde::{Deserialize, Serialize};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_profile: Option<LaunchProfile>,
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
    pub receipt: Option<String>,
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
    pub state: Option<AgentStatus>,
    pub offer: Option<String>,
    /// Compare with the id returned by start or prompt. A later submission
    /// replaces this receipt. Never retry an ambiguous submission.
    pub submission: Option<String>,
    pub acceptance: Acceptance,
    /// Last completed assistant text on read, possibly stale. Sends omit it.
    pub last_reply: Option<String>,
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

#[cfg(test)]
mod tests {
    use super::*;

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
            "submission":"opaque-submission", "last_reply":"opaque-reply"
        }}));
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
