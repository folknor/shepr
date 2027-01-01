//! Revision checks shared by planning and admission. Only the full-render
//! planner infers a patch from two surfaces. Retained rendering already has
//! a pane list, which may include unchanged panes. Admission checks coverage
//! against the recipient's baseline without requiring a minimal list.

use shepr_protocol::{
    BootId, PaneSurfaceFrame, ProjectionRevision, SurfaceRevision, SurfaceUpdate,
};

/// Named revision transition prevents swapping base and next revisions at admission.
pub(crate) struct SurfaceTransition<'a> {
    pub(crate) boot_id: &'a BootId,
    pub(crate) base_surface_revision: SurfaceRevision,
    pub(crate) surface_revision: SurfaceRevision,
    pub(crate) base_projection_revision: ProjectionRevision,
    pub(crate) projection_revision: ProjectionRevision,
}

impl<'a> From<&'a SurfaceUpdate> for SurfaceTransition<'a> {
    fn from(update: &'a SurfaceUpdate) -> Self {
        Self {
            boot_id: &update.boot_id,
            base_surface_revision: update.base_surface_revision,
            surface_revision: update.surface_revision,
            base_projection_revision: update.base_projection_revision,
            projection_revision: update.projection_revision,
        }
    }
}

pub(crate) struct Baseline<'a> {
    boot_id: &'a BootId,
    pub(crate) projection_revision: ProjectionRevision,
    surface_revision: SurfaceRevision,
}

impl<'a> Baseline<'a> {
    pub(crate) fn new(
        boot_id: &'a BootId,
        projection_revision: ProjectionRevision,
        surface_revision: SurfaceRevision,
    ) -> Self {
        Self {
            boot_id,
            projection_revision,
            surface_revision,
        }
    }

    pub(crate) fn accepts(&self, transition: &SurfaceTransition<'_>) -> bool {
        self.boot_id == transition.boot_id
            && transition.base_surface_revision == self.surface_revision
            && self.surface_revision.checked_next() == Some(transition.surface_revision)
            && transition.base_projection_revision == self.projection_revision
            && transition.projection_revision >= self.projection_revision
    }

    pub(crate) fn accepts_surface(&self, surface: &PaneSurfaceFrame) -> bool {
        self.accepts(&SurfaceTransition {
            boot_id: &surface.boot_id,
            base_surface_revision: self.surface_revision,
            surface_revision: surface.surface_revision,
            base_projection_revision: self.projection_revision,
            projection_revision: surface.projection_revision,
        })
    }

    /// Builds an update after `accepts_surface` has accepted the new surface.
    pub(crate) fn update(
        &self,
        surface: &PaneSurfaceFrame,
        spans: Vec<shepr_protocol::PaneSurfacePatchRow>,
        last: &PaneSurfaceFrame,
    ) -> SurfaceUpdate {
        SurfaceUpdate {
            boot_id: surface.boot_id.clone(),
            base_projection_revision: self.projection_revision,
            base_surface_revision: self.surface_revision,
            surface_revision: surface.surface_revision,
            projection_revision: surface.projection_revision,
            meta: if surface.projection_revision == last.projection_revision
                && surface.topology().same_topology(&last.topology())
                && panes_keep_geometry(&surface.panes, &last.panes)
            {
                // The decoder forwards these panes as the patch's own, so they
                // follow its rule: every pane a span touches is listed, as well
                // as every pane whose metadata changed.
                shepr_protocol::SurfaceMeta::Patch(shepr_protocol::SurfacePatchMeta {
                    cursor: surface.frame.cursor().cloned(),
                    panes: surface
                        .panes
                        .iter()
                        .zip(&last.panes)
                        .filter(|(next, old)| {
                            next != old
                                || spans
                                    .iter()
                                    .any(|span| shepr_protocol::row_touches_rect(span, next.rect))
                        })
                        .map(|(next, _)| next.clone())
                        .collect(),
                })
            } else {
                shepr_protocol::SurfaceMeta::from(surface)
            },
            spans,
        }
    }
}

/// Whether `updated` keeps what `existing` was presented with, as far as a patch may not
/// change it: the pane, its outer and content rects, and its focus. A patch that lists a
/// pane changes only its cells and per-pane metadata (scroll, scrollbar track, mouse modes,
/// screen); anything here changing needs a full surface. The client checks every patch
/// with this rule, so every path that turns a change into a patch checks it first.
pub(crate) fn pane_geometry_matches(
    existing: &shepr_protocol::PaneSurfacePane,
    updated: &shepr_protocol::PaneSurfacePane,
) -> bool {
    existing.pane_id == updated.pane_id
        && existing.rect == updated.rect
        && existing.content_rect == updated.content_rect
        && existing.focused == updated.focused
}

/// Whether `next` lists the panes of `last`, in order, each with its geometry kept
/// (`pane_geometry_matches`): with an unchanged topology, the condition for describing the
/// change as a patch rather than a full surface.
fn panes_keep_geometry(
    next: &[shepr_protocol::PaneSurfacePane],
    last: &[shepr_protocol::PaneSurfacePane],
) -> bool {
    next.len() == last.len()
        && next
            .iter()
            .zip(last)
            .all(|(next, last)| pane_geometry_matches(last, next))
}
