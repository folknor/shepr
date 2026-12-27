//! The client's surface decoder: the committed baseline a connection retains,
//! and the admission rule both the decoder and patch producers apply before a
//! cell or metadata changes.

use shepr_protocol::{
    BootId, CellData, PaneSurfaceFrame, PaneSurfacePatch, ProjectionRevision, PublicPaneId,
    ServerMessage, SurfaceRevision, SurfaceUpdate,
};

#[derive(Debug)]
pub enum SurfaceDecodeError {
    MissingBaseline,
    BaselineMismatch,
    PatchBaselineMismatch,
    MissingMetadata,
    MetadataMismatch,
    UnlistedPane,
    TooManySpans,
    InvalidHyperlink,
    InvalidDimensions,
    InvalidCellCount,
    InvalidRows(&'static str),
    UnexpectedMessage,
    Delta(crate::delta::SurfaceDeltaError),
    /// Identifies the surface whose validation failed.
    WithSubject {
        subject: Box<SurfaceDecodeSubject>,
        source: Box<Self>,
    },
}

/// Wire identity known when a decoded surface fails semantic validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceDecodeSubject {
    pub boot_id: BootId,
    pub projection_revision: ProjectionRevision,
    pub surface_revision: SurfaceRevision,
    pub pane_ids: Vec<PublicPaneId>,
}

impl std::fmt::Display for SurfaceDecodeSubject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "boot {}, projection revision {}, surface revision {}",
            self.boot_id, self.projection_revision, self.surface_revision
        )?;
        if !self.pane_ids.is_empty() {
            f.write_str(", panes ")?;
            let mut first = true;
            for pane_id in &self.pane_ids {
                if !first {
                    f.write_str(", ")?;
                }
                write!(f, "{pane_id}")?;
                first = false;
            }
        }
        Ok(())
    }
}

impl std::fmt::Display for SurfaceDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingBaseline => f.write_str("surface update without a baseline"),
            Self::BaselineMismatch => f.write_str("surface update does not match its baseline"),
            Self::PatchBaselineMismatch => f.write_str("surface patch does not match its baseline"),
            Self::MissingMetadata => f.write_str("surface update is missing projection metadata"),
            Self::MetadataMismatch => f.write_str("surface metadata does not match its baseline"),
            Self::UnlistedPane => f.write_str("patch row touches a pane the patch does not list"),
            Self::TooManySpans => f.write_str("surface patch exceeds the span limit"),
            Self::InvalidHyperlink => f.write_str("surface has an invalid hyperlink index"),
            Self::InvalidDimensions => f.write_str("pane surface dimensions exceed the limit"),
            Self::InvalidCellCount => {
                f.write_str("pane surface cell count does not match its size")
            }
            Self::InvalidRows(reason) => f.write_str(reason),
            Self::UnexpectedMessage => {
                f.write_str("unexpected handshake or undecoded surface message after handshake")
            }
            Self::Delta(error) => write!(f, "{error}"),
            Self::WithSubject { subject, source } => write!(f, "{subject}: {source}"),
        }
    }
}

// Display includes nested causes, so leave the source chain empty to avoid repeating them.
impl std::error::Error for SurfaceDecodeError {}

impl SurfaceDecodeError {
    fn with_subject(self, subject: SurfaceDecodeSubject) -> Self {
        Self::WithSubject {
            subject: Box::new(subject),
            source: Box::new(self),
        }
    }
}

fn patch_span_error(error: crate::patch::PatchSpanError) -> SurfaceDecodeError {
    match error {
        crate::patch::PatchSpanError::LimitExceeded => SurfaceDecodeError::TooManySpans,
        crate::patch::PatchSpanError::InvalidRows(reason) => {
            SurfaceDecodeError::InvalidRows(reason)
        }
    }
}

/// A borrowed complete baseline used by patch producers and consumers. Admission
/// validates every fallible operation before any cell or metadata is changed.
pub struct SurfaceBaseline<'a> {
    revisions: Baseline<'a>,
    cells: &'a [CellData],
    width: u16,
    height: u16,
    hyperlinks: &'a [String],
    panes: &'a [shepr_protocol::PaneSurfacePane],
}

impl<'a> SurfaceBaseline<'a> {
    pub fn new(surface: &'a PaneSurfaceFrame) -> Self {
        Self {
            revisions: Baseline::new(
                &surface.boot_id,
                surface.projection_revision,
                surface.surface_revision,
            ),
            cells: surface.frame.cells(),
            width: surface.frame.width(),
            height: surface.frame.height(),
            hyperlinks: surface.frame.hyperlinks(),
            panes: &surface.panes,
        }
    }

    pub fn admits(&self, patch: &PaneSurfacePatch) -> Result<(), SurfaceDecodeError> {
        self.check(
            &SurfaceTransition {
                boot_id: &patch.boot_id,
                base_surface_revision: patch.base_surface_revision,
                surface_revision: patch.surface_revision,
                base_projection_revision: patch.projection_revision,
                projection_revision: patch.projection_revision,
            },
            &patch.rows,
            &patch.panes,
        )
        .map_err(|error| patch_error(patch, error))
    }

    /// Applies the same patch rule to an update while it is still in its wire form.
    /// Projection updates are not pane patches and are handled by their full metadata.
    pub fn admits_update(&self, update: &SurfaceUpdate) -> Result<(), SurfaceDecodeError> {
        let derived_panes = if update.meta.is_none() {
            self.panes
                .iter()
                .filter(|pane| {
                    update
                        .spans
                        .iter()
                        .any(|span| shepr_protocol::row_touches_rect(span, pane.rect))
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let panes = match update.meta.as_ref() {
            Some(shepr_protocol::SurfaceMeta::Patch(meta)) => &meta.panes,
            None => &derived_panes,
            Some(shepr_protocol::SurfaceMeta::Projection(_)) => {
                return Err(SurfaceDecodeError::MetadataMismatch
                    .with_subject(SurfaceDecodeSubject::from_update(update, None)));
            }
        };
        self.check(&SurfaceTransition::from(update), &update.spans, panes)
            .map_err(|error| error.with_subject(SurfaceDecodeSubject::from_update(update, None)))
    }

    fn check(
        &self,
        transition: &SurfaceTransition<'_>,
        rows: &[shepr_protocol::PaneSurfacePatchRow],
        panes: &[shepr_protocol::PaneSurfacePane],
    ) -> Result<(), SurfaceDecodeError> {
        if transition.projection_revision != self.revisions.projection_revision
            || !self.revisions.accepts(transition)
        {
            return Err(SurfaceDecodeError::PatchBaselineMismatch);
        }
        shepr_protocol::FrameGrid::new(self.cells, self.width, self.height)?;
        // A listed pane must keep the geometry the baseline presents it with.
        if panes.iter().any(|updated| {
            !self
                .panes
                .iter()
                .any(|existing| pane_geometry_matches(existing, updated))
        }) {
            return Err(SurfaceDecodeError::MetadataMismatch);
        }
        crate::patch::validate_spans(self.width, self.height, rows).map_err(patch_span_error)?;
        for row in rows {
            if self.panes.iter().any(|pane| {
                shepr_protocol::row_touches_rect(row, pane.rect)
                    && !panes.iter().any(|patched| patched.pane_id == pane.pane_id)
            }) {
                return Err(SurfaceDecodeError::UnlistedPane);
            }
        }
        for row in rows {
            shepr_protocol::validate_cell_hyperlinks(&row.cells, self.hyperlinks)?;
        }
        Ok(())
    }
}

/// Applies a patch using the same admission rule as encoding and decoding.
pub fn apply_patch_to_surface(
    surface: &mut PaneSurfaceFrame,
    patch: &PaneSurfacePatch,
) -> Result<(), SurfaceDecodeError> {
    SurfaceBaseline::new(surface).admits(patch)?;
    let width = surface.frame.width();
    apply_admitted_patch(surface.frame.cells_mut(), width, &mut surface.panes, patch);
    surface.frame.set_cursor(patch.cursor.clone());
    surface.surface_revision = patch.surface_revision;
    Ok(())
}

/// Writes an admitted patch's rows and pane observations. The cursor is the
/// caller's, since it lives beside the cells in a frame.
fn apply_admitted_patch(
    cells: &mut [CellData],
    width: u16,
    panes: &mut [shepr_protocol::PaneSurfacePane],
    patch: &PaneSurfacePatch,
) {
    for row in &patch.rows {
        let start = usize::from(row.y) * usize::from(width) + usize::from(row.x);
        cells[start..start + row.cells.len()].clone_from_slice(&row.cells);
    }
    for updated in &patch.panes {
        if let Some(existing) = panes
            .iter_mut()
            .find(|pane| pane.pane_id == updated.pane_id)
        {
            existing.clone_from(updated);
        }
    }
}

impl From<shepr_protocol::FrameGridError> for SurfaceDecodeError {
    fn from(error: shepr_protocol::FrameGridError) -> Self {
        match error {
            shepr_protocol::FrameGridError::InvalidDimensions => Self::InvalidDimensions,
            shepr_protocol::FrameGridError::InvalidCellCount => Self::InvalidCellCount,
            shepr_protocol::FrameGridError::InvalidHyperlink => Self::InvalidHyperlink,
        }
    }
}

/// Whether `updated` keeps what `existing` was presented with, as far as a patch may not
/// change it: the pane, its outer and content rects, and its focus. A patch that lists a
/// pane changes only its cells and per-pane metadata (scroll, scrollbar track, mouse modes,
/// screen); anything here changing needs a full surface. The client checks every patch
/// with this rule, so every path that turns a change into a patch checks it first.
pub fn pane_geometry_matches(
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

fn patch_error(patch: &PaneSurfacePatch, error: SurfaceDecodeError) -> SurfaceDecodeError {
    error.with_subject(SurfaceDecodeSubject::from_patch(patch))
}

impl From<crate::delta::SurfaceDeltaError> for SurfaceDecodeError {
    fn from(error: crate::delta::SurfaceDeltaError) -> Self {
        Self::Delta(error)
    }
}

struct CellBaseline {
    boot_id: BootId,
    projection_revision: ProjectionRevision,
    surface_revision: SurfaceRevision,
    width: u16,
    height: u16,
    cells: Vec<CellData>,
    meta: Option<shepr_protocol::SurfaceProjectionMeta>,
}

impl SurfaceDecodeSubject {
    /// Names the update's panes, or the baseline's when the update keeps the
    /// previous metadata.
    fn from_update(update: &SurfaceUpdate, baseline: Option<&CellBaseline>) -> Self {
        let panes = match update.meta.as_ref() {
            Some(shepr_protocol::SurfaceMeta::Projection(meta)) => meta.panes.as_slice(),
            Some(shepr_protocol::SurfaceMeta::Patch(meta)) => meta.panes.as_slice(),
            None => baseline
                .and_then(|base| base.meta.as_ref())
                .map_or(&[][..], |meta| meta.panes.as_slice()),
        };
        Self::from_update_header(
            &update.boot_id,
            update.projection_revision,
            update.surface_revision,
            panes,
        )
    }

    fn from_update_header(
        boot_id: &BootId,
        projection_revision: ProjectionRevision,
        surface_revision: SurfaceRevision,
        panes: &[shepr_protocol::PaneSurfacePane],
    ) -> Self {
        Self {
            boot_id: boot_id.clone(),
            projection_revision,
            surface_revision,
            pane_ids: panes.iter().map(|pane| pane.pane_id).collect(),
        }
    }

    fn from_surface(surface: &PaneSurfaceFrame) -> Self {
        Self::from_update_header(
            &surface.boot_id,
            surface.projection_revision,
            surface.surface_revision,
            &surface.panes,
        )
    }

    /// Names the panes whose content the patch changed.
    fn from_patch(patch: &PaneSurfacePatch) -> Self {
        Self::from_update_header(
            &patch.boot_id,
            patch.projection_revision,
            patch.surface_revision,
            &patch.panes,
        )
    }
}

/// Named revision transition prevents swapping base and next revisions at admission.
pub struct SurfaceTransition<'a> {
    pub boot_id: &'a BootId,
    pub base_surface_revision: SurfaceRevision,
    pub surface_revision: SurfaceRevision,
    pub base_projection_revision: ProjectionRevision,
    pub projection_revision: ProjectionRevision,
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

pub struct Baseline<'a> {
    boot_id: &'a BootId,
    projection_revision: ProjectionRevision,
    surface_revision: SurfaceRevision,
}

impl<'a> Baseline<'a> {
    pub fn new(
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

    pub fn accepts(&self, transition: &SurfaceTransition<'_>) -> bool {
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
            meta: Some(
                if surface.projection_revision == last.projection_revision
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
                                    || spans.iter().any(|span| {
                                        shepr_protocol::row_touches_rect(span, next.rect)
                                    })
                            })
                            .map(|(next, _)| next.clone())
                            .collect(),
                    })
                } else {
                    shepr_protocol::SurfaceMeta::from(surface)
                },
            ),
            spans,
        }
    }
}

impl CellBaseline {
    fn revisions(&self) -> Baseline<'_> {
        Baseline::new(
            &self.boot_id,
            self.projection_revision,
            self.surface_revision,
        )
    }
}

/// General surface decoding happens before activation and presentation filtering, so switching
/// endpoints cannot discard a baseline needed by the next wire message. The exact-build
/// preamble guarantees that surface deltas are supported by both peers. Protocol readers that
/// also inspect the handshake retain the wire wrapper; the client connection uses
/// `decode_client` and its narrower output type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedServerMessage {
    Wire(ServerMessage),
    /// A client-local patch produced while decoding a wire `SurfaceUpdate`.
    PaneSurfacePatch(PaneSurfacePatch),
}

/// The wire messages the client loop may receive after the handshake. The welcome is consumed
/// by the handshake reader and surface updates are expanded by `Decoder`, so neither can be
/// represented here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedWireServerMessage {
    ServerShutdown {
        reason: shepr_protocol::ShutdownReason,
    },
    Clipboard {
        data: Vec<u8>,
    },
    MouseCapture {
        mode: shepr_term::mouse::HostMouseCapture,
    },
    PaneSurface(PaneSurfaceFrame),
    ClientShellError {
        kind: shepr_protocol::NoticeKind,
    },
    ClientShellKeyboardReportAll {
        enabled: bool,
    },
    ClientShellEndpointResponse {
        boot_id: BootId,
        request_id: shepr_protocol::RequestId,
        result:
            Result<shepr_protocol::command::EndpointReply, shepr_protocol::command::EndpointError>,
    },
    EndpointSnapshot(Box<shepr_protocol::ClientShellSnapshot>),
    HealthPong,
}

impl TryFrom<ServerMessage> for DecodedWireServerMessage {
    type Error = SurfaceDecodeError;

    fn try_from(message: ServerMessage) -> Result<Self, Self::Error> {
        match message {
            ServerMessage::ServerShutdown { reason } => Ok(Self::ServerShutdown { reason }),
            ServerMessage::Clipboard { data } => Ok(Self::Clipboard { data }),
            ServerMessage::MouseCapture { mode } => Ok(Self::MouseCapture { mode }),
            ServerMessage::PaneSurface(surface) => Ok(Self::PaneSurface(surface)),
            ServerMessage::ClientShellError { kind } => Ok(Self::ClientShellError { kind }),
            ServerMessage::ClientShellKeyboardReportAll { enabled } => {
                Ok(Self::ClientShellKeyboardReportAll { enabled })
            }
            ServerMessage::ClientShellEndpointResponse {
                boot_id,
                request_id,
                result,
            } => Ok(Self::ClientShellEndpointResponse {
                boot_id,
                request_id,
                result,
            }),
            ServerMessage::EndpointSnapshot(snapshot) => Ok(Self::EndpointSnapshot(snapshot)),
            ServerMessage::HealthPong => Ok(Self::HealthPong),
            ServerMessage::EndpointWelcome(_) | ServerMessage::SurfaceUpdate(_) => {
                Err(SurfaceDecodeError::UnexpectedMessage)
            }
        }
    }
}

/// A client connection message after surface deltas have been decoded and handshake-only
/// variants have been rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedClientServerMessage {
    Wire(DecodedWireServerMessage),
    PaneSurfacePatch(PaneSurfacePatch),
}

#[derive(Default)]
pub struct Decoder {
    baseline: Option<CellBaseline>,
}

impl Decoder {
    pub fn current_surface(&self) -> Option<PaneSurfaceFrame> {
        let base = self.baseline.as_ref()?;
        base.meta
            .clone()?
            .into_surface(
                base.boot_id.clone(),
                base.projection_revision,
                base.surface_revision,
                base.cells.clone(),
            )
            .ok()
    }

    pub fn decode(
        &mut self,
        message: ServerMessage,
    ) -> Result<DecodedServerMessage, SurfaceDecodeError> {
        let message = match message {
            ServerMessage::SurfaceUpdate(update) => {
                let Some(base) = &mut self.baseline else {
                    return Err(SurfaceDecodeError::MissingBaseline
                        .with_subject(SurfaceDecodeSubject::from_update(&update, None)));
                };
                if !base.revisions().accepts(&SurfaceTransition::from(&update))
                    || shepr_protocol::FrameGrid::new(&base.cells, base.width, base.height).is_err()
                {
                    return Err(SurfaceDecodeError::BaselineMismatch
                        .with_subject(SurfaceDecodeSubject::from_update(&update, Some(base))));
                }
                // Compact metadata makes retained topology explicit. Do not clone or
                // compare the baseline hyperlink table on a terminal dirty-row update.
                if !matches!(
                    &update.meta,
                    Some(shepr_protocol::SurfaceMeta::Projection(_))
                ) && update.projection_revision == base.projection_revision
                {
                    let Some(previous) = base.meta.as_mut() else {
                        return Err(SurfaceDecodeError::MissingMetadata.with_subject(
                            SurfaceDecodeSubject::from_update_header(
                                &update.boot_id,
                                update.projection_revision,
                                update.surface_revision,
                                &[],
                            ),
                        ));
                    };
                    let compact = match update.meta {
                        Some(shepr_protocol::SurfaceMeta::Patch(meta)) => meta,
                        None => shepr_protocol::SurfacePatchMeta {
                            cursor: previous.frame.cursor.clone(),
                            panes: previous
                                .panes
                                .iter()
                                .filter(|pane| {
                                    update.spans.iter().any(|span| {
                                        shepr_protocol::row_touches_rect(span, pane.rect)
                                    })
                                })
                                .cloned()
                                .collect(),
                        },
                        // The compact branch excludes projection metadata. Keep
                        // the exhaustive fallback attributable if that guard changes.
                        Some(shepr_protocol::SurfaceMeta::Projection(meta)) => {
                            return Err(SurfaceDecodeError::MetadataMismatch.with_subject(
                                SurfaceDecodeSubject::from_update_header(
                                    &update.boot_id,
                                    update.projection_revision,
                                    update.surface_revision,
                                    &meta.panes,
                                ),
                            ));
                        }
                    };
                    let patch = PaneSurfacePatch {
                        boot_id: update.boot_id,
                        projection_revision: update.projection_revision,
                        base_surface_revision: update.base_surface_revision,
                        surface_revision: update.surface_revision,
                        rows: update.spans,
                        panes: compact.panes,
                        cursor: compact.cursor,
                    };
                    SurfaceBaseline {
                        revisions: Baseline::new(
                            &base.boot_id,
                            base.projection_revision,
                            base.surface_revision,
                        ),
                        cells: &base.cells,
                        width: base.width,
                        height: base.height,
                        hyperlinks: previous.frame.hyperlinks(),
                        panes: &previous.panes,
                    }
                    .admits(&patch)?;
                    apply_admitted_patch(&mut base.cells, base.width, &mut previous.panes, &patch);
                    previous.frame.cursor.clone_from(&patch.cursor);
                    base.surface_revision = patch.surface_revision;
                    return Ok(DecodedServerMessage::PaneSurfacePatch(patch));
                }
                let mut meta = match update.meta {
                    Some(shepr_protocol::SurfaceMeta::Projection(meta)) => meta,
                    Some(shepr_protocol::SurfaceMeta::Patch(_)) => {
                        return Err(SurfaceDecodeError::MetadataMismatch.with_subject(
                            SurfaceDecodeSubject::from_update_header(
                                &update.boot_id,
                                update.projection_revision,
                                update.surface_revision,
                                &[],
                            ),
                        ));
                    }
                    None => match base.meta.clone() {
                        Some(meta) => meta,
                        None => {
                            return Err(SurfaceDecodeError::MissingMetadata.with_subject(
                                SurfaceDecodeSubject::from_update_header(
                                    &update.boot_id,
                                    update.projection_revision,
                                    update.surface_revision,
                                    &[],
                                ),
                            ));
                        }
                    },
                };
                if meta.frame.width() != base.width || meta.frame.height() != base.height {
                    return Err(SurfaceDecodeError::MetadataMismatch.with_subject(
                        SurfaceDecodeSubject::from_update_header(
                            &update.boot_id,
                            update.projection_revision,
                            update.surface_revision,
                            &meta.panes,
                        ),
                    ));
                }
                // When topology and hyperlink indices are stable, forward an
                // internal patch so the client shell can update only touched
                // cells. Validate everything before changing the baseline.
                if update.projection_revision == base.projection_revision
                    && let Some(previous) = &base.meta
                    && meta.topology().same_topology(&previous.topology())
                    && panes_keep_geometry(&meta.panes, &previous.panes)
                {
                    // A full-render delta's spans can land anywhere in the frame, so
                    // the patch names every pane they touch as well as every pane
                    // whose metadata changed: the client treats a listed pane as
                    // patched (selection, copy mode, hits) and refuses a row on an
                    // unlisted one.
                    let changed_panes =
                        meta.panes
                            .iter()
                            .zip(&previous.panes)
                            .filter(|(next, old)| {
                                next != old
                                    || update.spans.iter().any(|span| {
                                        shepr_protocol::row_touches_rect(span, next.rect)
                                    })
                            })
                            .map(|(next, _)| next.clone())
                            .collect();
                    let patch = PaneSurfacePatch {
                        boot_id: update.boot_id,
                        projection_revision: update.projection_revision,
                        base_surface_revision: update.base_surface_revision,
                        surface_revision: update.surface_revision,
                        rows: update.spans,
                        panes: changed_panes,
                        cursor: meta.frame.cursor.clone(),
                    };
                    SurfaceBaseline {
                        revisions: base.revisions(),
                        cells: &base.cells,
                        width: base.width,
                        height: base.height,
                        hyperlinks: previous.frame.hyperlinks(),
                        panes: &previous.panes,
                    }
                    .admits(&patch)?;
                    apply_admitted_patch(&mut base.cells, base.width, &mut meta.panes, &patch);
                    meta.frame.cursor.clone_from(&patch.cursor);
                    base.meta = Some(meta);
                    base.surface_revision = patch.surface_revision;
                    return Ok(DecodedServerMessage::PaneSurfacePatch(patch));
                }
                // Validate the resulting hyperlink indices before mutating the grid.
                // Unchanged intervals use the baseline; changed intervals use the spans.
                // This preserves rejection atomicity without making a scratch grid.
                crate::patch::validate_spans(base.width, base.height, &update.spans).map_err(
                    |error| {
                        patch_span_error(error).with_subject(
                            SurfaceDecodeSubject::from_update_header(
                                &update.boot_id,
                                update.projection_revision,
                                update.surface_revision,
                                &meta.panes,
                            ),
                        )
                    },
                )?;
                let invalid = |cells: &[CellData]| {
                    shepr_protocol::validate_cell_hyperlinks(cells, meta.frame.hyperlinks())
                        .is_err()
                };
                let mut end = 0;
                for row in &update.spans {
                    let start = usize::from(row.y) * usize::from(base.width) + usize::from(row.x);
                    if invalid(&base.cells[end..start]) || invalid(&row.cells) {
                        return Err(SurfaceDecodeError::InvalidHyperlink.with_subject(
                            SurfaceDecodeSubject::from_update_header(
                                &update.boot_id,
                                update.projection_revision,
                                update.surface_revision,
                                &meta.panes,
                            ),
                        ));
                    }
                    end = start + row.cells.len();
                }
                if invalid(&base.cells[end..]) {
                    return Err(SurfaceDecodeError::InvalidHyperlink.with_subject(
                        SurfaceDecodeSubject::from_update_header(
                            &update.boot_id,
                            update.projection_revision,
                            update.surface_revision,
                            &meta.panes,
                        ),
                    ));
                }
                crate::delta::apply_rows(&mut base.cells, base.width, base.height, &update.spans)
                    .map_err(SurfaceDecodeError::from)?;
                // The decoder retains its cells for later updates while the
                // caller owns the returned surface. FrameData uses Vec, so these
                // independent owners require one grid copy until cell storage is
                // shared or copy-on-write.
                let surface = meta
                    .clone()
                    .into_surface(
                        update.boot_id.clone(),
                        update.projection_revision,
                        update.surface_revision,
                        base.cells.clone(),
                    )
                    .map_err(|error| {
                        SurfaceDecodeError::from(error).with_subject(
                            SurfaceDecodeSubject::from_update_header(
                                &update.boot_id,
                                update.projection_revision,
                                update.surface_revision,
                                &meta.panes,
                            ),
                        )
                    })?;
                base.meta = Some(meta);
                base.projection_revision = surface.projection_revision;
                base.surface_revision = surface.surface_revision;
                return Ok(DecodedServerMessage::Wire(ServerMessage::PaneSurface(
                    surface,
                )));
            }
            message => message,
        };
        // A full surface that does not fill its own grid means the two sides
        // have diverged. Fail here with the real reason rather than store a bad
        // grid or silently drop the baseline and fail later on the next reuse
        // with "without a baseline". The client transport treats any decode
        // error as the end of the connection.
        if let ServerMessage::PaneSurface(surface) = &message {
            surface.frame.validate().map_err(|error| {
                SurfaceDecodeError::from(error)
                    .with_subject(SurfaceDecodeSubject::from_surface(surface))
            })?;
            // An existing baseline is overwritten in place to keep its cell
            // buffer; only the first surface allocates one.
            let base = self.baseline.get_or_insert_with(|| CellBaseline {
                boot_id: surface.boot_id.clone(),
                projection_revision: ProjectionRevision::default(),
                surface_revision: SurfaceRevision::default(),
                width: 0,
                height: 0,
                cells: Vec::new(),
                meta: None,
            });
            base.boot_id.clone_from(&surface.boot_id);
            base.projection_revision = surface.projection_revision;
            base.surface_revision = surface.surface_revision;
            base.width = surface.frame.width();
            base.height = surface.frame.height();
            // Same-size baselines reuse each cell's symbol allocation.
            let source = surface.frame.cells();
            if base.cells.len() == source.len() {
                base.cells.clone_from_slice(source);
            } else {
                base.cells.clear();
                base.cells.extend_from_slice(source);
            }
            base.meta = Some(surface.into());
        }
        Ok(DecodedServerMessage::Wire(message))
    }

    /// Decodes one message for the post-handshake client connection. The general decoder also
    /// serves protocol-level readers, while the client loop receives only this narrower type.
    pub fn decode_client(
        &mut self,
        message: ServerMessage,
    ) -> Result<DecodedClientServerMessage, SurfaceDecodeError> {
        match self.decode(message)? {
            DecodedServerMessage::Wire(message) => Ok(DecodedClientServerMessage::Wire(
                DecodedWireServerMessage::try_from(message)?,
            )),
            DecodedServerMessage::PaneSurfacePatch(patch) => {
                Ok(DecodedClientServerMessage::PaneSurfacePatch(patch))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_protocol::{FrameData, PaneSurfacePatchRow, SurfaceUpdate, WireColor, WireStyle};

    fn boot(text: &str) -> BootId {
        text.parse().expect("canonical test boot id")
    }

    fn cell(symbol: &str) -> CellData {
        CellData {
            symbol: symbol.into(),
            grid_width: shepr_protocol::GridCellWidth::Grapheme,
            fg: WireColor::Reset,
            bg: WireColor::Reset,
            style: WireStyle::default(),
            hyperlink: None,
        }
    }

    fn surface() -> PaneSurfaceFrame {
        PaneSurfaceFrame {
            boot_id: boot("1-1"),
            projection_revision: crate::test_counters::projection(1),
            surface_revision: crate::test_counters::surface(1),
            frame: FrameData::new(vec![cell("a"), cell("b")], 2, 1, None, Vec::new())
                .expect("test frame"),
            panes: Vec::new(),
            splits: Vec::new(),
        }
    }

    fn pane(rect: shepr_protocol::SurfaceRect) -> shepr_protocol::PaneSurfacePane {
        shepr_protocol::PaneSurfacePane {
            pane_id: "w1:p1".parse().expect("pane ID"),
            content_revision: crate::test_counters::content(1),
            rect,
            content_rect: rect,
            scrollbar_rect: None,
            scroll: None,
            focused: true,
            restore_buttons: None,
            mouse_reporting: false,
            pixel_mouse: shepr_term::mouse::PanePixelMouse::OFF,
            alternate_screen_active: false,
        }
    }

    #[test]
    fn client_decoder_rejects_a_second_endpoint_welcome() {
        let mut decoder = Decoder::default();
        let result = decoder.decode_client(ServerMessage::EndpointWelcome(
            shepr_protocol::endpoint::EndpointServerWelcome::accepted(),
        ));
        assert!(matches!(result, Err(SurfaceDecodeError::UnexpectedMessage)));
    }

    #[test]
    fn shared_patch_admission_rejects_invalid_links_before_mutation() {
        let mut kept = surface();
        let original = kept.clone();
        let mut replacement = cell("z");
        replacement.hyperlink = Some(0);
        let patch = PaneSurfacePatch {
            boot_id: kept.boot_id.clone(),
            projection_revision: kept.projection_revision,
            base_surface_revision: kept.surface_revision,
            surface_revision: crate::test_counters::surface(2),
            rows: vec![PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![replacement],
            }],
            panes: Vec::new(),
            cursor: None,
        };
        assert!(SurfaceBaseline::new(&kept).admits(&patch).is_err());
        assert!(apply_patch_to_surface(&mut kept, &patch).is_err());
        assert_eq!(kept, original);
        let mut decoder = Decoder::default();
        decoder
            .decode(ServerMessage::PaneSurface(original.clone()))
            .expect("baseline");
        let update = SurfaceUpdate {
            boot_id: patch.boot_id.clone(),
            base_projection_revision: patch.projection_revision,
            projection_revision: patch.projection_revision,
            base_surface_revision: patch.base_surface_revision,
            surface_revision: patch.surface_revision,
            meta: None,
            spans: patch.rows.clone(),
        };
        assert!(
            decoder
                .decode(ServerMessage::SurfaceUpdate(update))
                .is_err()
        );
        assert_eq!(decoder.current_surface(), Some(original));
    }

    #[test]
    fn a_patch_must_list_every_pane_its_rows_touch() {
        let mut baseline = surface();
        baseline.panes.push(pane(shepr_protocol::SurfaceRect {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        }));
        let patch = PaneSurfacePatch {
            boot_id: baseline.boot_id.clone(),
            projection_revision: baseline.projection_revision,
            base_surface_revision: baseline.surface_revision,
            surface_revision: crate::test_counters::surface(2),
            rows: vec![PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![cell("z")],
            }],
            panes: Vec::new(),
            cursor: None,
        };

        assert!(matches!(
            SurfaceBaseline::new(&baseline).admits(&patch),
            Err(SurfaceDecodeError::WithSubject { source, .. })
                if matches!(source.as_ref(), SurfaceDecodeError::UnlistedPane)
        ));
    }

    #[test]
    fn absent_metadata_derives_panes_touched_by_spans() {
        let mut first = surface();
        let pane = pane(shepr_protocol::SurfaceRect {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        });
        first.panes.push(pane.clone());
        let mut decoder = Decoder::default();
        decoder
            .decode(ServerMessage::PaneSurface(first.clone()))
            .expect("baseline");
        let update = SurfaceUpdate {
            boot_id: first.boot_id.clone(),
            base_surface_revision: first.surface_revision,
            surface_revision: crate::test_counters::surface(2),
            base_projection_revision: first.projection_revision,
            projection_revision: first.projection_revision,
            meta: None,
            spans: vec![PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![cell("z")],
            }],
        };

        let DecodedServerMessage::PaneSurfacePatch(patch) = decoder
            .decode(ServerMessage::SurfaceUpdate(update))
            .expect("the compact update follows its baseline")
        else {
            panic!("same-projection update should use the patch path");
        };
        assert_eq!(patch.panes, vec![pane]);
        assert_eq!(
            decoder.current_surface().expect("surface").frame.cells()[0],
            cell("z")
        );
    }

    #[test]
    fn patch_admission_enforces_the_shared_span_cap() {
        let mut baseline = surface();
        baseline.frame = FrameData::blank(200, 100).expect("test frame");
        let rows = (0..42u16)
            .flat_map(|y| {
                (0..200u16).step_by(2).map(move |x| PaneSurfacePatchRow {
                    x,
                    y,
                    cells: vec![cell("z")],
                })
            })
            .collect();
        let patch = PaneSurfacePatch {
            boot_id: baseline.boot_id.clone(),
            projection_revision: baseline.projection_revision,
            base_surface_revision: baseline.surface_revision,
            surface_revision: crate::test_counters::surface(2),
            rows,
            panes: Vec::new(),
            cursor: None,
        };

        assert!(matches!(
            SurfaceBaseline::new(&baseline).admits(&patch),
            Err(SurfaceDecodeError::WithSubject { source, .. })
                if matches!(source.as_ref(), SurfaceDecodeError::TooManySpans)
        ));
    }

    #[test]
    fn projection_metadata_and_full_frame_use_the_same_topology_rule() {
        let first = surface();
        let mut next = first.clone();
        next.frame.cells_mut()[0] = cell("z");
        next.frame.set_cursor(Some(shepr_protocol::CursorState {
            x: 1,
            y: 0,
            visible: true,
            shape: shepr_protocol::CursorShapeParam::SteadyBar,
        }));
        let previous = shepr_protocol::SurfaceProjectionMeta::from(&first);
        let changed = shepr_protocol::SurfaceProjectionMeta::from(&next);
        assert!(first.topology().same_topology(&next.topology()));
        assert!(previous.topology().same_topology(&changed.topology()));
        next.frame
            .push_hyperlink("https://example.test".into())
            .expect("room in the table");
        let changed = shepr_protocol::SurfaceProjectionMeta::from(&next);
        assert!(!first.topology().same_topology(&next.topology()));
        assert!(!previous.topology().same_topology(&changed.topology()));
    }

    #[test]
    fn surface_update_applies_cells_and_projection_atomically() {
        let mut decoder = Decoder::default();
        let first = surface();
        decoder
            .decode(ServerMessage::PaneSurface(first.clone()))
            .expect("baseline");
        let update = SurfaceUpdate {
            boot_id: first.boot_id.clone(),
            base_surface_revision: crate::test_counters::surface(1),
            surface_revision: crate::test_counters::surface(2),
            base_projection_revision: crate::test_counters::projection(1),
            projection_revision: crate::test_counters::projection(2),
            meta: None,
            spans: vec![PaneSurfacePatchRow {
                x: 1,
                y: 0,
                cells: vec![cell("c")],
            }],
        };
        let mut bad = update.clone();
        bad.spans.push(bad.spans[0].clone());
        assert!(decoder.decode(ServerMessage::SurfaceUpdate(bad)).is_err());
        let DecodedServerMessage::Wire(ServerMessage::PaneSurface(applied)) = decoder
            .decode(ServerMessage::SurfaceUpdate(update))
            .expect("valid update after rejection")
        else {
            panic!("expected surface");
        };
        assert_eq!(applied.frame.cells()[1], cell("c"));
        assert_eq!(
            applied.projection_revision,
            crate::test_counters::projection(2)
        );
        assert_eq!(applied.surface_revision, crate::test_counters::surface(2));
    }

    #[test]
    fn surface_update_rejects_a_stale_baseline() {
        let mut decoder = Decoder::default();
        decoder
            .decode(ServerMessage::PaneSurface(surface()))
            .expect("baseline");
        let update = SurfaceUpdate {
            boot_id: boot("1-1"),
            base_surface_revision: crate::test_counters::surface(0),
            surface_revision: crate::test_counters::surface(2),
            base_projection_revision: crate::test_counters::projection(1),
            projection_revision: crate::test_counters::projection(1),
            meta: None,
            spans: Vec::new(),
        };
        let error = decoder
            .decode(ServerMessage::SurfaceUpdate(update))
            .expect_err("stale baseline is rejected");
        let SurfaceDecodeError::WithSubject { subject, source } = error else {
            panic!("surface errors retain their subject");
        };
        assert!(matches!(
            source.as_ref(),
            SurfaceDecodeError::BaselineMismatch
        ));
        assert_eq!(subject.boot_id, "1-1");
        assert_eq!(
            subject.projection_revision,
            crate::test_counters::projection(1)
        );
        assert_eq!(subject.surface_revision, crate::test_counters::surface(2));
    }

    #[test]
    fn surface_update_keeps_same_projection_as_an_internal_patch() {
        let mut decoder = Decoder::default();
        decoder
            .decode(ServerMessage::PaneSurface(surface()))
            .expect("baseline");
        let update = SurfaceUpdate {
            boot_id: boot("1-1"),
            base_surface_revision: crate::test_counters::surface(1),
            surface_revision: crate::test_counters::surface(2),
            base_projection_revision: crate::test_counters::projection(1),
            projection_revision: crate::test_counters::projection(1),
            meta: None,
            spans: vec![PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![cell("z")],
            }],
        };
        let DecodedServerMessage::PaneSurfacePatch(patch) = decoder
            .decode(ServerMessage::SurfaceUpdate(update))
            .expect("valid update")
        else {
            panic!("expected patch");
        };
        assert_eq!(patch.rows.len(), 1);
        assert_eq!(
            decoder.current_surface().expect("baseline").frame.cells()[0],
            cell("z")
        );

        // A second baseline kept outside the decoder stays in lockstep by
        // applying the same patch, and refuses to apply it twice.
        let mut kept = surface();
        apply_patch_to_surface(&mut kept, &patch).expect("patch applies to its baseline");
        assert_eq!(Some(kept.clone()), decoder.current_surface());
        assert!(matches!(
            apply_patch_to_surface(&mut kept, &patch),
            Err(SurfaceDecodeError::WithSubject { source, .. })
                if matches!(source.as_ref(), SurfaceDecodeError::PatchBaselineMismatch)
        ));
    }

    #[test]
    fn compact_metadata_round_trips_and_rejected_spans_leave_baseline_unchanged() {
        let mut first = surface();
        first
            .frame
            .set_hyperlinks(vec!["https://example.test/".repeat(4096)])
            .expect("no cell links yet");
        let rect = shepr_protocol::SurfaceRect {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        };
        first.panes.push(shepr_protocol::PaneSurfacePane {
            pane_id: "w1:p1".parse().expect("pane ID"),
            content_revision: crate::test_counters::content(1),
            rect,
            content_rect: rect,
            scrollbar_rect: None,
            scroll: None,
            focused: true,
            restore_buttons: None,
            mouse_reporting: false,
            pixel_mouse: shepr_term::mouse::PanePixelMouse::OFF,
            alternate_screen_active: false,
        });
        let mut decoder = Decoder::default();
        decoder
            .decode(ServerMessage::PaneSurface(first.clone()))
            .expect("baseline");
        let mut next = first.clone();
        next.surface_revision = crate::test_counters::surface(2);
        next.panes[0].content_revision = crate::test_counters::content(2);
        next.frame.set_cursor(Some(shepr_protocol::CursorState {
            x: 1,
            y: 0,
            visible: true,
            shape: shepr_protocol::CursorShapeParam::SteadyBar,
        }));
        next.frame.cells_mut()[0] = cell("z");
        let baseline = Baseline::new(
            &first.boot_id,
            first.projection_revision,
            first.surface_revision,
        );
        let update = baseline.update(
            &next,
            vec![PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![cell("z")],
            }],
            &first,
        );
        assert!(
            matches!(&update.meta, Some(shepr_protocol::SurfaceMeta::Patch(meta)) if meta.panes.len() == 1)
        );
        let mut bad = update.clone();
        bad.spans[0].cells[0].hyperlink = Some(1);
        assert!(decoder.decode(ServerMessage::SurfaceUpdate(bad)).is_err());
        assert_eq!(decoder.current_surface(), Some(first.clone()));
        let mut bad = update.clone();
        bad.spans.push(bad.spans[0].clone());
        assert!(decoder.decode(ServerMessage::SurfaceUpdate(bad)).is_err());
        assert_eq!(decoder.current_surface(), Some(first));
        let mut bytes = Vec::new();
        shepr_protocol::write_message(&mut bytes, &ServerMessage::SurfaceUpdate(update))
            .expect("encode");
        assert!(
            bytes.len() < 1024,
            "retained hyperlink must not cross the wire"
        );
        let wire = shepr_protocol::read_message(&mut bytes.as_slice()).expect("decode wire");
        assert!(matches!(
            decoder.decode(wire).expect("apply"),
            DecodedServerMessage::PaneSurfacePatch(_)
        ));
        assert_eq!(decoder.current_surface(), Some(next));
    }

    #[test]
    fn projection_update_validates_only_the_resulting_hyperlink_indices() {
        let mut first = surface();
        first
            .frame
            .set_hyperlinks(vec!["https://example.test".into()])
            .expect("no cell links yet");
        first.frame.cells_mut()[0].hyperlink = Some(0);
        let mut decoder = Decoder::default();
        decoder
            .decode(ServerMessage::PaneSurface(first.clone()))
            .expect("baseline");
        let mut next = first.clone();
        next.projection_revision = crate::test_counters::projection(2);
        next.surface_revision = crate::test_counters::surface(2);
        next.frame.cells_mut()[0] = cell("z");
        next.frame
            .set_hyperlinks(Vec::new())
            .expect("no cell links remain");
        let baseline = Baseline::new(
            &first.boot_id,
            first.projection_revision,
            first.surface_revision,
        );
        let bad = baseline.update(&next, Vec::new(), &first);
        assert!(decoder.decode(ServerMessage::SurfaceUpdate(bad)).is_err());
        assert_eq!(decoder.current_surface(), Some(first.clone()));
        let good = baseline.update(
            &next,
            vec![PaneSurfacePatchRow {
                x: 0,
                y: 0,
                cells: vec![cell("z")],
            }],
            &first,
        );
        decoder
            .decode(ServerMessage::SurfaceUpdate(good))
            .expect("overwritten index is valid");
        assert_eq!(decoder.current_surface(), Some(next));
    }
}
