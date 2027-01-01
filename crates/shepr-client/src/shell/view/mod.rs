//! The view model of the frame on screen. A composition has three phases:
//! `resolve::resolve_frame` lays out every element and resolves every scroll position,
//! `draw::draw_frame` draws only what the view says, and `commit_frame` is the one place a
//! composition writes shell state. The first two read the shell by shared reference; the
//! commit runs only after the host terminal took the frame.

mod draw;
pub(in crate::shell) use draw::chrome_palette;
pub(in crate::shell) mod list;
pub(in crate::shell) mod resolve;

use ratatui::layout::Rect;
use shepr_protocol::FrameData;
use shepr_term::scroll::ListScroll;

use crate::endpoint::ClientEndpointStatus;
use crate::shell::config::ClientShellLayout;
use crate::shell::navigation::location::{Location, PinnedLocation};
use crate::shell::overlays::{OverlayScroll, OverlayView};
use crate::shell::presentation::LastComposition;
use crate::shell::sidebar::layout::{AgentSlot, CollapsedSlot, ExpandedSlot, SidebarView};
use crate::shell::sidebar::scroll::SidebarScrollResolution;
use crate::shell::state::ClientShellState;

/// What the last composed frame shows and where. Produced by `resolve_frame`, drawn by
/// `draw_frame`, kept by `Presentation` until the next composition. Input aims at it because it
/// describes the screen.
pub(in crate::shell) struct ShellView {
    pub(in crate::shell) size: (u16, u16),
    /// The layout this frame was drawn with (`ClientShellState::layout` at `size`).
    pub(in crate::shell) layout: ClientShellLayout,
    /// The pane cells were drawn (a snapshot and a paired surface existed).
    has_surface: bool,
    placeholder: Option<Placeholder>,
    sidebar: SidebarView,
    /// The entry the sidebar highlights as selected: the Navigate selection (a workspace or
    /// an agent), or the pending workspace focus highlight outside Navigate.
    selected: Option<PinnedLocation>,
    /// The panes the surface drew, clipped to the pane area. Input aims at them only while
    /// `hits_live`; highlights and the copy cursor follow them either way.
    panes: Vec<PaneHit>,
    /// Empty when the mouse is not captured, the surface overflows its area, or the endpoint
    /// is unusable.
    splits: Vec<PaneSplitHit>,
    /// The presented endpoint is usable, so pane input has a target.
    hits_live: bool,
    /// The screen cell of the copy cursor, when its pane is drawn, coherent with the copy
    /// state, and the cursor row is inside the pane's viewport.
    copy_cursor: Option<(u16, u16)>,
    lifecycle: Option<LifecycleBanner>,
    notice: Option<NoticeCard>,
    mode_bar_area: Rect,
    /// The open overlay as laid out; `None` when no overlay is open or it does not fit.
    pub(in crate::shell) overlay: Option<OverlayView>,
    /// `ui.mouse_capture`: when false, the sidebar chrome hits are inert.
    chrome_armed: bool,
    /// The frame shows Master in place of the panes.
    master: bool,
    /// The connection or machine offer behind each sidebar row at composition.
    pins: Vec<crate::shell::endpoints::EndpointPin>,
}

struct Placeholder {
    area: Rect,
    message: String,
}

struct LifecycleBanner {
    rect: Rect,
    label: String,
    status: ClientEndpointStatus,
}

struct NoticeCard {
    revision: u64,
    rect: Rect,
}

/// A frame resolved but not yet drawn or stored.
struct ResolvedFrame {
    view: ShellView,
    sidebar: SidebarScrollResolution,
    /// A size change while navigating asked for the selected workspace to be revealed, and the
    /// sidebar had no body to reveal it in: the request stays pending.
    carry_selected_reveal: bool,
    overlay_scroll: Option<OverlayScroll>,
}

/// A frame drawn from a view: the cells and what the drawing did to pane output.
struct DrawnFrame {
    frame: FrameData,
    effects: LastComposition,
}

static EMPTY_VIEW: ShellView = ShellView::empty_at((0, 0));

impl ShellView {
    /// A view that shows nothing and offers no targets.
    const fn empty_at(size: (u16, u16)) -> Self {
        Self {
            size,
            layout: ClientShellLayout {
                sidebar: Rect::ZERO,
                pane_surface: Rect::ZERO,
            },
            has_surface: false,
            placeholder: None,
            sidebar: SidebarView::Hidden,
            selected: None,
            panes: Vec::new(),
            splits: Vec::new(),
            hits_live: false,
            copy_cursor: None,
            lifecycle: None,
            notice: None,
            mode_bar_area: Rect::ZERO,
            overlay: None,
            chrome_armed: false,
            master: false,
            pins: Vec::new(),
        }
    }

    pub(in crate::shell) fn pin(
        &self,
        id: &crate::endpoint::ClientEndpointId,
    ) -> Option<&crate::shell::endpoints::EndpointPin> {
        self.pins.iter().find(|pin| &pin.endpoint == id)
    }

    pub(in crate::shell) fn sidebar_area(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Hidden => Rect::default(),
            SidebarView::Collapsed(view) => view.area,
            SidebarView::Expanded(view) => view.area,
        }
    }

    pub(in crate::shell) fn master_button(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) if self.chrome_armed => view.master,
            SidebarView::Collapsed(view) if self.chrome_armed => view.master,
            _ => Rect::default(),
        }
    }

    pub(in crate::shell) fn empty_ref() -> &'static ShellView {
        &EMPTY_VIEW
    }

    /// The panes input can aim at: none while the endpoint is unusable.
    pub(in crate::shell) fn pane_hits(&self) -> &[PaneHit] {
        if self.hits_live { &self.panes } else { &[] }
    }

    pub(in crate::shell) fn pane_splits(&self) -> &[PaneSplitHit] {
        &self.splits
    }

    pub(in crate::shell) fn pane_hit_mut(
        &mut self,
        pane_id: &shepr_protocol::PublicPaneId,
    ) -> Option<&mut PaneHit> {
        self.panes.iter_mut().find(|hit| &hit.pane_id == pane_id)
    }

    pub(in crate::shell) fn machines(&self) -> impl Iterator<Item = &MachineHit> + '_ {
        let (collapsed, expanded): (&[CollapsedSlot], &[ExpandedSlot]) =
            match (&self.sidebar, self.chrome_armed) {
                (SidebarView::Collapsed(view), true) => {
                    (view.workspaces.slots.as_slice(), Default::default())
                }
                (SidebarView::Expanded(view), true) => {
                    (Default::default(), view.workspaces.slots.as_slice())
                }
                _ => (Default::default(), Default::default()),
            };
        collapsed
            .iter()
            .filter_map(|slot| match slot {
                CollapsedSlot::Machine { hit, .. } => Some(hit),
                CollapsedSlot::Workspace { machine, .. } => machine.as_ref().map(|(hit, _)| hit),
            })
            .chain(expanded.iter().filter_map(|slot| match slot {
                ExpandedSlot::Machine { hit, .. }
                | ExpandedSlot::MachineEntry { machine: hit, .. } => Some(hit),
                ExpandedSlot::Workspace { machine, .. } => machine.as_ref(),
            }))
    }

    /// The configured machines' state entries the expanded sidebar draws.
    pub(in crate::shell) fn machine_entries(&self) -> impl Iterator<Item = &MachineEntryHit> + '_ {
        let expanded: &[ExpandedSlot] = match (&self.sidebar, self.chrome_armed) {
            (SidebarView::Expanded(view), true) => view.workspaces.slots.as_slice(),
            _ => Default::default(),
        };
        expanded.iter().filter_map(|slot| match slot {
            ExpandedSlot::MachineEntry { hit, .. } => Some(hit),
            ExpandedSlot::Machine { .. } | ExpandedSlot::Workspace { .. } => None,
        })
    }

    pub(in crate::shell) fn workspaces(
        &self,
    ) -> impl DoubleEndedIterator<Item = &WorkspaceHit> + '_ {
        let (collapsed, expanded): (&[CollapsedSlot], &[ExpandedSlot]) =
            match (&self.sidebar, self.chrome_armed) {
                (SidebarView::Collapsed(view), true) => {
                    (view.workspaces.slots.as_slice(), Default::default())
                }
                (SidebarView::Expanded(view), true) => {
                    (Default::default(), view.workspaces.slots.as_slice())
                }
                _ => (Default::default(), Default::default()),
            };
        collapsed
            .iter()
            .filter_map(|slot| match slot {
                CollapsedSlot::Workspace { hit, .. } => Some(hit),
                CollapsedSlot::Machine { .. } => None,
            })
            .chain(expanded.iter().filter_map(|slot| match slot {
                ExpandedSlot::Workspace { hit, .. } => Some(hit),
                ExpandedSlot::Machine { .. } | ExpandedSlot::MachineEntry { .. } => None,
            }))
    }

    pub(in crate::shell) fn agents(&self) -> impl Iterator<Item = &AgentHit> + '_ {
        let slots: &[AgentSlot] = match (&self.sidebar, self.chrome_armed) {
            (SidebarView::Collapsed(view), true) => view.agents.as_slice(),
            (SidebarView::Expanded(view), true) => view
                .agents
                .as_ref()
                .and_then(|panel| panel.list.as_ref())
                .map_or(Default::default(), |list| list.slots.as_slice()),
            _ => Default::default(),
        };
        slots.iter().map(|slot| &slot.hit)
    }

    /// How many leading agent panel rows navigate mode can select with this sidebar, or
    /// `None` for all of them. The expanded panel scrolls to any row, unless it is
    /// folded away or too short to show one, which leaves none. The collapsed column
    /// does not scroll, so only the rows it has room for. With no sidebar on screen (a
    /// terminal too narrow for one) no list is shown, and the agents stay selectable like
    /// the workspaces.
    pub(in crate::shell) fn agent_navigation_limit(&self) -> Option<usize> {
        match &self.sidebar {
            SidebarView::Hidden => None,
            SidebarView::Collapsed(view) => Some(view.agent_capacity),
            SidebarView::Expanded(_) => {
                let shows_rows = self.agent_list().is_some_and(|list| !list.body.is_empty());
                (!shows_rows).then_some(0)
            }
        }
    }

    /// The workspace list's body, collapsed or expanded.
    pub(in crate::shell) fn workspace_body(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Hidden => Rect::default(),
            SidebarView::Collapsed(view) => view.workspaces.body,
            SidebarView::Expanded(view) => view.workspaces.body,
        }
    }

    /// The highest start the workspace list can scroll to.
    pub(in crate::shell) fn workspace_max_scroll(&self) -> usize {
        match &self.sidebar {
            SidebarView::Hidden => 0,
            SidebarView::Collapsed(view) => view.workspaces.scroll.max_start(),
            SidebarView::Expanded(view) => view.workspaces.scroll.max_start(),
        }
    }

    /// The expanded workspace list's scroll, which its scrollbar drags.
    pub(in crate::shell) fn workspace_scroll_metrics(&self) -> Option<ListScroll> {
        match &self.sidebar {
            SidebarView::Expanded(view) => Some(view.workspaces.scroll),
            SidebarView::Hidden | SidebarView::Collapsed(_) => None,
        }
    }

    pub(in crate::shell) fn workspace_scrollbar(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) if self.chrome_armed => {
                view.workspaces.scrollbar.unwrap_or_default()
            }
            _ => Rect::default(),
        }
    }

    fn agent_list(&self) -> Option<&crate::shell::view::list::ListView<AgentSlot>> {
        match &self.sidebar {
            SidebarView::Expanded(view) => {
                view.agents.as_ref().and_then(|panel| panel.list.as_ref())
            }
            SidebarView::Hidden | SidebarView::Collapsed(_) => None,
        }
    }

    pub(in crate::shell) fn agent_body(&self) -> Rect {
        self.agent_list()
            .map_or_else(Rect::default, |list| list.body)
    }

    pub(in crate::shell) fn agent_max_scroll(&self) -> usize {
        self.agent_list().map_or(0, |list| list.scroll.max_start())
    }

    /// The agent list's scroll, which its scrollbar drags. `None` without rows.
    pub(in crate::shell) fn agent_scroll_metrics(&self) -> Option<ListScroll> {
        self.agent_list()
            .filter(|list| !list.slots.is_empty())
            .map(|list| list.scroll)
    }

    pub(in crate::shell) fn agent_scrollbar(&self) -> Rect {
        if !self.chrome_armed {
            return Rect::default();
        }
        self.agent_list()
            .and_then(|list| list.scrollbar)
            .unwrap_or_default()
    }

    pub(in crate::shell) fn agent_sort_toggle(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) if self.chrome_armed => view
                .agents
                .as_ref()
                .and_then(|panel| panel.sort_toggle)
                .unwrap_or_default(),
            _ => Rect::default(),
        }
    }

    /// The sidebar's draggable right edge, expanded or collapsed.
    pub(in crate::shell) fn sidebar_divider(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) if self.chrome_armed => view.divider,
            SidebarView::Collapsed(view) if self.chrome_armed => view.divider,
            _ => Rect::default(),
        }
    }

    pub(in crate::shell) fn section_divider(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) if self.chrome_armed => view.section_divider,
            _ => Rect::default(),
        }
    }

    /// The collapsed sidebar's expand button. The expanded sidebar has none: dragging its
    /// edge below the minimum width collapses it.
    pub(in crate::shell) fn sidebar_toggle(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Collapsed(view) => view.toggle,
            SidebarView::Hidden | SidebarView::Expanded(_) => Rect::default(),
        }
    }

    /// Only drawn, and so only offered, with the mouse captured.
    pub(in crate::shell) fn new_workspace(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) => view
                .footer
                .as_ref()
                .map_or_else(Rect::default, |footer| footer.new_workspace),
            SidebarView::Hidden | SidebarView::Collapsed(_) => Rect::default(),
        }
    }

    /// Only drawn, and so only offered, with the mouse captured.
    pub(in crate::shell) fn global_launcher(&self) -> Rect {
        match &self.sidebar {
            SidebarView::Expanded(view) => view
                .footer
                .as_ref()
                .map_or_else(Rect::default, |footer| footer.global_launcher),
            SidebarView::Hidden | SidebarView::Collapsed(_) => Rect::default(),
        }
    }

    pub(in crate::shell) fn notice_at(&self, point: (u16, u16)) -> Option<(u64, Rect)> {
        let card = self.notice.as_ref()?;
        crate::shell::input::hit_test::contains(card.rect, point)
            .then_some((card.revision, card.rect))
    }

    pub(in crate::shell) fn notification_toast(&self) -> Rect {
        self.notice
            .as_ref()
            .map_or_else(Rect::default, |notice| notice.rect)
    }
}

#[derive(Clone)]
pub(in crate::shell) struct MachineHit {
    pub(in crate::shell) rect: Rect,
    pub(in crate::shell) status_badge: Rect,
    pub(in crate::shell) location: Location,
}

/// A configured machine's state entry on screen.
#[derive(Clone)]
pub(in crate::shell) struct MachineEntryHit {
    pub(in crate::shell) rect: Rect,
    /// The machine the entry belongs to.
    pub(in crate::shell) location: Location,
    /// The entry offers an action: clicking it acts.
    pub(in crate::shell) actionable: bool,
}

#[derive(Clone)]
pub(in crate::shell) struct PaneHit {
    pub(in crate::shell) rect: Rect,
    pub(in crate::shell) content_rect: Rect,
    pub(in crate::shell) scrollbar_rect: Option<Rect>,
    pub(in crate::shell) scroll: Option<shepr_term::ScrollMetrics>,
    pub(in crate::shell) pane_id: shepr_protocol::PublicPaneId,
    pub(in crate::shell) focused: bool,
    pub(in crate::shell) restore_buttons: Option<[shepr_protocol::SurfaceRect; 2]>,
    pub(in crate::shell) mouse_reporting: bool,
    pub(in crate::shell) pixel_mouse: shepr_term::mouse::PanePixelMouse,
    /// The pane's content size in cells as the server laid it out, width then
    /// height, whether or not the clip cut it. `content_rect` is only the visible part.
    pub(in crate::shell) pane_size: (u16, u16),
    /// The pane's full content grid when it is shown unclipped, `None` when
    /// the clip cut it (pixels cannot be mapped then).
    pub(in crate::shell) presented: Option<shepr_core::geometry::GridSize>,
}

/// A surface-local wire rect placed on screen with the pane surface's top-left
/// cell at `origin`. Every hit rect (panes and splits) is translated here.
/// Surface-local rects stay the protocol's `SurfaceRect` and screen rects are
/// ratatui `Rect`s, so the two cannot be mixed up without a conversion; a
/// separate screen rect type would add churn without closing a gap.
fn surface_rect_on_screen(origin: (u16, u16), rect: shepr_protocol::SurfaceRect) -> Rect {
    Rect::new(
        origin.0.saturating_add(rect.x),
        origin.1.saturating_add(rect.y),
        rect.width,
        rect.height,
    )
}

impl PaneHit {
    /// The drawn part of the pane's content, columns then rows, counted from its top-left
    /// cell. It is `pane_size` unless the clip cut the pane.
    pub(in crate::shell) fn visible_size(&self) -> (u16, u16) {
        (
            self.content_rect.width.min(self.pane_size.0),
            self.content_rect.height.min(self.pane_size.1),
        )
    }

    /// Builds a hit from a wire pane, whose rects are surface-local, by
    /// translating them to screen cells and clipping them to `clip`.
    pub(in crate::shell) fn from_wire(
        pane: &shepr_protocol::PaneSurfacePane,
        origin: (u16, u16),
        clip: Rect,
    ) -> Option<Self> {
        let offset = |rect| surface_rect_on_screen(origin, rect);
        let content_rect = offset(pane.content_rect);
        let visible_inner = content_rect.intersection(clip);
        if visible_inner.is_empty() {
            return None;
        }
        let clipped = content_rect != visible_inner;
        Some(Self {
            rect: offset(pane.rect).intersection(clip),
            content_rect: visible_inner,
            scrollbar_rect: pane
                .scrollbar_rect
                .map(offset)
                .map(|rect| rect.intersection(clip))
                .filter(|rect| !rect.is_empty()),
            scroll: pane.scroll,
            pane_id: pane.pane_id,
            focused: pane.focused,
            restore_buttons: pane.restore_buttons,
            mouse_reporting: pane.mouse_reporting,
            pixel_mouse: pane.pixel_mouse,
            pane_size: (pane.content_rect.width, pane.content_rect.height),
            presented: shepr_core::geometry::GridSize::new(
                pane.content_rect.width,
                pane.content_rect.height,
            )
            .filter(|_| !clipped),
        })
    }
}

#[derive(Clone)]
pub(in crate::shell) struct PaneSplitHit {
    pub(in crate::shell) workspace_id: shepr_protocol::WorkspaceId,
    pub(in crate::shell) direction: shepr_protocol::PaneSurfaceSplitDirection,
    pub(in crate::shell) pos: u16,
    pub(in crate::shell) area: Rect,
    pub(in crate::shell) hit_rect: Rect,
    pub(in crate::shell) path: Vec<shepr_core::layout::SplitBranch>,
    /// The layout epoch the server published `path` at.
    pub(in crate::shell) epoch: shepr_core::layout::LayoutEpoch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct AgentHit {
    pub(in crate::shell) rect: Rect,
    pub(in crate::shell) location: Location,
}

#[derive(Clone)]
pub(in crate::shell) struct WorkspaceHit {
    pub(in crate::shell) rect: Rect,
    pub(in crate::shell) location: Location,
}

/// A frame composed but not yet on screen: the cells to write to the host, and what
/// composing them decided, which the shell keeps only once the host took the cells.
pub(crate) struct ComposedFrame {
    pub(crate) frame: FrameData,
    pub(crate) commit: FrameCommit,
}

/// What a composition decided (the view, scroll positions and drawing effects), held
/// until the frame it belongs to reaches the host.
pub(crate) struct FrameCommit {
    master: Option<Box<super::master::Painted>>,
    notice_revision: u64,
    resolved: ResolvedFrame,
    effects: LastComposition,
}

impl ClientShellState {
    /// Composes one frame: resolves the view and draws it, both by shared reference.
    /// Nothing is stored: the caller writes the frame to the host and then hands the
    /// commit to `commit_frame`, so a frame the host refused leaves no trace (a notice's
    /// lifetime does not start, a reveal stays pending, input keeps aiming at the frame
    /// on screen). `None` when the presented surface is held unpaired (the last frame
    /// stays on screen) or the canvas refuses (likewise).
    pub(crate) fn compose_frame(&self, cols: u16, rows: u16) -> Option<ComposedFrame> {
        if self.master_open() {
            // Master has no pane layer. It can render even while the
            // selected machine is missing a matching surface.
            let (frame, painted, sidebar) = self.draw_master(cols, rows)?;
            return Some(ComposedFrame {
                frame,
                commit: FrameCommit {
                    master: Some(Box::new(painted)),
                    notice_revision: self.notices.revision,
                    resolved: ResolvedFrame {
                        // Master and the sidebar beside it: no panes, splits or overlay.
                        view: ShellView {
                            sidebar,
                            chrome_armed: self.config.mouse_capture,
                            master: true,
                            pins: self.endpoints.pins(),
                            ..ShellView::empty_at((cols, rows))
                        },
                        sidebar: Default::default(),
                        carry_selected_reveal: false,
                        overlay_scroll: None,
                    },
                    effects: LastComposition {
                        pane_cells_occluded: true,
                        pane_cursor_overridden: true,
                    },
                },
            });
        }
        // A closed Master must not stay on screen while keys go to a pane behind it, so its
        // frame is replaced even before the panes can be drawn again.
        if !self.presentation.shown().master
            && !self
                .presentation
                .can_draw(self.endpoints.active.snapshot().is_some())
        {
            return None;
        }
        let resolved = resolve::resolve_frame(self, cols, rows);
        let drawn = draw::draw_frame(self, &resolved.view)?;
        Some(ComposedFrame {
            frame: drawn.frame,
            commit: FrameCommit {
                master: None,
                notice_revision: self.notices.revision,
                resolved,
                effects: drawn.effects,
            },
        })
    }

    /// Keeps what a composition decided, once its frame is on screen. The one place a
    /// composition writes shell state.
    pub(crate) fn commit_frame(&mut self, commit: FrameCommit) {
        let FrameCommit {
            master,
            resolved,
            effects,
            notice_revision,
        } = commit;
        if let Some(painted) = master {
            self.commit_master(*painted);
            if !self.config.native_window {
                self.notices.hold();
            }
            self.presentation.commit(resolved.view, effects, self.now);
            return;
        }
        self.sidebar_scroll.commit(&resolved.sidebar);
        if resolved.carry_selected_reveal {
            self.sidebar_scroll.reveal_selected_workspace();
        }
        // The scroll an overlay resolved is stored with the frame, so input moves from what
        // was drawn. An overlay that did not fit resolved nothing and keeps its scroll.
        // A delayed window receipt may refer to a different overlay. Only
        // accept a scroll the current overlay would still resolve itself.
        if let Some(scroll) = resolved.overlay_scroll
            && (!self.config.native_window
                || self.overlay.as_ref().is_some_and(|overlay| {
                    let (cols, rows) = resolved.view.size;
                    overlay
                        .layout(Rect::new(0, 0, cols, rows), &resolve::overlay_context(self))
                        .and_then(|(_, position)| position)
                        .as_ref()
                        == Some(&scroll)
                }))
            && let Some(overlay) = self.overlay.as_mut()
        {
            overlay.commit_scroll(scroll);
        }
        // Native cards are painted separately. A terminal card needs room
        // for actual text before its first successful frame starts the clock.
        let readable = self.config.native_window
            || resolved.view.notice.as_ref().is_some_and(|card| {
                self.notices.visible().is_some_and(|notice| {
                    let height = if notice.body.is_empty() { 3 } else { 4 };
                    card.rect.width >= crate::limits::NOTICE_CARD_READABLE_WIDTH
                        && card.rect.height >= height
                })
            });
        if self.notices.revision == notice_revision {
            if readable {
                self.notices.drawn(self.now);
            } else {
                self.notices.hold();
            }
        }
        // Several drags can share one deadline. In the asynchronous
        // window only the timer knows that all of them have been seen.
        if !self.config.native_window {
            self.mouse_selection.frame_drawn();
        }
        self.presentation.commit(resolved.view, effects, self.now);
    }

    /// The view of the frame on screen, `None` before the first frame is drawn.
    pub(in crate::shell) fn view(&self) -> Option<&ShellView> {
        self.presentation.view()
    }

    /// The panes of the frame on screen that input can aim at.
    pub(in crate::shell) fn pane_hits(&self) -> &[PaneHit] {
        self.presentation.pane_hits()
    }
}

impl ClientShellState {
    /// Composes a frame and commits it at once, as if the host took it.
    #[cfg(test)]
    pub(crate) fn compose(&mut self, cols: u16, rows: u16) -> Option<FrameData> {
        let ComposedFrame { frame, commit } = self.compose_frame(cols, rows)?;
        self.commit_frame(commit);
        Some(frame)
    }
}

// The overlay readers below are for tests: overlay input reads the `OverlayView` itself.
#[cfg(test)]
impl ShellView {
    pub(in crate::shell) fn help_popup(&self) -> Rect {
        match &self.overlay {
            Some(OverlayView::Help(help)) => help.popup,
            _ => Rect::default(),
        }
    }

    pub(in crate::shell) fn navigator_popup(&self) -> Rect {
        match &self.overlay {
            Some(OverlayView::Navigator(navigator)) => navigator.popup,
            _ => Rect::default(),
        }
    }

    pub(in crate::shell) fn navigator_search(&self) -> Rect {
        match &self.overlay {
            Some(OverlayView::Navigator(navigator)) => navigator.search,
            _ => Rect::default(),
        }
    }

    pub(in crate::shell) fn navigator_scrollbar(&self) -> Rect {
        match &self.overlay {
            Some(OverlayView::Navigator(navigator)) => navigator.list.scrollbar.unwrap_or_default(),
            _ => Rect::default(),
        }
    }

    pub(in crate::shell) fn navigator_scroll_metrics(&self) -> Option<ListScroll> {
        match &self.overlay {
            Some(OverlayView::Navigator(navigator)) => Some(navigator.list.scroll),
            _ => None,
        }
    }

    /// The navigator's drawn rows with their targets, top to bottom.
    pub(in crate::shell) fn navigator_rows(&self) -> impl Iterator<Item = (Rect, &Location)> + '_ {
        let navigator = match &self.overlay {
            Some(OverlayView::Navigator(navigator)) => Some(navigator),
            _ => None,
        };
        navigator.into_iter().flat_map(|navigator| {
            navigator.list.slots.iter().filter_map(move |slot| {
                navigator
                    .rows
                    .get(slot.row)
                    .map(|row| (slot.rect, &row.target))
            })
        })
    }

    pub(in crate::shell) fn global_menu_rows(&self) -> &[(Rect, usize)] {
        match &self.overlay {
            Some(OverlayView::GlobalMenu(menu)) => &menu.rows,
            _ => &[],
        }
    }

    pub(in crate::shell) fn context_menu_rows(&self) -> &[(Rect, usize)] {
        match &self.overlay {
            Some(OverlayView::ContextMenu(menu)) => &menu.rows,
            _ => &[],
        }
    }
}

#[cfg(test)]
impl ShellView {
    /// The screen cell the copy cursor was drawn at, if it was drawn.
    pub(in crate::shell) fn copy_cursor(&self) -> Option<(u16, u16)> {
        self.copy_cursor
    }
}

#[cfg(test)]
impl ClientShellState {
    pub(in crate::shell) fn drawn(&self) -> &ShellView {
        self.view().expect("no frame was drawn")
    }

    pub(crate) fn click_drawn_notice(&mut self) {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use shepr_termio::input::raw_input::RawInputEvent;

        let rect = self.drawn().notification_toast();
        assert!(!rect.is_empty());
        self.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: rect.x,
            row: rect.y,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })]);
    }

    pub(in crate::shell) fn pane_hits_mut(&mut self) -> &mut Vec<PaneHit> {
        &mut self
            .presentation
            .view_mut()
            .expect("no frame was drawn")
            .panes
    }
}

#[cfg(test)]
impl ShellView {
    /// A view whose expanded sidebar lists `hit` as its one machine row.
    pub(in crate::shell) fn with_machine_hit(
        hit: MachineHit,
        endpoints: &crate::shell::endpoints::Endpoints,
    ) -> Self {
        let area = Rect::new(0, 0, 24, 10);
        let mut view = Self::empty_at((80, 24));
        view.sidebar = SidebarView::Expanded(crate::shell::sidebar::layout::ExpandedSidebarView {
            area,
            master: Rect::default(),
            divider: Rect::default(),
            section_divider: Rect::default(),
            workspace_area: area,
            workspaces: list::ListView {
                body: area,
                scroll: ListScroll::new(0, 0, 0),
                scrollbar: None,
                slots: vec![ExpandedSlot::Machine { hit, endpoint: 0 }],
            },
            drop_indicator: None,
            footer: None,
            agents: None,
        });
        view.pins = endpoints.pins();
        view.chrome_armed = true;
        view
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::config::ClientShellConfig;
    use crate::shell::notices::NoticeCause;
    use crate::shell::state::ClientShellState;
    use shepr_config::ClientConfig;
    use shepr_protocol::FrameData;

    fn frame_row_text(frame: &FrameData, y: u16) -> String {
        let start = usize::from(y) * usize::from(frame.width());
        frame.cells()[start..start + usize::from(frame.width())]
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect()
    }

    #[test]
    fn a_collapsed_sidebar_is_always_the_compact_strip() {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        state.chrome.set_collapsed(true);
        state.set_snapshot(Box::new(crate::shell::tests::snapshot()));

        state.compose(80, 12).expect("collapsed frame");

        assert_eq!(state.drawn().layout.sidebar.width, 4);
        assert_eq!(state.drawn().layout.pane_surface.x, 4);
    }

    #[test]
    fn a_terminal_too_narrow_for_a_sidebar_composes_without_one() {
        for collapsed in [false, true] {
            let mut state =
                ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
            state.chrome.set_collapsed(collapsed);

            state.compose(1, 12).expect("one-column frame");

            let drawn = state.drawn();
            assert_eq!(drawn.layout.sidebar.width, 0, "collapsed {collapsed}");
            assert_eq!(drawn.layout.pane_surface.width, 1, "collapsed {collapsed}");
            assert_eq!(drawn.workspace_body(), ratatui::layout::Rect::default());
        }
    }

    #[test]
    fn online_placeholder_notice_starts_below_the_expanded_sidebar_header() {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        state.chrome.set_collapsed(false);
        state.chrome.set_width(24);
        state.set_snapshot(Box::new(crate::shell::tests::snapshot()));
        assert!(state.notices.push(
            NoticeCause::SelectionEmpty,
            "Server unavailable",
            "Waiting for the server",
        ));

        let frame = state.compose(80, 12).expect("placeholder frame");

        assert!(frame_row_text(&frame, 1).contains("workspaces"));
        assert!(state.drawn().notification_toast().y >= 1);
    }

    /// The text of each row of `area` in `frame`.
    fn region_text(frame: &FrameData, area: ratatui::layout::Rect) -> Vec<String> {
        (area.y..area.bottom())
            .map(|y| {
                let start = usize::from(y) * usize::from(frame.width()) + usize::from(area.x);
                frame.cells()[start..start + usize::from(area.width)]
                    .iter()
                    .map(|cell| cell.symbol.as_str())
                    .collect()
            })
            .collect()
    }

    /// A shell with an expanded 24-column sidebar and a workspace snapshot, presenting a pane
    /// surface when `with_surface`.
    fn shell_beside_a_sidebar(with_surface: bool) -> ClientShellState {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        state.chrome.set_collapsed(false);
        state.chrome.set_width(24);
        state.set_snapshot(Box::new(crate::shell::tests::snapshot()));
        if with_surface {
            let generation = state
                .endpoints
                .active
                .generation()
                .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST);
            state.receive_pane_surface_from(crate::shell::tests::surface(), generation);
        }
        state
    }

    /// An automatic notice whose body is one line far wider than any pane area.
    fn push_wide_notice(state: &mut ClientShellState) {
        assert!(state.notices.push(
            NoticeCause::SelectionEmpty,
            "Server unavailable",
            "x".repeat(300),
        ));
    }

    #[test]
    fn a_card_hides_only_the_cursor_it_covers() {
        let mut state = shell_beside_a_sidebar(true);
        let before = state.compose(80, 24).expect("pane");
        let cursor = before.cursor().expect("pane cursor");
        assert!(
            state
                .notices
                .push(NoticeCause::SelectionEmpty, "short", "body")
        );
        let beside = state.compose(80, 24).expect("short card");
        assert_eq!(beside.cursor(), Some(cursor));
        state.click_drawn_notice();
        push_wide_notice(&mut state);
        let covered = state.compose(80, 24).expect("wide card");
        assert!(state.drawn().notice_at((cursor.x, cursor.y)).is_some());
        assert!(covered.cursor().is_none());
        state.click_drawn_notice();
        assert_eq!(state.compose(80, 24).expect("pane").cursor(), Some(cursor));
    }

    #[test]
    fn tiny_frames_wait_for_readable_text_and_cards_paint_over_menus() {
        let mut state = shell_beside_a_sidebar(false);
        push_wide_notice(&mut state);
        state.compose(80, 3).expect("border only");
        assert!(state.notices.deadline().is_none());
        state.compose(1, 12).expect("one column");
        assert!(state.notices.deadline().is_none());
        state.toggle_global_menu();
        let frame = state.compose(80, 24).expect("menu and card");
        let card = state.drawn().notification_toast();
        assert!(frame_row_text(&frame, card.y + 1).contains("Server unavailable"));
        assert!(frame_row_text(&frame, card.bottom() - 1).contains("v more"));
        assert!(state.notices.deadline().is_some());
    }

    /// A question too large to sit beside the card hides it, and the card then gets its whole
    /// lifetime after the answer.
    #[test]
    fn a_card_waits_while_it_would_cover_a_question() {
        let mut state = shell_beside_a_sidebar(true);
        push_wide_notice(&mut state);
        state.compose(80, 24).expect("card");
        assert!(state.notices.deadline().is_some());

        let workspace = state.workspace_action_id().expect("workspace");
        state.open_confirm_close_overlay(workspace);
        state.compose(80, 12).expect("question");
        assert!(state.drawn().overlay.is_some());
        assert!(state.drawn().notification_toast().is_empty());
        assert!(state.notices.deadline().is_none());
        assert!(state.notices.visible().is_some());

        // Too small for the question: the hint about it is not covered either.
        state.compose(80, 4).expect("hint");
        assert!(state.drawn().overlay.is_none());
        assert!(state.drawn().notification_toast().is_empty());

        state.overlay = None;
        state.compose(80, 24).expect("card again");
        assert!(!state.drawn().notification_toast().is_empty());
        assert!(state.notices.deadline().is_some());
    }

    #[test]
    fn every_press_and_wheel_on_a_card_stops_at_the_card() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        use shepr_termio::input::raw_input::RawInputEvent;

        let mut state = shell_beside_a_sidebar(true);
        push_wide_notice(&mut state);
        state.compose(80, 24).expect("card");
        let rect = state.drawn().notification_toast();
        for kind in [
            MouseEventKind::Down(MouseButton::Right),
            MouseEventKind::Down(MouseButton::Middle),
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ] {
            let outcome = state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
                kind,
                column: rect.x,
                row: rect.y,
                modifiers: crossterm::event::KeyModifiers::NONE,
            })]);
            assert!(outcome.actions.is_empty(), "{kind:?}");
            assert!(outcome.requests.is_empty(), "{kind:?}");
            assert!(state.overlay.is_none(), "{kind:?}");
            assert!(state.notices.visible().is_some(), "{kind:?}");
        }
    }

    #[test]
    fn a_delayed_paint_does_not_start_the_replacement_notice_or_clear_a_new_selection_timer() {
        let mut state = shell_beside_a_sidebar(true);
        state.config.native_window = true;
        state.mouse_selection.repaint_deadline = Some(state.now);
        push_wide_notice(&mut state);
        let old = state.compose_frame(80, 24).expect("first frame");
        assert!(state.notices.dismiss_if_current(state.notices.revision));
        push_wide_notice(&mut state);
        state.mouse_selection.repaint_deadline = Some(state.now);
        state.commit_frame(old.commit);
        assert!(state.notices.deadline().is_none());
        assert_eq!(state.mouse_selection.repaint_deadline, Some(state.now));
        assert!(state.drawn().has_surface);
        assert!(state.tick_selection_autoscroll(state.now).repaint);
        state.compose(80, 24).expect("replacement frame");
        assert!(state.notices.deadline().is_some());
        assert!(state.mouse_selection.repaint_deadline.is_none());
    }

    /// The window lays the navigator out through the shell and paints asynchronously. Its help
    /// is the window's own list and resolves no scroll here.
    #[test]
    fn a_delayed_paint_does_not_rewind_the_navigator_scroll() {
        use crate::shell::overlays::{Overlay, OverlayScroll};
        let mut state = shell_beside_a_sidebar(true);
        state.config.native_window = true;
        state.open_navigator_overlay();
        let old = state.compose_frame(80, 24).expect("navigator");
        assert!(matches!(
            old.commit.resolved.overlay_scroll,
            Some(OverlayScroll::Navigator(0))
        ));

        // The selection moves far down before the first paint is acknowledged.
        let mut projected = crate::shell::tests::snapshot();
        for index in 2..=60 {
            let mut pane = projected.panes[0].clone();
            pane.pane_id = shepr_protocol::PublicPaneId::new(
                &crate::tests::test_workspace_id("w1"),
                shepr_protocol::PanePublicNumber::new(index).expect("nonzero test number"),
            );
            pane.label = Some(format!("agent {index}"));
            projected.panes.push(pane);
        }
        state.set_snapshot(Box::new(projected));
        let Some(Overlay::Navigator(navigator)) = state.overlay.as_mut() else {
            panic!("navigator closed")
        };
        navigator.selected = state
            .endpoints
            .navigator_index
            .rows(state.endpoints.presented(), navigator)
            .last()
            .map(|row| row.target.clone());
        navigator.scroll = 5;

        state.commit_frame(old.commit);
        let Some(Overlay::Navigator(navigator)) = state.overlay else {
            panic!("navigator closed")
        };
        assert_eq!(navigator.scroll, 5);
    }

    #[test]
    fn a_wide_notice_stays_inside_the_pane_area_with_its_margin() {
        for with_surface in [true, false] {
            let mut state = shell_beside_a_sidebar(with_surface);
            let before = state.compose(80, 24).expect("frame without the notice");
            let sidebar = state.drawn().layout.sidebar;
            assert_eq!(state.drawn().has_surface, with_surface);
            push_wide_notice(&mut state);

            let frame = state.compose(80, 24).expect("frame with the notice");

            let drawn = state.drawn();
            let pane = drawn.layout.pane_surface;
            let card = drawn.notification_toast();
            assert!(sidebar.width > 0, "surface {with_surface}");
            assert!(!card.is_empty(), "surface {with_surface}");
            // Wrapped inside the pane width less the right margin, which the card keeps.
            assert_eq!(card.x, pane.x, "surface {with_surface}");
            assert_eq!(
                card.right(),
                pane.right() - crate::limits::NOTICE_CARD_RIGHT_MARGIN,
                "surface {with_surface}"
            );
            // Below the placeholder line when there is no surface (or a lifecycle banner),
            // then the top margin.
            let offset = if with_surface {
                u16::from(drawn.lifecycle.is_some())
            } else {
                1
            };
            assert_eq!(
                card.y,
                pane.y + offset + crate::limits::NOTICE_CARD_TOP_MARGIN,
                "surface {with_surface}"
            );
            // The automatic notice keeps its body cap: a border row each side and the title.
            assert_eq!(
                usize::from(card.height),
                crate::limits::MAX_AUTOMATIC_NOTICE_BODY_ROWS + 3,
                "surface {with_surface}"
            );
            // The sidebar, its heading included, is drawn exactly as without the card.
            assert!(frame_row_text(&frame, 1).contains("workspaces"));
            assert_eq!(
                region_text(&frame, sidebar),
                region_text(&before, sidebar),
                "surface {with_surface}"
            );
        }
    }

    #[test]
    fn mode_bars_without_a_surface_stay_inside_the_pane_area() {
        for error in [false, true] {
            let mut state = shell_beside_a_sidebar(false);
            let before = state.compose(80, 24).expect("frame without a bar");
            let sidebar = state.drawn().layout.sidebar;
            if error {
                state.set_endpoint_error("the server refused it", std::time::Instant::now());
            } else {
                state.mode.set(crate::shell::state::ClientShellMode::Prefix);
            }

            let frame = state.compose(80, 24).expect("frame with a bar");

            let drawn = state.drawn();
            let pane = drawn.layout.pane_surface;
            assert!(!drawn.has_surface);
            assert_eq!(drawn.mode_bar_area, pane, "error {error}");
            let bar_row = ratatui::layout::Rect::new(pane.x, pane.bottom() - 1, pane.width, 1);
            let bar = region_text(&frame, bar_row).concat();
            let label = if error { "ERROR" } else { "PREFIX" };
            assert!(bar.trim_start().starts_with(label), "{bar}");
            // The sidebar, its footer row included, is drawn exactly as without the bar.
            assert_eq!(
                region_text(&frame, sidebar),
                region_text(&before, sidebar),
                "error {error}"
            );
        }
    }

    #[test]
    fn without_a_sidebar_column_the_card_and_the_bar_take_the_full_width() {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        state.set_snapshot(Box::new(crate::shell::tests::snapshot()));
        push_wide_notice(&mut state);
        state.mode.set(crate::shell::state::ClientShellMode::Prefix);

        state.compose(1, 12).expect("one-column frame");

        let drawn = state.drawn();
        let screen = ratatui::layout::Rect::new(0, 0, 1, 12);
        assert_eq!(drawn.layout.sidebar.width, 0);
        assert_eq!(drawn.layout.pane_surface, screen);
        assert_eq!(drawn.mode_bar_area, screen);
        // The right margin gives way on a column this narrow, so the card keeps one.
        let card = drawn.notification_toast();
        assert_eq!((card.x, card.width), (0, 1));
    }
}
