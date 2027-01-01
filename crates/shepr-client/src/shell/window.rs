//! Borrowed projections for a renderer with its own layout and hit testing.
//! Never turn a terminal composition back into a pane or a machine list.

use super::{
    ClientShellInput, ClientShellState, Location, LocationTarget, MachineAction, MachineState,
};
use crate::endpoint::{ClientEndpointId, ClientEndpointStatus};
use shepr_protocol::{
    BootId, ClientHostThemeUpdate, ClientPaneInputEvent, ClientShellSnapshot, ConnectionGeneration,
    PaneSurfaceFrame, PublicPaneId, command::EndpointAppCommand,
};
use shepr_termio::input::raw_input::RawInputEvent as Raw;

use super::state::ClientShellMode;
use shepr_config::{WindowBindings, WindowKey};
use shepr_termio::input::KeybindAction;
/// A command is a binding, even when the owner has left its shortcut unset.
#[derive(Clone)]
pub struct WindowCommand {
    pub label: &'static str,
    pub keys: String,
    binding: KeybindAction,
}

const NEEDS_SPLIT: &str = "Split the workspace into two or more panes first";

impl WindowCommand {
    pub fn new_workspace_keys(config: &WindowBindings) -> String {
        config.window_label(WindowKey::NewWorkspace)
    }

    pub fn binding(&self) -> KeybindAction {
        self.binding
    }

    pub fn list(config: &WindowBindings) -> Vec<WindowCommand> {
        let mut commands;
        shepr_config::keybinding_rows! {
            $ window_commands;
            actions(variant = $variant, label = $label)
            => {
                commands = vec![$(WindowCommand {
                    label: $label,
                    keys: config.window_label(WindowKey::$variant),
                    binding: KeybindAction::$variant,
                },)*];
            }
        }
        // The native window has its own Master command, even without a pane.
        commands.retain(|c| c.binding != KeybindAction::Master);
        commands
    }
    pub fn run(&self, destination: WindowDestination) -> WindowAction {
        WindowAction::Binding(destination, self.binding)
    }
}

use super::overlays::{
    Opening, Overlay,
    context_menu::{ContextMenuAction, ContextMenuTarget},
};
use crossterm::event::{KeyCode, KeyModifiers};
#[derive(Clone, PartialEq, Eq)]
enum Subject {
    Rename(Opening),
    Help,
    Navigator(Opening),
    Workspace(shepr_protocol::WorkspaceId),
    Pane(PublicPaneId, Option<PublicPaneId>),
    Question(Opening),
}

/// The payload of a button stays private. A delayed click can never become
/// a key sent to a pane, or an answer to a different question.
#[derive(Clone)]
pub struct WindowButton {
    pub label: String,
    pub detail: String,
    pub disabled_reason: Option<&'static str>,
    subject: Subject,
    choice: Choice,
}

#[derive(Clone, PartialEq, Eq)]
enum Choice {
    Shortcut(usize),
    Key(KeyCode, KeyModifiers),
    Item(ContextMenuAction),
    Go(Location, Option<super::endpoints::EndpointPin>),
}

impl WindowButton {
    pub fn help_id(&self) -> Option<usize> {
        match self.choice {
            Choice::Shortcut(id) => Some(id),
            _ => None,
        }
    }

    pub fn accessible_name(&self) -> String {
        if matches!(self.choice, Choice::Go(..) | Choice::Shortcut(_)) && !self.detail.is_empty() {
            // Navigator titles can repeat and Help puts shortcuts in the detail.
            format!("{} {}", self.label.trim(), self.detail)
        } else {
            self.label.clone()
        }
    }

    pub fn separator_before(&self) -> bool {
        use ContextMenuAction as A;
        matches!(
            self.choice,
            Choice::Item(A::SplitRight | A::ToggleRightClickPassthrough | A::Close | A::ClosePane)
        )
    }

    pub fn press(&self, destination: WindowDestination) -> WindowAction {
        WindowAction::Button(destination, Box::new(self.clone()))
    }
}

pub struct WindowPanel {
    subject: Subject,
    pub title: String,
    pub body: String,
    pub editor: Option<(String, u16)>,
    pub rows: Vec<WindowButton>,
    pub selected: Option<usize>,
    pub buttons: Vec<WindowButton>,
}

impl WindowPanel {
    pub fn is_context_menu(&self) -> bool {
        self.rows
            .first()
            .is_some_and(|row| matches!(row.choice, Choice::Item(..)))
    }

    pub fn is_dialog(&self) -> bool {
        !matches!(self.subject, Subject::Help | Subject::Navigator(_)) && !self.is_context_menu()
    }

    fn new(title: &str, subject: &Subject) -> Self {
        let mut panel = Self {
            subject: subject.clone(),
            title: title.to_owned(),
            body: String::new(),
            editor: None,
            rows: Vec::new(),
            selected: None,
            buttons: Vec::new(),
        };
        panel.key(subject, "Cancel", KeyCode::Esc);
        panel
    }

    fn key(&mut self, subject: &Subject, label: &str, code: KeyCode) {
        self.buttons.push(WindowButton {
            label: label.into(),
            detail: String::new(),
            disabled_reason: None,
            subject: subject.clone(),
            choice: Choice::Key(code, KeyModifiers::NONE),
        });
    }
}

fn menu_subject(target: &ContextMenuTarget) -> Subject {
    match target {
        ContextMenuTarget::Workspace { workspace_id } => Subject::Workspace(*workspace_id),
        ContextMenuTarget::Pane {
            pane_id,
            source_pane_id,
            ..
        } => Subject::Pane(*pane_id, *source_pane_id),
    }
}

impl ClientShellState {
    fn panel_subject(&self) -> Option<Subject> {
        Some(match self.overlay.as_ref()? {
            Overlay::ConfirmClose(dialog) => Subject::Question(dialog.opening.clone()),
            Overlay::ConfirmRestart(dialog) => Subject::Question(dialog.opening.clone()),
            Overlay::Navigator(nav) => Subject::Navigator(nav.opening.clone()),
            Overlay::ContextMenu(menu) => menu_subject(&menu.target),
            Overlay::Rename(dialog) => Subject::Rename(dialog.opening.clone()),
            Overlay::Help(_) => Subject::Help,
            Overlay::GlobalMenu(_) => return None,
        })
    }

    fn window_panel(&self) -> Option<WindowPanel> {
        let subject = self.panel_subject()?;
        let panel = match self.overlay.as_ref()? {
            Overlay::ConfirmClose(dialog) => {
                let mut panel = WindowPanel::new("Close workspace?", &subject);
                panel.body.clone_from(&dialog.detail);
                panel.key(&subject, "Close workspace", KeyCode::Enter);
                panel
            }
            Overlay::ConfirmRestart(dialog) => {
                let mut panel = WindowPanel::new("Restart server?", &subject);
                panel.body = dialog.lines().join(" ");
                panel.key(&subject, "Restart", KeyCode::Enter);
                panel
            }
            Overlay::ContextMenu(menu) => {
                let title = match &menu.target {
                    ContextMenuTarget::Workspace { .. } => "Workspace",
                    ContextMenuTarget::Pane { .. } => "Pane",
                };
                let mut panel = WindowPanel::new(title, &subject);
                let config = &self.config.keybinds;
                let keys = &config.keybinds;
                panel.selected = Some(menu.highlighted);
                panel.rows = menu
                    .items()
                    .into_iter()
                    .map(|item| WindowButton {
                        label: item.label.into(),
                        detail: WindowBindings::expand(
                            Some(config.prefix),
                            match item.action {
                                ContextMenuAction::Rename => keys.rename_workspace.label(),
                                ContextMenuAction::Close => keys.close_workspace.label(),
                                ContextMenuAction::RenamePane => keys.rename_pane.label(),
                                ContextMenuAction::SplitRight => keys.split_vertical.label(),
                                ContextMenuAction::SplitDown => keys.split_horizontal.label(),
                                ContextMenuAction::Zoom => keys.zoom.label(),
                                ContextMenuAction::ClosePane => keys.close_pane.label(),
                                _ => None,
                            }
                            .unwrap_or_default(),
                        ),
                        disabled_reason: (!item.enabled).then_some(match item.action {
                            ContextMenuAction::Zoom => NEEDS_SPLIT,
                            _ => "Unavailable",
                        }),
                        subject: subject.clone(),
                        choice: Choice::Item(item.action),
                    })
                    .collect();
                panel
            }
            Overlay::Navigator(nav) => {
                let mut panel = WindowPanel::new("Go to", &subject);
                let index = &self.endpoints.navigator_index;
                let rows = index.rows(self.endpoints.presented(), nav);
                panel.selected =
                    super::navigation::aggregate_navigation::navigator_selected_index(&rows, nav);
                let searching = self.modal_paste_target_active();
                if searching {
                    let (text, cursor) = nav.query.viewport(42);
                    panel.editor = Some((text.into(), cursor));
                    panel.body =
                        "Up / Down to select    Enter to open    Esc to finish search".into();
                } else {
                    panel.body = format!(
                        "/ Search {}    A All    B Blocked    W Working    I Idle",
                        nav.query.as_str()
                    );
                    if let Some(filter) = nav.filter {
                        panel.title.push_str(&format!("   {}", filter.label()));
                    }
                    panel.key(&subject, "Search", KeyCode::Char('/'));
                }
                for row in rows {
                    let target = self.endpoints.pin(&row.target.endpoint);
                    let state = if row.stale {
                        "offline"
                    } else if row.target.target == LocationTarget::Machine {
                        index.endpoint_status(&row.target.endpoint).map_or("", |s| {
                            super::endpoints::endpoint_status_presentation(s, &self.palette).1
                        })
                    } else {
                        row.status.map_or("", |s| s.label())
                    };
                    let marker = if row.current { "> " } else { "" };
                    panel.rows.push(WindowButton {
                        label: format!(
                            "{}{marker}{}",
                            "  ".repeat(usize::from(row.depth)),
                            row.label
                        ),
                        detail: format!("{state}  {}  {}", row.detail, row.meta)
                            .trim()
                            .to_owned(),
                        disabled_reason: None,
                        subject: subject.clone(),
                        choice: Choice::Go(row.target, target),
                    });
                }
                if panel.rows.is_empty() {
                    panel.body.push_str("    No matches");
                }
                panel
            }

            Overlay::Rename(dialog) => {
                let mut panel = WindowPanel::new(&dialog.title(u16::MAX), &subject);
                let (text, cursor) = dialog.input().viewport(48);
                panel.editor = Some((text.into(), cursor));
                panel.key(&subject, "Clear", KeyCode::Char('c'));
                if let Some(clear) = panel.buttons.last_mut() {
                    clear.choice = Choice::Key(KeyCode::Char('c'), KeyModifiers::CONTROL);
                }
                panel.key(&subject, "Save", KeyCode::Enter);
                panel
            }
            Overlay::Help(help) => {
                let mut panel = WindowPanel::new("Keybindings", &Subject::Help);
                panel.body = "/ Search by command or shortcut".into();
                if help.search_focused() {
                    let (text, cursor) = help.query().viewport(48);
                    panel.editor = Some((text.into(), cursor));
                } else {
                    panel.key(&Subject::Help, "Search", KeyCode::Char('/'));
                }
                let window = help.window.as_ref()?;
                for &id in &window.matches {
                    let (label, keys) = &window.rows[id];
                    panel.rows.push(WindowButton {
                        label: label.clone(),
                        detail: keys.clone(),
                        disabled_reason: Some("Shortcut reference"),
                        subject: Subject::Help,
                        choice: Choice::Shortcut(id),
                    });
                }
                if panel.rows.is_empty() {
                    panel.body.push_str("    No matches");
                } else {
                    panel.selected = Some(window.selected);
                }
                panel
            }
            Overlay::GlobalMenu(_) => return None,
        };
        Some(panel)
    }

    fn press_button(&mut self, button: WindowButton, outcome: &mut ClientShellInput) -> Option<()> {
        let panel = self.window_panel()?;
        if !panel.rows.iter().chain(&panel.buttons).any(|b| {
            b.disabled_reason.is_none()
                && b.subject == button.subject
                && b.choice == button.choice
                && b.label == button.label
        }) {
            return None;
        }
        let key = match (self.overlay.as_mut()?, button.choice) {
            (Overlay::ContextMenu(menu), Choice::Item(action)) => {
                let command = super::overlays::OverlayCommand::ContextMenu {
                    target: menu.target.clone(),
                    action,
                };
                self.apply_overlay_command(command, outcome);
                return Some(());
            }
            (Overlay::Navigator(nav), Choice::Go(location, Some(_))) => {
                // The navigator stays open when the target cannot be activated.
                nav.selected = Some(location.clone());
                let command = super::overlays::OverlayCommand::OpenTarget(location);
                self.apply_overlay_command(command, outcome);
                return Some(());
            }
            (Overlay::ConfirmClose(dialog), Choice::Key(KeyCode::Enter, _)) => {
                let command = super::overlays::OverlayCommand::CloseWorkspace(dialog.workspace_id);
                self.apply_overlay_command(command, outcome);
                return Some(());
            }
            (Overlay::ConfirmRestart(dialog), Choice::Key(KeyCode::Enter, _)) => {
                let command = super::overlays::OverlayCommand::RestartMachine(
                    dialog.endpoint_id.clone(),
                    dialog.boot,
                );
                self.apply_overlay_command(command, outcome);
                return Some(());
            }
            (_, Choice::Key(code, mods)) => (code, mods),
            _ => return None,
        };
        self.route_overlay_key(&shepr_term::key::TerminalKey::new(key.0, key.1), outcome);
        Some(())
    }
}

/// An action queued on another thread must still name the server and
/// connection that owned the ids when the user saw them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowTarget {
    pub(crate) endpoint: ClientEndpointId,
    pub(crate) boot: BootId,
    pub(crate) generation: ConnectionGeneration,
}

impl WindowTarget {
    pub fn connection_generation(&self) -> shepr_protocol::ConnectionGeneration {
        self.generation
    }

    pub fn server_boot(&self) -> &BootId {
        &self.boot
    }

    pub fn boot_id(&self) -> &str {
        self.boot.as_str()
    }
}

impl WindowDestination {
    pub fn reached(&self, target: &WindowTarget, pane: Option<PublicPaneId>) -> bool {
        self.terminal && &self.target == target && self.pane == pane
    }

    /// Whether both name the same server and connection, whatever pane, dialog or
    /// restore card each shows.
    pub fn same_connection(&self, other: &Self) -> bool {
        self.target == other.target
    }
}

enum Disabled {
    Edge,
    WorkspaceNumber,
    AgentNumber,
    OnlyWorkspace,
    NoAgents,
    NoPreviousPane,
    NeedsWorkspace,
    NeedsPane,
    NeedsSplit,
}

impl Disabled {
    fn message(self) -> &'static str {
        match self {
            Self::Edge => "There is no pane in that direction",
            Self::WorkspaceNumber => "No workspace at this number",
            Self::AgentNumber => "No agent at this number",
            Self::OnlyWorkspace => "There is no other workspace",
            Self::NoAgents => "There are no agents",
            Self::NoPreviousPane => "There is no previous pane",
            Self::NeedsWorkspace => "Open a workspace first",
            Self::NeedsPane => "Open a pane first",
            Self::NeedsSplit => NEEDS_SPLIT,
        }
    }
}

/// Evidence from the same target lists the bindings resolve against. A frame
/// keeps only availability. Dispatch resolves the actual targets again.
#[derive(Clone)]
struct BindingTargets {
    local_workspaces: usize,
    agents: usize,
    workspace: bool,
    other_workspace: bool,
    pane: bool,
    previous: bool,
    has_sibling: bool,
    // Only visible splits give directional evidence while zoom hides panes.
    split: Option<(shepr_core::geometry::Rect, u16, u16)>,
}

impl BindingTargets {
    fn disabled(&self, action: KeybindAction) -> Option<Disabled> {
        use KeybindAction as A;
        if let Some((area, width, height)) = self.split {
            let edge = match action {
                A::FocusPaneLeft | A::SwapPaneLeft => area.x == 0,
                A::FocusPaneRight | A::SwapPaneRight => area.x.saturating_add(area.width) >= width,
                A::FocusPaneUp | A::SwapPaneUp => area.y == 0,
                A::FocusPaneDown | A::SwapPaneDown => area.y.saturating_add(area.height) >= height,
                _ => false,
            };
            if edge {
                return Some(Disabled::Edge);
            }
        }
        match action {
            A::SwitchWorkspace(i) if i >= self.local_workspaces => Some(Disabled::WorkspaceNumber),
            A::FocusAgent(i) if i >= self.agents => Some(Disabled::AgentNumber),
            A::PreviousWorkspace | A::NextWorkspace if !self.other_workspace => {
                Some(Disabled::OnlyWorkspace)
            }
            A::PreviousAgent | A::NextAgent if self.agents == 0 => Some(Disabled::NoAgents),
            A::LastPane if !self.previous => Some(Disabled::NoPreviousPane),
            A::RenameWorkspace | A::CloseWorkspace if !self.workspace => {
                Some(Disabled::NeedsWorkspace)
            }
            A::SplitVertical
            | A::SplitHorizontal
            | A::ClosePane
            | A::RenamePane
            | A::ClearPane
            | A::CopyMode
                if !self.pane =>
            {
                Some(Disabled::NeedsPane)
            }
            A::Zoom
            | A::EnterResizeMode
            | A::EqualizePanes
            | A::CyclePaneNext
            | A::CyclePanePrevious
            | A::FocusPaneLeft
            | A::FocusPaneDown
            | A::FocusPaneUp
            | A::FocusPaneRight
            | A::SwapPaneLeft
            | A::SwapPaneDown
            | A::SwapPaneUp
            | A::SwapPaneRight
            | A::ResizePaneLeft
            | A::ResizePaneDown
            | A::ResizePaneUp
            | A::ResizePaneRight
                if !self.has_sibling =>
            {
                Some(Disabled::NeedsSplit)
            }
            _ => None,
        }
    }
}

/// Identity of the pane and connection shown when the window accepted input.
#[derive(Clone)]
pub struct WindowDestination {
    /// An open dialog owns input. Keep its observed target with the frame
    /// so a background pane cannot take a click intended for that dialog.
    pub panel: Option<std::sync::Arc<WindowPanel>>,
    target: WindowTarget,
    pane: Option<PublicPaneId>,
    bindings: BindingTargets,
    notice_revision: u64,
    pub notice: Option<std::sync::Arc<(String, String)>>,
    pub terminal: bool,
    pub awaiting_restore: bool,
}

impl PartialEq for WindowDestination {
    fn eq(&self, other: &Self) -> bool {
        self.target == other.target
            && self.pane == other.pane
            && self.terminal == other.terminal
            && self.awaiting_restore == other.awaiting_restore
            && self.panel.as_ref().map(|p| &p.subject) == other.panel.as_ref().map(|p| &p.subject)
    }
}
impl Eq for WindowDestination {}

impl WindowDestination {
    pub fn disabled_reason(&self, action: KeybindAction) -> Option<&'static str> {
        self.bindings.disabled(action).map(Disabled::message)
    }

    pub fn dismiss(&self) -> WindowAction {
        WindowAction::DismissNotice(self.target.clone(), self.notice_revision)
    }
}

pub enum WindowInput {
    Key(shepr_term::key::TerminalKey),
    Commit(String),
    Paste(String),
    Copy,
    Mouse {
        kind: shepr_protocol::ClientMouseKind,
        modifiers: shepr_protocol::WireModifiers,
        grid: shepr_core::geometry::HostGeometry,
        // One-based physical pixels relative to the canvas.
        x: u32,
        y: u32,
        primary: Option<String>,
    },
}

pub struct WindowFrame {
    pub frame: shepr_protocol::FrameData,
    pub accent: shepr_protocol::WireColor,
    pub destination: WindowDestination,
    pub modal_paste: bool,
    pub receipt: WindowReceipt,
}

pub struct WindowReceipt(WindowTarget, Box<super::view::FrameCommit>);

pub enum WindowAction {
    DismissNotice(WindowTarget, u64),
    Button(WindowDestination, Box<WindowButton>),
    Binding(WindowDestination, KeybindAction),
    PaneMenu(WindowTarget, PublicPaneId),
    WorkspaceMenu(WindowTarget, shepr_protocol::WorkspaceId),
    Drawn(WindowReceipt),
    Host(WindowDestination, WindowInput),
    Navigate(WindowTarget, LocationTarget),
    NewWorkspace(WindowTarget),
    RenameWorkspace(WindowTarget, shepr_protocol::WorkspaceId),
    CloseWorkspace(WindowTarget, shepr_protocol::WorkspaceId),
    /// The operator chose this entry. Restart requires explicit confirmation.
    Machine(ClientEndpointId, MachineAction),
    Command(WindowTarget, EndpointAppCommand),

    Focus(bool),
    Theme(ClientHostThemeUpdate),
}

pub struct EndpointView<'a> {
    pub id: &'a ClientEndpointId,
    pub label: &'a str,
    pub preview: Option<LocationTarget>,
    pub status: ClientEndpointStatus,
    pub machine: Option<MachineState>,
    pub diagnostic: Option<&'a str>,
    pub snapshot: Option<&'a ClientShellSnapshot>,
    /// Only online endpoints issue targets, even when stale rows remain visible.
    pub target: Option<WindowTarget>,
    /// The machine's sidebar colours, once the window reported its theme.
    pub colors: Option<shepr_term::host_tint::HostPillColors>,
    /// Another machine has the same hue, so colour alone does not name this one.
    pub hue_shared: bool,
    /// The most urgent state among its agents, None without any.
    pub agents: Option<shepr_protocol::AgentStatus>,
}

/// In the same filtered, sorted order as the terminal sidebar.
pub struct AgentView<'a> {
    pub endpoint: &'a ClientEndpointId,
    pub pane: PublicPaneId,
    /// The last folder of the pane's working directory, `~` for home.
    pub folder: Option<&'a str>,
    pub status: shepr_protocol::AgentStatus,
    pub focused: bool,
    pub stale: bool,
}

pub struct WindowView<'a> {
    pub presented: &'a ClientEndpointId,
    /// None while the old display is retained across a connection loss.
    pub live: Option<&'a ClientEndpointId>,
    /// Only the exact pair may replace the window's last pane image.
    pub paired: Option<(&'a ClientShellSnapshot, &'a PaneSurfaceFrame)>,
    pub notice: Option<(&'a str, &'a str)>,
    pub error: Option<&'a str>,
}

impl super::endpoints::ClientShellEndpoint {
    fn live_target(&self) -> Option<WindowTarget> {
        if !self.state.usable() {
            return None;
        }
        Some(WindowTarget {
            endpoint: self.endpoint_id.clone(),
            boot: self.snapshot()?.boot_id.clone(),
            generation: self.snapshot_generation()?,
        })
    }
}

pub(in crate::shell) fn live_hosts<'a>(
    entries: &'a [super::endpoints::ClientShellEndpoint],
    local: &'a shepr_config::MachineLabel,
) -> impl Iterator<Item = (&'a str, &'a ClientShellSnapshot, WindowTarget)> {
    entries.iter().filter_map(move |entry| {
        let target = entry.live_target()?;
        let label = entry.endpoint_id.display_label(local);
        Some((label, entry.snapshot()?, target))
    })
}

impl ClientShellState {
    pub(crate) fn live_hosts(
        &self,
    ) -> impl Iterator<Item = (&str, &ClientShellSnapshot, WindowTarget)> {
        live_hosts(&self.endpoints, &self.config.local_label)
    }

    pub(crate) fn window_endpoints(&self) -> impl Iterator<Item = EndpointView<'_>> {
        self.endpoints.iter().map(|entry| {
            let id = &entry.endpoint_id;
            let snapshot = entry.listed_snapshot();
            EndpointView {
                id,
                preview: self
                    .mode
                    .preview()
                    .filter(|p| &p.location.endpoint == id)
                    .map(|p| p.location.target),
                label: id.display_label(&self.config.local_label),
                status: entry.state.status(),
                machine: entry.machine_state(),
                diagnostic: self.machine_diagnostics.message(id),
                snapshot,
                hue_shared: self.config.host_hues.shared(id),
                agents: entry.agents_status(),
                colors: self
                    .config
                    .host_hues
                    .hue_for(id)
                    .and_then(|hue| self.host_pills.as_ref()?.colors(hue)),
                target: entry.live_target(),
            }
        })
    }

    pub(crate) fn window_agents(&self) -> impl Iterator<Item = AgentView<'_>> {
        self.endpoints
            .agent_panel_model
            .rows
            .iter()
            .map(|row| AgentView {
                endpoint: &row.endpoint_id,
                pane: row.agent.pane_id,
                folder: row.agent.folder.as_deref(),
                status: row.agent.status,
                focused: row.agent.focused,
                stale: row.stale,
            })
    }

    pub(crate) fn window_view(&self) -> WindowView<'_> {
        WindowView {
            presented: self.endpoints.presented(),
            live: self.endpoints.choice().live(),
            paired: self
                .endpoints
                .active
                .snapshot()
                .zip(self.presentation.surfaces.paired()),
            notice: self
                .notices
                .visible()
                .map(|card| (card.title.as_str(), card.body.as_str())),
            error: self.endpoint_error.message(),
        }
    }

    fn focused_restore_card(&self) -> bool {
        self.pane_surface().is_some_and(|surface| {
            surface
                .panes
                .iter()
                .any(|pane| pane.focused && pane.restore_buttons.is_some())
        })
    }

    pub(crate) fn sidebar_collapsed(&self) -> bool {
        self.chrome.collapsed()
    }

    fn binding_targets(&self) -> BindingTargets {
        let active = &self.endpoints.active;
        let pane = self.focused_pane_id();
        let split = self.presentation.surfaces.paired().and_then(|surface| {
            surface
                .panes
                .iter()
                .find(|p| p.focused && surface.panes.len() > 1)
                .map(|p| (p.rect, surface.frame.width(), surface.frame.height()))
        });
        BindingTargets {
            local_workspaces: active.snapshot().map_or(0, |s| s.workspaces.len()),
            agents: self.endpoints.agent_panel_model.targets().len(),
            workspace: self.workspace_action_id().is_some(),
            other_workspace: self.workspace_step(false).is_some(),
            pane: pane.is_some(),
            previous: active.previous_pane_id().is_some(),
            has_sibling: pane.and_then(|id| active.zoom_target(id)).is_some(),
            split,
        }
    }

    pub(crate) fn window_frame(&self, cols: u16, rows: u16) -> Option<WindowFrame> {
        self.window_view().paired?;
        let target = self
            .window_endpoints()
            .find(|e| Some(e.id) == self.endpoints.choice().live())?
            .target?;
        let composed = self.compose_frame(cols, rows)?;
        Some(WindowFrame {
            frame: composed.frame,
            accent: super::view::chrome_palette(self).border_focused,
            receipt: WindowReceipt(target.clone(), Box::new(composed.commit)),
            destination: WindowDestination {
                target,
                pane: self.focused_pane_id(),
                awaiting_restore: self.focused_restore_card(),
                panel: self.window_panel().map(std::sync::Arc::new),
                bindings: self.binding_targets(),
                notice_revision: self.notices.revision,
                notice: self
                    .window_view()
                    .notice
                    .map(|(a, b)| std::sync::Arc::new((a.to_owned(), b.to_owned()))),
                terminal: self.overlay.is_none() && self.mode.is(ClientShellMode::Terminal),
            },
            modal_paste: self.modal_paste_target_active(),
        })
    }

    fn native_input(&mut self, event: WindowInput) -> Option<ClientShellInput> {
        use shepr_termio::input::{
            mouse::{HostPixelExtent, HostPixels},
            raw_input::RawInputEvent,
        };
        let mut pixel_mouse = None;
        let event = match event {
            WindowInput::Key(key) => RawInputEvent::Key(key),
            WindowInput::Paste(text) => RawInputEvent::Paste(text),
            WindowInput::Copy => {
                let mut outcome = ClientShellInput::default();
                self.request_selection_copy(&mut outcome);
                return Some(outcome);
            }
            WindowInput::Commit(text) => {
                let mut outcome = ClientShellInput::default();
                self.route_committed_text(
                    text,
                    ClientPaneInputEvent::TextCommit,
                    &mut outcome,
                    &mut Default::default(),
                );
                return Some(outcome);
            }
            WindowInput::Mouse {
                kind,
                modifiers,
                grid,
                x,
                y,
                primary,
            } => {
                let cell = grid.cell().cell()?;
                let geometry = HostPixelExtent::new(
                    grid.cols(),
                    grid.rows(),
                    u32::from(grid.cols()) * cell.width().get(),
                    u32::from(grid.rows()) * cell.height().get(),
                )?;
                self.pointer.window_cell = geometry.cell_for_event(x, y, kind.to_host());
                pixel_mouse = Some(HostPixels { x, y, geometry });
                self.pointer.primary = primary;
                RawInputEvent::Mouse(crossterm::event::MouseEvent {
                    kind: kind.to_host(),
                    modifiers: modifiers.to_host(),
                    column: 0,
                    row: 0,
                })
            }
        };
        let outcome = self.handle_host_input(
            vec![crate::events::ParsedHostInput {
                event,
                pixel_mouse,
                keyboard_mode: shepr_termio::input::HostKeyboardInputMode::ReportAll,
            }],
            self.now,
        );
        self.pointer.primary = None;
        Some(outcome)
    }

    fn window_host_event(&mut self, event: Raw) -> ClientShellInput {
        self.handle_host_input(
            vec![crate::events::ParsedHostInput {
                event,
                pixel_mouse: None,
                keyboard_mode: self.host_keyboard_mode,
            }],
            self.now,
        )
    }

    pub(crate) fn speech_target<'a>(
        &self,
        destination: &'a WindowDestination,
    ) -> Option<(&'a WindowTarget, PublicPaneId)> {
        let target = &destination.target;
        let pane = destination.pane?;
        if !destination.terminal
            || destination.awaiting_restore
            || destination.panel.is_some()
            || self.endpoints.choice().live() != Some(&target.endpoint)
            || self
                .target_snapshot(&target.endpoint, &target.boot, target.generation)
                .is_none()
            || self.focused_pane_id() != Some(pane)
            || self.focused_restore_card()
            || !self.mode.is(ClientShellMode::Terminal)
            || self.overlay.is_some()
            || self.modal_paste_target_active()
        {
            return None;
        }
        Some((target, pane))
    }

    pub(crate) fn window_action(&mut self, action: WindowAction) -> Option<ClientShellInput> {
        let current = |target: &WindowTarget| {
            self.target_snapshot(&target.endpoint, &target.boot, target.generation)
                .is_some()
        };
        let shown = |target: &WindowTarget| {
            current(target) && self.endpoints.choice().live() == Some(&target.endpoint)
        };
        let mut outcome = ClientShellInput::default();
        match action {
            WindowAction::Drawn(WindowReceipt(target, commit)) if shown(&target) => {
                self.commit_frame(*commit);
            }
            WindowAction::Host(destination, event)
                if shown(&destination.target)
                    && destination.awaiting_restore == self.focused_restore_card()
                    && (matches!(event, WindowInput::Mouse { .. })
                        || destination.pane == self.focused_pane_id()) =>
            {
                // A release belongs to its lease. New input belongs to the panel
                // that was on screen when the window queued it.
                let release = matches!(
                    &event,
                    WindowInput::Key(key) if key.kind() == crossterm::event::KeyEventKind::Release
                );
                if !release {
                    let drawn = destination.panel.as_deref();
                    if drawn.map(|panel| &panel.subject) != self.panel_subject().as_ref() {
                        return None;
                    }
                    if let (Some(panel), WindowInput::Key(key)) = (drawn, &event)
                        && key.code == KeyCode::Enter
                    {
                        let button = match panel.subject {
                            Subject::Question(_) => {
                                if key.kind() != crossterm::event::KeyEventKind::Press {
                                    return None;
                                }
                                panel.buttons.iter().find(|button| {
                                    matches!(button.choice, Choice::Key(KeyCode::Enter, _))
                                })?
                            }
                            Subject::Navigator(_) => {
                                let selected = panel.rows.get(panel.selected?)?;
                                let live = self.window_panel()?;
                                if live.rows.get(live.selected?)?.choice != selected.choice {
                                    return None;
                                }
                                selected
                            }
                            _ => return self.native_input(event),
                        };
                        self.press_button(button.clone(), &mut outcome)?;
                        return Some(outcome);
                    }
                }
                return self.native_input(event);
            }
            WindowAction::Button(destination, button) if shown(&destination.target) => {
                self.press_button(*button, &mut outcome)?;
            }
            WindowAction::Binding(destination, binding)
                if shown(&destination.target)
                    && destination.pane == self.focused_pane_id()
                    && self.mode.is(ClientShellMode::Terminal)
                    && self.overlay.is_none()
                    && self.binding_targets().disabled(binding).is_none() =>
            {
                self.record_binding(&binding, &mut outcome);
            }
            WindowAction::PaneMenu(target, id) if shown(&target) && self.overlay.is_none() => {
                self.open_pane_context_menu(id, 0, 0);
                outcome.repaint = true;
            }
            WindowAction::WorkspaceMenu(target, id) if shown(&target) && self.overlay.is_none() => {
                self.open_workspace_context_menu(id, 0, 0);
                outcome.repaint = true;
            }
            WindowAction::DismissNotice(target, revision) if shown(&target) => {
                outcome.repaint |= self.notices.dismiss_if_current(revision);
            }
            WindowAction::NewWorkspace(target) if shown(&target) && self.overlay.is_none() => {
                self.open_new_workspace_overlay();
                outcome.repaint = true;
            }
            WindowAction::RenameWorkspace(target, id)
                if shown(&target) && self.overlay.is_none() =>
            {
                self.rename_workspace_by_id(id);
                outcome.repaint = true;
            }
            WindowAction::CloseWorkspace(target, id)
                if shown(&target) && self.overlay.is_none() =>
            {
                self.open_confirm_close_overlay(id);
                outcome.repaint = true;
            }
            WindowAction::Navigate(target, destination)
                if current(&target) && self.overlay.is_none() =>
            {
                self.focus_or_activate(
                    Location {
                        endpoint: target.endpoint,
                        target: destination,
                    },
                    &mut outcome,
                );
            }
            WindowAction::Machine(id, action) if self.machine_entry_action(&id) == Some(action) => {
                if let MachineAction::Restart(boot) = action {
                    self.confirm_machine_restart(boot, id, &mut outcome);
                } else {
                    self.activate_machine_entry(&id, &mut outcome);
                }
            }
            WindowAction::Command(target, command) if shown(&target) => {
                self.push_endpoint_command(command.into(), &mut outcome);
            }
            WindowAction::Focus(focused) => {
                return Some(self.window_host_event(if focused {
                    Raw::OuterFocusGained
                } else {
                    Raw::OuterFocusLost
                }));
            }
            WindowAction::Theme(update) => {
                // The GUI is its own terminal host. Use the TUI path so both
                // the shell and pane colour queries see the same palette.
                return Some(self.window_host_event(match update {
                    ClientHostThemeUpdate::DefaultColor { kind, color } => {
                        Raw::HostDefaultColor { kind, color }
                    }
                    ClientHostThemeUpdate::PaletteColors(colors) => {
                        Raw::HostPaletteColors { colors }
                    }
                    ClientHostThemeUpdate::Appearance(scheme) => {
                        Raw::HostColorSchemeChanged(scheme)
                    }
                }));
            }
            _ => return None,
        }
        Some(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{endpoints::snapshot, test_generation};
    use shepr_protocol::command::{EndpointAppCommand, PaneTarget};
    use shepr_test_fixtures::ValidatedClientConfigFixture as _;

    #[test]
    fn relative_workspaces_cross_machines_but_numbers_stay_local() {
        use crate::endpoint::EndpointFailureStatus;
        use KeybindAction::{NextWorkspace, PreviousWorkspace, SwitchWorkspace};

        let (mut shell, remote) = crate::shell::tests::state_with_remote();
        let targets = shell.binding_targets();
        assert!(targets.disabled(SwitchWorkspace(0)).is_none());
        assert!(targets.disabled(SwitchWorkspace(1)).is_some());
        assert!(
            shell
                .endpoint_command_for_action(SwitchWorkspace(1))
                .is_none()
        );
        for action in [PreviousWorkspace, NextWorkspace] {
            assert!(targets.disabled(action).is_none());
            let mut outcome = ClientShellInput::default();
            shell.record_binding(&action, &mut outcome);
            assert!(matches!(
                outcome.actions.as_slice(),
                [crate::shell::state::ClientShellAction::ActivateEndpoint(location)]
                    if location.endpoint == remote
            ));
        }
        shell.set_endpoint_status(&remote, EndpointFailureStatus::Reconnecting);
        assert!(shell.binding_targets().disabled(NextWorkspace).is_some());
        assert!(shell.workspace_step(true).is_none());
    }

    #[test]
    fn last_pane_tracks_removal_without_another_focus_change() {
        let (mut shell, _) = crate::shell::tests::state_with_remote();
        let mut projection = crate::shell::tests::snapshot();
        let mut second = projection.panes[0].clone();
        second.pane_id = crate::tests::test_pane_id("w1:p2");
        projection.focused_pane_id = Some(second.pane_id);
        projection.panes.push(second);
        shell.set_snapshot(Box::new(projection.clone()));
        let action = KeybindAction::LastPane;
        assert!(shell.binding_targets().disabled(action).is_none());
        assert!(shell.endpoint_command_for_action(action).is_some());
        projection.panes.remove(0);
        shell.set_snapshot(Box::new(projection));
        assert!(shell.binding_targets().disabled(action).is_some());
        assert!(shell.endpoint_command_for_action(action).is_none());
    }

    #[test]
    fn native_menu_keeps_confirmation_and_rejects_late_and_disabled_clicks() {
        let config = shepr_config::ValidatedClientConfig::test_default();
        let mut shell_config = crate::shell::ClientShellConfig::from_validated_config(&config);
        shell_config.set_window_bindings(config.window_keys.shell(), Vec::new());
        let mut shell = ClientShellState::new(shell_config);
        let id = ClientEndpointId::Local;
        shell.endpoint_connected(&id, test_generation(1));
        shell.set_endpoint_snapshot_for_generation(&id, test_generation(1), snapshot(&id, 1));
        let target = shell
            .window_endpoints()
            .next()
            .expect("local")
            .target
            .expect("live");
        let pane = shell.focused_pane_id().expect("pane");
        let dest = WindowDestination {
            target: target.clone(),
            pane: Some(pane),
            bindings: shell.binding_targets(),
            notice_revision: 0,
            notice: None,
            terminal: false,
            awaiting_restore: false,
            panel: None,
        };
        shell
            .window_action(WindowAction::WorkspaceMenu(target, *pane.workspace_id()))
            .expect("menu");
        let close = shell.window_panel().expect("menu").rows.remove(1);
        shell
            .window_action(close.press(dest.clone()))
            .expect("choose close");
        let dialog = std::sync::Arc::new(shell.window_panel().expect("confirmation"));
        assert!(dialog.body.contains("1 pane"));
        assert!(shell.window_action(close.press(dest.clone())).is_none());
        assert!(shell.ledger.is_empty());
        shell
            .window_action(dialog.buttons[0].press(dest.clone()))
            .expect("cancel");
        assert!(shell.overlay.is_none());
        let mut pinned = dest.clone();
        pinned.terminal = true;
        assert!(shell.speech_target(&pinned).is_some());
        shell.open_confirm_close_overlay(*pane.workspace_id());
        assert!(shell.speech_target(&pinned).is_none());
        let old_answer = dialog.buttons.last().expect("confirm").press(dest.clone());
        assert!(shell.window_action(old_answer).is_none());
        let mut drawn = dest.clone();
        drawn.panel = Some(std::sync::Arc::clone(&dialog));
        let enter = WindowInput::Key(shepr_term::key::TerminalKey::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        ));
        assert!(
            shell
                .window_action(WindowAction::Host(drawn, enter))
                .is_none()
        );
        assert!(shell.ledger.is_empty());
        let current = shell.window_panel().expect("reopened confirmation");
        shell
            .window_action(current.buttons[0].press(dest.clone()))
            .expect("cancel current dialog");
        shell.rename_workspace_by_id(*pane.workspace_id());
        let mut editor = dest.clone();
        editor.panel = Some(std::sync::Arc::new(shell.window_panel().expect("rename")));
        shell.overlay = None;
        shell.rename_workspace_by_id(*pane.workspace_id());
        assert!(
            shell
                .window_action(WindowAction::Host(editor, WindowInput::Paste("old".into())))
                .is_none()
        );
        shell.overlay = None;
        shell.open_pane_context_menu(pane, 0, 0);
        let menu = shell.window_panel().expect("pane");
        let zoom = menu
            .rows
            .iter()
            .find(|row| row.label == "Zoom in")
            .expect("zoom");
        assert!(menu.is_context_menu());
        assert!(!dialog.is_context_menu());
        assert!(dialog.is_dialog());
        assert!(!zoom.detail.is_empty());
        assert!(menu.rows.last().is_some_and(WindowButton::separator_before));
        let zoom_command = WindowCommand::list(&config.window_keys)
            .into_iter()
            .find(|c| c.binding == KeybindAction::Zoom)
            .expect("zoom");
        assert_eq!(zoom_command.keys, zoom.detail);
        assert!(dest.disabled_reason(zoom_command.binding()).is_some());
        let mut side = dest.clone();
        side.bindings.has_sibling = true;
        assert!(side.disabled_reason(zoom_command.binding()).is_none());
        side.bindings.split = Some((shepr_core::geometry::Rect::new(0, 0, 40, 24), 80, 24));
        for command in WindowCommand::list(&config.window_keys) {
            match command.binding {
                KeybindAction::FocusPaneLeft | KeybindAction::SwapPaneUp => {
                    assert!(side.disabled_reason(command.binding()).is_some());
                }
                KeybindAction::FocusPaneRight => {
                    assert!(side.disabled_reason(command.binding()).is_none());
                }
                _ => {}
            }
        }
        assert_eq!(zoom.disabled_reason, Some(NEEDS_SPLIT));
        assert_eq!(
            menu.rows
                .iter()
                .filter(|row| row.disabled_reason.is_some())
                .count(),
            1
        );
        assert!(shell.window_action(zoom.press(dest.clone())).is_none());
        assert!(shell.window_action(dialog.buttons[1].press(dest)).is_none());
        assert!(shell.ledger.is_empty());
    }

    #[test]
    fn native_help_moves_by_filtered_item_even_without_a_terminal_view() {
        use shepr_term::key::TerminalKey;
        let config = shepr_config::ValidatedClientConfig::test_default();
        let mut settings = crate::shell::ClientShellConfig::from_validated_config(&config);
        settings.set_window_bindings(
            config.window_keys.shell(),
            vec![
                ("Other".into(), "f1".into()),
                ("Speak here".into(), "alt".into()),
                ("Speak to Master".into(), "alt+shift".into()),
            ],
        );
        let mut shell = ClientShellState::new(settings);
        shell.record_binding(&KeybindAction::Help, &mut ClientShellInput::default());
        let ctx = crate::shell::view::resolve::overlay_context(&shell);
        let overlay = shell.overlay.as_ref().expect("help");
        assert!(
            overlay
                .layout(ratatui::layout::Rect::new(0, 0, 100, 40), &ctx)
                .is_none()
        );
        let press = |shell: &mut ClientShellState, code| {
            shell.route_overlay_key(
                &TerminalKey::new(code, KeyModifiers::NONE),
                &mut ClientShellInput::default(),
            );
        };
        press(&mut shell, KeyCode::End);
        assert_eq!(shell.window_panel().expect("end").selected, Some(2));
        press(&mut shell, KeyCode::Char('/'));
        assert!(shell.insert_overlay_text("SPEAK"));
        let panel = shell.window_panel().expect("filtered");
        assert_eq!(panel.selected, Some(0));
        assert_eq!(panel.rows.len(), 2);
        assert_eq!(panel.rows[0].help_id(), Some(1));
        press(&mut shell, KeyCode::PageDown);
        assert_eq!(shell.window_panel().expect("last match").selected, Some(1));
        press(&mut shell, KeyCode::Up);
        assert_eq!(shell.window_panel().expect("first match").selected, Some(0));
        assert!(shell.insert_overlay_text("zzz"));
        assert_eq!(shell.window_panel().expect("empty").selected, None);
        press(&mut shell, KeyCode::Esc);
        assert_eq!(shell.window_panel().expect("reset").rows.len(), 3);
    }

    #[test]
    fn palette_includes_actions_without_shortcuts() {
        let config = shepr_config::ValidatedClientConfig::test_default();
        let commands = WindowCommand::list(&config.window_keys);
        assert!(
            commands
                .iter()
                .any(|c| c.binding == KeybindAction::ClearPane && c.keys.is_empty())
        );
        assert!(
            commands
                .iter()
                .any(|c| c.binding == KeybindAction::Zoom && !c.keys.is_empty())
        );
    }

    #[test]
    fn an_old_window_action_cannot_cross_a_reconnect_to_the_same_boot() {
        let config = shepr_config::ValidatedClientConfig::test_default();
        let mut shell = ClientShellState::new(
            crate::shell::ClientShellConfig::from_validated_config(&config),
        );
        let id = ClientEndpointId::Local;
        let connect = |shell: &mut ClientShellState, position| {
            shell.endpoint_connected(&id, test_generation(position));
            shell.set_endpoint_snapshot_for_generation(
                &id,
                test_generation(position),
                snapshot(&id, 1),
            );
        };
        connect(&mut shell, 1);
        let target = shell
            .window_endpoints()
            .next()
            .expect("local")
            .target
            .expect("live");
        let pane_id = crate::tests::test_pane_id("w1:p1");
        let palette = WindowDestination {
            target: target.clone(),
            pane: Some(pane_id),
            bindings: shell.binding_targets(),
            notice_revision: 0,
            notice: None,
            terminal: true,
            awaiting_restore: false,
            panel: None,
        };
        assert!(palette.reached(&target, Some(pane_id)));
        assert!(!palette.reached(&target, None));
        connect(&mut shell, 2);
        let reconnected = shell
            .window_endpoints()
            .next()
            .expect("local")
            .target
            .expect("live");
        assert!(!palette.reached(&reconnected, Some(pane_id)));
        assert!(
            shell
                .window_action(WindowAction::Binding(palette, KeybindAction::Help))
                .is_none()
        );
        let workspace = shepr_protocol::WorkspaceId::FIRST;
        for action in [
            WindowAction::WorkspaceMenu(target.clone(), workspace),
            WindowAction::NewWorkspace(target.clone()),
            WindowAction::RenameWorkspace(target.clone(), workspace),
            WindowAction::CloseWorkspace(target.clone(), workspace),
        ] {
            assert!(shell.window_action(action).is_none());
        }
        assert!(shell.overlay.is_none());
        assert!(
            shell
                .window_action(WindowAction::Command(
                    target.clone(),
                    EndpointAppCommand::PaneClear(PaneTarget { pane_id })
                ))
                .is_none()
        );
        assert!(
            shell
                .window_action(WindowAction::Navigate(
                    target,
                    LocationTarget::Pane(pane_id)
                ))
                .is_none()
        );
        assert!(shell.ledger.is_empty());
    }
}
