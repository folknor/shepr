//! Typed endpoint operations a client shell sends over the server socket, and
//! the replies it gets back.
//!
//! This is the client shell's whole vocabulary: the server dispatches an
//! [`EndpointCommand`] straight to its handlers and answers with an
//! [`EndpointReply`], with no JSON API method in between. The types are positional wire types:
//! no field is skipped or flattened, and every id is typed.

use serde::{Deserialize, Serialize};

use crate::{AgentStatus, PublicPaneId, WorkspaceId};

/// Updates whether the requesting client shell receives and controls pane presentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientShellSurfaceSetParams {
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceTarget {
    pub workspace_id: WorkspaceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneTarget {
    pub pane_id: PublicPaneId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitDirection {
    Right,
    Down,
}

/// Where a new workspace's first pane starts. Its shell falls back to the
/// home directory (or `/`) when it cannot enter the directory, as a split's
/// does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceCreateSource {
    /// An explicit working directory.
    Cwd(crate::RemotePath),
    /// The server's default working directory.
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCreateParams {
    pub source: WorkspaceCreateSource,
    /// The new workspace's name. `None`, or a label that is empty once
    /// trimmed, names it after the directory it is created for (the source's
    /// directory, even when the shell had to start elsewhere; a blank rename
    /// later takes the directory the workspace is in by then).
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCloseParams {
    pub workspace_id: WorkspaceId,
}

/// `None`, or a label that is empty once trimmed, names the workspace after its
/// current directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRenameParams {
    pub workspace_id: WorkspaceId,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceMoveParams {
    pub workspace_id: WorkspaceId,
    /// Insert before this workspace, or at the end when absent.
    pub before_workspace_id: Option<WorkspaceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub workspace_id: WorkspaceId,
    pub label: String,
    pub pane_count: usize,
    pub agent_status: AgentStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PaneRightClickTarget {
    #[default]
    Shepr,
    Pane,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSplitParams {
    pub pane_id: PublicPaneId,
    pub direction: SplitDirection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInputSetParams {
    pub pane_id: PublicPaneId,
    pub right_click: PaneRightClickTarget,
}

/// Pane navigation uses the layout's own cardinal direction.
pub use shepr_core::layout::NavDirection as PaneDirection;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneSwapParams {
    Direction {
        pane_id: PublicPaneId,
        direction: PaneDirection,
    },
    Panes {
        source: PublicPaneId,
        target: PublicPaneId,
    },
}

/// Always a toggle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneZoomParams {
    pub pane_id: PublicPaneId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutSetSplitRatioParams {
    pub workspace_id: WorkspaceId,
    /// The split's address and the layout epoch the surface published it with.
    /// The server refuses the command when its epoch has moved on.
    #[serde(
        serialize_with = "crate::codec::serialize_bounded_vec::<{ crate::MAX_SURFACE_SPLIT_PATH }, _, _>",
        deserialize_with = "crate::codec::deserialize_bounded_vec::<{ crate::MAX_SURFACE_SPLIT_PATH }, _, _>"
    )]
    pub path: Vec<shepr_core::layout::SplitBranch>,
    pub epoch: shepr_core::layout::LayoutEpoch,
    pub ratio: shepr_core::layout::SplitRatio,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneFocusDirectionParams {
    pub pane_id: PublicPaneId,
    pub direction: PaneDirection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneResizeParams {
    pub pane_id: PublicPaneId,
    pub direction: PaneDirection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneScrollParams {
    pub pane_id: PublicPaneId,
    pub offset_from_bottom: usize,
}

/// A row is stable within a primary screen with history. On the alternate
/// screen or without history it names a viewport position. All points in a
/// copy request and its reply belong to the displayed screen generation.
pub type PaneTextPoint = shepr_term::Point<shepr_term::AbsRow>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneTextRange {
    pub start: PaneTextPoint,
    pub end: PaneTextPoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneSelectionReadParams {
    pub screen_generation: u64,
    pub pane_id: PublicPaneId,
    pub anchor: PaneTextPoint,
    pub cursor: PaneTextPoint,
}

// The copy motions and search direction are the terminal's own vocabulary
// (`shepr-term`), carried on the wire as they are.
pub use shepr_term::copy_motion::CopyMotion as PaneCopyMotion;
pub use shepr_term::copy_motion::LineMotion as PaneLineMotion;
pub use shepr_term::copy_motion::ParagraphMotion as PaneParagraphMotion;
pub use shepr_term::copy_motion::SearchDirection as PaneCopySearchDirection;
pub use shepr_term::copy_motion::WordMotion as PaneWordMotion;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneCopyMotionParams {
    pub screen_generation: u64,
    pub pane_id: PublicPaneId,
    pub cursor: PaneTextPoint,
    pub motion: PaneCopyMotion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneCopySearchParams {
    pub screen_generation: u64,
    pub pane_id: PublicPaneId,
    pub query: String,
    pub direction: PaneCopySearchDirection,
    pub cursor: PaneTextPoint,
    pub previous: Option<PaneTextRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneCopySearchPosition {
    /// The match's index in the returned window.
    pub window_index: usize,
    /// The match's index in the full result set.
    pub global_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneCopySearch {
    /// Stable history origin observed across the search. `None` means the
    /// terminal could not certify one coherent scan, so the global count is
    /// unknown. Counts also become stale if older rows are later evicted,
    /// including matches outside the returned window.
    pub history_origin: Option<shepr_term::AbsRow>,
    pub matches: Vec<PaneTextRange>,
    pub total: usize,
    /// Absent when the search found no matches; both indexes travel together.
    pub current: Option<PaneCopySearchPosition>,
}

/// `None` clears the manual label, as does a label that is empty once trimmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneRenameParams {
    pub pane_id: PublicPaneId,
    pub label: Option<String>,
}

pub use shepr_term::ScrollMetrics as PaneScrollInfo;

/// What a client shell reads back about one pane after a command: which pane
/// it was and its scroll position. Focus is part of the requester-specific
/// shell snapshot. Everything else about a pane reaches the shell through it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneInfo {
    pub pane_id: PublicPaneId,
    pub scroll: Option<PaneScrollInfo>,
}

/// Facts about one endpoint command, kept in one exhaustive table so the
/// client's notices, the server's logs and server dispatch agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointCommandTraits {
    /// The dotted name logs and client notices use.
    pub name: &'static str,
    /// Submitting this command supersedes an optimistic workspace highlight.
    /// Zoom can focus a different pane, even though a lone pane makes it a no-op.
    /// The handler reports actual navigation separately.
    pub clears_workspace_highlight: bool,
    /// The command creates or removes a workspace or pane, or reorders
    /// workspaces (which client locations track by index), so every shell
    /// client's location is reconciled after it.
    pub changes_topology: bool,
    /// The requesting shell claims geometry when the command's action should
    /// make it the PTY size source for the workspace.
    pub claims_shell_geometry: bool,
}

macro_rules! define_endpoint_commands {
    (
        loop_commands {
            $(
                $loop_variant:ident($loop_params:ty) -> $loop_reply:ty => $loop_name:literal {
                    clears_workspace_highlight: $loop_focus:literal,
                    changes_topology: $loop_topology:literal,
                    claims_shell_geometry: $loop_geometry:literal,
                };
            )+
        }
        app_commands {
            $(
                $app_variant:ident($app_params:ty) -> $app_reply:ty => $app_name:literal {
                    clears_workspace_highlight: $app_focus:literal,
                    changes_topology: $app_topology:literal,
                    claims_shell_geometry: $app_geometry:literal,
                };
            )+
        }
    ) => {
        /// One endpoint operation a client shell asks of the server it is connected
        /// to; nothing outside this set can be asked through a client shell.
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub enum EndpointCommand {
            $($loop_variant($loop_params),)+
            $($app_variant($app_params),)+
        }

        /// The finite identity of an endpoint command, without its request data.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum CommandKind {
            $($loop_variant,)+
            $($app_variant,)+
        }

        /// Commands the app handles after the server loop has routed its own work.
        #[derive(Debug, Clone, PartialEq)]
        pub enum EndpointAppCommand {
            $($app_variant($app_params),)+
        }

        /// Server dispatch pairs each request with its only success payload.
        /// Client-side constructors of EndpointAppCommand need no responder.
        pub enum EndpointAppRequest {
            $($app_variant($app_params, Responder<$app_reply>),)+
        }

        /// Commands answered or delegated by the server loop itself.
        #[derive(Debug, Clone, PartialEq)]
        pub enum EndpointLoopCommand {
            $($loop_variant($loop_params, Responder<$loop_reply>),)+
        }

        impl From<EndpointAppCommand> for EndpointCommand {
            fn from(command: EndpointAppCommand) -> Self {
                match command {
                    $(EndpointAppCommand::$app_variant(params) => Self::$app_variant(params),)+
                }
            }
        }

        impl EndpointCommand {
            pub fn kind(&self) -> CommandKind {
                match self {
                    $(Self::$loop_variant(_) => CommandKind::$loop_variant,)+
                    $(Self::$app_variant(_) => CommandKind::$app_variant,)+
                }
            }

            pub fn traits(&self) -> EndpointCommandTraits {
                match self {
                    $(
                        Self::$loop_variant(_) => EndpointCommandTraits {
                            name: $loop_name,
                            clears_workspace_highlight: $loop_focus,
                            changes_topology: $loop_topology,
                            claims_shell_geometry: $loop_geometry,
                        },
                    )+
                    $(
                        Self::$app_variant(_) => EndpointCommandTraits {
                            name: $app_name,
                            clears_workspace_highlight: $app_focus,
                            changes_topology: $app_topology,
                            claims_shell_geometry: $app_geometry,
                        },
                    )+
                }
            }

            /// The command's dotted name, as logs and client notices spell it.
            pub fn name(&self) -> &'static str {
                self.traits().name
            }

            /// Makes it impossible to pass a server-loop command to app dispatch.
            pub fn into_app_command(self) -> Result<EndpointAppCommand, EndpointLoopCommand> {
                match self {
                    $(
                        Self::$loop_variant(params) => {
                            Err(EndpointLoopCommand::$loop_variant(
                                params, Responder(std::marker::PhantomData),
                            ))
                        }
                    )+
                    $(
                        Self::$app_variant(params) => {
                            Ok(EndpointAppCommand::$app_variant(params))
                        }
                    )+
                }
            }
        }

        impl CommandKind {
            /// Check the wire envelope against the request that owns it.
            pub fn accepts_reply(self, reply: &EndpointReply) -> bool {
                match self {
                    $(Self::$loop_variant => Responder::<$loop_reply>::accepts(reply),)+
                    $(Self::$app_variant => Responder::<$app_reply>::accepts(reply),)+
                }
            }

            /// Every kind, for checks that must cover all of them.
            pub const ALL: &[Self] =&[$(Self::$loop_variant,)+ $(Self::$app_variant,)+];

            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$loop_variant => $loop_name,)+
                    $(Self::$app_variant => $app_name,)+
                }
            }
        }

        impl EndpointAppCommand {
            pub fn with_responder(self) -> EndpointAppRequest {
                match self {
                    $(Self::$app_variant(params) => EndpointAppRequest::$app_variant(
                        params, Responder(std::marker::PhantomData),
                    ),)+
                }
            }

            pub fn traits(&self) -> EndpointCommandTraits {
                match self {
                    $(
                        Self::$app_variant(_) => EndpointCommandTraits {
                            name: $app_name,
                            clears_workspace_highlight: $app_focus,
                            changes_topology: $app_topology,
                            claims_shell_geometry: $app_geometry,
                        },
                    )+
                }
            }
        }

        impl EndpointLoopCommand {
            /// The loop-owned command's dotted name, for a rejected test-only app call.
            pub fn name(&self) -> &'static str {
                match self {
                    $(Self::$loop_variant(..) => $loop_name,)+
                }
            }
        }
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptParams {
    pub id: u64,
    pub pane_id: PublicPaneId,
    pub agent: shepr_agent::Agent,
    pub state_change_seq: crate::StateChangeSeq,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterruptReply {
    pub id: u64,
    pub sent: bool,
    pub reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum InterruptOutcome {
    Queued,
    Refused(String),
}

impl InterruptReply {
    pub fn new(id: u64, result: Result<(), impl std::fmt::Display>) -> Self {
        Self {
            id,
            sent: result.is_ok(),
            reason: result.err().map(|reason| reason.to_string()),
        }
    }

    /// A contradictory reply proves neither queueing nor refusal. Treat it
    /// like a lost answer, including the prohibition on retrying.
    pub fn into_outcome(self) -> Option<InterruptOutcome> {
        match (self.sent, self.reason) {
            (true, None) => Some(InterruptOutcome::Queued),
            (false, Some(reason)) if !reason.is_empty() => Some(InterruptOutcome::Refused(reason)),
            _ => None,
        }
    }
}

/// A start can precede agent detection. An existing agent is identified
/// within the reporting boot and can have no recorded launch origin.
#[derive(Clone)]
pub enum FollowEvidence {
    Start(StartSubmission),
    Existing {
        boot: String,
        agent: shepr_agent::Agent,
        origin: Option<String>,
    },
}

#[derive(Clone)]
pub struct StartSubmission(String);

impl FollowEvidence {
    pub fn start(submission: &str) -> Option<Self> {
        (!submission.is_empty()).then(|| Self::Start(StartSubmission(submission.to_owned())))
    }

    pub fn action(&self, boot: &str) -> Option<ObserverAction> {
        match self {
            Self::Start(submission) => Some(ObserverAction::Follow {
                origin: Some(submission.0.clone()),
                agent: None,
            }),
            Self::Existing {
                boot: original,
                agent,
                origin,
            } if original == boot => Some(ObserverAction::Follow {
                origin: origin.clone(),
                agent: Some(*agent),
            }),
            Self::Existing { .. } => None,
        }
    }
}

/// A client watching one pane without claiming a workspace surface.
/// The first text reply pins the process generation. All subsequent operations
/// stop at a replacement, even when the public pane number survives.
/// `Speak` alone comes from the client that shows the pane and needs no read.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverRequest {
    pub id: u64,
    pub pane_id: PublicPaneId,
    pub runtime: Option<u64>,
    pub action: ObserverAction,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ObserverAction {
    Read(Option<crate::ContentRevision>),
    Follow {
        origin: Option<String>,
        agent: Option<shepr_agent::Agent>,
    },
    Input(crate::ClientPaneInputEvent),
    /// One finished dictation, as `Dictation` or `Paste`. The server checks in
    /// the same turn that this client still shows and focuses the pane, so a
    /// refusal means that nothing was written. No runtime is sent: a pane's
    /// process is only replaced through its restore card, which the client
    /// refuses to dictate into.
    Speak(crate::ClientPaneInputEvent),
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObserverReply {
    pub id: u64,
    pub result: Result<Observation, String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Observation {
    Unchanged,
    Text {
        runtime: u64,
        revision: crate::ContentRevision,
        text: String,
    },
    Queued,
}

/// Keep only the expected answer while the request is in flight. Never
/// retain the input text to check a reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObserverExpectation {
    Read(Option<u64>),
    Input,
}

impl ObserverRequest {
    /// A revision belongs to the runtime that produced it. An open or
    /// follow can return Unchanged during synchronized output, but only
    /// Text supplies a pin for subsequent reads and input.
    pub fn expectation(&self) -> Result<ObserverExpectation, &'static str> {
        use crate::ClientPaneInputEvent as Input;
        match (&self.action, self.runtime) {
            (ObserverAction::Read(Some(_)), None) => Err("Read pane before using a revision"),
            (ObserverAction::Read(_), pin) => Ok(ObserverExpectation::Read(pin)),
            (ObserverAction::Follow { .. }, Some(_)) => Err("Follow starts a new observation"),
            (ObserverAction::Follow { origin, agent }, None) => {
                if agent.is_none() && origin.as_deref().is_none_or(str::is_empty) {
                    return Err("Agent changed");
                }
                Ok(ObserverExpectation::Read(None))
            }
            (ObserverAction::Input(_), None) => Err("Read pane before input"),
            (ObserverAction::Speak(_), Some(_)) => Err("Speech requires the focused pane"),
            (ObserverAction::Speak(Input::Paste(_) | Input::Dictation(_)), None)
            | (
                ObserverAction::Input(
                    Input::Paste(_)
                    | Input::Dictation(_)
                    | Input::Key {
                        kind: crate::ClientKeyKind::Press,
                        generated_text: None,
                        ..
                    },
                ),
                Some(_),
            ) => Ok(ObserverExpectation::Input),
            (ObserverAction::Speak(_), None) => Err("Expected speech"),
            (ObserverAction::Input(_), Some(_)) => Err("Invalid or oversized pane input"),
        }
    }
}

impl ObserverExpectation {
    pub fn accepts(self, reply: &ObserverReply) -> bool {
        match (self, &reply.result) {
            (_, Err(_))
            | (Self::Input, Ok(Observation::Queued))
            | (Self::Read(_), Ok(Observation::Unchanged)) => true,
            (Self::Read(pin), Ok(Observation::Text { runtime, .. })) => {
                pin.is_none_or(|generation| generation == *runtime)
            }
            _ => false,
        }
    }
}

impl std::fmt::Debug for ObserverRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserverRequest")
            .field("id", &self.id)
            .field("pane", &self.pane_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for ObserverReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObserverReply")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The Master schema lives above the positional codec. Only the body of
/// a Master command or response crosses this envelope, never an arbitrary
/// API request. Do not expose conversation text in diagnostic logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterMessage {
    pub id: u64,
    pub body: String,
}
impl std::fmt::Debug for MasterMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterMessage")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

define_endpoint_commands! {
    loop_commands {
        Interrupt(InterruptParams) -> InterruptReply => "pane.interrupt" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        Observe(ObserverRequest) -> ObserverReply => "pane.observe" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        Master(MasterMessage) -> MasterMessage => "master" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        Names(crate::names::Query) -> Box<crate::names::Answer> => "names" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        ClientShellSurfaceSet(ClientShellSurfaceSetParams) -> SurfaceSetReply => "client_shell.surface.set" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
    }
    app_commands {
        WorkspaceCreate(WorkspaceCreateParams) -> Done => "workspace.create" {
            clears_workspace_highlight: true,
            changes_topology: true,
            claims_shell_geometry: true,
        };
        WorkspaceFocus(WorkspaceTarget) -> WorkspaceInfoReply => "workspace.focus" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        // Focuses the workspace and unzooms it, so it shows its whole layout.
        WorkspaceShow(WorkspaceTarget) -> WorkspaceInfoReply => "workspace.show" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        WorkspaceRename(WorkspaceRenameParams) -> WorkspaceInfoReply => "workspace.rename" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        WorkspaceMove(WorkspaceMoveParams) -> Done => "workspace.move" {
            clears_workspace_highlight: false,
            changes_topology: true,
            claims_shell_geometry: true,
        };
        WorkspaceClose(WorkspaceCloseParams) -> Done => "workspace.close" {
            clears_workspace_highlight: true,
            changes_topology: true,
            claims_shell_geometry: true,
        };
        PaneSplit(PaneSplitParams) -> PaneInfoReply => "pane.split" {
            clears_workspace_highlight: true,
            changes_topology: true,
            claims_shell_geometry: true,
        };
        // The swap focuses its source pane and navigates to its workspace.
        PaneSwap(PaneSwapParams) -> Done => "pane.swap" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneZoom(PaneZoomParams) -> Done => "pane.zoom" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        LayoutSetSplitRatio(LayoutSetSplitRatioParams) -> Done => "layout.set_split_ratio" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        // Evens out every split of the workspace's tiled layout in one edit.
        LayoutEqualize(WorkspaceTarget) -> Done => "layout.equalize" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneFocusDirection(PaneFocusDirectionParams) -> Done => "pane.focus_direction" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneResize(PaneResizeParams) -> Done => "pane.resize" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneScroll(PaneScrollParams) -> PaneInfoReply => "pane.scroll" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneClear(PaneTarget) -> Done => "pane.clear" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneSelectionRead(PaneSelectionReadParams) -> PaneSelectionReply => "pane.selection.read" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        PaneCopyMotion(PaneCopyMotionParams) -> PaneCopyMotionReply => "pane.copy_motion" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        PaneCopySearch(PaneCopySearchParams) -> PaneCopySearchReply => "pane.copy_search" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: false,
        };
        PaneFocus(PaneTarget) -> PaneInfoReply => "pane.focus" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        // Focuses the pane and zooms its workspace on it, never toggling an
        // existing zoom off.
        PaneShow(PaneTarget) -> PaneInfoReply => "pane.show" {
            clears_workspace_highlight: true,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneInputSet(PaneInputSetParams) -> Done => "pane.input.set" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneRename(PaneRenameParams) -> PaneInfoReply => "pane.rename" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneRestore(PaneTarget) -> Done => "pane.restore" {
            clears_workspace_highlight: false,
            changes_topology: false,
            claims_shell_geometry: true,
        };
        PaneDiscard(PaneTarget) -> Done => "pane.discard" {
            clears_workspace_highlight: true,
            changes_topology: true,
            claims_shell_geometry: true,
        };
        PaneClose(PaneTarget) -> Done => "pane.close" {
            clears_workspace_highlight: true,
            changes_topology: true,
            claims_shell_geometry: true,
        };
    }
}

/// Only routing constructs a responder. Its payload type stays attached
/// to the request even if the answer is produced by a background worker.
#[derive(Debug, Clone, PartialEq)]
pub struct Responder<T>(std::marker::PhantomData<T>);

impl<T: Into<EndpointReply>> Responder<T> {
    pub fn respond(self, payload: T) -> EndpointReply {
        payload.into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Done;

// Keep the positional wire variants and their payload conversions together.
// Tuple variants already have a payload type. Named fields also define the
// struct consumed by the handler and the client continuation.
macro_rules! endpoint_replies {
    (
        $($tuple:ident($payload:ty),)+
        @done
        $($(#[$doc:meta])* $variant:ident => $name:ident { $($field:ident: $ty:ty),+ $(,)? };)+
    ) => {
        /// The successful result of an EndpointCommand.
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        pub enum EndpointReply {
            $($tuple($payload),)+
            Done,
            $($(#[$doc])* $variant { $($field: $ty,)+ },)+
        }

        impl From<Done> for EndpointReply {
            fn from(_: Done) -> Self {
                Self::Done
            }
        }

        impl Responder<Done> {
            fn accepts(reply: &EndpointReply) -> bool {
                matches!(reply, EndpointReply::Done)
            }
        }

        $(
            impl From<$payload> for EndpointReply {
                fn from(payload: $payload) -> Self {
                    Self::$tuple(payload)
                }
            }

            impl Responder<$payload> {
                fn accepts(reply: &EndpointReply) -> bool {
                    matches!(reply, EndpointReply::$tuple(_))
                }
            }
        )+

        $(
            #[derive(Debug, Clone, PartialEq, Eq)]
            pub struct $name { $(pub $field: $ty,)+ }

            impl From<$name> for EndpointReply {
                fn from(payload: $name) -> Self {
                    Self::$variant { $($field: payload.$field,)+ }
                }
            }

            impl Responder<$name> {
                fn accepts(reply: &EndpointReply) -> bool {
                    matches!(reply, EndpointReply::$variant { .. })
                }
            }

            impl TryFrom<EndpointReply> for $name {
                type Error = EndpointError;
                fn try_from(reply: EndpointReply) -> Result<Self, Self::Error> {
                    match reply {
                        EndpointReply::$variant { $($field,)+ } => Ok(Self { $($field,)+ }),
                        _ => Err(EndpointError::Internal(concat!(
                            "endpoint returned an unexpected ", stringify!($variant), " result"
                        ).into())),
                    }
                }
            }
        )+
    };
}

endpoint_replies! {
    Interrupt(InterruptReply),
    Observed(ObserverReply),
    Master(MasterMessage),
    Names(Box<crate::names::Answer>),
    @done
    PaneInfo => PaneInfoReply { pane: Box<PaneInfo> };
    WorkspaceInfo => WorkspaceInfoReply { workspace: WorkspaceInfo };
    PaneSelection => PaneSelectionReply {
        screen_generation: u64,
        pane_id: PublicPaneId,
        text: String,
    };
    PaneCopyMotion => PaneCopyMotionReply {
        screen_generation: u64,
        pane_id: PublicPaneId,
        cursor: PaneTextPoint,
    };
    PaneCopySearch => PaneCopySearchReply {
        screen_generation: u64,
        pane_id: PublicPaneId,
        search: PaneCopySearch,
    };
    /// The surface interest lease revision can establish an activation floor.
    ClientShellSurfaceSet => SurfaceSetReply {
        active: bool,
        projection_revision: crate::ProjectionRevision,
    };
}

/// Why an [`EndpointCommand`] failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndpointError {
    CopyRead(shepr_term::copy_motion::CopyReadError),
    WorkspaceGone(WorkspaceId),
    PaneGone(PublicPaneId),
    SplitGone,
    InvalidArgument(String),
    Busy(String),
    ResourceFailure(String),
    Internal(String),
    Unavailable(String),
    AlternateScreen(PublicPaneId),
    /// The server is shutting down.
    ShuttingDown,
    /// The command was aimed at another boot of the server.
    StaleBoot,
    /// The requesting client's surface is not active.
    SurfaceInactive,
    /// The reply did not fit its wire limit.
    LimitExceeded(crate::LimitExceeded),
}

impl std::fmt::Display for EndpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CopyRead(error) => write!(f, "{error}"),
            Self::InvalidArgument(message)
            | Self::Busy(message)
            | Self::ResourceFailure(message)
            | Self::Internal(message)
            | Self::Unavailable(message) => f.write_str(message),
            Self::WorkspaceGone(id) => write!(f, "workspace {id} not found"),
            Self::PaneGone(id) => write!(f, "pane {id} not found"),
            Self::SplitGone => f.write_str("split not found"),
            Self::AlternateScreen(_) => f.write_str("the pane is on the alternate screen"),
            Self::ShuttingDown => f.write_str("the server is shutting down"),
            Self::StaleBoot => f.write_str("the command was aimed at a previous server boot"),
            Self::SurfaceInactive => f.write_str("the client surface is not active"),
            Self::LimitExceeded(error) => write!(f, "the {error}"),
        }
    }
}

impl std::error::Error for EndpointError {}

#[cfg(test)]
mod reply_contract_tests {
    use super::*;

    #[test]
    fn contradictory_interrupt_replies_leave_delivery_unknown() {
        for (sent, reason) in [
            (true, Some("changed".into())),
            (false, None),
            (false, Some(String::new())),
        ] {
            assert_eq!(
                InterruptReply {
                    id: 1,
                    sent,
                    reason
                }
                .into_outcome(),
                None
            );
        }
        assert_eq!(
            InterruptReply::new(1, Ok::<(), &str>(())).into_outcome(),
            Some(InterruptOutcome::Queued)
        );
    }

    #[test]
    fn observer_admission_and_answers_belong_to_the_same_operation() {
        use crate::ClientPaneInputEvent as Input;
        let request = |runtime, action| ObserverRequest {
            id: 1,
            pane_id: "w1:p1".parse().expect("pane"),
            runtime,
            action,
        };
        let read = || ObserverAction::Read(Some(Default::default()));
        let paste = || ObserverAction::Input(Input::Paste("words".into()));
        assert!(request(None, read()).expectation().is_err());
        assert!(request(None, paste()).expectation().is_err());
        let commit = ObserverAction::Input(Input::TextCommit("words".into()));
        assert!(request(Some(1), commit).expectation().is_err());
        for origin in [None, Some(String::new())] {
            let follow = ObserverAction::Follow {
                origin,
                agent: None,
            };
            assert!(request(None, follow).expectation().is_err());
        }
        let follow = ObserverAction::Follow {
            origin: None,
            agent: Some(shepr_agent::Agent::Claude),
        };
        assert!(request(None, follow.clone()).expectation().is_ok());
        assert!(request(Some(1), follow).expectation().is_err());

        let reader = request(Some(1), read()).expectation().expect("pinned read");
        let writer = request(Some(1), paste())
            .expectation()
            .expect("pinned input");
        let reply = |answer| ObserverReply {
            id: 1,
            result: Ok(answer),
        };
        let text = |runtime| {
            reply(Observation::Text {
                runtime,
                revision: Default::default(),
                text: String::new(),
            })
        };
        assert!(reader.accepts(&text(1)));
        assert!(!reader.accepts(&text(2)));
        assert!(reader.accepts(&reply(Observation::Unchanged)));
        assert!(!reader.accepts(&reply(Observation::Queued)));
        assert!(writer.accepts(&reply(Observation::Queued)));
        assert!(!writer.accepts(&text(1)));
        assert!(!writer.accepts(&reply(Observation::Unchanged)));
    }

    #[test]
    fn read_continuations_reject_an_acknowledgement_as_an_internal_error() {
        assert!(matches!(
            PaneSelectionReply::try_from(EndpointReply::Done),
            Err(EndpointError::Internal(_))
        ));
        assert!(matches!(
            PaneInfoReply::try_from(EndpointReply::Done),
            Err(EndpointError::Internal(_))
        ));
        assert!(matches!(
            PaneCopyMotionReply::try_from(EndpointReply::Done),
            Err(EndpointError::Internal(_))
        ));
        assert!(matches!(
            PaneCopySearchReply::try_from(EndpointReply::Done),
            Err(EndpointError::Internal(_))
        ));
    }

    #[test]
    fn every_command_accepts_only_its_success_payload() {
        use CommandKind as K;
        use EndpointReply as R;

        let pane_id = "w1:p1".parse().expect("pane id");
        let contracts: &[(R, &[K])] = &[
            (
                R::Interrupt(InterruptReply::new(1, Ok::<(), &str>(()))),
                &[K::Interrupt],
            ),
            (
                R::Observed(ObserverReply {
                    id: 1,
                    result: Ok(Observation::Unchanged),
                }),
                &[K::Observe],
            ),
            (
                R::Master(MasterMessage {
                    id: 1,
                    body: String::new(),
                }),
                &[K::Master],
            ),
            (
                R::Names(Box::new(crate::names::Answer {
                    id: 1,
                    result: crate::names::ResultData::Unavailable,
                })),
                &[K::Names],
            ),
            (
                R::ClientShellSurfaceSet {
                    active: true,
                    projection_revision: crate::ProjectionRevision::ZERO,
                },
                &[K::ClientShellSurfaceSet],
            ),
            (
                R::WorkspaceInfo {
                    workspace: WorkspaceInfo {
                        workspace_id: WorkspaceId::from_number(1).expect("workspace"),
                        label: String::new(),
                        pane_count: 1,
                        agent_status: AgentStatus::Idle,
                    },
                },
                &[K::WorkspaceFocus, K::WorkspaceShow, K::WorkspaceRename],
            ),
            (
                R::PaneInfo {
                    pane: Box::new(PaneInfo {
                        pane_id,
                        scroll: None,
                    }),
                },
                &[
                    K::PaneSplit,
                    K::PaneFocus,
                    K::PaneShow,
                    K::PaneRename,
                    K::PaneScroll,
                ],
            ),
            (
                R::PaneSelection {
                    screen_generation: 7,
                    pane_id,
                    text: String::new(),
                },
                &[K::PaneSelectionRead],
            ),
            (
                R::PaneCopyMotion {
                    screen_generation: 7,
                    pane_id,
                    cursor: PaneTextPoint {
                        row: shepr_term::AbsRow(0),
                        col: 0,
                    },
                },
                &[K::PaneCopyMotion],
            ),
            (
                R::PaneCopySearch {
                    screen_generation: 7,
                    pane_id,
                    search: PaneCopySearch {
                        history_origin: None,
                        matches: Vec::new(),
                        total: 0,
                        current: None,
                    },
                },
                &[K::PaneCopySearch],
            ),
            (
                R::Done,
                &[
                    K::WorkspaceCreate,
                    K::WorkspaceMove,
                    K::WorkspaceClose,
                    K::PaneSwap,
                    K::PaneZoom,
                    K::LayoutSetSplitRatio,
                    K::LayoutEqualize,
                    K::PaneFocusDirection,
                    K::PaneResize,
                    K::PaneClear,
                    K::PaneInputSet,
                    K::PaneRestore,
                    K::PaneDiscard,
                    K::PaneClose,
                ],
            ),
        ];
        for kind in K::ALL {
            let mut accepted = 0;
            for (reply, kinds) in contracts {
                let accepts = kind.accepts_reply(reply);
                assert_eq!(accepts, kinds.contains(kind), "{kind:?} with {reply:?}");
                accepted += usize::from(accepts);
            }
            assert_eq!(accepted, 1, "{kind:?}");
        }
    }

    #[test]
    fn selection_payload_preserves_its_pane_identity() {
        let pane_id = "w9:p2".parse().expect("valid pane id");
        let payload = PaneSelectionReply::try_from(EndpointReply::PaneSelection {
            screen_generation: 7,
            pane_id,
            text: "selected".into(),
        })
        .expect("selection payload");
        assert_eq!(payload.pane_id, pane_id);
        assert_eq!(payload.screen_generation, 7);
        assert_eq!(payload.text, "selected");
    }
}
