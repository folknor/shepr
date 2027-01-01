//! Stdin input reading for the thin client.
//!
//! Reads and classifies stdin on a dedicated blocking thread, then sends parsed
//! events to the main loop. The client shell consumes typed events.

use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use shepr_termio::input::raw_input::RawInputFramer;
use tokio::sync::mpsc;

use crate::events::{ClientLoopEvent, ParsedHostInput};
use crate::limits::HOST_INPUT_READ_CHUNK_BYTES;
use crate::terminal_geometry::SharedHostGeometry;
use crate::terminal_setup::{HostModes, HostMouseInputProbe};

/// Whether a host query was written, so its reply is expected on stdin.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProbeAvailability {
    NotArmed,
    Armed,
}

/// Whether the host confirmed it disambiguates Escape (sends the key as
/// `CSI 27u`), so a stalled sequence prefix may still be waiting for its tail.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EscapeDisambiguation {
    Inactive,
    Active,
}

/// What the stdin reader needs to know about the host terminal. Built with
/// named fields: the two query flags have the same type. Each field comes from
/// the producer that decided it (the query writers and the terminal guard),
/// never from a bare bool.
pub(crate) struct HostInputProbe {
    pub(crate) palette_query: ProbeAvailability,
    pub(crate) cell_size_query: ProbeAvailability,
    pub(crate) mouse: HostMouseInputProbe,
    pub(crate) escape_disambiguation: EscapeDisambiguation,
}

// ---------------------------------------------------------------------------
// Stdin reader thread
// ---------------------------------------------------------------------------

fn arm_host_replies(
    framer: &mut RawInputFramer,
    palette: ProbeAvailability,
    cell: ProbeAvailability,
) {
    if palette == ProbeAvailability::Armed {
        framer.host_color_query_sent();
    }
    if cell == ProbeAvailability::Armed {
        framer.host_cell_size_query_sent();
    }
    // Setup enabled focus and scheme reports independently of either query.
    // The shell always asks for appearance on focus and palette on a scheme
    // report. The reader has to anticipate both before the loop can write.
    framer.enable_host_color_scheme_change_tracking();
    framer.enable_host_appearance_query_on_focus();
}

/// Reads host input, frames and parses it once, then sends it to the main loop.
///
/// This runs on a dedicated thread because stdin reading is blocking.
/// The client shell uses the parsed event and pixel hit-test metadata without
/// reparsing the bytes.
///
/// These bytes are keystrokes and paste contents (passwords included). Neither this loop
/// nor the client loop that consumes them logs them; keep it that way, and log sizes or
/// errors only.
pub(crate) fn stdin_reader_loop(
    event_tx: &mpsc::Sender<ClientLoopEvent>,
    should_quit: &Arc<AtomicBool>,
    probe: &HostInputProbe,
    host_geometry: &SharedHostGeometry,
    host_modes: &HostModes,
    initial_host_input: &[u8],
) {
    let stdin = io::stdin();
    // Bypass StdinLock's shared buffer so polling and reading observe the same bytes.
    let stdin_fd = stdin.as_raw_fd();
    let mut scratch = [0u8; HOST_INPUT_READ_CHUNK_BYTES];
    let mut framer = RawInputFramer::for_host_input();
    framer.set_host_escape_disambiguation_active(
        probe.escape_disambiguation == EscapeDisambiguation::Active,
    );
    arm_host_replies(&mut framer, probe.palette_query, probe.cell_size_query);
    let mut pending_palette = Vec::new();
    let mut pending_mode = None;
    let mut pending_keyboard_mode = None;
    let mut last_geometry = None;

    if !initial_host_input.is_empty() {
        if !consume_input_bytes(
            initial_host_input,
            &mut framer,
            event_tx,
            &mut pending_palette,
            &mut pending_mode,
            &mut pending_keyboard_mode,
            &mut last_geometry,
            &probe.mouse,
            host_geometry,
            host_modes,
        ) {
            return;
        }
        if !flush_idle_input(
            stdin_fd,
            &mut framer,
            event_tx,
            &mut pending_palette,
            &mut pending_mode,
            &mut pending_keyboard_mode,
            &probe.mouse,
            last_geometry,
            host_modes,
        ) {
            return;
        }
    }

    while !should_quit.load(Ordering::Acquire) {
        match shepr_platform::read_fd(stdin_fd, &mut scratch) {
            Ok(0) => {
                report_terminal_unavailable(
                    event_tx,
                    io::Error::new(io::ErrorKind::UnexpectedEof, "host terminal input closed"),
                );
                break;
            }
            Ok(n) => {
                if !consume_input_bytes(
                    &scratch[..n],
                    &mut framer,
                    event_tx,
                    &mut pending_palette,
                    &mut pending_mode,
                    &mut pending_keyboard_mode,
                    &mut last_geometry,
                    &probe.mouse,
                    host_geometry,
                    host_modes,
                ) {
                    return;
                }

                if !flush_idle_input(
                    stdin_fd,
                    &mut framer,
                    event_tx,
                    &mut pending_palette,
                    &mut pending_mode,
                    &mut pending_keyboard_mode,
                    &probe.mouse,
                    last_geometry,
                    host_modes,
                ) {
                    return;
                }
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                report_terminal_unavailable(event_tx, err);
                break;
            }
        }
    }
}

fn report_terminal_unavailable(event_tx: &mpsc::Sender<ClientLoopEvent>, error: io::Error) {
    event_tx
        .blocking_send(ClientLoopEvent::TerminalUnavailable(error))
        .ok();
}

fn consume_input_bytes(
    data: &[u8],
    framer: &mut RawInputFramer,
    event_tx: &mpsc::Sender<ClientLoopEvent>,
    pending_palette: &mut Vec<ParsedHostInput>,
    pending_mode: &mut Option<bool>,
    pending_keyboard_mode: &mut Option<shepr_termio::input::HostKeyboardInputMode>,
    last_geometry: &mut Option<shepr_termio::input::mouse::HostPixelExtent>,
    host_mouse_probe: &HostMouseInputProbe,
    host_geometry: &SharedHostGeometry,
    host_modes: &HostModes,
) -> bool {
    let keyboard_mode =
        *pending_keyboard_mode.get_or_insert_with(|| host_modes.keyboard_input_mode());
    let sgr_pixels = *pending_mode.get_or_insert_with(|| host_mouse_probe.sgr_pixels_active());
    if sgr_pixels {
        *last_geometry = retain_geometry(*last_geometry, host_geometry.pixel_extent());
    }
    let chunks = framer.push_framed(data);
    if !framer.has_pending_input() {
        *pending_mode = None;
    }
    if !framer.has_pending_keyboard_input() {
        *pending_keyboard_mode = None;
    }
    send_unix_input_chunks(
        chunks,
        event_tx,
        pending_palette,
        sgr_pixels,
        *last_geometry,
        keyboard_mode,
    )
}

fn flush_idle_input(
    stdin_fd: RawFd,
    framer: &mut RawInputFramer,
    event_tx: &mpsc::Sender<ClientLoopEvent>,
    pending_palette: &mut Vec<ParsedHostInput>,
    pending_mode: &mut Option<bool>,
    pending_keyboard_mode: &mut Option<shepr_termio::input::HostKeyboardInputMode>,
    host_mouse_probe: &HostMouseInputProbe,
    geometry: Option<shepr_termio::input::mouse::HostPixelExtent>,
    host_modes: &HostModes,
) -> bool {
    if !framer.has_pending_input() && pending_palette.is_empty() {
        return true;
    }
    let idle_wait = idle_flush_timeout(framer, host_mouse_probe.capture_active());
    if stdin_read_ready(stdin_fd, idle_wait) != StdinReadiness::TimedOut {
        return true;
    }
    let chunks = framer.flush_timeout_framed();
    // A timeout flush can emit a prefix and still retain its remainder. Give
    // those bytes their follow-up flush too; emitted chunks do not mean the
    // framer is empty.
    let has_pending_after_flush = framer.has_pending_input();
    let sgr_pixels = pending_mode.unwrap_or_else(|| host_mouse_probe.sgr_pixels_active());
    let keyboard_mode = pending_keyboard_mode.unwrap_or_else(|| host_modes.keyboard_input_mode());
    if !framer.has_pending_keyboard_input() {
        *pending_keyboard_mode = None;
    }
    if !framer.has_pending_input() {
        *pending_mode = None;
    }
    if !send_unix_input_chunks(
        chunks,
        event_tx,
        pending_palette,
        sgr_pixels,
        geometry,
        keyboard_mode,
    ) || !flush_unix_palette_input(event_tx, pending_palette)
    {
        return false;
    }
    if has_pending_after_flush
        && stdin_read_ready(stdin_fd, framer.held_input_flush_timeout()) == StdinReadiness::TimedOut
    {
        let chunks = framer.flush_timeout_framed();
        if !framer.has_pending_keyboard_input() {
            *pending_keyboard_mode = None;
        }
        if !framer.has_pending_input() {
            *pending_mode = None;
        }
        return send_unix_input_chunks(
            chunks,
            event_tx,
            pending_palette,
            sgr_pixels,
            geometry,
            keyboard_mode,
        ) && flush_unix_palette_input(event_tx, pending_palette);
    }
    true
}

fn send_unix_input_chunks(
    chunks: Vec<shepr_termio::input::raw_input::FramedRawInputEvent>,
    event_tx: &mpsc::Sender<ClientLoopEvent>,
    pending_palette: &mut Vec<ParsedHostInput>,
    sgr_pixels: bool,
    geometry: Option<shepr_termio::input::mouse::HostPixelExtent>,
    keyboard_mode: shepr_termio::input::HostKeyboardInputMode,
) -> bool {
    for chunk in chunks {
        let palette_response = matches!(
            &chunk.event,
            shepr_termio::input::raw_input::RawInputEvent::HostPaletteColors { .. }
        );
        if palette_response {
            if let Some(input) = classify_unix_input(chunk, sgr_pixels, geometry, keyboard_mode) {
                pending_palette.push(input);
            }
            if pending_palette.len() == shepr_core::limits::PALETTE_COLOR_COUNT
                && !flush_unix_palette_input(event_tx, pending_palette)
            {
                return false;
            }
            continue;
        }
        let default_color_response = matches!(
            &chunk.event,
            shepr_termio::input::raw_input::RawInputEvent::HostDefaultColor { .. }
        );
        if !default_color_response && !flush_unix_palette_input(event_tx, pending_palette) {
            return false;
        }
        let Some(input) = classify_unix_input(chunk, sgr_pixels, geometry, keyboard_mode) else {
            continue;
        };
        if event_tx
            .blocking_send(ClientLoopEvent::StdinInput(vec![input]))
            .is_err()
        {
            return false;
        }
    }
    true
}

fn retain_geometry(
    last: Option<shepr_termio::input::mouse::HostPixelExtent>,
    observed: Option<shepr_termio::input::mouse::HostPixelExtent>,
) -> Option<shepr_termio::input::mouse::HostPixelExtent> {
    observed.or(last)
}

/// Whether an SGR report is pixels or cells is known only from the host mouse
/// mode last written; the byte stream has no marker for a switch. One report in
/// flight across a mode change can therefore be misread. That is accepted: it
/// is a single event, and a pixel report with no known extent is dropped. The
/// framer parses every SGR report as zero-based cells, so a pixel report's
/// one-based pixels arrive minus one and are restored here, beside the one
/// place that knows the mode.
fn classify_unix_input(
    input: shepr_termio::input::raw_input::FramedRawInputEvent,
    sgr_pixels: bool,
    geometry: Option<shepr_termio::input::mouse::HostPixelExtent>,
    keyboard_mode: shepr_termio::input::HostKeyboardInputMode,
) -> Option<ParsedHostInput> {
    let keyboard_mode = keyboard_mode_for_input(&input, keyboard_mode);
    let pixel_mouse = if sgr_pixels && input.raw.starts_with(b"\x1b[<") {
        let shepr_termio::input::raw_input::RawInputEvent::Mouse(mouse) = &input.event else {
            return None;
        };
        // In SGR pixel mode the report's coordinates are pixels, not cells.
        // Without a pixel extent there is no way to map them to a cell, and
        // passing them on as cells would aim the event at an unrelated cell
        // (a sidebar button, another pane), so the report is dropped.
        //
        // The window is tiny by construction: pixel mode is only enabled after
        // the client loop's window-size ioctl returned a full pixel extent,
        // this thread rereads that same ioctl before every pixel-mode batch,
        // and a later failed read keeps the last good extent. A drop needs the
        // ioctl to fail on this thread's first read after succeeding on the
        // client loop. Holding reports until an extent arrives would need a
        // queue and a give-up rule for that window, and mapping from the
        // reported cell pitch is not a substitute: the extent can include
        // padding the pitch does not describe, so it would misplace clicks.
        let geometry = geometry?;
        Some(shepr_termio::input::mouse::HostPixels {
            x: u32::from(mouse.column) + 1,
            y: u32::from(mouse.row) + 1,
            geometry,
        })
    } else {
        None
    };
    Some(ParsedHostInput {
        event: input.event,
        pixel_mouse,
        keyboard_mode,
    })
}

fn keyboard_mode_for_input(
    input: &shepr_termio::input::raw_input::FramedRawInputEvent,
    mode: shepr_termio::input::HostKeyboardInputMode,
) -> shepr_termio::input::HostKeyboardInputMode {
    if !matches!(
        &input.event,
        shepr_termio::input::raw_input::RawInputEvent::Key(_)
    ) {
        return mode;
    }

    // The terminal has no acknowledgement for a keyboard-mode write, so the
    // snapshot says report-all from the moment shepr wrote the push. The key
    // bytes tell whether the host had applied it: under report-all every key
    // arrives as a CSI sequence (CSI u, or the legacy-final forms such as
    // `CSI A` and `CSI 2 ~` that Kitty keeps for cursor and editing keys), so
    // a key that arrives as plain UTF-8 text or a legacy C0 or ESC-prefixed
    // byte was typed before the push took effect and has no release coming.
    // Only report-all is withdrawn: event types were confirmed by the startup
    // query, and `press_takes_lease` already gives text keys and unmodified
    // Enter, Tab and Backspace no lease without report-all, while CSI cursor,
    // editing and function keys keep the lease their release honours.
    let csi = input.raw.len() > 2 && input.raw.starts_with(b"\x1b[");
    if mode.reports_all_keys && !csi {
        shepr_termio::input::HostKeyboardInputMode {
            reports_all_keys: false,
            ..mode
        }
    } else {
        mode
    }
}

fn flush_unix_palette_input(
    event_tx: &mpsc::Sender<ClientLoopEvent>,
    pending_palette: &mut Vec<ParsedHostInput>,
) -> bool {
    if pending_palette.is_empty() {
        return true;
    }
    event_tx
        .blocking_send(ClientLoopEvent::StdinInput(std::mem::take(pending_palette)))
        .is_ok()
}

fn idle_flush_timeout(
    framer: &shepr_termio::input::raw_input::RawInputFramer,
    host_mouse_capture_active: bool,
) -> std::time::Duration {
    if !host_mouse_capture_active {
        return shepr_termio::limits::RAW_INPUT_IDLE_FLUSH_TIMEOUT;
    }
    if framer.has_pending_lone_escape() || framer.has_pending_incomplete_mouse_sequence() {
        shepr_termio::limits::MOUSE_ACTIVE_ESCAPE_SEQUENCE_FLUSH_TIMEOUT
    } else if framer.has_pending_csi_introducer() {
        // A mouse report split after `ESC [` is still ambiguous with legacy Alt+[.
        shepr_termio::limits::MOUSE_ACTIVE_CSI_INTRODUCER_FLUSH_TIMEOUT
    } else {
        shepr_termio::limits::RAW_INPUT_IDLE_FLUSH_TIMEOUT
    }
}

/// What waiting for stdin input found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StdinReadiness {
    /// Input (or a hangup the next read reports) is waiting.
    Ready,
    /// The wait elapsed with no input.
    TimedOut,
    /// Polling failed; the caller treats it like readiness and lets the read
    /// report the error.
    PollFailed,
}

fn stdin_read_ready(stdin_fd: RawFd, wait: std::time::Duration) -> StdinReadiness {
    match shepr_platform::poll_fd_readable(stdin_fd, wait) {
        Ok(true) => StdinReadiness::Ready,
        Ok(false) => StdinReadiness::TimedOut,
        Err(_) => StdinReadiness::PollFailed,
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    // The stdin reader thread is hard to unit test since it reads from actual stdin.
    // Integration tests will verify the full client→server input flow.
    // Here we test the event type construction.

    use super::*;

    fn framed(raw: &[u8]) -> Vec<shepr_termio::input::raw_input::FramedRawInputEvent> {
        let mut framer = shepr_termio::input::raw_input::RawInputFramer::default();
        let mut inputs = framer.push_framed(raw);
        inputs.extend(framer.flush_timeout_framed());
        inputs
    }

    #[test]
    fn stdin_input_event_is_classified_from_framed_bytes() {
        let raw = vec![0x1b, b'[', b'A']; // Up arrow escape sequence
        let mode = shepr_termio::input::HostKeyboardInputMode {
            reports_event_types: true,
            reports_all_keys: false,
        };
        let inputs = framed(&raw);
        let [input] = inputs.as_slice() else {
            panic!("expected one framed input event");
        };
        assert!(matches!(
            &input.event,
            shepr_termio::input::raw_input::RawInputEvent::Key(_)
        ));
        let parsed =
            classify_unix_input(framed(&raw).remove(0), false, None, mode).expect("keyboard event");
        assert_eq!(
            parsed.keyboard_mode, mode,
            "a CSI arrow keeps the event-types release Kitty reports for it"
        );
        let report_all = shepr_termio::input::HostKeyboardInputMode {
            reports_event_types: true,
            reports_all_keys: true,
        };
        let parsed = classify_unix_input(framed(&raw).remove(0), false, None, report_all)
            .expect("keyboard event");
        assert_eq!(
            parsed.keyboard_mode, report_all,
            "Kitty reports cursor keys in their CSI legacy-final form under report-all"
        );
    }

    #[test]
    fn keyboard_mode_snapshot_is_narrowed_to_each_key_encoding() {
        let report_all = shepr_termio::input::HostKeyboardInputMode {
            reports_event_types: true,
            reports_all_keys: true,
        };

        let plain_text = classify_unix_input(framed(b"a").remove(0), false, None, report_all)
            .expect("plain key");
        assert_eq!(
            plain_text.keyboard_mode,
            shepr_termio::input::HostKeyboardInputMode {
                reports_event_types: true,
                reports_all_keys: false,
            },
            "a UTF-8 key typed before the host applies report-all was not reported-all"
        );
        let shepr_termio::input::raw_input::RawInputEvent::Key(plain_key) = &plain_text.event
        else {
            panic!("expected plain key");
        };
        let plain_lease_key = shepr_termio::input::InputLeaseKey::new(0_u8, plain_key);
        let mut plain_leases = shepr_termio::input::InputLeaseTable::<u8, u8, u8>::default();
        plain_leases.complete_press(
            plain_lease_key,
            plain_key,
            Some(&1),
            Some(&1),
            Some(2),
            plain_text.keyboard_mode,
        );
        assert_eq!(
            plain_leases.plan_repeat(plain_lease_key, Some(&1)),
            shepr_termio::input::RepeatPlan::Reprocess,
            "plain UTF-8 text must not leave a lease awaiting a release"
        );

        let kitty_key = classify_unix_input(
            framed(b"\x1b[97;1:1;97u").remove(0),
            false,
            None,
            report_all,
        )
        .expect("Kitty key");
        assert_eq!(kitty_key.keyboard_mode, report_all);
        let shepr_termio::input::raw_input::RawInputEvent::Key(kitty_key) = &kitty_key.event else {
            panic!("expected Kitty key");
        };
        let kitty_lease_key = shepr_termio::input::InputLeaseKey::new(0_u8, kitty_key);
        let mut kitty_leases = shepr_termio::input::InputLeaseTable::<u8, u8, u8>::default();
        kitty_leases.complete_press(
            kitty_lease_key,
            kitty_key,
            Some(&1),
            Some(&1),
            Some(2),
            report_all,
        );
        assert_eq!(
            kitty_leases.plan_repeat(kitty_lease_key, Some(&1)),
            shepr_termio::input::RepeatPlan::Forwarded(2),
            "a Kitty report-all key keeps its host release lease"
        );
    }

    #[test]
    fn only_pending_keyboard_bytes_keep_their_mode_snapshot() {
        let mut key = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(key.push_framed(b"\x1b[1;").is_empty());
        assert!(key.has_pending_keyboard_input());

        let mut host_reply = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(host_reply.push_framed(b"\x1b]11;rgb:").is_empty());
        assert!(host_reply.has_pending_input());
        assert!(!host_reply.has_pending_keyboard_input());

        let mut paste = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(paste.push_framed(b"\x1b[200~pending").is_empty());
        assert!(paste.has_pending_input());
        assert!(!paste.has_pending_keyboard_input());
    }

    #[test]
    fn pixel_mouse_classification_is_narrow_and_uses_read_geometry() {
        let geometry = shepr_termio::input::mouse::HostPixelExtent::new(80, 24, 800, 480)
            .expect("test precondition");
        let report = b"\x1b[<35;321;241M".to_vec();
        let mut report_events = framed(&report);
        assert_eq!(report_events.len(), 1);
        let report_event = report_events.pop().expect("one framed mouse event");
        let input = classify_unix_input(
            report_event,
            true,
            Some(geometry),
            shepr_termio::input::HostKeyboardInputMode::default(),
        )
        .expect("pixel mouse event");
        assert_eq!(
            input.pixel_mouse,
            Some(shepr_termio::input::mouse::HostPixels {
                x: 321,
                y: 241,
                geometry
            })
        );
        // Pixel coordinates without an extent cannot name a cell; read as
        // cells they would hit column 320, row 240.
        assert!(
            classify_unix_input(
                framed(&report).remove(0),
                true,
                None,
                shepr_termio::input::HostKeyboardInputMode::default(),
            )
            .is_none()
        );

        for raw in [
            b"key".as_slice(),
            b"\x1b[200~paste\x1b[201~".as_slice(),
            b"\x1b_Gi=7;unrelated\x1b\\".as_slice(),
        ] {
            let inputs = framed(raw)
                .into_iter()
                .map(|event| {
                    classify_unix_input(
                        event,
                        true,
                        Some(geometry),
                        shepr_termio::input::HostKeyboardInputMode::default(),
                    )
                    .expect("unrelated input must remain available")
                })
                .collect::<Vec<_>>();
            assert!(!inputs.is_empty());
            assert!(inputs.iter().all(|input| input.pixel_mouse.is_none()));
        }
    }

    #[test]
    fn transient_geometry_failure_keeps_last_real_value() {
        let geometry = shepr_termio::input::mouse::HostPixelExtent::new(80, 24, 800, 480)
            .expect("test precondition");
        assert_eq!(retain_geometry(Some(geometry), None), Some(geometry));
    }

    #[test]
    fn palette_replies_are_forwarded_as_one_input_batch() {
        let (tx, mut rx) = mpsc::channel(4);
        let mut pending = Vec::new();
        assert!(send_unix_input_chunks(
            vec![
                framed(b"\x1b]4;0;rgb:1111/2222/3333\x1b\\").remove(0),
                framed(b"\x1b]4;1;rgb:4444/5555/6666\x1b\\").remove(0),
            ],
            &tx,
            &mut pending,
            false,
            None,
            shepr_termio::input::HostKeyboardInputMode::default(),
        ));
        assert!(rx.try_recv().is_err());

        assert!(flush_unix_palette_input(&tx, &mut pending));
        let ClientLoopEvent::StdinInput(data) = rx.try_recv().expect("test precondition") else {
            panic!("expected palette input batch");
        };
        assert_eq!(
            data.iter()
                .filter(|input| matches!(
                    &input.event,
                    shepr_termio::input::raw_input::RawInputEvent::HostPaletteColors { .. }
                ))
                .count(),
            2
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn raw_input_idle_flush_timeout_keeps_escape_responsive() {
        let timeout = std::hint::black_box(shepr_termio::limits::RAW_INPUT_IDLE_FLUSH_TIMEOUT);
        assert!(timeout <= std::time::Duration::from_millis(20));
    }

    #[test]
    fn mouse_active_escape_sequences_get_longer_reassembly_window() {
        let mut escape = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(escape.push_framed(b"\x1b").is_empty());
        let mut sgr_mouse = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(sgr_mouse.push_framed(b"\x1b[<3").is_empty());
        let mut default_mouse = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(default_mouse.push_framed(b"\x1b[MC").is_empty());
        let mut unrelated = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(unrelated.push_framed(b"\x1b[49:33;2:").is_empty());
        let mut csi = shepr_termio::input::raw_input::RawInputFramer::default();
        assert!(csi.push_framed(b"\x1b[").is_empty());

        assert_eq!(
            idle_flush_timeout(&csi, true),
            shepr_termio::limits::MOUSE_ACTIVE_CSI_INTRODUCER_FLUSH_TIMEOUT
        );
        for framer in [&escape, &sgr_mouse, &default_mouse, &unrelated, &csi] {
            assert_eq!(
                idle_flush_timeout(framer, false),
                shepr_termio::limits::RAW_INPUT_IDLE_FLUSH_TIMEOUT
            );
        }
        for framer in [&escape, &sgr_mouse, &default_mouse] {
            assert_eq!(
                idle_flush_timeout(framer, true),
                shepr_termio::limits::MOUSE_ACTIVE_ESCAPE_SEQUENCE_FLUSH_TIMEOUT
            );
        }
        assert_eq!(
            idle_flush_timeout(&unrelated, true),
            shepr_termio::limits::RAW_INPUT_IDLE_FLUSH_TIMEOUT
        );

        let mouse_timeout =
            std::hint::black_box(shepr_termio::limits::MOUSE_ACTIVE_ESCAPE_SEQUENCE_FLUSH_TIMEOUT);
        assert!(mouse_timeout > std::time::Duration::from_millis(100));
    }

    type HostFramer = shepr_termio::input::raw_input::RawInputFramer;

    fn raw_bytes(events: Vec<shepr_termio::input::raw_input::FramedRawInputEvent>) -> Vec<Vec<u8>> {
        events.into_iter().map(|event| event.raw).collect()
    }

    /// Plays the stdin reader's idle waits across a `gap` between two host
    /// writes, without sleeping, using its production timeout selector, then
    /// pushes `next`. Returns the raw bytes of every event framed.
    fn reader_chunks_across_gap(
        framer: &mut HostFramer,
        mouse_capture: bool,
        gap: std::time::Duration,
        next: &[u8],
    ) -> Vec<Vec<u8>> {
        let first_wait = idle_flush_timeout(framer, mouse_capture);
        let mut chunks = Vec::new();
        if gap >= first_wait {
            let flushed = framer.flush_timeout_framed();
            let has_pending_after_flush = framer.has_pending_input();
            chunks.extend(raw_bytes(flushed));
            let second_wait = framer.held_input_flush_timeout();
            if has_pending_after_flush && gap >= first_wait + second_wait {
                chunks.extend(raw_bytes(framer.flush_timeout_framed()));
            }
        }
        chunks.extend(raw_bytes(framer.push_framed(next)));
        chunks
    }

    fn confirmed_disambiguation_framer() -> HostFramer {
        let mut framer = HostFramer::for_host_input();
        framer.set_host_escape_disambiguation_active(true);
        framer
    }

    #[test]
    fn startup_reply_waits_are_independent_of_focus_and_scheme_tracking() {
        use ProbeAvailability::{Armed, NotArmed};

        for palette in [NotArmed, Armed] {
            for cell in [NotArmed, Armed] {
                let mut framer = HostFramer::for_host_input();
                arm_host_replies(&mut framer, palette, cell);
                if cell == Armed {
                    assert!(framer.push_framed(b"\x1b[").is_empty());
                    assert!(framer.flush_timeout_framed().is_empty());
                    assert_eq!(
                        raw_bytes(framer.push_framed(b"6;21;10t")),
                        vec![b"\x1b[6;21;10t".to_vec()]
                    );
                }
                assert!(framer.push_framed(b"\x1b").is_empty());
                assert_eq!(framer.flush_timeout_framed().is_empty(), palette == Armed);
                if palette == Armed {
                    assert_eq!(framer.push_framed(b"]10;#abcdef\x07").len(), 1);
                }
                assert_eq!(framer.push_framed(b"\x1b[I").len(), 1);
                assert!(framer.push_framed(b"\x1b[?997;").is_empty());
                assert!(framer.flush_timeout_framed().is_empty());
                assert_eq!(
                    raw_bytes(framer.push_framed(b"2n")),
                    vec![b"\x1b[?997;2n".to_vec()]
                );
                assert!(framer.push_framed(b"\x1b").is_empty());
                assert!(framer.flush_timeout_framed().is_empty());
                assert_eq!(framer.push_framed(b"]11;#abcdef\x07").len(), 1);
            }
        }
    }

    #[test]
    fn confirmed_disambiguation_keeps_mouse_report_split_by_delayed_tail() {
        // The tail of a click has been seen to arrive 350 ms after its ESC.
        let gap = std::time::Duration::from_millis(350);
        for (prefix, tail) in [
            (b"\x1b".as_slice(), b"[<0;5;5M".as_slice()),
            (b"\x1b[", b"<0;5;5M"),
            (b"\x1b[<0;", b"5;5M"),
        ] {
            let mut framer = confirmed_disambiguation_framer();
            assert!(framer.push_framed(prefix).is_empty());

            assert_eq!(
                reader_chunks_across_gap(&mut framer, true, gap, tail),
                vec![b"\x1b[<0;5;5M".to_vec()],
                "prefix {prefix:?} must rejoin its mouse tail"
            );
        }
    }

    #[test]
    fn confirmed_disambiguation_keeps_escape_prefixed_bindings_intact() {
        // Terminal-side bindings that send ESC-prefixed bytes: Ghostty's macOS
        // Alt+Left/Right, Alacritty's Shift+Enter, iTerm2's Option+Backspace.
        for binding in [b"\x1bb".as_slice(), b"\x1bf", b"\x1b\r", b"\x1b\x7f"] {
            let mut framer = confirmed_disambiguation_framer();

            assert_eq!(
                raw_bytes(framer.push_framed(binding)),
                vec![binding.to_vec()],
                "binding {binding:?}"
            );
        }
    }

    #[test]
    fn confirmed_disambiguation_releases_escape_prefixed_bindings_after_bounded_wait() {
        // Terminal text bindings can send ESC, Alt+[ or Alt+O alone.
        let gap = std::time::Duration::from_secs(1);
        for binding in [b"\x1b".as_slice(), b"\x1b[", b"\x1bO"] {
            let mut framer = confirmed_disambiguation_framer();
            assert!(framer.push_framed(binding).is_empty());

            assert_eq!(
                reader_chunks_across_gap(&mut framer, true, gap, b"x"),
                vec![binding.to_vec(), b"x".to_vec()],
                "binding {binding:?} must not be held or dropped"
            );
        }
    }

    #[test]
    fn confirmed_disambiguation_separates_escape_prefixed_binding_from_fast_next_key() {
        // Typing right after an Alt+O, Alt+[ or ESC text binding must not glue
        // the next key onto it while the reader watches for a delayed mouse tail.
        for (binding, next, gap_ms) in [
            (b"\x1bO".as_slice(), b"q".as_slice(), 80),
            (b"\x1b[", b"A", 80),
            (b"\x1b", b"x", 200),
        ] {
            let mut framer = confirmed_disambiguation_framer();
            assert!(framer.push_framed(binding).is_empty());

            assert_eq!(
                reader_chunks_across_gap(
                    &mut framer,
                    true,
                    std::time::Duration::from_millis(gap_ms),
                    next
                ),
                vec![binding.to_vec(), next.to_vec()],
                "binding {binding:?} followed by {next:?} after {gap_ms} ms"
            );
        }
    }

    #[test]
    fn confirmed_disambiguation_releases_binding_while_host_reply_is_pending() {
        for (binding, next) in [(b"\x1b[".as_slice(), b"A".as_slice()), (b"\x1b", b"x")] {
            let mut framer = confirmed_disambiguation_framer();
            framer.host_cell_size_query_sent();
            framer.host_color_query_sent();
            assert!(framer.push_framed(binding).is_empty());

            assert_eq!(
                reader_chunks_across_gap(
                    &mut framer,
                    true,
                    std::time::Duration::from_secs(1),
                    next
                ),
                vec![binding.to_vec(), next.to_vec()],
                "binding {binding:?} must not stay held behind a pending host reply"
            );
        }
    }

    #[test]
    fn host_reply_idle_flush_reschedules_after_emitting_first_doubled_escape() {
        let mut framer = HostFramer::for_host_input();
        framer.host_color_query_sent();
        assert!(framer.push_framed(b"\x1b\x1b").is_empty());

        // The first idle flush emits one ESC while the host-reply hold retains
        // the second. The retained ESC must get another timeout before `x`.
        assert_eq!(
            reader_chunks_across_gap(&mut framer, false, std::time::Duration::from_secs(1), b"x"),
            vec![b"\x1b".to_vec(), b"\x1b".to_vec(), b"x".to_vec()]
        );
    }

    #[test]
    fn confirmed_disambiguation_keeps_slow_host_reply_and_paste_whole() {
        let paste = b"200~hello\n\x1b[201~";
        for (tail, gap_ms) in [(b"6;21;10t".as_slice(), 55), (paste.as_slice(), 80)] {
            let mut framer = confirmed_disambiguation_framer();
            framer.host_cell_size_query_sent();
            assert!(framer.push_framed(b"\x1b[").is_empty());

            let chunks = reader_chunks_across_gap(
                &mut framer,
                true,
                std::time::Duration::from_millis(gap_ms),
                tail,
            );
            let mut whole = b"\x1b[".to_vec();
            whole.extend_from_slice(tail);
            assert_eq!(
                chunks,
                vec![whole],
                "tail {tail:?} after {gap_ms} ms must stay attached to ESC["
            );
        }
    }

    #[test]
    fn confirmed_disambiguation_keeps_osc_reply_split_after_escape_whole() {
        let mut framer = confirmed_disambiguation_framer();
        framer.host_color_query_sent();
        assert!(framer.push_framed(b"\x1b").is_empty());

        let tail = b"]11;rgb:1111/2222/3333\x07";
        let mut whole = b"\x1b".to_vec();
        whole.extend_from_slice(tail);
        assert_eq!(
            reader_chunks_across_gap(
                &mut framer,
                true,
                std::time::Duration::from_millis(155),
                tail
            ),
            vec![whole]
        );
    }

    #[test]
    fn confirmed_disambiguation_mouse_wait_does_not_consume_later_reply_hold() {
        let mut framer = confirmed_disambiguation_framer();
        framer.enable_host_appearance_query_on_focus();
        assert_eq!(
            raw_bytes(framer.push_framed(b"\x1b[I")),
            vec![b"\x1b[I".to_vec()]
        );
        assert!(framer.push_framed(b"\x1b[<0;").is_empty());

        assert!(
            reader_chunks_across_gap(
                &mut framer,
                true,
                std::time::Duration::from_millis(650),
                b"\x1b[?997;"
            )
            .is_empty()
        );
        assert_eq!(
            reader_chunks_across_gap(
                &mut framer,
                true,
                std::time::Duration::from_millis(15),
                b"2n"
            ),
            vec![b"\x1b[?997;2n".to_vec()]
        );
    }

    #[test]
    fn confirmed_disambiguation_joins_escape_binding_split_before_wait_ends() {
        let mut framer = confirmed_disambiguation_framer();
        assert!(framer.push_framed(b"\x1b").is_empty());

        assert_eq!(
            reader_chunks_across_gap(
                &mut framer,
                true,
                std::time::Duration::from_millis(40),
                b"\r"
            ),
            vec![b"\x1b\r".to_vec()]
        );
    }

    #[test]
    fn legacy_alt_bracket_is_not_glued_to_following_key() {
        let mut framer = HostFramer::for_host_input();
        assert!(framer.push_framed(b"\x1b[").is_empty());

        assert_eq!(
            reader_chunks_across_gap(
                &mut framer,
                true,
                std::time::Duration::from_millis(80),
                b"a"
            ),
            vec![b"\x1b[".to_vec(), b"a".to_vec()]
        );
    }

    #[test]
    fn captured_mouse_report_split_after_csi_survives_idle_gap() {
        let mut framer = HostFramer::for_host_input();
        framer.enable_host_appearance_query_on_focus();
        assert_eq!(
            raw_bytes(framer.push_framed(b"\x1b[I")),
            vec![b"\x1b[I".to_vec()]
        );
        assert!(framer.push_framed(b"\x1b[").is_empty());

        // `ESC [` and its continuation have been seen 32.937 ms apart.
        let chunks = reader_chunks_across_gap(
            &mut framer,
            true,
            std::time::Duration::from_micros(32_937),
            b"<35;64;37M\x1b[<35;65;36M\x1b[<35;64;36M",
        );
        assert_eq!(
            chunks,
            vec![
                b"\x1b[<35;64;37M".to_vec(),
                b"\x1b[<35;65;36M".to_vec(),
                b"\x1b[<35;64;36M".to_vec(),
            ]
        );
    }
}
