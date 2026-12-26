//! Interactive pane driving. A successful request alone proves no delivery.
use serde::{Deserialize, Serialize};
use shepr_protocol::{AgentStatus, PublicPaneId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveStart {
    pub project: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrivePrompt {
    pub pane_id: String,
    /// Single-use offer from the target's last Stop hook.
    pub offer: String,
    pub text: String,
}

/// Private to the Claude integration. The hook waits on a one-shot socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveStatus {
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
    /// Last completed assistant text, which may predate the submission.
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveWorkspace {
    pub workspace_id: shepr_protocol::WorkspaceId,
    pub name: String,
    pub directory: String,
    pub panes: Vec<DrivePane>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrivePane {
    pub pane_id: PublicPaneId,
    pub label: Option<String>,
    pub agent: Option<shepr_agent::Agent>,
    pub state: Option<AgentStatus>,
}
