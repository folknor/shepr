//! # Master conversation
//!
//! The web client uses the owner server's JSON socket and the same build. Use
//! `shepr_api::schema::Method::Master` with a command from `schema::master`.
//! Use nonsensitive request ids. The socket grants the same trust as drive.
//! Anyone with access can read the conversation, issue orders and approve sends.
//! The model receives new events, including drive results and agent replies.
//!
//! - Status returns the server-issued generation id, state and revision.
//!   Say takes nonblank text
//!   up to [crate::MAX_MASTER_ORDER_BYTES] bytes when Idle. When Blocked only a decision is valid.
//!   When expired Say appends Held and waits. Session requires an idle
//!   matching revision and releases the held message once, if any. New
//!   session preserves the id and advances the revision.
//! - Read from zero or the number of events already held. Append events in
//!   order until caught up to the returned revision. Replace the draft,
//!   including when empty. Poll during Working even at the same revision.
//!   Serialize reads per conversation. Drafts are tentative and can contain
//!   a proposed action. Only committed events describe actions.
//! - Blocked means the last event is Approval. Display the exact machine,
//!   project or pane and complete proposed text. Decide or send a standalone
//!   yes, ja, no or nei at that revision. Denial ends
//!   the turn. A second decision or stale order fails. On any lost response,
//!   read again and never repeat an uncertain mutation. Only a failure
//!   stage of `refused` confirms rejection. The code alone cannot prove it.
//! - Running records an attempt before execution. Report carries the drive
//!   JSON, plus a typed machine, pane and submission link for returned starts.
//!   Keep these visible independently of the model's prose. Apply the receipt
//!   rules in `docs/drive.md`. A link alone cannot prove launch or acceptance.
//!
//! Only the server on speilegg opens a worker. The TUI and native window use their
//! existing fleet connection to submit the same commands to that worker.
//! It owns the private `master` directory under the server's
//! profile data directory. It appends and syncs events to `conversation.jsonl` and
//! holds an offset index. The log contains plaintext and has no automatic
//! expiry. The server stops the worker before releasing the data lease.
//! Recovery discards a torn final line. An interrupted turn ends with a fault
//! on reopen, except that a running Publish is observed for its outcome.
//! Recovery never replays an action. Pending decisions expire with the checked routes.
//!
//! The worker runs Claude Code in that directory with tools, hooks, slash
//! commands disabled and strict MCP configuration. Each call resumes the
//! recorded Claude session with only new events. Only an exact input replay
//! and a successful, session-matched
//! final result can request an action. Model text never becomes shell code.
//! The worker pipes a JSON argument vector to the sibling CLI on private
//! stdin. Interactive agent arguments can still expose prompt text.
//! See `docs/drive.md` for automatic sends and `session.master_approve_all`.
//! Display Running even without Approval. Prompt includes the directory
//! from the server that supplied the offer. Remote sync checks are advisory.
//! Layout tools call the local sibling shepr-gui with typed stdin and no model paths.
//! The master cannot apply a sync or answer a pane dialog.

use serde::{Deserialize, Serialize};
use shepr_protocol::PublicPaneId;

/// Exclusive end of the next half-open Turns request. Empty ranges are valid.
pub fn turn_end(after: usize, before: usize) -> usize {
    after
        .saturating_add(crate::limits::MAX_MASTER_TURN_EVENTS)
        .min(before)
}

pub fn order_warning() -> String {
    format!(
        "Shorten the message to {} UTF-8 bytes.",
        crate::MAX_MASTER_ORDER_BYTES
    )
}

/// Both the fleet label and the kernel short hostname of the one owner.
/// Machine selection never changes this route.
pub const HOST: &str = "speilegg";

/// Flat JSON shared with the phone. The worker binds coordinates and
/// interprets the boolean choices against one snapshot before mutation.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Interrupt {
        id: String,
        revision: usize,
    },
    Status,
    /// Continue an expired session or start fresh. Releases a held order once.
    Session {
        accounts: Vec<Account>,
        id: String,
        revision: usize,
        new: bool,
    },
    /// Zero-based owner event indices in [after, before).
    Turns {
        id: String,
        after: usize,
        before: usize,
    },
    /// One bounded page ending just before this event count.
    Recent {
        id: String,
        before: usize,
    },
    Read {
        id: String,
        after: usize,
    },
    Say {
        accounts: Vec<Account>,
        id: String,
        revision: usize,
        text: String,
    },
    /// Applies once to the exact proposal at this revision.
    Decide {
        id: String,
        revision: usize,
        approve: bool,
    },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub revision: usize,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Idle,
    Working,
    Blocked,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub conversation: Conversation,
    /// Append these in order. Read again if the cursor is below revision.
    pub events: Vec<Event>,
    /// Unix seconds in event order, absent when the clock was unavailable.
    pub times: Vec<Option<u64>>,
    /// Replace on every read. Cleared when the final event arrives.
    pub draft: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Held {
        text: String,
    },
    Continued,
    NewSession,
    Recovered,
    Compacted,
    Advisory {
        text: String,
    },
    Owner {
        text: String,
    },
    /// Model prose. Older ledgers also used this for server messages.
    Answer {
        text: String,
    },
    /// Terminal server message. Display as plain text, like Advisory.
    Notice {
        text: String,
    },
    /// Plain summary from the deploy adapter. Private output stays local.
    DeployResult {
        text: String,
    },
    Approval {
        action: Action,
    },
    Denied,
    Running {
        action: Action,
    },
    Report {
        output: serde_json::Value,
        started: Option<AgentLink>,
    },
    Fault {
        message: String,
    },
}

impl Event {
    /// Committed transcript headings shared by the terminal and phone.
    pub fn title(&self) -> &'static str {
        match self {
            Self::Owner { .. } => "You",
            Self::Held { .. } => "Waiting for a session choice",
            Self::Answer { .. } => "Master",
            Self::Approval { .. } => "Approval requested",
            Self::Running { .. } => "Running",
            Self::Report { .. } => "Result",
            Self::Advisory { .. } | Self::Notice { .. } => "Notice",
            Self::DeployResult { .. } => "Deploy",
            Self::Fault { .. } => "Error",
            Self::Continued => "Session continued",
            Self::NewSession => "New session",
            Self::Compacted => "Context compacted",
            Self::Recovered => "Session recovered",
            Self::Denied => "Denied",
        }
    }

    /// A drive report and a prompt action are both flat records that can hold
    /// a single-use offer. Keep it in private history for preflight. The
    /// transcript and the model only need the evidence.
    pub fn without_offer(record: &serde_json::Value) -> serde_json::Value {
        let mut value = record.clone();
        if let Some(fields) = value.as_object_mut() {
            fields.remove("offer");
        }
        value
    }

    pub fn state(&self) -> State {
        match self {
            Self::Approval { .. } => State::Blocked,
            Self::Recovered
            | Self::Advisory { .. }
            | Self::Compacted
            | Self::Owner { .. }
            | Self::Running { .. }
            | Self::Report { .. } => State::Working,
            Self::Held { .. }
            | Self::Continued
            | Self::NewSession
            | Self::Answer { .. }
            | Self::Notice { .. }
            | Self::DeployResult { .. }
            | Self::Denied
            | Self::Fault { .. } => State::Idle,
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentLink {
    pub machine: String,
    pub pane_id: PublicPaneId,
    pub submission: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeployOperation {
    Status,
    Logs,
    Preview,
}

/// A proposal can name a profile. Only policy can establish that its settings
/// match the owner's order and the target catalog. On the wire these are
/// respectively null, a name, or the complete settings including their name.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StartProfile {
    #[default]
    Unprofiled,
    Named(String),
    Reviewed(super::drive::LaunchProfile),
}

// Serde passes the fields of a struct variant in declaration order.
type StartFields = (
    StartProfile,
    bool,
    super::drive::DriveAgent,
    String,
    String,
    String,
);

// Older conversation rows stored the review beside the proposed name.
// Only a matching pair is evidence of a review. Keep the original proposal
// readable even if the extra field was stale or supplied by the model.
fn read_start<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<StartFields, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fields {
        #[serde(default)]
        profile: StartProfile,
        resolved: Option<super::drive::LaunchProfile>,
        #[serde(default)]
        show: bool,
        #[serde(default)]
        agent: super::drive::DriveAgent,
        machine: String,
        project: String,
        text: String,
    }

    let fields = Fields::deserialize(deserializer)?;
    let profile = match (fields.profile, fields.resolved) {
        (StartProfile::Named(name), Some(review)) if name == review.name => {
            StartProfile::Reviewed(review)
        }
        (profile, _) => profile,
    };
    Ok((
        profile,
        fields.show,
        fields.agent,
        fields.machine,
        fields.project,
        fields.text,
    ))
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "drive", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Bz {
        tool: BzTool,
    },
    Deployment {
        operation: DeployOperation,
        project: String,
        target: String,
    },
    /// Only the server may propose this after a successful survey.
    /// Approval and running events can reach the model as history.
    Publish {
        project: String,
        target: String,
        sha: String,
        tree: String,
        steps: String,
        binding: u64,
    },
    Layout {
        tool: LayoutTool,
    },
    List {
        #[serde(default)]
        show: bool,
        machine: Option<String>,
    },
    Show {
        machine: String,
        pane_id: PublicPaneId,
    },
    Project {
        machine: String,
        project: String,
    },
    Read {
        machine: String,
        pane_id: PublicPaneId,
    },
    Wait {
        machine: String,
        pane_id: PublicPaneId,
        submission: String,
    },
    #[serde(deserialize_with = "read_start")]
    Start {
        profile: StartProfile,
        show: bool,
        agent: super::drive::DriveAgent,
        machine: String,
        project: String,
        text: String,
    },
    Prompt {
        #[serde(default)]
        agent: Option<super::drive::DriveAgent>,
        #[serde(default)]
        directory: String,
        machine: String,
        pane_id: PublicPaneId,
        #[serde(default)]
        offer: String,
        text: String,
    },
}

// Conversation content, offers and opaque ids belong only on the wire
// and in private history. This also covers nested request/response Debug.
macro_rules! opaque {
    ($($ty:ident),+) => {$(
        impl std::fmt::Debug for $ty {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(stringify!($ty))
            }
        }
    )+};
}
pub(super) use opaque;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum BzTool {
    Projects {},
    List {
        project: Option<String>,
        #[serde(default)]
        state: IssueState,
    },
    Search {
        project: Option<String>,
        text: String,
    },
    Show {
        project: String,
        issue: u64,
    },
    New {
        project: String,
        title: String,
        body: String,
    },
    Comment {
        project: String,
        issue: u64,
        text: String,
    },
    Close {
        project: String,
        issue: u64,
    },
    Reopen {
        project: String,
        issue: u64,
    },
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueState {
    #[default]
    Open,
    Ready,
    Blocked,
    Closed,
}

impl BzTool {
    /// Whether the operation changes the tracker. Such a change needs approval,
    /// and its failure leaves the result unknown.
    pub fn writes(&self) -> bool {
        match self {
            Self::Projects {} | Self::List { .. } | Self::Search { .. } | Self::Show { .. } => {
                false
            }
            Self::New { .. } | Self::Comment { .. } | Self::Close { .. } | Self::Reopen { .. } => {
                true
            }
        }
    }

    fn description(&self) -> (String, Option<&str>) {
        let scope =
            |project: &Option<String>| project.clone().unwrap_or_else(|| "all projects".into());
        match self {
            Self::Projects {} => ("List bz projects".into(), None),
            Self::List { project, state } => {
                let state = match state {
                    IssueState::Open => "open",
                    IssueState::Ready => "ready",
                    IssueState::Blocked => "blocked",
                    IssueState::Closed => "closed",
                };
                (
                    format!("List {state} bz issues in {}", scope(project)),
                    None,
                )
            }
            Self::Search { project, text } => {
                (format!("Search bz in {}", scope(project)), Some(text))
            }
            Self::Show { project, issue } => (format!("Read bz {project}#{issue}"), None),
            Self::New {
                project,
                title,
                body,
            } => (
                format!("File bz issue in {project} titled {title}"),
                Some(body),
            ),
            Self::Comment {
                project,
                issue,
                text,
            } => (format!("Comment on bz {project}#{issue}"), Some(text)),
            Self::Close { project, issue } => (format!("Close bz {project}#{issue}"), None),
            Self::Reopen { project, issue } => (format!("Reopen bz {project}#{issue}"), None),
        }
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum LayoutTool {
    Inspect,
    Status,
    Check { revision: String, edits: Vec<Edit> },
    Apply { revision: String, edits: Vec<Edit> },
    Undo { revision: String, previous: String },
    Reset { revision: String },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub find: String,
    pub replace: String,
}

/// Last report for this session. Requests are not evidence.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Runtime {
    pub expired: bool,
    pub held: Option<String>,
    pub directory: String,
    pub requested_effort: Option<String>,
    pub report: ProcessReport,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProcessReport {
    pub used: Option<u64>,
    pub window: Option<u64>,
    pub compact_at: Option<u64>,
    pub auto_compact: Option<bool>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Sanitized sidebar projection. No login identifiers or paths.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub provider: shepr_protocol::usage::Provider,
    pub hosts: Vec<(String, shepr_protocol::usage::Health)>,
    pub windows: Vec<Limit>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub name: String,
    pub left: Option<u8>,
    pub reset_minutes: Option<u64>,
    pub age_minutes: Option<u64>,
}

opaque!(
    Account,
    Limit,
    Runtime,
    ProcessReport,
    LayoutTool,
    Edit,
    Command,
    Conversation,
    Page,
    Event,
    AgentLink,
    Action
);

/// Shown by every client, and sent as the refusal, when [`decision`] is none.
pub const DECISION_WARNING: &str = "Answer yes, ja, no or nei.";

/// A submitted answer never doubles as a new order.
pub fn decision(text: &str) -> Option<bool> {
    match text
        .trim()
        .trim_end_matches(['.', '!', ','])
        .to_ascii_lowercase()
        .as_str()
    {
        "yes" | "ja" => Some(true),
        "no" | "nei" => Some(false),
        _ => None,
    }
}

impl Conversation {
    /// A decision refers only to the exact proposal that was displayed.
    pub fn decide(&self, approve: bool) -> Command {
        Command::Decide {
            id: self.id.clone(),
            revision: self.revision,
            approve,
        }
    }
}

impl Action {
    /// An explicit drive destination. Deploy has its own inventory.
    pub fn machine(&self) -> Option<&str> {
        match self {
            Self::List { machine, .. } => machine.as_deref(),
            Self::Show { machine, .. }
            | Self::Read { machine, .. }
            | Self::Wait { machine, .. }
            | Self::Project { machine, .. }
            | Self::Start { machine, .. }
            | Self::Prompt { machine, .. } => Some(machine),
            Self::Bz { .. }
            | Self::Deployment { .. }
            | Self::Publish { .. }
            | Self::Layout { .. } => None,
        }
    }

    /// Target and literal task to display for either an attempt or approval.
    pub fn description(&self) -> (String, Option<&str>) {
        match self {
            Action::Bz { tool } => tool.description(),
            Action::Deployment {
                operation,
                project,
                target,
            } => {
                let verb = match operation {
                    DeployOperation::Status => "Read deployment status",
                    DeployOperation::Logs => "Read recent service logs",
                    DeployOperation::Preview => {
                        "Survey the deploy plan without changing the server"
                    }
                };
                (
                    format!("{verb} for {project} on {target} from {HOST}."),
                    None,
                )
            }
            Action::Publish {
                project,
                target,
                sha,
                tree,
                steps,
                ..
            } => (
                format!(
                    "Deploy {project} to {target} once from {HOST}?\nPublished commit {sha}.\nLocal tree {tree}."
                ),
                Some(steps),
            ),
            Action::Layout { tool } => {
                let mut description = match tool {
                    LayoutTool::Inspect => format!(
                        "Read the layout source, guide, backup revision and window status on {HOST}. No changes."
                    ),
                    LayoutTool::Status => {
                        format!("Read the layout status of windows on {HOST}. No changes.")
                    }
                    LayoutTool::Check { revision, .. } => format!(
                        "Test these edits to layout {revision} on {HOST} without saving them."
                    ),
                    LayoutTool::Apply { revision, .. } => format!(
                        "Save these edits to layout {revision} on {HOST} and reload its windows."
                    ),
                    LayoutTool::Undo { revision, previous } => format!(
                        "Replace layout {revision} on {HOST} with saved layout {previous} and reload its windows."
                    ),
                    LayoutTool::Reset { revision } => format!(
                        "Remove layout {revision} on {HOST} and restore the built-in layout in all its windows."
                    ),
                };
                if let LayoutTool::Check { edits, .. } | LayoutTool::Apply { edits, .. } = tool {
                    for (i, edit) in edits.iter().enumerate() {
                        description.push_str(&format!(
                            "\n{}. Find {:?}\n   Replace with {:?}",
                            i + 1,
                            edit.find,
                            edit.replace
                        ));
                    }
                }
                (description, None)
            }
            Action::Start {
                profile,
                show,
                agent,
                machine,
                project,
                text,
            } => (
                format!(
                    "Start {agent:?} in a new workspace for {project} on {machine}{}. {}Send this task and wait for its receipt.",
                    if *show { " and open its pane" } else { "" },
                    match profile {
                        StartProfile::Unprofiled => String::new(),
                        StartProfile::Named(name) => format!("Profile {name}. "),
                        StartProfile::Reviewed(review) => format!("{} ", review.describe()),
                    }
                ),
                Some(text),
            ),
            Action::Prompt {
                agent,
                machine,
                pane_id,
                directory,
                text,
                ..
            } => {
                let send = match agent {
                    Some(super::drive::DriveAgent::Codex) => "Queue a follow-up for Codex",
                    Some(super::drive::DriveAgent::Claude) => "Send a follow-up to Claude",
                    None => "Send a follow-up to the agent",
                };
                (
                    format!("{send} on {machine}, {pane_id} ({directory}). Wait for its receipt."),
                    Some(text),
                )
            }
            Action::Show { machine, pane_id } => (
                format!("Open {pane_id} on {machine}. Nothing is sent."),
                None,
            ),
            Action::List { machine, show } => (
                format!(
                    "Look up the projects, workspaces, panes and agents on {}. {}",
                    machine.as_deref().unwrap_or("all configured machines"),
                    if *show {
                        "Find the pane you asked to open."
                    } else {
                        "Read only. Nothing changes."
                    }
                ),
                None,
            ),
            Action::Project { machine, project } => (
                format!(
                    "Check {project} on {machine} and preview fleet sync with cowbell. This can fetch updates but will not apply them."
                ),
                None,
            ),
            Action::Read { machine, pane_id } => (
                format!(
                    "Read the agent's status and last reply on {machine}, {pane_id}. Nothing changes."
                ),
                None,
            ),
            Action::Wait {
                machine,
                pane_id,
                submission,
            } => (
                format!(
                    "Wait for the agent on {machine}, {pane_id} to acknowledge submission {submission}. Nothing is sent."
                ),
                None,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_starts_read_back_as_one_profile_choice() {
        use serde_json::json;

        let mut row = json!({
            "drive": "start", "machine": "desk", "project": "fern", "text": "review"
        });
        for (name, review, expected) in [
            (json!(null), json!(null), json!(null)),
            (json!("light"), json!(null), json!("light")),
            (json!("light"), json!({"name":"other"}), json!("light")),
            (json!("light"), json!({"name":"light"}), json!({"name":"light"})),
        ] {
            row["profile"] = name;
            row["resolved"] = review;
            let action: Action = serde_json::from_value(row.clone()).expect("old start");
            let wire = json!(action);
            assert!(wire.get("resolved").is_none());
            if expected.is_object() {
                assert_eq!(wire["profile"]["name"], expected["name"]);
            } else {
                assert_eq!(wire["profile"], expected);
            }
            assert_eq!(serde_json::from_value::<Action>(wire).expect("start"), action);
        }
        row["typo"] = json!(true);
        assert!(serde_json::from_value::<Action>(row).is_err());
    }

    #[test]
    fn turns_split_without_losing_the_boundary() {
        let end = usize::MAX;
        let start = end - crate::limits::MAX_MASTER_TURN_EVENTS;
        assert_eq!(turn_end(start, end), end);
        assert_eq!(turn_end(start - 1, end), end - 1);
        assert_eq!(turn_end(end - 1, end), end);
    }

    #[test]
    fn descriptions_distinguish_letter_and_multidigit_workspaces() {
        for id in ["wB:p1", "w11:p1"] {
            let action = Action::Show {
                machine: "desk".into(),
                pane_id: id.parse().expect("pane"),
            };
            assert_eq!(
                action.description().0,
                format!("Open {id} on desk. Nothing is sent.")
            );
        }
    }

    #[test]
    fn review_includes_scope_and_literal_replacements() {
        let list = Action::List {
            show: false,
            machine: Some("desk".into()),
        };
        assert_eq!(
            list.description().0,
            "Look up the projects, workspaces, panes and agents on desk. Read only. Nothing changes."
        );
        let apply = Action::Layout {
            tool: LayoutTool::Apply {
                revision: "base".into(),
                edits: vec![Edit {
                    find: "a\nb".into(),
                    replace: String::new(),
                }],
            },
        };
        assert!(
            apply
                .description()
                .0
                .ends_with("1. Find \"a\\nb\"\n   Replace with \"\"")
        );
    }

    #[test]
    fn only_a_standalone_answer_decides() {
        for word in ["Yes", "ja.", " JA! "] {
            assert_eq!(decision(word), Some(true));
        }
        for word in ["No", "nei."] {
            assert_eq!(decision(word), Some(false));
        }
        for word in ["yes?", "not yet", "ja og nei", "yes, then publish"] {
            assert_eq!(decision(word), None);
        }
    }

    #[test]
    fn diagnostics_omit_requests_responses_and_inner_actions() {
        use crate::schema::{Method, Request, ResponseResult};
        let marker = "private-marker";
        let request = Request {
            id: "master".into(),
            method: Method::Master(Command::Say {
                accounts: vec![],
                id: marker.into(),
                revision: 0,
                text: marker.into(),
            }),
        };
        let action = Action::Prompt {
            agent: None,
            machine: marker.into(),
            pane_id: "w1:p1".parse().expect("pane"),
            directory: marker.into(),
            offer: marker.into(),
            text: marker.into(),
        };
        let reply = ResponseResult::MasterPage(Page {
            conversation: Conversation {
                id: marker.into(),
                revision: 1,
                state: State::Blocked,
            },
            times: vec![None],
            events: vec![Event::Approval {
                action: action.clone(),
            }],
            draft: marker.into(),
        });
        assert!(!format!("{request:?} {reply:#?} {action:?}").contains(marker));
        assert!(
            serde_json::to_string(&request)
                .expect("request")
                .contains(marker)
        );
        assert!(
            serde_json::to_string(&reply)
                .expect("reply")
                .contains(marker)
        );
    }
}
