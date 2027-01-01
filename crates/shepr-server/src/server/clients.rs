use std::collections::{BTreeMap, HashMap};
use std::ops::Index;

use super::pane_input::{Admission, PaneInputError};
use crate::app::HostAppearanceReport;
use crate::server::outbox::ClientOutbox;
use crate::server::render_stream::ClientRenderState;
use shepr_protocol::WorkspaceId;
use shepr_protocol::{
    ClientKeyCode, ClientKeyKind, ClientMouseButton, ClientMouseKind, ClientPaneInputEvent,
};

/// Typed identity paired with one pane in a client's committed surface.
///
/// Holds the same two fields as `ShellFocusTarget` in `headless/client_views.rs`
/// but is a separate type: this one names a pane in a committed surface, that
/// one names where a client's focus sits. Merging them would only save a
/// struct definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClientPaneIdentity {
    pub(crate) workspace_id: WorkspaceId,
    pub(crate) pane_id: shepr_core::layout::PaneId,
}

/// Identity of a connection accepted by this server. Only the shared
/// allocator mints production values; disconnecting never reuses one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ClientId(u64);

// Cache generations and activity stamps saturate, while connection ids wrap.
// Both assume fewer than 2^64 advances per boot. Wire revisions disconnect
// on exhaustion because peers check each successor.
/// Identifies the workspace selected by one client shell.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ClientShellLocationGeneration(u64);

impl ClientShellLocationGeneration {
    fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Identifies the current shared session projection inputs on this server.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ShellSessionGeneration(u64);

impl ShellSessionGeneration {
    pub(crate) fn advance(&mut self) {
        self.0 = self.0.saturating_add(1);
    }
}

/// Shared allocator for transport threads; identities are never reused.
#[derive(Clone)]
pub(crate) struct ClientIdAllocator(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl Default for ClientIdAllocator {
    fn default() -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)))
    }
}

impl ClientIdAllocator {
    pub(crate) fn allocate(&self) -> ClientId {
        ClientId(self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// Monotonic ordering of accepted client activity within one server run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ActivityStamp(u64);

impl std::fmt::Display for ClientId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// The focus state of a shell's outer terminal, as last reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum OuterFocus {
    /// The host terminal has not reported focus.
    #[default]
    Unreported,
    Focused,
    Unfocused,
}

impl OuterFocus {
    pub(crate) fn reported(focused: bool) -> Self {
        if focused {
            Self::Focused
        } else {
            Self::Unfocused
        }
    }

    pub(crate) fn is_focused(self) -> bool {
        self == Self::Focused
    }
}

#[derive(Debug, Default)]
pub(crate) struct ClientShellState {
    /// Whether this shell currently receives pane surfaces.
    surface_active: bool,
    /// Whether this shell wants host mouse capture without pane demand.
    pub(crate) mouse_capture: bool,
    /// Last host terminal default colors reported by this shell.
    pub(crate) host_terminal_theme: shepr_term::host::TerminalTheme,
    /// Last host light/dark appearance reported by this shell, and whether it
    /// came from an explicit host color-scheme report.
    pub(crate) host_terminal_appearance: crate::app::HostAppearanceReport,
    /// Last reported focus state for this shell's outer terminal.
    pub(crate) outer_terminal_focus: OuterFocus,
    /// Presses forwarded by this shell that need release on abrupt teardown,
    /// keyed by target pane and the client's reported press identity. The
    /// client pins a pane mouse gesture's drag and release to its original
    /// target even when the pointer crosses a pane boundary.
    held_inputs: HashMap<(shepr_protocol::PublicPaneId, ClientShellPressId), ClientShellHeldInput>,
    /// Orders `held_inputs` by press.
    next_press: u64,
    /// The workspace this connection views. Only this client's own navigation,
    /// and the settling of workspaces that appeared or vanished, move it.
    pub(crate) location: ClientShellLocation,
    /// Last coherent shell replacement sent to this client.
    pub(crate) snapshot: Option<shepr_protocol::ClientShellSnapshot>,
    /// Shared session-cache generation projected for this connection.
    pub(crate) session_generation: ShellSessionGeneration,
    /// The generation of `location` the last successful projection carried. A
    /// location change moves only this client's generation, so only its
    /// projection is invalidated.
    pub(crate) projected_location_generation: ClientShellLocationGeneration,
    /// Monotonic shell replacement revision for this connection.
    pub(crate) projection_revision: shepr_protocol::ProjectionRevision,
}

impl ClientShellState {
    pub(crate) fn with_surface_active(surface_active: bool) -> Self {
        Self {
            surface_active,
            ..Self::default()
        }
    }

    /// Shared session changes and this client's navigation independently owe a projection.
    pub(crate) fn projection_due(&self, session: ShellSessionGeneration) -> bool {
        self.session_generation != session
            || self.projected_location_generation != self.location.generation()
            || self.snapshot.is_none()
    }

    pub(crate) fn is_surface_active(&self) -> bool {
        self.surface_active
    }

    fn update_host_theme(&mut self, update: &shepr_protocol::ClientHostThemeUpdate) -> bool {
        let mut next_theme = self.host_terminal_theme;
        let mut changed = false;

        match update {
            shepr_protocol::ClientHostThemeUpdate::DefaultColor { kind, color } => {
                let kind = *kind;
                let color = *color;
                next_theme = next_theme.with_color(kind, color);
                if matches!(kind, shepr_term::host::DefaultColorKind::Background) {
                    changed |= self
                        .set_host_appearance(HostAppearanceReport::Inferred(color.appearance()));
                }
            }
            shepr_protocol::ClientHostThemeUpdate::PaletteColors(colors) => {
                for &(index, color) in colors {
                    next_theme = next_theme.with_palette_color(index, color);
                }
            }
            shepr_protocol::ClientHostThemeUpdate::Appearance(appearance) => {
                changed |= self.set_host_appearance(HostAppearanceReport::Explicit(*appearance));
            }
        }

        if next_theme != self.host_terminal_theme {
            self.host_terminal_theme = next_theme;
            changed = true;
        }
        changed
    }

    fn set_host_appearance(&mut self, report: HostAppearanceReport) -> bool {
        if self.host_terminal_appearance.is_explicit() && !report.is_explicit() {
            return false;
        }
        if self.host_terminal_appearance == report {
            return false;
        }
        self.host_terminal_appearance = report;
        true
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenderTarget {
    pub(crate) client_id: ClientId,
    pub(crate) terminal_size: shepr_core::geometry::GridSize,
}

impl RenderTarget {
    /// The client's surface area. A pane surface reads nothing else from the
    /// target: the pixel extent it publishes is the pane's own.
    pub(crate) fn area(&self) -> shepr_core::geometry::Rect {
        self.terminal_size.rect()
    }
}

/// State returned when a client stops presenting a pane surface or leaves the
/// connection registry. Registry ownership and foreground arbitration are
/// settled before the headless server applies these effects to panes.
#[must_use = "settle held input, focus, geometry and foreground theme"]
pub(crate) struct ClientDeparture {
    pub(crate) foreground_changed: bool,
    pub(crate) held_inputs: Vec<(shepr_protocol::PublicPaneId, ClientShellHeldInput)>,
}

#[must_use = "apply the surface transition to the panes"]
pub(crate) enum ClientSurfaceChange {
    Activated { foreground_changed: bool },
    Deactivated(ClientDeparture),
    AlreadyInactive,
}

/// Pure client identity and ownership state for one headless server.
///
/// Connection accessors support the transport and rendering paths that need to
/// inspect a connection, while cross-connection decisions and ownership maps
/// live here and can be tested without a PTY.
///
/// Presentation (surface size, outer focus, location, input modes) lives on
/// each connection, and so does what the connection is owed (its render
/// state's settle point and surface debt); nothing here or in the
/// app mirrors one client's view as a session-wide one. The registry holds two
/// arbitrations between clients: which viewer each workspace remembers for PTY
/// sizing, and which presenting shell most recently recorded user activity
/// (the foreground client).
/// Connection or surface activation, outer focus gain, pane interaction, and
/// endpoint commands record activity; a surface resize only changes geometry.
/// The foreground client supplies the host theme panes are coloured with, the
/// one effect a pane has one of whichever client views it, and receives
/// clipboard writes from panes that no client views.
pub(crate) struct ClientRegistry {
    /// Ordered by id, so every walk of the connections is in id order without
    /// collecting or sorting.
    connections: BTreeMap<ClientId, ClientConnection>,
    foreground_client_id: Option<ClientId>,
    geometry_preferences: HashMap<WorkspaceId, ClientId>,
    next_activity_stamp: u64,
}

impl Default for ClientRegistry {
    fn default() -> Self {
        Self {
            connections: BTreeMap::new(),
            foreground_client_id: None,
            geometry_preferences: HashMap::new(),
            next_activity_stamp: 1,
        }
    }
}

impl<'a> IntoIterator for &'a ClientRegistry {
    type Item = (&'a ClientId, &'a ClientConnection);
    type IntoIter = std::collections::btree_map::Iter<'a, ClientId, ClientConnection>;

    fn into_iter(self) -> Self::IntoIter {
        self.connections.iter()
    }
}

impl<'a> IntoIterator for &'a mut ClientRegistry {
    type Item = (&'a ClientId, &'a mut ClientConnection);
    type IntoIter = std::collections::btree_map::IterMut<'a, ClientId, ClientConnection>;

    fn into_iter(self) -> Self::IntoIter {
        self.connections.iter_mut()
    }
}

impl Index<&ClientId> for ClientRegistry {
    type Output = ClientConnection;

    fn index(&self, client_id: &ClientId) -> &Self::Output {
        &self.connections[client_id]
    }
}

impl ClientRegistry {
    pub(crate) fn is_empty(&self) -> bool {
        self.connections.is_empty()
    }

    pub(crate) fn contains_key(&self, client_id: &ClientId) -> bool {
        self.connections.contains_key(client_id)
    }

    pub(crate) fn get(&self, client_id: &ClientId) -> Option<&ClientConnection> {
        self.connections.get(client_id)
    }

    pub(crate) fn get_mut(&mut self, client_id: &ClientId) -> Option<&mut ClientConnection> {
        self.connections.get_mut(client_id)
    }

    pub(crate) fn insert(
        &mut self,
        client_id: impl Into<ClientId>,
        client: ClientConnection,
    ) -> Option<ClientConnection> {
        self.connections.insert(client_id.into(), client)
    }

    pub(crate) fn keys(&self) -> std::collections::btree_map::Keys<'_, ClientId, ClientConnection> {
        self.connections.keys()
    }

    pub(crate) fn values(
        &self,
    ) -> std::collections::btree_map::Values<'_, ClientId, ClientConnection> {
        self.connections.values()
    }

    pub(crate) fn values_mut(
        &mut self,
    ) -> std::collections::btree_map::ValuesMut<'_, ClientId, ClientConnection> {
        self.connections.values_mut()
    }

    pub(crate) fn iter(&self) -> std::collections::btree_map::Iter<'_, ClientId, ClientConnection> {
        self.connections.iter()
    }

    /// Shells that currently present a pane surface. Keep the connection and
    /// activation checks here so geometry, visibility, focus, and foreground
    /// decisions agree about which clients count.
    pub(crate) fn presenting(&self) -> impl Iterator<Item = (&ClientId, &ClientConnection)> {
        self.connections
            .iter()
            .filter(|(_, client)| client.presents_surface())
    }

    pub(crate) fn is_presenting(&self, client_id: &ClientId) -> bool {
        self.get(client_id)
            .is_some_and(ClientConnection::presents_surface)
    }

    pub(crate) fn allocate_activity_stamp(&mut self) -> ActivityStamp {
        let stamp = self.next_activity_stamp;
        self.next_activity_stamp = self.next_activity_stamp.saturating_add(1);
        ActivityStamp(stamp)
    }

    pub(crate) fn foreground_client_id(&self) -> Option<ClientId> {
        self.foreground_client_id
    }

    pub(crate) fn latest_shell_client(&self) -> Option<ClientId> {
        self.presenting()
            .max_by_key(|(_, client)| client.last_activity)
            .map(|(&client_id, _)| client_id)
    }

    pub(crate) fn promote_to_foreground(&mut self, client_id: ClientId) -> bool {
        let stamp = self.allocate_activity_stamp();
        let Some(client) = self.connections.get_mut(&client_id) else {
            return false;
        };
        if !client.presents_surface() {
            return false;
        }
        client.last_activity = stamp;
        let changed = self.foreground_client_id != Some(client_id);
        self.foreground_client_id = Some(client_id);
        changed
    }

    /// Changes whether this shell presents a pane surface. Deactivation also
    /// relinquishes geometry and foreground ownership and returns the held
    /// input releases for the headless server to apply to the panes.
    pub(crate) fn set_surface_active(
        &mut self,
        client_id: ClientId,
        active: bool,
    ) -> Option<ClientSurfaceChange> {
        let client = self.connections.get_mut(&client_id)?;
        if active {
            client.shell_state_mut().surface_active = true;
            return Some(ClientSurfaceChange::Activated {
                foreground_changed: self.promote_to_foreground(client_id),
            });
        }
        if !client.shell_state().is_surface_active() {
            return Some(ClientSurfaceChange::AlreadyInactive);
        }
        client.shell_state_mut().surface_active = false;
        let held_inputs = client.drain_shell_held_inputs();
        Some(ClientSurfaceChange::Deactivated(
            self.departure(client_id, held_inputs),
        ))
    }

    fn departure(
        &mut self,
        client_id: ClientId,
        held_inputs: Vec<(shepr_protocol::PublicPaneId, ClientShellHeldInput)>,
    ) -> ClientDeparture {
        self.remove_geometry_preferences_for(client_id);
        let foreground_changed = if self.foreground_client_id == Some(client_id) {
            self.promote_latest_remaining()
        } else {
            false
        };
        ClientDeparture {
            foreground_changed,
            held_inputs,
        }
    }

    pub(crate) fn promote_latest_remaining(&mut self) -> bool {
        let next = self.latest_shell_client();
        let changed = next != self.foreground_client_id;
        self.foreground_client_id = next;
        changed
    }

    pub(crate) fn app_client_count(&self) -> usize {
        self.presenting().count()
    }

    pub(crate) fn remove_client(&mut self, client_id: ClientId) -> Option<ClientDeparture> {
        let mut removed = self.connections.remove(&client_id)?;
        // The reader thread holds a control sender on the same queue, so
        // dropping the outbox cannot by itself end the transport lifetime.
        removed.outbox.close();
        let held_inputs = removed.drain_shell_held_inputs();
        Some(self.departure(client_id, held_inputs))
    }

    pub(crate) fn clear(&mut self) {
        // The terminal flush owns shutdown now. A reader can still hold a
        // control sender, so the writer exits on the barrier even then.
        self.connections.clear();
        self.foreground_client_id = None;
        self.geometry_preferences.clear();
    }

    pub(crate) fn geometry_preference(&self, workspace_id: &WorkspaceId) -> Option<ClientId> {
        self.geometry_preferences.get(workspace_id).copied()
    }

    /// Remember only a presenting viewer. Navigation can leave the preference
    /// behind, so workspace_geometry_source checks it again on every read.
    /// A sole presenter can size a hidden workspace without claiming it.
    pub(crate) fn prefer_geometry_viewer(
        &mut self,
        workspace_id: WorkspaceId,
        client_id: ClientId,
    ) -> bool {
        if !self.get(&client_id).is_some_and(|client| {
            client.presents_surface()
                && client.shell_state().location.focused_workspace_id() == Some(&workspace_id)
        }) {
            return false;
        }
        self.geometry_preferences.insert(workspace_id, client_id) != Some(client_id)
    }

    pub(crate) fn retain_geometry_preferences(
        &mut self,
        mut keep: impl FnMut(&WorkspaceId, ClientId) -> bool,
    ) {
        self.geometry_preferences
            .retain(|workspace_id, client_id| keep(workspace_id, *client_id));
    }

    fn remove_geometry_preferences_for(&mut self, client_id: ClientId) {
        self.geometry_preferences
            .retain(|_, preferred| *preferred != client_id);
    }
}

/// A held press identity within one target pane, keyed by what the client
/// reports: the key code (a Linux terminal reports no physical key identity)
/// or the mouse button.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ClientShellPressId {
    Key(ClientKeyCode),
    Mouse(ClientMouseButton),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShellRelease {
    Key(ClientKeyCode, shepr_protocol::WireModifiers, Option<char>),
    Mouse(
        ClientMouseButton,
        shepr_protocol::ClientMousePosition,
        shepr_protocol::WireModifiers,
    ),
}

impl ShellRelease {
    pub(super) fn event(self) -> ClientPaneInputEvent {
        match self {
            Self::Key(code, modifiers, shifted_codepoint) => ClientPaneInputEvent::Key {
                code,
                modifiers,
                kind: ClientKeyKind::Release,
                shifted_codepoint,
                generated_text: None,
            },
            Self::Mouse(button, position, modifiers) => ClientPaneInputEvent::Mouse {
                kind: ClientMouseKind::Up(button),
                position,
                modifiers,
                lines: 1,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientShellHeldInput {
    pub(crate) generation: shepr_mux::events::RuntimeGeneration,
    pub(crate) release: ShellRelease,
    /// When it was pressed, in the connection's press order.
    pub(crate) pressed: u64,
}

enum PressPhase {
    Down(ShellRelease),
    Drag(ShellRelease),
    Up,
}

/// Where `event` stands in a press, `None` when it is part of none. Text a
/// press committed makes no difference: a host that attaches it also reports
/// the release, and a pane program that asked for releases is owed this one
/// like any other.
fn press_phase(event: &ClientPaneInputEvent) -> Option<(ClientShellPressId, PressPhase)> {
    match event {
        ClientPaneInputEvent::Key {
            code,
            kind,
            modifiers,
            shifted_codepoint,
            generated_text: _,
        } => {
            let phase = match kind {
                ClientKeyKind::Press => PressPhase::Down(ShellRelease::Key(
                    code.clone(),
                    *modifiers,
                    *shifted_codepoint,
                )),
                ClientKeyKind::Release => PressPhase::Up,
                ClientKeyKind::Repeat => return None,
            };
            Some((ClientShellPressId::Key(code.clone()), phase))
        }
        ClientPaneInputEvent::Mouse {
            kind,
            position,
            modifiers,
            ..
        } => {
            let (button, phase) = match kind {
                ClientMouseKind::Down(button) => (
                    *button,
                    PressPhase::Down(ShellRelease::Mouse(*button, *position, *modifiers)),
                ),
                ClientMouseKind::Drag(button) => (
                    *button,
                    PressPhase::Drag(ShellRelease::Mouse(*button, *position, *modifiers)),
                ),
                ClientMouseKind::Up(button) => (*button, PressPhase::Up),
                _ => return None,
            };
            Some((ClientShellPressId::Mouse(button), phase))
        }
        _ => None,
    }
}

pub(super) fn releases_press(event: &ClientPaneInputEvent) -> bool {
    matches!(press_phase(event), Some((_, PressPhase::Up)))
}

/// Which workspace one client views, with the index that workspace last had
/// and a generation that moves whenever the viewed workspace changes.
///
/// The remembered index is what a client whose workspace vanishes lands by:
/// the workspace now at that index, clamped. It is refreshed on every order
/// change and navigation without moving the generation, since the client still
/// views the same workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ClientShellLocation {
    focused_workspace_id: Option<WorkspaceId>,
    index: usize,
    generation: ClientShellLocationGeneration,
}

/// The session's workspaces in order, and where a client with no location
/// starts, for settling every client's location after they changed.
pub(crate) struct ClientShellTopology {
    pub(crate) workspace_ids: Vec<WorkspaceId>,
    /// The index of the bookmarked workspace, if it is a workspace.
    pub(crate) bookmark_index: Option<usize>,
}

impl ClientShellLocation {
    /// A new client's starting location: the workspace at `start` (the
    /// session's bookmark), if any. Initialising counts as a change.
    pub(crate) fn initial(start: Option<(WorkspaceId, usize)>) -> Self {
        let mut location = Self::default();
        location.set(start);
        location
    }

    /// The generation of the viewed workspace: it moves on every change of
    /// which workspace this is, and only then.
    pub(crate) fn generation(&self) -> ClientShellLocationGeneration {
        self.generation
    }

    pub(crate) fn focused_workspace_id(&self) -> Option<&WorkspaceId> {
        self.focused_workspace_id.as_ref()
    }

    /// Moves to `workspace_id`, now at `index`. Returns whether the viewed
    /// workspace changed (the generation moved); navigating to the workspace
    /// already viewed only refreshes its index.
    pub(crate) fn navigate(&mut self, workspace_id: WorkspaceId, index: usize) -> bool {
        self.set(Some((workspace_id, index)))
    }

    fn set(&mut self, workspace: Option<(WorkspaceId, usize)>) -> bool {
        let (id, index) = match workspace {
            Some((id, index)) => (Some(id), index),
            None => (None, 0),
        };
        let changed = self.focused_workspace_id != id;
        self.focused_workspace_id = id;
        self.index = index;
        if changed {
            self.generation = self.generation.next();
        }
        changed
    }

    /// Settles this location against the workspaces after they changed.
    /// Returns whether the viewed workspace changed.
    ///
    /// A workspace that is still there stays viewed, and only its index is
    /// refreshed. One that vanished is replaced by the workspace now at its
    /// remembered index, clamped to the last one, or by nothing when none is
    /// left. A client viewing nothing while workspaces exist starts on the
    /// bookmark, else on the first workspace.
    pub(crate) fn reconcile(&mut self, topology: &ClientShellTopology) -> bool {
        let landed = match &self.focused_workspace_id {
            Some(id) => match topology
                .workspace_ids
                .iter()
                .position(|candidate| candidate == id)
            {
                Some(index) => Some(index),
                None => topology
                    .workspace_ids
                    .len()
                    .checked_sub(1)
                    .map(|last| self.index.min(last)),
            },
            None => topology
                .bookmark_index
                .or_else(|| (!topology.workspace_ids.is_empty()).then_some(0)),
        };
        self.set(landed.map(|index| (topology.workspace_ids[index], index)))
    }
}

/// A connected client tracked by the server.
pub(crate) struct ClientConnection {
    /// Shell state of this connection; every client is a shell.
    pub(crate) shell: ClientShellState,
    /// The client's terminal size after clamping.
    pub(crate) terminal_size: shepr_core::geometry::GridSize,
    /// The host cell this client last reported: its pixel mode is
    /// `host_cell.is_exact()`.
    pub(crate) host_cell: shepr_core::geometry::HostCell,
    /// Monotonic activity stamp used to choose the fallback foreground client.
    pub(crate) last_activity: ActivityStamp,
    /// Render baseline for the negotiated client encoding, with the typed
    /// identities of its panes.
    pub(crate) render_state: ClientRenderState,
    /// Whether the client has been told that its current surface is too large
    /// to send even in parts (past `MAX_MESSAGE_SIZE`). Set on the first
    /// oversized surface, cleared once a surface goes out, so a client whose
    /// surfaces keep failing is warned once rather than per render.
    pub(crate) oversized_surface_reported: bool,
    /// Outgoing messages, held replies and presentation state for this connection.
    pub(crate) outbox: ClientOutbox,
}

impl ClientConnection {
    pub(crate) fn with_shell(
        shell: ClientShellState,
        terminal_size: shepr_core::geometry::GridSize,
        host_cell: shepr_core::geometry::HostCell,
        last_activity: ActivityStamp,
        outbox: ClientOutbox,
    ) -> Self {
        Self {
            shell,
            terminal_size,
            host_cell,
            last_activity,
            render_state: ClientRenderState::new(),
            oversized_surface_reported: false,
            outbox,
        }
    }

    pub(crate) fn shell_state(&self) -> &ClientShellState {
        &self.shell
    }

    pub(crate) fn shell_state_mut(&mut self) -> &mut ClientShellState {
        &mut self.shell
    }

    pub(crate) fn request_repaint(&mut self) {
        self.render_state.request_repaint();
    }

    pub(crate) fn request_recompute(&mut self) {
        self.render_state.request_recompute();
    }

    pub(super) fn retain_live_presses(
        &mut self,
        live: impl Fn(&shepr_protocol::PublicPaneId, shepr_mux::events::RuntimeGeneration) -> bool,
    ) {
        self.shell
            .held_inputs
            .retain(|(target, _), held| live(target, held.generation));
    }

    /// Sends one event and keeps the release it owes. A refused send leaves
    /// the previous obligation (including the last admitted drag position)
    /// intact.
    ///
    /// A full record never refuses a press: the terminal that filled it by
    /// losing releases could then type nothing more. The oldest entry goes
    /// instead, as the one whose release is most surely lost. Accepted: were
    /// it still held after all, its pane would not hear it go up.
    pub(super) fn route_shell_input(
        &mut self,
        target: shepr_protocol::PublicPaneId,
        generation: shepr_mux::events::RuntimeGeneration,
        visible: bool,
        event: &ClientPaneInputEvent,
        send: impl FnOnce() -> Result<Admission, PaneInputError>,
    ) -> Result<(), PaneInputError> {
        let Some((id, phase)) = press_phase(event) else {
            if visible {
                send()?;
            }
            return Ok(());
        };
        let held = &mut self.shell.held_inputs;
        let key = (target, id);
        let matched = held
            .get(&key)
            .filter(|press| press.generation == generation)
            .map(|press| press.pressed);
        if matches!(phase, PressPhase::Up) {
            if matched.is_some() {
                // An up with no encoding finishes the gesture locally. A
                // queue error propagates before the obligation is removed.
                send()?;
                held.remove(&key);
            }
            return Ok(());
        }
        if !visible {
            return Ok(());
        }
        let owed = match phase {
            PressPhase::Down(release) => {
                let pressed = self.shell.next_press;
                self.shell.next_press += 1;
                Some((release, pressed))
            }
            PressPhase::Drag(release) => matched.map(|pressed| (release, pressed)),
            PressPhase::Up => None,
        };
        if send()? == Admission::Sent
            && let Some((release, pressed)) = owed
        {
            if held.len() >= crate::limits::MAX_HELD_INPUTS
                && !held.contains_key(&key)
                && let Some(oldest) = held
                    .iter()
                    .min_by_key(|(_, press)| press.pressed)
                    .map(|(key, _)| key.clone())
            {
                held.remove(&oldest);
            }
            held.insert(
                key,
                ClientShellHeldInput {
                    generation,
                    release,
                    pressed,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn drain_shell_held_inputs(
        &mut self,
    ) -> Vec<(shepr_protocol::PublicPaneId, ClientShellHeldInput)> {
        self.shell
            .held_inputs
            .drain()
            .map(|((target, _), held)| (target, held))
            .collect()
    }

    pub(crate) fn update_host_theme(
        &mut self,
        update: &shepr_protocol::ClientHostThemeUpdate,
    ) -> bool {
        self.shell_state_mut().update_host_theme(update)
    }

    pub(crate) fn is_active_shell_client(&self) -> bool {
        self.shell_state().is_surface_active()
    }

    pub(crate) fn presents_surface(&self) -> bool {
        self.is_active_shell_client()
    }
}

/// Every connected shell, including inactive shells that still receive
/// control projections. Pane surfaces are sent only to the registry's
/// presenting subset. In ascending client id order, which the registry's own
/// order gives: nothing is collected or sorted.
pub(crate) fn render_targets(clients: &ClientRegistry) -> impl Iterator<Item = RenderTarget> + '_ {
    clients.iter().map(|(&client_id, client)| RenderTarget {
        client_id,
        terminal_size: client.terminal_size,
    })
}

#[cfg(test)]
impl From<u64> for ActivityStamp {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

#[cfg(test)]
impl From<i32> for ActivityStamp {
    fn from(value: i32) -> Self {
        Self(u64::try_from(value).expect("test activity stamp must be nonnegative"))
    }
}

#[cfg(test)]
impl From<u64> for ClientId {
    fn from(value: u64) -> Self {
        Self::test_new(value)
    }
}

#[cfg(test)]
impl From<i32> for ClientId {
    fn from(value: i32) -> Self {
        Self::test_new(u64::try_from(value).expect("test client id must be nonnegative"))
    }
}

#[cfg(test)]
impl PartialEq<u64> for ClientId {
    fn eq(&self, other: &u64) -> bool {
        self.0 == *other
    }
}

#[cfg(test)]
impl PartialEq<i32> for ClientId {
    fn eq(&self, other: &i32) -> bool {
        u64::try_from(*other).is_ok_and(|other| self.0 == other)
    }
}

#[cfg(test)]
impl ClientId {
    pub(crate) fn test_new(value: u64) -> Self {
        Self(value)
    }
}

#[cfg(test)]
impl ClientRegistry {
    /// Sets the foreground client without recording activity, as a fixture
    /// that has not been through the activity paths needs.
    pub(crate) fn set_foreground_client_id(&mut self, client_id: Option<ClientId>) {
        self.foreground_client_id = client_id;
    }
}

#[cfg(test)]
impl ClientShellLocation {
    /// The index the viewed workspace had when last seen.
    pub(crate) fn index(&self) -> usize {
        self.index
    }
}

#[cfg(test)]
impl ClientConnection {
    pub(crate) fn new(
        terminal_size: (u16, u16),
        host_cell: shepr_core::geometry::HostCell,
        last_activity: impl Into<ActivityStamp>,
        outbox: ClientOutbox,
    ) -> Self {
        Self::with_shell(
            ClientShellState::with_surface_active(true),
            shepr_core::geometry::GridSize::clamped(terminal_size.0, terminal_size.1),
            host_cell,
            last_activity.into(),
            outbox,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell_client() -> ClientConnection {
        ClientConnection::new(
            (80, 24),
            shepr_core::geometry::HostCell::Unknown,
            1,
            crate::server::outbox::ClientOutbox::detached(),
        )
    }

    #[test]
    fn registry_owns_foreground_and_geometry_arbitration() {
        let mut registry = ClientRegistry::default();
        let ids = ClientIdAllocator::default();
        let first_id = ids.allocate();
        let second_id = ids.allocate();
        assert_eq!(
            (first_id, second_id),
            (ClientId::test_new(1), ClientId::test_new(2))
        );
        let (first_outbox, _first_control, _first_render) = ClientOutbox::test_pair();
        let first = ClientConnection::with_shell(
            ClientShellState::with_surface_active(true),
            shepr_core::geometry::GridSize::clamped(80, 24),
            shepr_core::geometry::HostCell::Unknown,
            registry.allocate_activity_stamp(),
            first_outbox,
        );
        // A shell whose surface is not active never becomes the foreground.
        let second = ClientConnection::with_shell(
            ClientShellState::default(),
            shepr_core::geometry::GridSize::clamped(80, 24),
            shepr_core::geometry::HostCell::Unknown,
            registry.allocate_activity_stamp(),
            crate::server::outbox::ClientOutbox::detached(),
        );
        registry.insert(first_id, first);
        registry.insert(second_id, second);

        assert!(registry.promote_to_foreground(first_id));
        assert_eq!(registry.foreground_client_id(), Some(first_id));
        assert!(!registry.promote_to_foreground(second_id));
        let workspace_id: WorkspaceId = shepr_test_fixtures::id("w1");
        assert!(!registry.prefer_geometry_viewer(workspace_id, first_id));
        registry
            .get_mut(&first_id)
            .expect("foreground")
            .shell_state_mut()
            .location
            .navigate(workspace_id, 0);
        assert!(registry.prefer_geometry_viewer(workspace_id, first_id));
        assert!(!registry.prefer_geometry_viewer(workspace_id, first_id));
        assert_eq!(registry.geometry_preference(&workspace_id), Some(first_id));

        let pane = shepr_protocol::PublicPaneId::new(
            &workspace_id,
            shepr_protocol::PanePublicNumber::new(1).expect("nonzero"),
        );
        track(
            registry.get_mut(&first_id).expect("foreground"),
            &pane,
            shepr_mux::events::RuntimeGeneration::alloc(),
            &[ClientPaneInputEvent::Mouse {
                kind: ClientMouseKind::Down(shepr_protocol::ClientMouseButton::Left),
                position: shepr_protocol::ClientMousePosition::Cell { column: 2, row: 1 },
                modifiers: shepr_protocol::WireModifiers::NONE,
                lines: 1,
            }],
        );
        let Some(ClientSurfaceChange::Deactivated(departure)) =
            registry.set_surface_active(first_id, false)
        else {
            panic!("expected a foreground departure");
        };
        assert!(departure.foreground_changed);
        assert_eq!(departure.held_inputs.len(), 1);
        assert_eq!(departure.held_inputs[0].0, pane);
        assert!(!registry.prefer_geometry_viewer(workspace_id, first_id));
        assert_eq!(registry.geometry_preference(&workspace_id), None);
        assert!(!registry.promote_latest_remaining());
        assert_eq!(registry.foreground_client_id(), None);
        assert!(matches!(
            registry.remove_client(first_id),
            Some(ClientDeparture {
                foreground_changed: false,
                ..
            })
        ));
        assert!(matches!(
            registry.remove_client(second_id),
            Some(ClientDeparture {
                foreground_changed: false,
                ..
            })
        ));
    }

    #[test]
    fn render_targets_iterate_in_client_id_order() {
        let mut registry = ClientRegistry::default();
        for id in [5, 2, 9, 1, 7] {
            registry.insert(ClientId::test_new(id), shell_client());
        }
        let ids = render_targets(&registry)
            .map(|target| target.client_id)
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [1, 2, 5, 7, 9].map(ClientId::test_new),
            "targets come in id order whatever the insertion order"
        );
        assert_eq!(
            registry.keys().copied().collect::<Vec<_>>(),
            ids,
            "every walk of the registry is in id order"
        );
    }

    #[test]
    fn removing_a_client_closes_transport_handles_still_cloned_by_its_reader() {
        let mut registry = ClientRegistry::default();
        let ids = ClientIdAllocator::default();
        let client_id = ids.allocate();
        let (writer, control_rx, render_rx) = ClientOutbox::test_pair();
        let reader_control = writer.control_sender();
        registry.insert(
            client_id,
            ClientConnection::new((80, 24), shepr_core::geometry::HostCell::Unknown, 1, writer),
        );

        assert!(matches!(
            registry.remove_client(client_id),
            Some(ClientDeparture { .. })
        ));
        assert_eq!(
            reader_control.send(&shepr_protocol::ServerMessage::HealthPong),
            crate::server::outbox::Delivery::Closed
        );
        drop(reader_control);
        assert!(matches!(
            control_rx.recv_timeout(std::time::Duration::from_secs(1)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
        assert!(matches!(
            render_rx.recv_timeout(std::time::Duration::from_secs(1)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    fn track(
        client: &mut ClientConnection,
        target: &shepr_protocol::PublicPaneId,
        generation: shepr_mux::events::RuntimeGeneration,
        events: &[ClientPaneInputEvent],
    ) {
        for event in events {
            client
                .route_shell_input(*target, generation, true, event, || Ok(Admission::Sent))
                .expect("accepted");
        }
    }

    #[test]
    fn rejected_down_and_up_leave_obligations_intact() {
        let mut client = shell_client();
        let target = shepr_protocol::PublicPaneId::new(
            &crate::test_support::test_workspace_id("w1"),
            shepr_protocol::PanePublicNumber::new(1).expect("nonzero"),
        );
        let generation = shepr_mux::events::RuntimeGeneration::alloc();
        let key = |kind| ClientPaneInputEvent::Key {
            code: ClientKeyCode::Enter,
            modifiers: shepr_protocol::WireModifiers::NONE,
            kind,
            shifted_codepoint: None,
            generated_text: None,
        };
        let refused = || {
            Err(PaneInputError::Backpressure(
                super::super::pane_input::InputKind::Key,
            ))
        };
        let down = key(ClientKeyKind::Press);
        let up = key(ClientKeyKind::Release);
        assert!(
            client
                .route_shell_input(target, generation, true, &down, refused)
                .is_err()
        );
        assert!(client.shell.held_inputs.is_empty());
        track(&mut client, &target, generation, &[down]);
        assert!(
            client
                .route_shell_input(target, generation, false, &up, refused)
                .is_err()
        );
        assert_eq!(client.shell.held_inputs.len(), 1);
        let replacement = shepr_mux::events::RuntimeGeneration::alloc();
        client
            .route_shell_input(target, replacement, false, &up, || panic!("wrong runtime"))
            .expect("stale up");
        client
            .route_shell_input(target, generation, false, &up, || Ok(Admission::Sent))
            .expect("late up");
        assert!(client.shell.held_inputs.is_empty());
    }

    #[test]
    fn a_full_press_record_takes_new_presses_and_forgets_the_oldest() {
        let mut client = shell_client();
        let generation = shepr_mux::events::RuntimeGeneration::alloc();
        for number in 1..=crate::limits::MAX_HELD_INPUTS + 1 {
            let target = shepr_protocol::PublicPaneId::new(
                &crate::test_support::test_workspace_id("w1"),
                shepr_protocol::PanePublicNumber::new(number).expect("nonzero"),
            );
            let down = ClientPaneInputEvent::Key {
                code: ClientKeyCode::Enter,
                modifiers: shepr_protocol::WireModifiers::NONE,
                kind: ClientKeyKind::Press,
                shifted_codepoint: None,
                generated_text: None,
            };
            track(&mut client, &target, generation, &[down]);
        }
        let held = &client.shell.held_inputs;
        assert_eq!(held.len(), crate::limits::MAX_HELD_INPUTS);
        assert!(!held.keys().any(|(target, _)| target.to_string() == "w1:p1"));
        assert!(held.keys().any(|(target, _)| target.to_string() == "w1:p2"));
        client.retain_live_presses(|_, _| false);
        assert!(client.drain_shell_held_inputs().is_empty());
    }

    #[test]
    fn a_press_that_committed_text_is_held_until_its_release() {
        let mut client = shell_client();
        let target = shepr_protocol::PublicPaneId::new(
            &crate::test_support::test_workspace_id("w1"),
            shepr_protocol::PanePublicNumber::new(1).expect("nonzero literal"),
        );
        let generation = shepr_mux::events::RuntimeGeneration::alloc();
        let key = |kind, text: Option<&str>| ClientPaneInputEvent::Key {
            code: shepr_protocol::ClientKeyCode::Char('x'),
            modifiers: shepr_protocol::WireModifiers::NONE,
            kind,
            shifted_codepoint: None,
            generated_text: text.map(str::to_owned),
        };
        let down = key(ClientKeyKind::Press, Some("x"));
        let up = key(ClientKeyKind::Release, None);
        track(&mut client, &target, generation, &[down]);
        let mut sent = false;
        client
            .route_shell_input(target, generation, true, &up, || {
                sent = true;
                Ok(Admission::Sent)
            })
            .expect("release");
        assert!(sent, "the program is told that the key went up");
        assert!(client.drain_shell_held_inputs().is_empty());
    }

    #[test]
    fn held_key_presses_are_released_once_per_key_code() {
        let mut client = shell_client();
        let key = |code, kind| ClientPaneInputEvent::Key {
            code,
            modifiers: shepr_protocol::WireModifiers::SHIFT,
            kind,
            shifted_codepoint: None,
            generated_text: None,
        };
        track(
            &mut client,
            &shepr_protocol::PublicPaneId::new(
                &crate::test_support::test_workspace_id("w1"),
                shepr_protocol::PanePublicNumber::new(1).expect("nonzero literal"),
            ),
            shepr_mux::events::RuntimeGeneration::alloc(),
            &[
                key(shepr_protocol::ClientKeyCode::Enter, ClientKeyKind::Press),
                key(shepr_protocol::ClientKeyCode::Enter, ClientKeyKind::Press),
                key(shepr_protocol::ClientKeyCode::Esc, ClientKeyKind::Press),
                key(shepr_protocol::ClientKeyCode::Esc, ClientKeyKind::Release),
            ],
        );

        let held = client.drain_shell_held_inputs();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].0.to_string(), "w1:p1");
        assert_eq!(
            held[0].1.release.clone().event(),
            key(shepr_protocol::ClientKeyCode::Enter, ClientKeyKind::Release)
        );
    }

    fn workspace_ids(numbers: &[usize]) -> Vec<WorkspaceId> {
        numbers
            .iter()
            .map(|&number| WorkspaceId::from_number(number).expect("nonzero number"))
            .collect()
    }

    fn topology(ids: &[WorkspaceId], bookmark: Option<usize>) -> ClientShellTopology {
        ClientShellTopology {
            workspace_ids: ids.to_vec(),
            bookmark_index: bookmark,
        }
    }

    #[test]
    fn a_location_moves_its_generation_only_when_the_viewed_workspace_changes() {
        let ids = workspace_ids(&[1, 2, 3]);
        let mut location = ClientShellLocation::initial(Some((ids[0], 0)));
        assert_eq!(
            location.generation(),
            ClientShellLocationGeneration(1),
            "initialising is a change"
        );

        // The same workspace at a new index (a reorder) refreshes the index
        // and leaves the projection valid.
        assert!(!location.navigate(ids[0], 2));
        assert_eq!(location.index(), 2);
        assert_eq!(location.generation(), ClientShellLocationGeneration(1));

        assert!(location.navigate(ids[1], 1));
        assert_eq!(location.generation(), ClientShellLocationGeneration(2));
    }

    #[test]
    fn a_vanished_workspace_lands_on_the_one_now_at_its_remembered_index() {
        let ids = workspace_ids(&[1, 2, 3, 4]);
        let mut location = ClientShellLocation::initial(Some((ids[1], 1)));

        // The workspace at index 1 closed: the next one slides into its slot.
        let after_close = [ids[0], ids[2], ids[3]];
        assert!(location.reconcile(&topology(&after_close, Some(0))));
        assert_eq!(location.focused_workspace_id.as_ref(), Some(&ids[2]));
        assert_eq!(location.index(), 1);

        // A survivor keeps its workspace when others move around it.
        let reordered = [ids[3], ids[2], ids[0]];
        assert!(!location.reconcile(&topology(&reordered, Some(0))));
        assert_eq!(location.focused_workspace_id.as_ref(), Some(&ids[2]));
        assert_eq!(location.index(), 1);

        // Past the end it clamps to the last workspace.
        let mut at_end = ClientShellLocation::initial(Some((ids[3], 3)));
        let shrunk = [ids[0], ids[1]];
        assert!(at_end.reconcile(&topology(&shrunk, None)));
        assert_eq!(at_end.focused_workspace_id.as_ref(), Some(&ids[1]));

        // With nothing left it views nothing.
        assert!(at_end.reconcile(&topology(&[], None)));
        assert_eq!(at_end.focused_workspace_id, None);
    }

    #[test]
    fn a_client_viewing_nothing_starts_on_the_bookmark_else_the_first_workspace() {
        let ids = workspace_ids(&[1, 2]);

        let mut bookmarked = ClientShellLocation::default();
        assert!(bookmarked.reconcile(&topology(&ids, Some(1))));
        assert_eq!(bookmarked.focused_workspace_id.as_ref(), Some(&ids[1]));

        let mut first = ClientShellLocation::default();
        assert!(first.reconcile(&topology(&ids, None)));
        assert_eq!(first.focused_workspace_id.as_ref(), Some(&ids[0]));

        let mut empty = ClientShellLocation::default();
        assert!(!empty.reconcile(&topology(&[], None)));
        assert_eq!(empty.generation(), ClientShellLocationGeneration(0));
    }
}
