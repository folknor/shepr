//! State shared by both hosts, including the theme replayed at endpoint changes.
use crate::{shell, terminal_output::Terminal};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PresentationDirty {
    Clean,
    Chrome,
    Pane,
}

fn merge_palette_colors(
    palette: &mut Vec<(u8, shepr_protocol::ClientHostColor)>,
    updates: &[(u8, shepr_protocol::ClientHostColor)],
) {
    for &(index, color) in updates {
        if let Some(slot) = palette
            .iter_mut()
            .find(|(current_index, _)| *current_index == index)
        {
            slot.1 = color;
        } else {
            palette.push((index, color));
        }
    }
}

pub(super) struct ClientState<H = Terminal> {
    pub(super) host: H,
    /// Latest physical host theme observations, retained so an endpoint selected after the
    /// observation receives the same client-owned baseline.
    pub(super) host_theme_updates: Vec<shepr_protocol::ClientHostThemeUpdate>,
    /// The host geometry as last observed, already bounded by
    /// `terminal_geometry::bounded_cell_geometry` (at launch and on each resize),
    /// which also fits the grid into one surface frame.
    pub(super) reported_geometry: shepr_core::geometry::HostGeometry,
    /// The client-rendered shell.
    pub(super) shell: Box<shell::ClientShellState>,
    pub(super) repaint_pending: bool,
    pub(super) presentation_dirty: PresentationDirty,
    pub(super) pending_surface_patch: Option<shell::ClientComposedSurfacePatch>,
}

impl<H> ClientState<H> {
    pub(super) fn request_repaint(&mut self) {
        self.repaint_pending = true;
    }

    pub(super) fn mark_chrome_dirty(&mut self) {
        if self.pending_surface_patch.take().is_some() {
            self.presentation_dirty = PresentationDirty::Pane;
        } else if self.presentation_dirty == PresentationDirty::Clean {
            self.presentation_dirty = PresentationDirty::Chrome;
        }
    }

    pub(super) fn mark_pane_dirty(&mut self) {
        self.pending_surface_patch = None;
        self.presentation_dirty = PresentationDirty::Pane;
    }

    /// Shows an endpoint notice and presents the chrome. It decides nothing about what is
    /// shown: the choice already says that.
    pub(super) fn present_notice(&mut self, notice: &shell::EndpointNotice) {
        self.shell.receive_endpoint_unavailable(notice);
        self.mark_chrome_dirty();
    }

    pub(super) fn queue_surface_patch(&mut self, patch: shell::ClientComposedSurfacePatch) {
        if self.presentation_dirty == PresentationDirty::Clean
            && self.pending_surface_patch.is_none()
        {
            self.pending_surface_patch = Some(patch);
        } else {
            self.pending_surface_patch = None;
        }
        self.presentation_dirty = PresentationDirty::Pane;
    }

    pub(super) fn take_presentation_dirty(&mut self) -> PresentationDirty {
        std::mem::replace(&mut self.presentation_dirty, PresentationDirty::Clean)
    }
}
impl<H> ClientState<H> {
    pub(super) fn record_host_theme_update(
        &mut self,
        update: &shepr_protocol::ClientHostThemeUpdate,
    ) {
        use shepr_protocol::ClientHostThemeUpdate;

        match update {
            ClientHostThemeUpdate::DefaultColor { kind, .. } => {
                self.host_theme_updates.retain(|current| {
                    !matches!(
                        current,
                        ClientHostThemeUpdate::DefaultColor {
                            kind: current_kind,
                            ..
                        } if current_kind == kind
                    )
                });
            }
            ClientHostThemeUpdate::PaletteColors(colors) => {
                // A host palette reply can arrive in idle-flushed chunks. Keep
                // the latest value for every index so a later endpoint gets the
                // full observed palette when this baseline is replayed.
                let current = self
                    .host_theme_updates
                    .iter_mut()
                    .find_map(|update| match update {
                        ClientHostThemeUpdate::PaletteColors(current) => Some(current),
                        _ => None,
                    });
                if let Some(current) = current {
                    merge_palette_colors(current, colors);
                } else {
                    let mut current = Vec::new();
                    merge_palette_colors(&mut current, colors);
                    self.host_theme_updates
                        .push(ClientHostThemeUpdate::PaletteColors(current));
                }
                return;
            }
            ClientHostThemeUpdate::Appearance(_) => self
                .host_theme_updates
                .retain(|current| !matches!(current, ClientHostThemeUpdate::Appearance(_))),
        }
        self.host_theme_updates.push(update.clone());
    }
}
