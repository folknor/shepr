use std::sync::Arc;

use crate::app;
use crate::server::clients::ClientPaneIdentity;
use shepr_mux::pane::SyncState;
use shepr_protocol::FrameData;
use shepr_surface::ratatui_conversion::surface_rect;

#[derive(Clone)]
pub(super) struct RenderedPaneSurface {
    /// Shared by clients with the same workspace and geometry during one
    /// render pass. Each wire surface takes an owned frame at the boundary.
    pub(super) frame: Arc<FrameData>,
    pub(super) panes: Vec<shepr_protocol::PaneSurfacePane>,
    pub(super) splits: Vec<shepr_protocol::PaneSurfaceSplit>,
    /// Typed identities aligned with `panes` and retained beside each client's
    /// committed wire baseline for later render paths.
    pub(super) pane_identities: Vec<ClientPaneIdentity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SurfaceRenderDeferred {
    Synchronized(shepr_core::layout::PaneId),
    Changed,
    /// A pane's terminal core is poisoned. The PTY actor closes that pane
    /// shortly; until then the frame is deferred like a synchronized update.
    Poisoned(shepr_core::layout::PaneId),
    /// The client's area is outside the surface budget, so no frame can hold
    /// it. Client sizes are clamped into the budget before they reach a render,
    /// so this is a guard.
    Unrepresentable(shepr_core::geometry::Rect),
}

/// Runtime-dependent wire fields. Complete renders retain the before/after
/// content certificate; dirty snapshots already certify their collected rows.
#[derive(Clone, Copy, Default)]
pub(super) struct PaneSurfaceMetadata {
    content_revision: shepr_protocol::ContentRevision,
    scroll: Option<shepr_mux::pane::ScrollMetrics>,
    mouse_reporting: bool,
    pixel_mouse: shepr_term::mouse::PanePixelMouse,
    pub(super) alternate_screen_active: bool,
}

impl PaneSurfaceMetadata {
    fn from_runtime(
        runtime: &shepr_mux::pane::PaneRuntime,
        revision: shepr_mux::pane::ContentRevision,
        scroll: shepr_mux::pane::ScrollMetrics,
        alternate_screen_active: bool,
    ) -> Self {
        let read = runtime.read();
        Self {
            content_revision: shepr_mux::pane::PaneRuntime::surface_content_revision(
                Some(revision),
                read.content_revision(),
            ),
            // A later read can already name a replacement screen.
            scroll: Some(scroll),
            mouse_reporting: read.mouse_reporting_enabled(),
            pixel_mouse: read.pixel_mouse(),
            alternate_screen_active,
        }
    }

    pub(super) fn from_dirty_snapshot(
        snapshot: &shepr_mux::pane::TerminalDirtyPatchSnapshot,
    ) -> Self {
        Self {
            content_revision: snapshot.content_revision,
            scroll: Some(snapshot.scroll_metrics),
            mouse_reporting: snapshot.mouse_reporting,
            pixel_mouse: snapshot.pixel_mouse,
            alternate_screen_active: snapshot.alternate_screen_active,
        }
    }

    pub(super) fn scroll(&self) -> Option<shepr_mux::pane::ScrollMetrics> {
        self.scroll
    }

    pub(super) fn apply(self, pane: &mut shepr_protocol::PaneSurfacePane) {
        pane.content_revision = self.content_revision;
        pane.scroll = self.scroll;
        pane.mouse_reporting = self.mouse_reporting;
        pane.pixel_mouse = self.pixel_mouse;
        pane.alternate_screen_active = self.alternate_screen_active;
    }
}

pub(super) fn render_pane_surface(
    app: &app::App,
    target: Option<crate::ui::SurfaceTarget>,
    area: shepr_core::geometry::Rect,
) -> Result<RenderedPaneSurface, SurfaceRenderDeferred> {
    let target_area = area;
    let area = crate::ui::ratatui_rect(area);
    let view = app.render_view();
    let layout = crate::ui::compute_surface_for(view.state, view.runtimes, target, area);
    if let Some(target) = target
        && target.workspace(view.state).is_none()
    {
        return Err(SurfaceRenderDeferred::Changed);
    }
    let Ok((frame, layout, draws)) = crate::server::render_stream::render_surface_virtual(
        view.state,
        view.runtimes,
        layout,
        area,
    ) else {
        return Err(SurfaceRenderDeferred::Unrepresentable(target_area));
    };
    // Each pane's draw says in its own core hold whether the screen was drawn,
    // and from which synchronized-output epoch and content revision. A pane
    // held back by a synchronized update or an unreadable core defers the
    // whole surface; there is no separate check before drawing.
    let mut drawn = std::collections::HashMap::new();
    for (pane_id, draw) in draws {
        match draw {
            shepr_mux::pane::PaneDraw::Unreadable => {
                return Err(SurfaceRenderDeferred::Poisoned(pane_id));
            }
            shepr_mux::pane::PaneDraw::Deferred => {
                return Err(SurfaceRenderDeferred::Synchronized(pane_id));
            }
            shepr_mux::pane::PaneDraw::Drawn {
                sync_epoch,
                content_revision,
                scroll,
                alternate_screen_active,
            } => {
                let Some(runtime) = app.pane_runtime(pane_id) else {
                    return Err(SurfaceRenderDeferred::Changed);
                };
                let metadata = PaneSurfaceMetadata::from_runtime(
                    runtime,
                    content_revision,
                    scroll,
                    alternate_screen_active,
                );
                drawn.insert(pane_id, (sync_epoch, metadata));
            }
        }
    }
    let mut panes = Vec::new();
    let mut pane_identities = Vec::new();
    if let Some(workspace) = target.and_then(|target| target.workspace(view.state)) {
        let workspace_id = workspace.id();
        for pane in &layout.panes {
            let Some(record) = workspace.tree().pane(pane.id) else {
                continue;
            };
            let pane_id = shepr_protocol::PublicPaneId::new(&workspace_id, record.number());
            let metadata = drawn
                .get(&pane.id)
                .map_or_default(|&(_, metadata)| metadata);
            let mut surface_pane = shepr_protocol::PaneSurfacePane {
                pane_id,
                content_revision: shepr_protocol::ContentRevision::default(),
                rect: surface_rect(pane.rect),
                content_rect: surface_rect(pane.content_rect),
                scrollbar_rect: pane.scrollbar_rect.map(surface_rect),
                scroll: None,
                focused: pane.is_focused,
                restore_buttons: None,
                mouse_reporting: false,
                pixel_mouse: shepr_term::mouse::PanePixelMouse::OFF,
                alternate_screen_active: false,
            };
            metadata.apply(&mut surface_pane);
            if let Some(card) = crate::ui::RestoreCard::new(record.terminal(), pane.content_rect) {
                surface_pane.mouse_reporting = true;
                surface_pane.restore_buttons = Some(card.buttons.hits);
            }
            panes.push(surface_pane);
            pane_identities.push(ClientPaneIdentity {
                workspace_id,
                pane_id: pane.id,
            });
        }
    }
    let layout_epoch = target
        .and_then(|target| target.workspace(view.state))
        .map_or_default(|workspace| workspace.tree().layout_epoch());
    let splits = layout
        .split_borders
        .iter()
        .map(|split| {
            let hit_rect = crate::ui::split_hit_rect(split, view.state.settings().pane_gaps);
            shepr_protocol::PaneSurfaceSplit {
                direction: split.direction,
                pos: split.pos,
                area: split.area,
                hit_rect: surface_rect(hit_rect),
                path: split.path.branches().to_vec(),
                epoch: layout_epoch,
            }
        })
        .collect();
    if let Some(target) = target {
        if target.workspace(view.state).is_none() {
            return Err(SurfaceRenderDeferred::Changed);
        }
        for (&pane_id, &(epoch, _)) in &drawn {
            if let Some(runtime) = app.pane_runtime(pane_id) {
                match runtime.read().synchronized_output_state() {
                    SyncState::Poisoned => {
                        return Err(SurfaceRenderDeferred::Poisoned(pane_id));
                    }
                    SyncState::Active => {
                        return Err(SurfaceRenderDeferred::Synchronized(pane_id));
                    }
                    SyncState::Idle(after_epoch) if after_epoch != epoch => {
                        return Err(SurfaceRenderDeferred::Changed);
                    }
                    SyncState::Idle(_) => {}
                }
            }
        }
    }
    Ok(RenderedPaneSurface {
        frame: Arc::new(frame),
        panes,
        splits,
        pane_identities,
    })
}

#[cfg(test)]
mod tests {
    use shepr_core::{geometry::PaneGeometry, scrollback::ScrollbackBudget};
    use shepr_vt::{Point, ScreenRow, Terminal};

    // The client receives plain selection text. Check its grid units against
    // the emulator's actual cells before the surface renderer shapes them.
    #[test]
    fn word_selection_rows_preserve_grid_columns() {
        for (prefix, start) in [
            ("\u{2764}\u{fe0f} ", 2),
            ("\u{1f469}\u{200d}\u{1f4bb} ", 5),
            ("e\u{301} ", 2),
            ("\u{754c} ", 3),
        ] {
            let mut terminal = Terminal::new(
                PaneGeometry::cells_only(32, 4),
                ScrollbackBudget::new(0),
            );
            terminal.write(format!("{prefix}agent").as_bytes());
            let point = |col| Point::new(ScreenRow(0), col);
            let row = terminal
                .selection_text(point(0), point(u16::MAX))
                .expect("retained row");
            let before = row.strip_suffix("agent").expect("following word");
            assert_eq!(
                shepr_term::width::unicode_text_width(before),
                usize::from(start)
            );
            assert_eq!(
                terminal
                    .selection_text(point(start), point(start + 4))
                    .as_deref(),
                Ok("agent")
            );
        }
    }
}
