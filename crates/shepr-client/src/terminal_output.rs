use crate::clipboard_forwarding::ClipboardWriteWorker;
use crate::errors::LoopExit;
use crate::input::ProbeAvailability;
use crate::limits::{
    REFUSED_OUTPUT_RETRY_GROWTH, REFUSED_OUTPUT_RETRY_MAX, REFUSED_OUTPUT_RETRY_MIN,
};
use crate::loop_config::ClientSettings;
use crate::state::{ClientState, PresentationDirty};
use crate::{endpoint, shell, terminal_setup};
use shepr_termio::blit as render_ansi;
use std::io;
use std::time::Instant;

/// State tracking for the thin client.
///
/// It holds the host modes and the presentation state together: a host-mode write can
/// invalidate the same blit baseline as a pane patch or a shell composition, and the dirty
/// and pending-patch transitions here coordinate all three.
pub(super) struct Terminal {
    pub(super) reported_cell_size: std::sync::Arc<crate::terminal_geometry::AtomicCellSize>,
    pub(super) cell_query: crate::input::ProbeAvailability,
    /// Stateful semantic-frame encoder used when the server sends FrameData.
    pub(super) blit_encoder: render_ansi::BlitEncoder,
    /// Host terminal output shared by frames, host modes, titles, and clipboard writes.
    pub(super) output_writer: Box<dyn io::Write + Send>,
    /// Manual and program copies are processed away from the client loop.
    pub(super) clipboard_write_worker: Option<ClipboardWriteWorker>,
    pub(super) host_modes: terminal_setup::HostModes,
    pub(super) settings: ClientSettings,
    /// Frame and pane surface patch writes, which repeat on every presented frame.
    pub(super) frame_write_failure: HostWriteFailure,
    pub(super) mouse_write: ModeWrite,
    pub(super) keyboard_write: ModeWrite,
    /// When the client next repaints after the host refused a frame or patch.
    pub(super) refused_output_retry: RefusedOutputRetry,
}

/// Independent deadlines for frames, mouse and keyboard. Each refusal doubles
/// that output's wait up to the cap. New requests coalesce until its deadline.
#[derive(Debug)]
pub(super) struct RefusedOutputRetry {
    due: Option<std::time::Instant>,
    delay: std::time::Duration,
}

impl Default for RefusedOutputRetry {
    fn default() -> Self {
        Self {
            due: None,
            delay: REFUSED_OUTPUT_RETRY_MIN,
        }
    }
}

impl RefusedOutputRetry {
    fn arm(&mut self, now: std::time::Instant) {
        self.due = Some(now + self.delay);
        self.delay = (self.delay * REFUSED_OUTPUT_RETRY_GROWTH).min(REFUSED_OUTPUT_RETRY_MAX);
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes the retry if it is due at `now`, keeping the grown delay.
    fn take_due(&mut self, now: std::time::Instant) -> bool {
        if self.due.is_some_and(|due| due <= now) {
            self.due = None;
            true
        } else {
            false
        }
    }
}

impl ClientState {
    /// Wake even if the host failure was the last event.
    pub(super) fn refused_output_retry_deadline(&self) -> Option<std::time::Instant> {
        [
            self.host.refused_output_retry.due,
            self.host.mouse_write.retry.due,
            self.host.keyboard_write.retry.due,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Repaints in full if the retry a refused frame or patch armed is due:
    /// nothing of the refused output was committed, so the next composition
    /// draws the whole current state.
    pub(super) fn retry_refused_output(&mut self, now: std::time::Instant) {
        if self.host.refused_output_retry.take_due(now) {
            self.request_repaint();
            self.mark_pane_dirty();
        }
    }

    /// Records that the host refused a frame or patch: the next frame repaints
    /// in full, and the loop wakes for it on its own.
    fn note_refused_output(&mut self) {
        self.request_repaint();
        self.host.refused_output_retry.arm(self.shell.now);
    }

    pub(super) fn present_surface_patch(
        &mut self,
        patch: shell::ClientComposedSurfacePatch,
    ) -> io::Result<SurfacePatchPresentation> {
        if self.repaint_pending {
            return Ok(SurfacePatchPresentation::FullFrameRequired);
        }
        let presented = self.host.blit_encoder.present_patch(
            self.host.output_writer.as_mut(),
            &patch.rows,
            patch.cursor,
        )?;
        Ok(if presented {
            SurfacePatchPresentation::Presented
        } else {
            SurfacePatchPresentation::FullFrameRequired
        })
    }

    /// Presents a composed frame, whether its change is client chrome only (machine statuses
    /// and diagnostics, the machine list, overlays, notices and modes), a pane change from the
    /// shown endpoint, or a committed endpoint move. It always writes. That is sound for a
    /// chrome-only change too because the pane cells in every frame are coherent: only the
    /// shown endpoint's snapshots project and only its surfaces apply, so while nothing is
    /// shown the last coherent cells stay, and a move installs the target's pair only at its
    /// commit.
    ///
    /// What composing the frame decided is committed to the shell only once the host took
    /// the frame, so nothing starts for a frame that never reached the screen.
    pub(super) fn present_frame(&mut self, composed: shell::ComposedFrame) {
        let shell::ComposedFrame { frame, commit } = composed;
        if self.write_frame(frame) {
            self.shell.commit_frame(commit);
        }
    }

    fn compose(&self) -> Option<shell::ComposedFrame> {
        self.shell
            .compose_frame(self.reported_geometry.cols(), self.reported_geometry.rows())
    }

    /// Presents the accumulated change once after a client turn. Pane work dominates chrome,
    /// and a full composition dominates a queued patch when both happened in the same turn.
    pub(super) fn present_pending(&mut self) {
        // The timer consumes the deadline and promotes any patch to a full repaint.
        if self.host.refused_output_retry.due.is_some() {
            return;
        }
        match self.take_presentation_dirty() {
            PresentationDirty::Clean => {}
            PresentationDirty::Chrome => {
                if let Some(composed) = self.compose() {
                    self.present_frame(composed);
                }
            }
            PresentationDirty::Pane => match self.pending_surface_patch.take() {
                None => {
                    if let Some(composed) = self.compose() {
                        self.present_frame(composed);
                    }
                }
                Some(patch) => {
                    let context = self.shell.presentation_log_context();
                    match self.present_surface_patch(patch) {
                        Ok(SurfacePatchPresentation::Presented) => {}
                        Ok(SurfacePatchPresentation::FullFrameRequired) => {
                            if let Some(composed) = self.compose() {
                                self.present_frame(composed);
                            }
                        }
                        Err(error) => {
                            self.host.frame_write_failure.observe(
                                "pane surface patch",
                                &Err(error),
                                Some(&context),
                            );
                            self.note_refused_output();
                        }
                    }
                }
            },
        }
    }

    /// Writes and commits a frame only after all terminal output has been written successfully.
    /// A failed write is handled here rather than by callers: the frame is not committed, the
    /// next frame repaints in full (`repaint_pending`) and is scheduled on the loop's timer
    /// (`refused_output_retry`), and the failure is logged once per cause through
    /// `frame_write_failure` rather than once per frame.
    /// Callers have no separate recovery action, so the write result stays owned by this state;
    /// the returned flag only says whether the host took the frame.
    fn write_frame(&mut self, frame_data: shepr_protocol::FrameData) -> bool {
        let written = self.host.blit_encoder.present_frame(
            self.host.output_writer.as_mut(),
            frame_data,
            self.repaint_pending,
        );
        // Built only for a failed write: every frame passes through here.
        let context = written
            .is_err()
            .then(|| self.shell.presentation_log_context());
        self.host
            .frame_write_failure
            .observe("client frame", &written, context.as_ref());
        if written.is_err() {
            self.note_refused_output();
            return false;
        }
        self.repaint_pending = false;
        self.host.refused_output_retry.clear();
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SurfacePatchPresentation {
    Presented,
    FullFrameRequired,
}

/// Tracks a host terminal write that repeats on every frame or event, so a persistent failure
/// is logged once per cause instead of once per write. A cause is the error kind: a change of
/// kind logs again, and the first success after a failure logs the recovery.
#[derive(Debug, Default)]
pub(super) struct HostWriteFailure {
    failing: Option<io::ErrorKind>,
}

/// A probe has a fallback. Only a completed query can arm a startup reply wait.
pub(super) fn optional_probe<T>(probe: &'static str, result: io::Result<T>) -> ProbeAvailability {
    match result {
        Ok(_) => ProbeAvailability::Armed,
        Err(error) => {
            shepr_platform::structured_log!(
                WARN, event = host_terminal.probe, outcome = Error,
                probe, %error, "optional host terminal probe failed"
            );
            ProbeAvailability::NotArmed
        }
    }
}

#[derive(Default)]
pub(super) struct ModeWrite {
    failure: HostWriteFailure,
    retry: RefusedOutputRetry,
}

/// Keyboard accounting can complete by flushing a previous push, or do
/// nothing when a request reversed. Only actual I/O can establish recovery.
pub(super) struct ModeWriter<'a> {
    output: &'a mut (dyn io::Write + Send),
    attempted: bool,
}

impl io::Write for ModeWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.attempted = true;
        self.output.write(bytes)
    }

    fn write_fmt(&mut self, args: std::fmt::Arguments<'_>) -> io::Result<()> {
        self.attempted = true;
        self.output.write_fmt(args)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.attempted = true;
        self.output.write_all(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.attempted = true;
        self.output.flush()
    }
}

impl ModeWrite {
    pub(super) fn due(&self, now: Instant) -> bool {
        self.retry.due.is_some_and(|due| due <= now)
    }

    pub(super) fn request_refresh(&mut self, now: Instant) {
        self.retry.due.get_or_insert(now);
    }

    pub(super) fn sync(
        &mut self,
        now: Instant,
        label: &'static str,
        output: &mut (dyn io::Write + Send),
        apply: impl FnOnce(&mut ModeWriter<'_>, bool) -> io::Result<()>,
    ) -> Result<(), LoopExit> {
        if self.retry.due.is_some_and(|due| now < due) {
            return Ok(());
        }
        let mut writer = ModeWriter {
            output,
            attempted: false,
        };
        let result = apply(&mut writer, self.retry.take_due(now));
        if writer.attempted || result.is_err() {
            self.failure.observe(label, &result, None);
        }
        match result {
            Ok(()) => self.retry.clear(),
            Err(error) => match error.kind() {
                io::ErrorKind::Interrupted
                | io::ErrorKind::WouldBlock
                | io::ErrorKind::TimedOut => {
                    self.retry.arm(now);
                }
                _ => return Err(LoopExit::HostTerminal(error)),
            },
        }
        Ok(())
    }
}

struct EndpointLogValue<'a>(Option<&'a endpoint::ClientEndpointId>);

impl std::fmt::Display for EndpointLogValue<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(endpoint) => write!(formatter, "{endpoint}"),
            None => formatter.write_str("None"),
        }
    }
}

impl HostWriteFailure {
    fn observe(
        &mut self,
        write: &'static str,
        result: &io::Result<()>,
        context: Option<&shell::ClientPresentationLogContext>,
    ) {
        match result {
            Ok(()) => {
                if let Some(kind) = self.failing.take() {
                    shepr_platform::structured_log!(
                        INFO, event = host_terminal.write, outcome = Recovered,
                        write,
                        previous_error_kind = %kind,
                        "host terminal write recovered"
                    );
                }
            }
            Err(error) => {
                if self.failing != Some(error.kind()) {
                    shepr_platform::structured_log!(
                        WARN, event = host_terminal.write, outcome = Error,
                        write,
                        endpoint = %EndpointLogValue(context.map(|context| &context.endpoint)),
                        generation = ?context.and_then(|context| context.generation.as_ref()),
                        projection_revision = ?context.and_then(|context| context.projection_revision.as_ref()),
                        surface_revision = ?context.and_then(|context| context.surface_revision.as_ref()),
                        boot_id = ?context.and_then(|context| context.boot_id.as_ref()),
                        pane_ids = ?context.map(|context| &context.pane_ids),
                        error = %error,
                        "host terminal write failed; repeats of this failure are not logged until a write succeeds"
                    );
                    self.failing = Some(error.kind());
                }
            }
        }
    }
}

#[cfg(test)]
impl ClientState {
    pub(super) fn test_new() -> Self {
        use shepr_test_fixtures::ValidatedClientConfigFixture as _;
        let config = shepr_config::ValidatedClientConfig::test_default();
        Self {
            host_theme_updates: Vec::new(),
            reported_geometry: shepr_core::geometry::HostGeometry::new(
                shepr_core::geometry::GridSize::clamped(100, 30),
                shepr_core::geometry::HostCell::Unknown,
            ),
            shell: Box::new(shell::ClientShellState::new(
                shell::ClientShellConfig::from_validated_config(&config),
            )),
            repaint_pending: false,
            presentation_dirty: PresentationDirty::Clean,
            pending_surface_patch: None,
            host: Terminal {
                reported_cell_size: Default::default(),
                cell_query: crate::input::ProbeAvailability::NotArmed,
                blit_encoder: render_ansi::BlitEncoder::new(),
                output_writer: Box::new(io::sink()),
                clipboard_write_worker: None,
                host_modes: terminal_setup::HostModes::new(false),
                settings: ClientSettings::from_config(&config),
                frame_write_failure: HostWriteFailure::default(),
                mouse_write: Default::default(),
                keyboard_write: Default::default(),
                refused_output_retry: RefusedOutputRetry::default(),
            },
        }
    }

    pub(super) fn test_new_with_writer(writer: impl io::Write + Send + 'static) -> Self {
        let mut state = Self::test_new();
        state.host.output_writer = Box::new(writer);
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use shepr_protocol::{CellData, PaneSurfacePatchRow, WireColor, WireStyle};
    use shepr_surface::ratatui_conversion::FrameDataExt as _;
    use std::sync::{Arc, Mutex};

    #[test]
    fn an_interrupted_machine_switch_names_the_machine_and_reads_as_one_sentence() {
        let buildbox = endpoint::ClientEndpointId::Ssh(
            shepr_config::MachineLabel::parse("buildbox").expect("machine label"),
        );
        assert_eq!(
            shell::EndpointNotice::new(
                buildbox,
                shell::EndpointNoticeKind::MoveInterrupted("connection was lost; reconnecting"),
            )
            .body(&shepr_config::MachineLabel::parse("desk").expect("local label")),
            "machine switch interrupted: buildbox connection was lost; reconnecting"
        );
    }

    #[derive(Clone)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl io::Write for SharedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .map_err(|_| io::Error::other("test output lock poisoned"))?
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A host terminal that refuses every write.
    #[derive(Clone, Default)]
    struct BrokenHost(Arc<std::sync::atomic::AtomicUsize>);

    impl io::Write for BrokenHost {
        fn write(&mut self, _bytes: &[u8]) -> io::Result<usize> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(io::Error::from(io::ErrorKind::WouldBlock))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Delivers a prefix, then refuses the next write so a complete escape sequence can
    /// reach the test terminal before the frame write fails.
    struct PrefixThenBrokenHost {
        output: Arc<Mutex<Vec<u8>>>,
        remaining: usize,
    }

    impl io::Write for PrefixThenBrokenHost {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            let written = self.remaining.min(bytes.len());
            self.output
                .lock()
                .map_err(|_| io::Error::other("test output lock poisoned"))?
                .extend_from_slice(&bytes[..written]);
            self.remaining -= written;
            Ok(written)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn mode_failures_wait_independently_and_no_op_does_not_report_recovery() {
        use crate::host::{Host, HostEffect};
        use std::sync::atomic::Ordering;

        let host = BrokenHost::default();
        let mut state = ClientState::test_new_with_writer(host.clone());
        let now = state.shell.now;
        state.host.mouse_write.request_refresh(now);
        state.after_event().expect("transient mouse failure");
        let due = now + REFUSED_OUTPUT_RETRY_MIN;
        assert_eq!(state.retry_deadline(), Some(due));
        let blocked = Some(io::ErrorKind::WouldBlock);
        state.effect(HostEffect::Keyboard(false)).expect("no-op");
        assert_eq!(state.host.mouse_write.failure.failing, blocked);
        assert_eq!(state.host.keyboard_write.failure.failing, None);
        state.effect(HostEffect::Keyboard(true)).expect("blocked");
        state.effect(HostEffect::Keyboard(false)).expect("reversed");
        state.host.mouse_write.request_refresh(now);
        state.after_event().expect("same turn");
        assert_eq!(host.0.load(Ordering::Relaxed), 2);

        state.shell.now = due;
        state.after_event().expect("mouse fails, keyboard no-op");
        assert_eq!(host.0.load(Ordering::Relaxed), 3);
        assert_eq!(state.host.mouse_write.failure.failing, blocked);
        assert_eq!(state.host.keyboard_write.failure.failing, blocked);
        assert!(state.host.keyboard_write.retry.due.is_none());

        state.host.output_writer = Box::new(io::sink());
        state.effect(HostEffect::Keyboard(true)).expect("push");
        assert_eq!(state.host.keyboard_write.failure.failing, None);
        assert_eq!(state.host.mouse_write.failure.failing, blocked);
        state.shell.now = state.retry_deadline().expect("mouse retry");
        state.after_event().expect("reassert");
        assert_eq!(state.host.mouse_write.failure.failing, None);
        assert_eq!(state.retry_deadline(), None);
    }

    #[test]
    fn clicking_a_card_after_a_refused_write_spares_its_replacement() {
        let mut state = ClientState::test_new();
        state.present_notice(&shell::EndpointNotice::new(
            endpoint::ClientEndpointId::Local,
            shell::EndpointNoticeKind::NotReady,
        ));
        state.present_pending();
        state.host.output_writer = Box::new(BrokenHost::default());
        assert!(state.shell.copy_unassisted("helper"));
        state.mark_chrome_dirty();
        state.present_pending();
        assert!(state.repaint_pending);
        state.shell.click_drawn_notice();
        assert_eq!(
            state.shell.visible_notice_title(),
            Some("No clipboard helper took the copy")
        );
    }

    #[test]
    fn a_frame_the_host_refused_starts_no_notice_lifetime() {
        let host = BrokenHost::default();
        let mut state = ClientState::test_new_with_writer(host.clone());
        state.present_notice(&shell::EndpointNotice::new(
            endpoint::ClientEndpointId::Local,
            shell::EndpointNoticeKind::NotReady,
        ));
        state.present_pending();
        assert!(
            state.repaint_pending,
            "the refused frame asks for a repaint"
        );
        assert_eq!(
            state.shell.next_timer_deadline(),
            None,
            "the notice was never on screen, so its lifetime has not started"
        );

        for expected in 1..=3 {
            let due = state.refused_output_retry_deadline().expect("frame retry");
            for _ in 0..10 {
                state.mark_chrome_dirty();
                state.present_pending();
            }
            assert_eq!(host.0.load(std::sync::atomic::Ordering::Relaxed), expected);
            state.shell.now = due;
            state.retry_refused_output(due);
            if expected == 3 {
                state.host.output_writer = Box::new(io::sink());
            }
            state.present_pending();
        }
        assert!(!state.repaint_pending);
        assert!(
            state.shell.next_timer_deadline().is_some(),
            "the frame that reached the host starts the notice's lifetime"
        );
    }

    #[test]
    fn a_refused_frame_reasserts_cursor_shape_and_visibility_on_repaint() {
        let mut state = ClientState::test_new();
        let frame = |text: &str, shape: shepr_protocol::CursorShapeParam| {
            shepr_protocol::FrameData::from_ratatui_buffer_with_hyperlinks(
                &Buffer::with_lines([text]),
                Some(shepr_protocol::CursorState {
                    x: 0,
                    y: 0,
                    visible: true,
                    shape,
                }),
                &[],
            )
            .expect("test buffer is a valid frame")
        };
        let shown_block = frame("a", shepr_protocol::CursorShapeParam::SteadyBlock);
        let attempted_bar = frame("b", shepr_protocol::CursorShapeParam::SteadyBar);
        assert!(state.write_frame(shown_block.clone()));

        let mut probe = render_ansi::BlitEncoder::new();
        probe
            .present_frame(&mut io::sink(), shown_block.clone(), false)
            .expect("initial frame");
        let mut attempted_bytes = Vec::new();
        probe
            .present_frame(&mut attempted_bytes, attempted_bar.clone(), false)
            .expect("shape change");
        let attempted_shape = b"\x1b[6 q";
        let delivered_prefix = attempted_bytes
            .windows(attempted_shape.len())
            .position(|window| window == attempted_shape)
            .expect("changed cursor shape is encoded")
            + attempted_shape.len();
        let failed_output = Arc::new(Mutex::new(Vec::new()));
        state.host.output_writer = Box::new(PrefixThenBrokenHost {
            output: Arc::clone(&failed_output),
            remaining: delivered_prefix,
        });
        assert!(!state.write_frame(attempted_bar));
        assert!(
            failed_output
                .lock()
                .expect("test output lock")
                .windows(attempted_shape.len())
                .any(|window| window == attempted_shape)
        );

        let retry_output = Arc::new(Mutex::new(Vec::new()));
        state.host.output_writer = Box::new(SharedWriter(Arc::clone(&retry_output)));
        assert!(state.write_frame(shown_block));
        let retry = retry_output.lock().expect("test output lock");
        assert!(
            retry
                .windows(b"\x1b[2 q".len())
                .any(|window| window == b"\x1b[2 q")
        );
        assert!(
            retry
                .windows(b"\x1b[?25h".len())
                .any(|window| window == b"\x1b[?25h")
        );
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

    #[test]
    fn composed_frames_and_surface_patches_use_the_injected_writer() {
        let output = Arc::new(Mutex::new(Vec::new()));
        let mut state = ClientState::test_new_with_writer(SharedWriter(Arc::clone(&output)));
        let frame = shepr_protocol::FrameData::from_ratatui_buffer_with_hyperlinks(
            &Buffer::with_lines(["a"]),
            None,
            &[],
        )
        .expect("test buffer is a valid frame");

        assert!(state.write_frame(frame));
        let frame_bytes = output.lock().expect("test output lock");
        assert!(frame_bytes.contains(&b'a'));
        drop(frame_bytes);

        output.lock().expect("test output lock").clear();
        let presented = state
            .present_surface_patch(shell::ClientComposedSurfacePatch {
                rows: vec![PaneSurfacePatchRow {
                    x: 0,
                    y: 0,
                    cells: vec![cell("b")],
                }],
                cursor: None,
            })
            .expect("surface patch writes through the injected writer");

        assert_eq!(presented, SurfacePatchPresentation::Presented);
        assert!(output.lock().expect("test output lock").contains(&b'b'));
    }
}
