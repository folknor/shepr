//! Per-client views on the one session.
//!
//! Every connection keeps its own presentation: its location (the focused
//! workspace), its surface size, its outer-terminal focus. Nothing here
//! projects one client's view into `AppState`. What the session has one of is
//! decided from all the views together:
//!
//! - Pane PTY geometry follows the PTY size rule (`workspace_geometry_source`),
//!   applied workspace by workspace, with the area recorded on the session so
//!   spawn sizing and API geometry read the size the panes actually have.
//! - Pane focus reporting follows the focused viewers (`sync_pane_focus`): a
//!   pane holds terminal focus while some client whose outer terminal is
//!   focused views it as its workspace's focused pane.
//!
//! These stay `HeadlessServer` methods rather than a client-view component:
//! the size rule itself is a free function over `ClientRegistry`, but applying
//! it resizes PTYs and sends pane focus reports through `App`.
//!
//! Keep preference changes separate from resize results. Two viewers can
//! present identical sizes, and a pending resize can finish without a change
//! of viewer. The source query also runs before a screen flip is safe to
//! apply, so asking who would size a workspace must never claim it.

use super::*;
use crate::app::{DefaultWorkspace, PaneResizeTiming, SpawnGeometry};
use crate::server::ClientId;
use crate::server::clients::{ClientShellLocation, ClientShellTopology};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ShellFocusTarget {
    pub(super) workspace_id: shepr_protocol::WorkspaceId,
    pub(super) pane_id: shepr_core::layout::PaneId,
}

/// A live workspace selected by a client location.
pub(super) struct ViewedWorkspace<'a> {
    pub(super) workspace: &'a shepr_mux::workspace::Workspace,
    /// The workspace's position in the session, as of this resolution.
    index: usize,
}

impl<'a> ViewedWorkspace<'a> {
    pub(super) fn resolve(app: &'a app::App, id: &shepr_protocol::WorkspaceId) -> Option<Self> {
        let workspaces = app.state().workspaces();
        let index = workspaces.position(id)?;
        Some(Self {
            workspace: workspaces.as_slice().get(index)?,
            index,
        })
    }

    /// The view `target` names, if it is still current: the workspace at its
    /// position must still have its id. O(1), for a target resolved earlier in
    /// the same pass.
    pub(super) fn at(app: &'a app::App, target: crate::ui::SurfaceTarget) -> Option<Self> {
        Some(Self {
            workspace: target.workspace(app.state())?,
            index: target.index,
        })
    }

    /// This view as the target the render path carries.
    pub(super) fn target(&self) -> crate::ui::SurfaceTarget {
        crate::ui::SurfaceTarget {
            index: self.index,
            id: self.workspace.id(),
        }
    }

    pub(super) fn for_location(app: &'a app::App, location: &ClientShellLocation) -> Option<Self> {
        Self::resolve(app, location.focused_workspace_id()?)
    }
}

/// Why a client can take ownership of its viewed workspace's geometry.
#[derive(Clone, Copy)]
pub(super) enum GeometryClaimReason {
    Connect,
    Activate,
    Focus,
    Interaction,
    Command {
        claims: bool,
        topology: bool,
        navigated: bool,
        /// The command can be one step of a drag (a split ratio or pane
        /// resize), so the panes it resizes follow once it settles.
        gesture_step: bool,
    },
}

/// Which surface a workspace's PTY geometry comes from
/// (`workspace_geometry_source`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GeometrySource {
    Client(ClientId),
    Headless,
}

/// The PTY size rule; every geometry path goes through it. A pane has one
/// PTY size, so when clients disagree one of them sets it:
///
/// - With exactly one client presenting surfaces, every workspace is sized for
///   it, viewed or not, so switching workspaces never resizes a pane.
/// - Otherwise a workspace is sized for a current viewer. Its preferred
///   client wins while it still views that workspace. Otherwise the
///   lowest-id outer-focused viewer wins, then the lowest-id current viewer.
///   With several clients presenting and no viewer, the workspace keeps its
///   size: `None`.
/// - With clients attached but none presenting a surface here (each presents
///   another machine), every workspace keeps its size: `None`. Shrinking it
///   to the headless size would rewrap every full-width line its panes drew
///   while the client looks elsewhere.
/// - With no client attached, every workspace is sized for the configured
///   headless size.
fn workspace_geometry_source(
    clients: &crate::server::clients::ClientRegistry,
    workspace_id: &shepr_protocol::WorkspaceId,
) -> Option<GeometrySource> {
    let preference = clients.geometry_preference(workspace_id);
    let mut sole_presenter = None;
    let mut has_multiple_presenters = false;
    let mut lowest_viewer = None;
    let mut lowest_focused_viewer = None;
    let mut current_controller = None;
    for (&client_id, client) in clients.presenting() {
        if sole_presenter.is_some() {
            has_multiple_presenters = true;
        } else {
            sole_presenter = Some(client_id);
        }
        if client.shell_state().location.focused_workspace_id() == Some(workspace_id) {
            if lowest_viewer.is_none_or(|viewer| client_id < viewer) {
                lowest_viewer = Some(client_id);
            }
            if client.shell_state().outer_terminal_focus.is_focused()
                && lowest_focused_viewer.is_none_or(|viewer| client_id < viewer)
            {
                lowest_focused_viewer = Some(client_id);
            }
            if preference == Some(client_id) {
                // A remembered choice has effect only while its client is a
                // current viewer; navigation can make it stale before any
                // geometry settlement runs.
                current_controller = Some(client_id);
            }
        }
    }
    if !has_multiple_presenters {
        if let Some(sole) = sole_presenter {
            return Some(GeometrySource::Client(sole));
        }
        return clients.is_empty().then_some(GeometrySource::Headless);
    }
    if let Some(controller) = current_controller {
        return Some(GeometrySource::Client(controller));
    }
    if let Some(viewer) = lowest_focused_viewer.or(lowest_viewer) {
        return Some(GeometrySource::Client(viewer));
    }
    None
}

impl HeadlessServer {
    /// The workspace `client_id` views: what its own location names, if that
    /// is still a workspace. A client with no workspace views none; nothing
    /// falls back to the session's bookmark.
    pub(super) fn shell_target_for_client(
        &self,
        client_id: ClientId,
    ) -> Option<shepr_protocol::WorkspaceId> {
        self.viewed_workspace_for_client(client_id)
            .map(|view| view.workspace.id())
    }

    pub(super) fn viewed_workspace_for_client(
        &self,
        client_id: ClientId,
    ) -> Option<ViewedWorkspace<'_>> {
        ViewedWorkspace::for_location(
            &self.app,
            &self.clients.get(&client_id)?.shell_state().location,
        )
    }

    /// The location a client that just connected starts at: the session's
    /// bookmark.
    pub(super) fn initial_client_location(&self) -> ClientShellLocation {
        let state = self.app.state();
        ClientShellLocation::initial(state.workspaces().bookmark().zip(state.bookmark_index()))
    }

    fn client_shell_topology(&self) -> ClientShellTopology {
        ClientShellTopology {
            workspace_ids: self.workspace_order(),
            bookmark_index: self.app.state().bookmark_index(),
        }
    }

    /// The session's workspaces in order.
    pub(super) fn workspace_order(&self) -> Vec<shepr_protocol::WorkspaceId> {
        self.app
            .state()
            .workspaces()
            .iter()
            .map(shepr_mux::workspace::Workspace::id)
            .collect()
    }

    /// Brings every client location and geometry preference in line with the
    /// session's workspaces after they changed (the bookmark and the recorded
    /// workspace geometry are repaired by the workspace set itself).
    /// Remembered indices are refreshed on every call, so an order change is
    /// followed by one. Returns whether some client now views another
    /// workspace, which needs a render.
    pub(super) fn reconcile_client_shell_locations(&mut self) -> bool {
        let topology = self.client_shell_topology();
        let live_workspaces = topology
            .workspace_ids
            .iter()
            .collect::<HashSet<&shepr_protocol::WorkspaceId>>();
        let live_clients = self.clients.keys().copied().collect::<HashSet<_>>();
        self.clients
            .retain_geometry_preferences(|workspace_id, client_id| {
                live_workspaces.contains(workspace_id) && live_clients.contains(&client_id)
            });
        let mut changed = false;
        for client in self.clients.values_mut() {
            client.retain_live_presses(|target, generation| {
                self.app
                    .state()
                    .resolve_pane(target)
                    .and_then(|pane| self.app.pane_runtime(pane.id()))
                    .is_some_and(|runtime| runtime.generation() == generation)
            });
            changed |= client.shell_state_mut().location.reconcile(&topology);
        }
        if changed {
            self.refresh_client_view_keys();
        }
        changed
    }

    /// Applies a command's navigation effect: moves `client_id` onto
    /// `workspace_id`. The session's bookmark follows only the navigation of a
    /// client whose surface is active. Returns whether the client now views
    /// another workspace.
    pub(super) fn navigate_shell_client(
        &mut self,
        client_id: ClientId,
        workspace_id: &shepr_protocol::WorkspaceId,
    ) -> bool {
        let Some(index) = self.app.state().workspaces().position(workspace_id) else {
            return false;
        };
        let Some(client) = self.clients.get_mut(&client_id) else {
            return false;
        };
        let surface_active = client.is_active_shell_client();
        let moved = client
            .shell_state_mut()
            .location
            .navigate(*workspace_id, index);
        if moved {
            crate::logging::workspace_focused(workspace_id);
            self.refresh_client_view_keys();
        }
        if surface_active {
            self.app.navigate_bookmark(workspace_id);
        }
        moved
    }

    fn focus_target_for_surface(&self, view: &ViewedWorkspace<'_>) -> ShellFocusTarget {
        ShellFocusTarget {
            workspace_id: view.workspace.id(),
            pane_id: view.workspace.tree().focused(),
        }
    }

    /// The client an automatically created workspace is sized for and
    /// controlled by: `trigger` if it presents a surface, else the presenting
    /// client with the lowest id. `None` when no client presents one, and the
    /// workspace is sized for the headless area with no controller.
    fn automatic_creation_source(&self, trigger: Option<ClientId>) -> Option<ClientId> {
        trigger
            .filter(|client_id| self.clients.is_presenting(client_id))
            .or_else(|| {
                self.clients
                    .presenting()
                    .map(|(&client_id, _)| client_id)
                    .min()
            })
    }

    /// The geometry a drive start creates its workspace in. A sole presenting
    /// client sizes every workspace, hidden ones included (see
    /// `workspace_geometry_source`), so its agent starts at the size it keeps.
    /// With several presenting there is no viewer at launch. Start at the
    /// headless size and settle any vacant locations after creation.
    pub(super) fn drive_start_geometry(&self) -> SpawnGeometry {
        let mut presenting = self.clients.presenting().map(|(&client_id, _)| client_id);
        let sole = presenting.next().filter(|_| presenting.next().is_none());
        sole.and_then(|client_id| self.client_geometry(client_id))
            .unwrap_or_else(|| self.app.headless_spawn_geometry())
    }

    /// The one function that creates a workspace nobody asked for: the
    /// session's first workspace (a client connecting to an empty server), and
    /// the replacement of the last one when it closed. `trigger` is the client
    /// whose connection or command led to it (the connecting client at setup,
    /// the requester for an endpoint command), and `None` for the main loop and
    /// the JSON paths.
    ///
    /// The workspace is sized for, and controlled by, the client
    /// `automatic_creation_source` picks from the clients as they are now.
    /// Repair locations before remembering that viewer, then settle geometry
    /// and pane focus. Returns whether a workspace was created.
    pub(super) fn create_automatic_workspace(&mut self, trigger: Option<ClientId>) -> bool {
        if !self.app.state().workspaces().is_empty() {
            self.schedule.creation.reset();
            return false;
        }
        // The loop and the JSON paths only replace a workspace for a session
        // some client is looking at.
        if trigger.is_none() && self.clients.latest_shell_client().is_none() {
            return false;
        }
        let source = self.automatic_creation_source(trigger);
        let geometry = source
            .and_then(|client_id| self.client_geometry(client_id))
            .unwrap_or_else(|| self.app.headless_spawn_geometry());
        let now = self.app.clock().now;
        if !self.schedule.creation.may_attempt(now) {
            return false;
        }
        match self.app.create_default_workspace(geometry) {
            DefaultWorkspace::Created => self.schedule.creation.reset(),
            DefaultWorkspace::Exists => {
                self.schedule.creation.reset();
                return false;
            }
            DefaultWorkspace::Failed => {
                self.schedule.creation.failed(now);
                return false;
            }
        }
        self.settle_workspace_creation(source);
        true
    }

    /// Creation without navigation preserves every live location. Automatic
    /// creation starts from an empty session, so every location lands on the
    /// new workspace before its chosen viewer takes precedence over fallback.
    pub(super) fn settle_workspace_creation(&mut self, source: Option<ClientId>) {
        self.immediate_pty_sources_dirty = true;
        self.reconcile_client_shell_locations();
        if let Some(client_id) = source
            && let Some(workspace) = self.shell_target_for_client(client_id)
        {
            self.clients.prefer_geometry_viewer(workspace, client_id);
        }
        self.reapply_controlled_shell_workspace_geometry();
        self.sync_pane_focus();
    }

    /// The pane a client's keyboard reaches: the focused pane of the workspace
    /// its location names.
    pub(super) fn shell_focus_target(&self, client_id: ClientId) -> Option<ShellFocusTarget> {
        Some(self.focus_target_for_surface(&self.viewed_workspace_for_client(client_id)?))
    }

    /// The panes that hold terminal focus: the focus target of every active
    /// shell client whose outer terminal reported focus. Several viewers of
    /// one pane focus it once.
    fn panes_holding_focus(&self) -> HashSet<ShellFocusTarget> {
        self.clients
            .presenting()
            .filter(|(_, client)| client.shell_state().outer_terminal_focus.is_focused())
            .filter_map(|(&client_id, _)| self.shell_focus_target(client_id))
            .filter(|target| self.app.pane_runtime(target.pane_id).is_some())
            .collect()
    }

    /// Reports focus changes to the panes (`CSI I` / `CSI O` for panes that
    /// enabled focus reporting): every pane that stopped being focused loses
    /// focus and every newly focused pane gains it. Level-based, so it is
    /// correct whatever changed the views (navigation, a client leaving, a
    /// pane dying, an outer focus report) and idempotent; the handlers call
    /// it once their change is applied. Every pane runtime records what it
    /// is told whether or not its child has reporting on, and tells a child
    /// that turns reporting on while its pane holds focus focus-in then.
    pub(super) fn sync_pane_focus(&mut self) {
        let focused = self.panes_holding_focus();
        if focused == self.focused_panes {
            return;
        }
        for target in self.focused_panes.difference(&focused) {
            self.app
                .send_pane_focus_event(target.pane_id, shepr_vt::FocusEvent::Lost);
        }
        for target in focused.difference(&self.focused_panes) {
            self.app
                .send_pane_focus_event(target.pane_id, shepr_vt::FocusEvent::Gained);
        }
        self.focused_panes = focused;
    }

    /// The attached active shell clients viewing `pane_id`, in id order.
    /// Clipboard writes, scroll invalidation and refused-surface retries use
    /// the same visibility rule.
    pub(super) fn pane_viewers(&self, pane_id: shepr_core::layout::PaneId) -> Vec<ClientId> {
        let Some(workspace_id) = self
            .app
            .state()
            .pane(pane_id)
            .map(|pane| pane.workspace().id())
        else {
            return Vec::new();
        };
        self.clients
            .presenting()
            .map(|(&client_id, _)| client_id)
            .filter(|&client_id| self.shell_client_views_pane(client_id, &workspace_id, pane_id))
            .collect()
    }

    pub(super) fn shell_client_views_pane(
        &self,
        client_id: ClientId,
        workspace_id: &shepr_protocol::WorkspaceId,
        pane_id: shepr_core::layout::PaneId,
    ) -> bool {
        let Some(target) = self.shell_target_for_client(client_id) else {
            return false;
        };
        if &target != workspace_id {
            return false;
        }
        self.app
            .state()
            .workspace(workspace_id)
            .is_some_and(|workspace| workspace.tree().shows(pane_id))
    }

    pub(super) fn workspace_geometry_source(
        &self,
        workspace_id: &shepr_protocol::WorkspaceId,
    ) -> Option<GeometrySource> {
        workspace_geometry_source(&self.clients, workspace_id)
    }

    /// The geometry `client_id` presents: its surface size and cell size.
    pub(super) fn client_geometry(&self, client_id: ClientId) -> Option<SpawnGeometry> {
        let client = self.clients.get(&client_id)?;
        Some(SpawnGeometry::for_grid(
            client.terminal_size,
            client.host_cell.cell(),
        ))
    }

    /// Only actual layout or runtime changes owe a surface, even when the
    /// preferred viewer changed.
    fn apply_geometry_from(
        &mut self,
        workspace_id: &shepr_protocol::WorkspaceId,
        source: GeometrySource,
        timing: PaneResizeTiming,
    ) -> bool {
        let geometry = match source {
            GeometrySource::Client(client_id) => {
                let Some(geometry) = self.client_geometry(client_id) else {
                    return false;
                };
                geometry
            }
            GeometrySource::Headless => self.app.headless_spawn_geometry(),
        };
        let change = self
            .app
            .apply_workspace_geometry(workspace_id, geometry, timing);
        // Like a due resize, an immediate flush can change just cell pixels.
        self.host_input_modes_dirty |= change.panes;
        if change.recorded || change.panes {
            self.request_recompute_of_viewers(workspace_id);
            return true;
        }
        false
    }

    pub(super) fn apply_workspace_geometry(
        &mut self,
        workspace_id: &shepr_protocol::WorkspaceId,
        timing: PaneResizeTiming,
    ) -> bool {
        let Some(source) = self.workspace_geometry_source(workspace_id) else {
            return false;
        };
        self.apply_geometry_from(workspace_id, source, timing)
    }

    /// Resizes the panes whose deferred resize came due (see
    /// `App::apply_due_pane_resizes`) and has the viewers of each workspace
    /// where a pane changed size recompute, as a geometry settlement does.
    /// Returns whether any pane changed size.
    pub(super) fn apply_due_pane_resizes(&mut self) -> bool {
        let resized = self.app.apply_due_pane_resizes();
        for workspace_id in &resized {
            self.request_recompute_of_viewers(workspace_id);
        }
        if resized.is_empty() {
            return false;
        }
        // The presented pane grid decides the host's mouse report mode.
        self.host_input_modes_dirty = true;
        true
    }

    /// The runtimes of the panes a surface of the workspace `target` names
    /// shows: the focused pane when zoomed, every layout pane otherwise.
    pub(super) fn visible_pane_runtimes(
        &self,
        target: &shepr_protocol::WorkspaceId,
    ) -> impl Iterator<Item = &shepr_mux::pane::PaneRuntime> + '_ {
        ViewedWorkspace::resolve(&self.app, target)
            .into_iter()
            .flat_map(move |view| self.runtimes_shown_by(view.workspace))
    }

    /// The runtimes of the panes `workspace` shows, for a caller that already
    /// holds the resolved workspace.
    pub(super) fn runtimes_shown_by<'a>(
        &'a self,
        workspace: &shepr_mux::workspace::Workspace,
    ) -> impl Iterator<Item = &'a shepr_mux::pane::PaneRuntime> + 'a {
        workspace
            .tree()
            .visible_pane_ids()
            .into_iter()
            .filter_map(move |pane_id| self.app.pane_runtime(pane_id))
    }

    /// Whether a visible pane of the workspace `target` names is inside a
    /// synchronized update, which a resize would tear. Reads the lock-free
    /// mirror, so it never waits on a PTY reader.
    pub(super) fn workspace_has_synchronized_pane(
        &self,
        target: &shepr_protocol::WorkspaceId,
    ) -> bool {
        self.visible_pane_runtimes(target)
            .any(|runtime| runtime.read().synchronized_output_active())
    }

    /// Every presenting client with the workspace it views, each resolved once,
    /// in client id order. A client viewing nothing is left out.
    pub(super) fn presented_views(
        &self,
    ) -> impl Iterator<Item = (ClientId, ViewedWorkspace<'_>)> + '_ {
        self.clients
            .presenting()
            .filter_map(|(&client_id, client)| {
                let view =
                    ViewedWorkspace::for_location(&self.app, &client.shell_state().location)?;
                Some((client_id, view))
            })
    }

    /// Settle layout before deciding what any client is owed: lay out a
    /// workspace that has no recorded area yet, and re-apply the geometry of
    /// one where output flipped a visible pane's active screen (pane chrome
    /// differs between the screens, so the PTY size can change).
    ///
    /// The flip is reported by the pane's parse path as a lock-free flag, and
    /// any output that sets it also raises the render signal, so the flags are
    /// only read on a plan with that signal pending (`pty_dirty`). This runs
    /// at the top of every plan, so it must not poll terminal cores for their
    /// screen mode: that took two core locks per visible pane of every
    /// workspace on every output wake. Nor can delivered client baselines
    /// serve as the record: a slow or refused surface may retain an old mode
    /// indefinitely. A workspace skipped for a synchronized update keeps its
    /// flags, and the update's end raises the signal that retries it.
    pub(super) fn settle_workspace_geometry_before_plan(&mut self, pty_dirty: bool) {
        // By position, re-read each step: applying geometry neither adds nor
        // moves workspaces, and no list of them is built.
        let mut index = 0;
        while let Some(workspace) = self.app.state().workspaces().as_slice().get(index) {
            index += 1;
            let workspace_id = workspace.id();
            let missing_area = workspace.spawn_geometry().is_none();
            let flipped = pty_dirty
                && self
                    .runtimes_shown_by(workspace)
                    .any(|runtime| runtime.read().screen_flip_pending());
            if !missing_area && !flipped {
                continue;
            }
            if self.workspace_geometry_source(&workspace_id).is_none()
                || self.workspace_has_synchronized_pane(&workspace_id)
            {
                continue;
            }
            // Taken before applying, so a flip that lands meanwhile is kept
            // for the next plan.
            for runtime in self.visible_pane_runtimes(&workspace_id) {
                runtime.take_screen_flip();
            }
            // A screen flip is a discrete change the child is waiting on.
            self.apply_workspace_geometry(&workspace_id, PaneResizeTiming::Immediate);
        }
    }

    /// Has every client whose location names the live workspace `workspace_id`
    /// recompute its surface. The workspace is known to exist, so comparing the
    /// location's id is the whole resolution.
    fn request_recompute_of_viewers(&mut self, workspace_id: &shepr_protocol::WorkspaceId) {
        for client in self.clients.values_mut() {
            if client.shell_state().location.focused_workspace_id() == Some(workspace_id) {
                client.request_recompute();
            }
        }
    }

    /// Applies the PTY size rule to every workspace, resizing panes now or
    /// once the geometry settles (`timing`). A discrete change belongs to the
    /// `local` workspace, so it leaves another's unchanged wait alone. A
    /// gesture settles everywhere: a sole presenter's window drag also sizes
    /// the workspaces it does not show. Pane runtimes ignore an unchanged
    /// pane size; the result reports whether any pane size or recorded
    /// workspace geometry changed.
    fn apply_all_workspace_geometry(
        &mut self,
        local: Option<shepr_protocol::WorkspaceId>,
        timing: PaneResizeTiming,
    ) -> bool {
        let mut changed = false;
        // By position, re-read each step: applying geometry neither adds nor
        // moves workspaces.
        let mut index = 0;
        while let Some(workspace_id) = self
            .app
            .state()
            .workspaces()
            .as_slice()
            .get(index)
            .map(shepr_mux::workspace::Workspace::id)
        {
            index += 1;
            let Some(source) = self.workspace_geometry_source(&workspace_id) else {
                continue;
            };
            // Only a global reconciliation remembers the winning viewer.
            // A local resize also uses Reconcile for other workspaces below,
            // but leaves their preferences alone.
            if timing == PaneResizeTiming::Reconcile
                && let GeometrySource::Client(client_id) = source
            {
                self.clients.prefer_geometry_viewer(workspace_id, client_id);
            }
            let workspace_timing =
                if local == Some(workspace_id) || timing == PaneResizeTiming::Settled {
                    timing
                } else {
                    PaneResizeTiming::Reconcile
                };
            changed |= self.apply_geometry_from(&workspace_id, source, workspace_timing);
        }
        changed
    }

    /// Whether the PTY size rule sizes some workspace for `client_id`.
    fn is_geometry_source(&self, client_id: ClientId) -> bool {
        self.app.state().workspaces().iter().any(|workspace| {
            self.workspace_geometry_source(&workspace.id())
                == Some(GeometrySource::Client(client_id))
        })
    }

    /// Settles a stale controller to the lowest-id outer-focused viewer, or
    /// the lowest-id viewer when none is focused, then applies the view-derived
    /// PTY size rule to every workspace.
    pub(super) fn reapply_controlled_shell_workspace_geometry(&mut self) -> bool {
        self.apply_all_workspace_geometry(None, PaneResizeTiming::Reconcile)
    }

    /// Owns claim policy as well as the geometry settlement required by each reason.
    pub(super) fn claim_client_geometry(
        &mut self,
        client_id: ClientId,
        reason: GeometryClaimReason,
    ) -> bool {
        match reason {
            GeometryClaimReason::Connect => self.claim_unowned_shell_workspace_geometry(client_id),
            GeometryClaimReason::Activate => {
                let resized =
                    self.resize_shell_workspaces_sized_for(client_id, PaneResizeTiming::Immediate);
                let focused_viewer =
                    self.shell_target_for_client(client_id)
                        .is_some_and(|workspace| {
                            self.clients.presenting().any(|(&other_id, client)| {
                                other_id != client_id
                                    && client.shell_state().outer_terminal_focus.is_focused()
                                    && self.shell_target_for_client(other_id) == Some(workspace)
                            })
                        });
                let claimed = !focused_viewer && self.claim_shell_workspace_geometry(client_id);
                resized || claimed
            }
            GeometryClaimReason::Focus | GeometryClaimReason::Interaction => {
                self.claim_shell_workspace_geometry(client_id)
            }
            GeometryClaimReason::Command {
                claims,
                topology,
                navigated,
                gesture_step,
            } => {
                if !claims {
                    return false;
                }
                if topology {
                    self.reapply_controlled_shell_workspace_geometry()
                } else if navigated {
                    if let Some(workspace) = self.shell_target_for_client(client_id) {
                        self.clients.prefer_geometry_viewer(workspace, client_id);
                    }
                    // Navigation must settle even when the destination remembers this owner.
                    self.reapply_controlled_shell_workspace_geometry()
                } else {
                    // A split ratio or pane resize command can be one step of
                    // a drag, so the panes follow once it settles; any other
                    // command (a zoom, a swap) and a new controller are sized
                    // at once.
                    let timing = if gesture_step {
                        PaneResizeTiming::Settled
                    } else {
                        PaneResizeTiming::Immediate
                    };
                    self.claim_shell_workspace_geometry(client_id)
                        || self.resize_shell_workspaces_sized_for(client_id, timing)
                }
            }
        }
    }

    /// Makes `client_id` the geometry controller of the workspace it views
    /// and, if that changed the controller, applies the PTY size rule.
    pub(super) fn claim_shell_workspace_geometry(&mut self, client_id: ClientId) -> bool {
        let Some(workspace_id) = self.shell_target_for_client(client_id) else {
            return false;
        };
        if !self.clients.prefer_geometry_viewer(workspace_id, client_id) {
            return false;
        }
        self.apply_all_workspace_geometry(Some(workspace_id), PaneResizeTiming::Immediate)
    }

    /// As `claim_shell_workspace_geometry`, for a workspace no client controls
    /// yet.
    pub(super) fn claim_unowned_shell_workspace_geometry(&mut self, client_id: ClientId) -> bool {
        let Some(workspace_id) = self.shell_target_for_client(client_id) else {
            return false;
        };
        // Connecting leaves even a stale preference intact. Navigation and
        // departure reconcile it, while a resize only follows the live source.
        if self.clients.geometry_preference(&workspace_id).is_some() {
            return false;
        }
        self.claim_shell_workspace_geometry(client_id)
    }

    /// Re-applies the PTY size rule after `client_id`'s own geometry changed
    /// (a resize, a new cell size), when some workspace is sized for it. The
    /// panes are resized now or once the geometry settles (`timing`).
    pub(super) fn resize_shell_workspaces_sized_for(
        &mut self,
        client_id: ClientId,
        timing: PaneResizeTiming,
    ) -> bool {
        if !self.is_geometry_source(client_id) {
            return false;
        }
        self.apply_all_workspace_geometry(self.shell_target_for_client(client_id), timing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(active: bool) -> ClientConnection {
        let outbox = crate::server::outbox::ClientOutbox::test_pair().0;
        ClientConnection::with_shell(
            ClientShellState::with_surface_active(active),
            shepr_core::geometry::GridSize::clamped(80, 24),
            shepr_core::geometry::HostCell::Unknown,
            crate::server::clients::ActivityStamp::from(1),
            outbox,
        )
    }

    #[test]
    fn pty_size_rule_prefers_focused_viewer_when_controller_is_stale() {
        let workspace_id: shepr_protocol::WorkspaceId = shepr_test_fixtures::id("w1");
        let mut clients = crate::server::clients::ClientRegistry::default();
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Headless)
        );

        let first = ClientId::test_new(1);
        let mut first_client = client(true);
        first_client
            .shell_state_mut()
            .location
            .navigate(workspace_id, 0);
        clients.insert(first, first_client);
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Client(first))
        );

        // With a second presenter, the current viewers decide the source.
        let second = ClientId::test_new(2);
        let mut second_client = client(true);
        second_client
            .shell_state_mut()
            .location
            .navigate(workspace_id, 0);
        second_client.shell_state_mut().outer_terminal_focus =
            crate::server::clients::OuterFocus::Focused;
        clients.insert(second, second_client);
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Client(second)),
            "an outer-focused viewer wins the fallback over a lower-id viewer"
        );
        assert!(clients.prefer_geometry_viewer(workspace_id, first));
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Client(first)),
            "a remembered controller wins while it still views the workspace"
        );

        let other_workspace_id: shepr_protocol::WorkspaceId = shepr_test_fixtures::id("w2");
        if let Some(client) = clients.get_mut(&first) {
            client
                .shell_state_mut()
                .location
                .navigate(other_workspace_id, 0);
        }
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Client(second)),
            "a focused viewer wins after the remembered controller leaves"
        );

        // An inactive surface presents nothing: the other one is sole again.
        assert!(matches!(
            clients.set_surface_active(second, false),
            Some(crate::server::clients::ClientSurfaceChange::Deactivated(_))
        ));
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Client(first))
        );

        // A metadata-only connection (a client presenting another machine)
        // never sizes anything, and the workspace keeps the size it has.
        assert!(clients.remove_client(first).is_some());
        assert_eq!(workspace_geometry_source(&clients, &workspace_id), None);

        // With no client attached at all, the headless size applies.
        assert!(clients.remove_client(second).is_some());
        assert_eq!(
            workspace_geometry_source(&clients, &workspace_id),
            Some(GeometrySource::Headless)
        );
    }

    #[test]
    fn connect_preserves_a_stale_preference_until_navigation_settles_it() {
        use crate::server::headless::tests::test_headless_server;
        use crate::test_support::WorkspaceFixture as _;
        use shepr_mux::workspace::Workspace;

        let mut server = test_headless_server();
        let home = Workspace::test_new("home");
        let away = Workspace::test_new("away");
        let home_id = home.id();
        let away_id = away.id();
        server
            .app
            .test_state_mut()
            .test_set_workspaces(vec![home, away]);
        server.app.test_state_mut().seed_bookmark_index(Some(0));

        let first = ClientId::test_new(1);
        let second = ClientId::test_new(2);
        server.insert_test_client(first, client(true));
        assert!(server.claim_client_geometry(first, GeometryClaimReason::Connect));
        assert_eq!(server.clients.geometry_preference(&away_id), None);
        assert!(server.place_test_client_on_workspace(first, &away_id));
        let mut focused = client(true);
        focused.shell_state_mut().outer_terminal_focus = crate::server::clients::OuterFocus::Focused;
        server.insert_test_client(second, focused);
        assert!(!server.claim_client_geometry(second, GeometryClaimReason::Connect));
        assert_eq!(server.clients.geometry_preference(&home_id), Some(first));
        assert_eq!(
            server.workspace_geometry_source(&home_id),
            Some(GeometrySource::Client(second))
        );

        // Returning before reconciliation restores the remembered viewer.
        // Navigation must still settle the workspace left behind.
        assert!(server.place_test_client_on_workspace(first, &home_id));
        assert_eq!(
            server.workspace_geometry_source(&home_id),
            Some(GeometrySource::Client(first))
        );
        assert!(server.place_test_client_on_workspace(second, &away_id));
        // Both clients have the same size, so remembering a new viewer for
        // away does not itself owe a resize.
        assert!(!server.claim_client_geometry(
            first,
            GeometryClaimReason::Command {
                claims: true,
                topology: false,
                navigated: true,
                gesture_step: false,
            },
        ));
        assert_eq!(server.clients.geometry_preference(&home_id), Some(first));
        assert_eq!(server.clients.geometry_preference(&away_id), Some(second));
    }

    #[tokio::test]
    async fn flushing_a_cell_only_resize_reports_the_runtime_change_once() {
        use crate::server::headless::tests::{shutdown_test_runtimes, test_headless_server};
        use crate::test_support::{PaneRuntimeFixture as _, WorkspaceFixture as _};

        let mut server = test_headless_server();
        let workspace = shepr_mux::workspace::Workspace::test_new("cell");
        let id = workspace.id();
        let pane = workspace.tree().focused();
        server
            .app
            .test_state_mut()
            .test_set_workspaces(vec![workspace]);
        server.app.insert_test_runtime(
            pane,
            shepr_mux::pane::PaneRuntime::test_with_screen_bytes(80, 23, b""),
        );
        let viewer = ClientId::test_new(1);
        server.insert_test_client(viewer, client(true));
        assert!(server.claim_client_geometry(viewer, GeometryClaimReason::Connect));
        let before = server.app.test_runtime(pane).geometry();
        let cell = shepr_core::geometry::HostCell::from_host(9, 18, true);
        server.clients.get_mut(&viewer).expect("viewer").host_cell = cell;
        assert!(server.apply_workspace_geometry(&id, PaneResizeTiming::Settled));
        assert_eq!(server.app.test_runtime(pane).geometry(), before);
        server.host_input_modes_dirty = false;
        assert!(server.resize_shell_workspaces_sized_for(viewer, PaneResizeTiming::Immediate));
        assert!(server.host_input_modes_dirty);
        let after = server.app.test_runtime(pane).geometry();
        assert_eq!(after.grid(), before.grid());
        assert_eq!(after.cell(), cell.cell());
        server.host_input_modes_dirty = false;
        assert!(!server.resize_shell_workspaces_sized_for(viewer, PaneResizeTiming::Immediate));
        assert!(!server.host_input_modes_dirty);
        shutdown_test_runtimes(&mut server);
    }

    /// An agent resume gives a focused pane a fresh shell. When the launch
    /// returns, that shell has not run yet, let alone turned on focus
    /// reporting, so the focus-in it is owed has to reach it once it does.
    /// The stand-in shell turns reporting on as its first act and then copies
    /// everything it reads to a file.
    #[tokio::test]
    async fn a_resumed_runtime_in_a_focused_pane_is_told_focus_in() {
        use crate::server::headless::tests::{
            handle_server_event, shutdown_test_runtimes, test_headless_server,
        };
        use crate::test_support::WorkspaceFixture as _;
        use shepr_test_support::fixture::Step;

        let mut server = test_headless_server();
        let scratch = crate::test_support::ScratchDir::new("resume-focus-in");
        let input_log = scratch.join("input");
        let shell = shepr_test_support::fixture::stand_in(
            scratch.path(),
            "shepr-focus-sh",
            &[
                Step::Print("\x1b[?1004h".into()),
                Step::To(input_log.clone()),
                Step::Cat,
            ],
        );
        server.app.set_test_shell(&shell);
        let workspace = shepr_mux::workspace::Workspace::test_new("resume-focus-in");
        let workspace_id = workspace.id();
        let pane_id = workspace.tree().root();
        server
            .app
            .test_state_mut()
            .test_set_workspaces(vec![workspace]);
        server.app.test_state_mut().seed_bookmark_index(Some(0));
        server
            .app
            .test_state_mut()
            .terminal_mut(pane_id)
            .plan_agent_resume(crate::test_support::test_codex_plan(
                "codex-session",
                vec![crate::app::exiting_test_command().into()],
            ));

        let client_id = ClientId::test_new(1);
        let (outbox, _control, _render) = crate::server::outbox::ClientOutbox::test_pair();
        handle_server_event(
            &mut server,
            ServerEvent::ShellConnected {
                client_id,
                geometry: shepr_core::geometry::HostGeometry::new(
                    shepr_core::geometry::GridSize::clamped(80, 24),
                    shepr_core::geometry::HostCell::Unknown,
                ),
                mouse_capture: false,
                surface_active: true,
                outbox,
            },
        );
        handle_server_event(
            &mut server,
            ServerEvent::ShellFocus {
                client_id,
                focused: true,
            },
        );
        assert!(
            !server.focused_panes.contains(&ShellFocusTarget {
                workspace_id,
                pane_id
            }),
            "there is no runtime to report focus to yet"
        );
        assert!(
            server.app.test_runtimes_mut().get(&pane_id).is_none(),
            "the resume waits for a choice, so it has not launched yet"
        );

        let public_id = server.app.state().pane(pane_id).expect("pane").public_id();
        server
            .app
            .start_restored_pane(public_id)
            .expect("choose resume");
        server.sync_pane_focus();
        assert!(
            server.app.test_runtimes_mut().get(&pane_id).is_some(),
            "the resume launched"
        );

        // The stand-in reads its terminal a line at a time, so each pass ends
        // the line; what it read so far then reaches the file.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            server.drain_internal_events_with_forwarding();
            let input = std::fs::read(&input_log).unwrap_or_default();
            if input.windows(3).any(|window| window == b"\x1b[I") {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the resumed shell was never told focus-in; it read {:?}",
                String::from_utf8_lossy(&input)
            );
            if let Some(runtime) = server.app.test_runtimes_mut().get(&pane_id) {
                // A refused send is retried on the next pass; the deadline bounds the loop.
                if runtime
                    .try_send_bytes(bytes::Bytes::from_static(b"\n"))
                    .is_err()
                {
                    tracing::debug!("newline to the stand-in shell was refused; retrying");
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        shutdown_test_runtimes(&mut server);
    }
}
