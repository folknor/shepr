//! The opt-in OSC debug log samples terminal OSC bodies for local
//! evidence capture while debugging agent title/status behaviour. Passive:
//! nothing here affects terminal rendering or detection state. The bodies come
//! from the terminal core's scanner (`Terminal::set_osc_body_capture`), so the
//! debug budget is independent of the scanner limit.

use std::fmt;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use shepr_core::layout::PaneId;

use crate::limits::{MAX_OSC_BODY_BYTES, MAX_OSC_DEBUG_CHARS, OSC_EVIDENCE_INTERVAL};

/// The OSC commands the debug log reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OscDebugCommand {
    /// OSC 0: icon name and window title.
    IconAndTitle,
    /// OSC 2: window title.
    Title,
    /// OSC 9: notifications and ConEmu subcommands, progress among them.
    Notification,
}

impl OscDebugCommand {
    fn parse(command: &[u8]) -> Option<Self> {
        Some(match command {
            b"0" => Self::IconAndTitle,
            b"2" => Self::Title,
            b"9" => Self::Notification,
            _ => return None,
        })
    }

    const fn number(self) -> &'static str {
        match self {
            Self::IconAndTitle => "0",
            Self::Title => "2",
            Self::Notification => "9",
        }
    }
}

impl fmt::Display for OscDebugCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.number())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OscDebugEvent {
    command: OscDebugCommand,
    payload: Option<String>,
}

static ENABLED: OnceLock<bool> = OnceLock::new();

/// Validate the server-only capture flag before any pane is constructed.
/// The info level records the command. The trace level can include private child output.
/// Pane children never see the variable (`pane::launch` scrubs it).
pub fn init_osc_evidence_capture() -> std::io::Result<()> {
    let enabled = shepr_core::env::read_flag(shepr_core::env::EnvVar::SheprDebugOscEvidence)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?
        .unwrap_or(false);
    // The server executable has one process-wide startup environment. A later
    // server startup in a test process must validate that environment instead
    // of silently inheriting the first startup's capture setting.
    let initial = ENABLED.get_or_init(|| enabled);
    if *initial == enabled {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} changed between server startups in one process",
                shepr_core::env::EnvVar::SheprDebugOscEvidence
            ),
        ))
    }
}

/// Server bootstrap validates the setting before restoring any PTY.
/// Standalone terminals have no bootstrap. Leave capture off without
/// initializing the cell or sampling the environment on a parser thread.
pub(super) fn enabled() -> bool {
    capture_enabled(&ENABLED)
}

fn capture_enabled(setting: &OnceLock<bool>) -> bool {
    setting.get().copied().unwrap_or(false)
}

/// Drop competing samples instead of waiting under the terminal lock.
/// One busy child can consume the budget, but cannot multiply it by opening
/// more panes. No payload is formatted for discarded events.
pub(super) fn sample(bodies: &[Vec<u8>]) -> Option<OscDebugEvent> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if bodies.is_empty() {
        return None;
    }
    // clock-io-ok: throttle diagnostic captures at the terminal boundary.
    let now = Instant::now();
    let mut last = LAST.try_lock().ok()?;
    let (command, payload) = admit(bodies, &mut last, now)?;
    drop(last);
    let content = tracing::enabled!(tracing::Level::TRACE);
    Some(event(command, payload, content))
}

fn admit<'a>(
    bodies: &'a [Vec<u8>],
    last: &mut Option<Instant>,
    now: Instant,
) -> Option<(OscDebugCommand, &'a [u8])> {
    if last.is_some_and(|at| now.saturating_duration_since(at) < OSC_EVIDENCE_INTERVAL) {
        return None;
    }
    let sample = bodies.iter().find_map(|body| parse_event(body))?;
    *last = Some(now);
    Some(sample)
}

fn parse_event(body: &[u8]) -> Option<(OscDebugCommand, &[u8])> {
    if body.len() > MAX_OSC_BODY_BYTES {
        return None;
    }
    let separator = body.iter().position(|byte| *byte == b';')?;
    let command = OscDebugCommand::parse(&body[..separator])?;
    Some((command, &body[separator + 1..]))
}

fn event(command: OscDebugCommand, payload: &[u8], content: bool) -> OscDebugEvent {
    OscDebugEvent {
        command,
        payload: content.then(|| sanitized_payload(payload)),
    }
}

pub(super) fn log(pane_id: PaneId, sample: Option<&OscDebugEvent>) {
    let Some(event) = sample else {
        return;
    };
    shepr_platform::structured_log!(
        INFO, event = agent.osc, outcome = Ok,
        pane = %pane_id,
        osc_command = %event.command,
        "agent OSC evidence observed"
    );
    if let Some(payload) = &event.payload {
        shepr_platform::structured_log!(
            TRACE, event = agent.osc, outcome = Ok,
            pane = %pane_id,
            osc_command = %event.command,
            osc_payload = ?payload,
            "agent OSC content sampled"
        );
    }
}

fn sanitized_payload(payload: &[u8]) -> String {
    let text = String::from_utf8_lossy(payload);
    let mut sanitized = String::new();
    let mut visible_chars = text.chars().filter(|ch| !ch.is_control());
    for ch in visible_chars.by_ref().take(MAX_OSC_DEBUG_CHARS) {
        sanitized.push(ch);
    }
    if visible_chars.next().is_some() {
        sanitized.push_str("...");
    }
    sanitized
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bodies as a terminal with capture on collects them from `bytes`.
    fn collected(chunks: &[&[u8]]) -> Vec<OscDebugEvent> {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(80, 24),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.set_osc_body_capture(true);
        let mut bodies = Vec::new();
        for chunk in chunks {
            terminal.write(chunk);
            bodies.extend(terminal.take_effects().osc_bodies);
        }
        bodies
            .iter()
            .filter_map(|body| parse_event(body))
            .map(|(command, payload)| super::event(command, payload, true))
            .collect()
    }

    fn event(command: OscDebugCommand, payload: &str) -> OscDebugEvent {
        OscDebugEvent {
            command,
            payload: Some(payload.to_string()),
        }
    }

    #[test]
    fn omitted_startup_leaves_capture_off_and_the_setting_unclaimed() {
        let setting = OnceLock::new();
        assert!(!capture_enabled(&setting));
        setting.set(true).expect("startup can still initialize");
        assert!(capture_enabled(&setting));
    }

    #[test]
    fn private_markers_are_absent_from_metadata_and_repeats_are_dropped() {
        let now = Instant::now();
        let mut last = None;
        let bodies = vec![b"2;private marker".to_vec(); 100];
        let (command, bytes) = admit(&bodies, &mut last, now).expect("first sample");
        assert_eq!(super::event(command, bytes, false).payload, None);
        assert!(admit(&bodies, &mut last, now).is_none());
        let (command, bytes) =
            admit(&bodies, &mut last, now + OSC_EVIDENCE_INTERVAL).expect("next sample");
        assert_eq!(
            super::event(command, bytes, true).payload.as_deref(),
            Some("private marker")
        );
    }

    #[test]
    fn detects_title_with_bel() {
        assert_eq!(
            collected(&["hello\x1b]0;\u{273B} working title\x07world".as_bytes()]),
            vec![event(
                OscDebugCommand::IconAndTitle,
                "\u{273B} working title"
            )]
        );
    }

    #[test]
    fn detects_title_with_st() {
        assert_eq!(
            collected(&["hello\x1b]2;static title\x1b\\world".as_bytes()]),
            vec![event(OscDebugCommand::Title, "static title")]
        );
    }

    #[test]
    fn detects_split_notification_sequences() {
        assert!(collected(&[b"\x1b]9;4;3"]).is_empty());
        assert_eq!(
            collected(&[b"\x1b]9;4;3", b"\x07\x1b]21337;status=working\x1b\\"]),
            vec![event(OscDebugCommand::Notification, "4;3")]
        );
    }

    #[test]
    fn ignores_untracked_osc_commands() {
        assert!(
            collected(&[
                b"\x1b]52;c;SGVsbG8=\x07\x1b]7;file:///tmp\x07\x1b]21337;status=working\x07"
            ])
            .is_empty()
        );
    }

    #[test]
    fn sanitizes_control_characters() {
        // The parser drops C0 controls inside an OSC, and so does the scanner.
        assert_eq!(
            collected(&[b"\x1b]0;before\x01after\x07"]),
            vec![event(OscDebugCommand::IconAndTitle, "beforeafter")]
        );
    }

    #[test]
    fn recovers_after_oversized_payload() {
        let oversized = vec![b'a'; MAX_OSC_BODY_BYTES + 1];
        assert_eq!(
            collected(&[b"\x1b]0;", &oversized, b"\x07\x1b]0;ok\x07"]),
            vec![event(OscDebugCommand::IconAndTitle, "ok")]
        );
    }

    #[test]
    fn truncates_long_payloads() {
        let payload = "x".repeat(MAX_OSC_DEBUG_CHARS + 1);
        let body = format!("2;{payload}").into_bytes();
        let (command, bytes) = parse_event(&body).expect("within body limit");
        assert_eq!(
            super::event(command, bytes, true).payload,
            Some(format!("{}...", "x".repeat(MAX_OSC_DEBUG_CHARS)))
        );
    }
}
