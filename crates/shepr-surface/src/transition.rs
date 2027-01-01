//! Revision and geometry checks shared by planning and admission. Only the full-render
//! planner infers a patch from two surfaces. Retained rendering already has
//! a pane list, which may include unchanged panes. Admission checks coverage
//! against the recipient's baseline without requiring a minimal list.

use shepr_protocol::{
    BootId, PaneSurfaceFrame, PaneSurfacePane, PaneSurfaceSplit, PaneSurfaceSplitDirection,
    ProjectionRevision, SurfaceRect, SurfaceRevision, SurfaceUpdate,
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
fn pane_geometry_matches(existing: &PaneSurfacePane, updated: &PaneSurfacePane) -> bool {
    existing.pane_id == updated.pane_id
        && existing.rect == updated.rect
        && existing.content_rect == updated.content_rect
        && existing.focused == updated.focused
}

/// Whether `next` lists the panes of `last`, in order, each with its geometry kept
/// (`pane_geometry_matches`): with an unchanged topology, the condition for describing the
/// change as a patch rather than a full surface.
fn panes_keep_geometry(next: &[PaneSurfacePane], last: &[PaneSurfacePane]) -> bool {
    next.len() == last.len()
        && next
            .iter()
            .zip(last)
            .all(|(next, last)| pane_geometry_matches(last, next))
}

/// Pane order is layout order on a full surface and source order on a
/// retained patch. Neither implies sorted IDs.
fn unique_panes(panes: &[PaneSurfacePane]) -> bool {
    if panes.len() <= crate::limits::LINEAR_PANE_ID_LIMIT {
        return panes
            .iter()
            .enumerate()
            .all(|(i, pane)| panes[..i].iter().all(|old| old.pane_id != pane.pane_id));
    }
    let mut seen = std::collections::HashSet::with_capacity(panes.len());
    panes.iter().all(|pane| seen.insert(pane.pane_id))
}

fn contains(outer: SurfaceRect, inner: SurfaceRect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && u32::from(inner.x) + u32::from(inner.width)
            <= u32::from(outer.x) + u32::from(outer.width)
        && u32::from(inner.y) + u32::from(inner.height)
            <= u32::from(outer.y) + u32::from(outer.height)
}

/// These hits can change on a patch. A tiny restore card can leave an
/// empty button beyond the last column. It has no hit cells.
fn valid_hits(pane: &PaneSurfacePane) -> bool {
    let content = pane.content_rect;
    let local = SurfaceRect::new(0, 0, content.width, content.height);
    // The scrollbar is the reserved column immediately after content.
    pane.scrollbar_rect.is_none_or(|track| {
        contains(pane.rect, track)
            && track.width == 1
            && track.y == content.y
            && track.height == content.height
            && content.x.checked_add(content.width) == Some(track.x)
    }) && pane.restore_buttons.is_none_or(|buttons| {
        [buttons.resume, buttons.close]
            .into_iter()
            .all(|button| button.width == 0 || button.height == 0 || contains(local, button))
    })
}

/// A split may give one child zero cells. Its divider can then lie at
/// either endpoint, even one past the last frame cell. The hit strip is
/// the divider alone or also the preceding border when gaps are enabled.
fn valid_split(frame: SurfaceRect, split: &PaneSurfaceSplit) -> bool {
    let area = split.area;
    let hit = split.hit_rect;
    if !contains(frame, area) {
        return false;
    }
    let (start, extent, edge, thickness) = match split.direction {
        PaneSurfaceSplitDirection::Horizontal => {
            if hit.y != area.y || hit.height != area.height {
                return false;
            }
            (area.x, area.width, hit.x, hit.width)
        }
        PaneSurfaceSplitDirection::Vertical => {
            if hit.x != area.x || hit.width != area.width {
                return false;
            }
            (area.y, area.height, hit.y, hit.height)
        }
    };
    (start..=start + extent).contains(&split.pos)
        && (edge == split.pos && thickness == 1
            || edge.checked_add(1) == Some(split.pos) && thickness == 2)
}

/// Check a replacement topology once, before the decoder commits it.
/// Clipping to a resized client happens later. The wire coordinates still
/// refer to this frame, including empty leaves of a very small layout.
pub(crate) fn valid_topology(
    width: u16,
    height: u16,
    panes: &[PaneSurfacePane],
    splits: &[PaneSurfaceSplit],
) -> bool {
    let frame = SurfaceRect::new(0, 0, width, height);
    unique_panes(panes)
        && panes.iter().filter(|pane| pane.focused).count() == usize::from(!panes.is_empty())
        && panes.iter().all(|pane| {
            contains(frame, pane.rect) && contains(pane.rect, pane.content_rect) && valid_hits(pane)
        })
        && splits.iter().all(|split| valid_split(frame, split))
}

/// The baseline has already admitted the layout. Only examine new hits
/// and membership here, without rebuilding the full topology per patch.
pub(crate) fn valid_patch_panes(baseline: &[PaneSurfacePane], panes: &[PaneSurfacePane]) -> bool {
    panes.len() <= baseline.len()
        && unique_panes(panes)
        && panes.iter().all(|updated| {
            valid_hits(updated)
                && baseline
                    .iter()
                    .any(|old| pane_geometry_matches(old, updated))
        })
}
