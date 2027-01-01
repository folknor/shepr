use crate::endpoint::ClientEndpointId;
use crate::shell::endpoints::MachineAction;

/// What a shell destination names inside its endpoint. `Machine` is the endpoint itself:
/// selecting it navigates nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationTarget {
    Machine,
    Workspace(shepr_protocol::WorkspaceId),
    Pane(shepr_protocol::PublicPaneId),
}

impl LocationTarget {
    /// Picking a workspace shows its whole layout. Picking a pane fills it.
    /// A machine pick leaves its current view alone.
    pub(crate) fn show_command(self) -> Option<shepr_protocol::command::EndpointCommand> {
        use shepr_protocol::command::{EndpointCommand, PaneTarget, WorkspaceTarget};

        match self {
            Self::Machine => None,
            Self::Workspace(workspace_id) => {
                Some(EndpointCommand::WorkspaceShow(WorkspaceTarget {
                    workspace_id,
                }))
            }
            Self::Pane(pane_id) => Some(EndpointCommand::PaneShow(PaneTarget { pane_id })),
        }
    }
}

/// A shell destination always names the endpoint that owns it. It is also the one value an
/// endpoint pick carries to the endpoint hub and its choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Location {
    pub(crate) endpoint: ClientEndpointId,
    pub(crate) target: LocationTarget,
}

impl Location {
    pub(crate) fn machine(endpoint: ClientEndpointId) -> Self {
        Self {
            endpoint,
            target: LocationTarget::Machine,
        }
    }

    pub(crate) fn workspace(
        endpoint: ClientEndpointId,
        workspace_id: shepr_protocol::WorkspaceId,
    ) -> Self {
        Self {
            endpoint,
            target: LocationTarget::Workspace(workspace_id),
        }
    }

    pub(in crate::shell) fn pane(
        endpoint: ClientEndpointId,
        pane_id: shepr_protocol::PublicPaneId,
    ) -> Self {
        Self {
            endpoint,
            target: LocationTarget::Pane(pane_id),
        }
    }

    pub(in crate::shell) fn workspace_id(&self) -> Option<shepr_protocol::WorkspaceId> {
        match self.target {
            LocationTarget::Workspace(workspace_id) => Some(workspace_id),
            LocationTarget::Machine | LocationTarget::Pane(_) => None,
        }
    }

    pub(in crate::shell) fn pane_id(&self) -> Option<shepr_protocol::PublicPaneId> {
        match self.target {
            LocationTarget::Pane(pane_id) => Some(pane_id),
            LocationTarget::Machine | LocationTarget::Workspace(_) => None,
        }
    }
}

/// The server boot and connection that delivered a snapshot. Every pin compares both: a
/// reconnect invalidates what was drawn even when the server survived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct SnapshotIdentity {
    pub(in crate::shell) boot_id: shepr_protocol::BootId,
    pub(in crate::shell) generation: shepr_protocol::ConnectionGeneration,
}

/// A location captured from one snapshot. It is valid only while both snapshot identity
/// components still match the endpoint's current presentation. A configured machine's
/// state entry instead captures the offered action, including the boot for Restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct PinnedLocation {
    pub(in crate::shell) location: Location,
    snapshot: Option<SnapshotIdentity>,
    pub(super) action: Option<MachineAction>,
}

impl PinnedLocation {
    pub(in crate::shell) fn new(
        location: Location,
        boot_id: shepr_protocol::BootId,
        generation: shepr_protocol::ConnectionGeneration,
    ) -> Self {
        Self {
            location,
            action: None,
            snapshot: Some(SnapshotIdentity {
                boot_id,
                generation,
            }),
        }
    }

    /// The state entry of the configured machine `endpoint`.
    pub(in crate::shell) fn machine_entry(
        endpoint: ClientEndpointId,
        action: MachineAction,
    ) -> Self {
        Self {
            location: Location::machine(endpoint),
            snapshot: None,
            action: Some(action),
        }
    }

    pub(in crate::shell) fn is_machine_entry(&self) -> bool {
        self.snapshot.is_none()
    }

    pub(super) fn matches(&self, endpoint: &ClientEndpointId, target: LocationTarget) -> bool {
        self.location.endpoint == *endpoint && self.location.target == target
    }

    pub(super) fn boot_id(&self) -> Option<&shepr_protocol::BootId> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.boot_id)
    }

    pub(super) fn generation(&self) -> Option<shepr_protocol::ConnectionGeneration> {
        self.snapshot.as_ref().map(|snapshot| snapshot.generation)
    }
}
