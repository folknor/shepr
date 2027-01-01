use bytes::Bytes;
use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};

use shepr_mux::workspace::SurfaceChange;
use shepr_protocol::{ClientPaneInputEvent, DictationIntent, DictationLine};
use shepr_term::key::{KeyEncoding, TerminalKey};

/// Why one piece of pane input did not reach the PTY.
///
/// Input is handed to the PTY actor with a non-blocking send. The actor bounds
/// ordinary user input and terminal replies separately, and gives one larger
/// input its own slot while it drains. A full input budget means the unwritten
/// backlog reached its limit; it does not prove that the child stopped
/// reading. Waiting for room is not an option: the server event loop is shared
/// by every pane and client, and blocking it on one stuck child would freeze
/// all of them. Queuing elsewhere would only grow an unbounded backlog and
/// would have to preserve order against later sends. So a full queue drops the
/// input and reports it as `Backpressure`; shell callers surface that to the
/// user rather than only logging it.
///
/// Callers log these errors, so they must never carry what was typed or
/// pasted: every variant holds a static label or a message that names only the
/// kind of input. Keep it that way, and keep input text and bytes out of every
/// `tracing` call on the input path (log lengths and kinds instead).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PaneInputError {
    /// The PTY input queue is full; the input was dropped.
    Backpressure(InputKind),
    /// The PTY actor no longer accepts input (the pane is shutting down).
    Closed(InputKind),
    /// The input could not be encoded.
    Encoding(InputKind),
    UnacknowledgedDictation,
}

/// The kind of pane input a failure names, in place of what was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InputKind {
    MouseWheel,
    AlternateScroll,
    Text,
    Paste,
    Key,
    Mouse,
}

impl InputKind {
    fn label(self) -> &'static str {
        match self {
            Self::MouseWheel => "mouse wheel input",
            Self::AlternateScroll => "alternate scroll input",
            Self::Text => "text input",
            Self::Paste => "paste",
            Self::Key => "key input",
            Self::Mouse => "mouse input",
        }
    }
}

impl std::fmt::Display for PaneInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backpressure(kind) => {
                write!(f, "{} dropped: pane input queue is full", kind.label())
            }
            Self::Closed(kind) => {
                write!(f, "{} dropped: pane no longer accepts input", kind.label())
            }
            Self::Encoding(kind) => write!(f, "failed to encode {}", kind.label()),
            Self::UnacknowledgedDictation => f.write_str("dictation needs an acknowledged request"),
        }
    }
}

/// Failure counts by cause and operation from one batch of pane input events.
/// A well-formed batch is always applied to the end, so one failed event never swallows
/// the events after it (a key or button release in particular).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PaneInputFailures {
    errors: Vec<(PaneInputError, usize)>,
    admitted: usize,
    /// Events the sender has to repeat, refused for another reason than
    /// backpressure.
    refused: usize,
    changed: bool,
}

impl PaneInputFailures {
    pub(super) fn surface_change(&self) -> SurfaceChange {
        if self.changed {
            SurfaceChange::Changed
        } else {
            SurfaceChange::Unchanged
        }
    }
}

impl PaneInputFailures {
    fn record(&mut self, error: PaneInputError) {
        if let Some((_, count)) = self.errors.iter_mut().find(|(cause, _)| *cause == error) {
            *count += 1;
        } else {
            self.errors.push((error, 1));
        }
    }

    /// Number of events worth telling the sender about that the pane refused
    /// for another reason than a full queue.
    pub(super) fn refused(&self) -> usize {
        self.refused
    }

    /// Number of events dropped because the PTY input queue was full.
    pub(super) fn dropped_for_backpressure(&self) -> usize {
        self.errors
            .iter()
            .filter_map(|(error, count)| {
                matches!(error, PaneInputError::Backpressure(_)).then_some(*count)
            })
            .sum()
    }
}

impl std::fmt::Display for PaneInputFailures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} admitted to PTY, ", self.admitted)?;
        for (index, (error, count)) in self.errors.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{count} x {error}")?;
        }
        Ok(())
    }
}

fn send_input(
    runtime: &shepr_mux::pane::PaneRuntime,
    bytes: Bytes,
    kind: InputKind,
) -> Result<(), PaneInputError> {
    match kind {
        InputKind::Mouse | InputKind::MouseWheel => runtime.try_send_mouse_report(bytes),
        InputKind::AlternateScroll | InputKind::Text | InputKind::Paste | InputKind::Key => {
            runtime.try_send_bytes(bytes)
        }
    }
    .map_err(|err| send_error(&err, kind))
}

fn send_paste(
    runtime: &shepr_mux::pane::PaneRuntime,
    text: String,
    kind: InputKind,
) -> Result<(), PaneInputError> {
    runtime
        .try_send_paste(text)
        .map_err(|err| send_error(&err, kind))
}

fn send_error(err: &shepr_pty::ChildIoSendError, kind: InputKind) -> PaneInputError {
    match err {
        shepr_pty::ChildIoSendError::Full(_) => PaneInputError::Backpressure(kind),
        shepr_pty::ChildIoSendError::Closed(_) => PaneInputError::Closed(kind),
    }
}

/// Which way a wheel event scrolls.
#[derive(Clone, Copy)]
enum ScrollDirection {
    Up,
    Down,
}

fn apply_scroll(
    runtime: &shepr_mux::pane::PaneRuntime,
    input_modes: Option<shepr_vt::InputModes>,
    direction: ScrollDirection,
    lines: u16,
    position: shepr_term::mouse::Position,
    modifiers: KeyModifiers,
    changed: &mut bool,
) -> Result<Admission, PaneInputError> {
    let wheel_kind = match direction {
        ScrollDirection::Up => MouseEventKind::ScrollUp,
        ScrollDirection::Down => MouseEventKind::ScrollDown,
    };

    match input_modes.map(|modes| {
        (
            modes,
            shepr_mux::pane::PaneRuntime::wheel_routing_for_modes(modes),
        )
    }) {
        Some((modes, shepr_mux::pane::WheelRouting::MouseReport)) => {
            *changed |= runtime.scroll_reset().is_changed();
            let Some(bytes) =
                runtime.encode_mouse_wheel_with_modes(modes, wheel_kind, position, modifiers)
            else {
                return Err(PaneInputError::Encoding(InputKind::MouseWheel));
            };
            send_input(runtime, Bytes::from(bytes), InputKind::MouseWheel)?;
        }
        Some((modes, shepr_mux::pane::WheelRouting::AlternateScroll)) => {
            *changed |= runtime.scroll_reset().is_changed();
            let Some(bytes) = runtime.encode_alternate_scroll_with_modes(modes, wheel_kind) else {
                return Ok(Admission::Local);
            };
            send_input(runtime, Bytes::from(bytes), InputKind::AlternateScroll)?;
        }
        _ => {
            let lines = usize::from(lines.max(1));
            *changed |= match direction {
                ScrollDirection::Up => runtime.scroll_up(lines),
                ScrollDirection::Down => runtime.scroll_down(lines),
            }
            .is_changed();
            return Ok(Admission::Local);
        }
    }
    Ok(Admission::Sent)
}

/// Refuse the whole batch before claiming geometry, tracking presses or
/// touching the PTY. Only observer requests can acknowledge dictation.
pub(super) struct OrdinaryBatch<'a>(&'a [ClientPaneInputEvent]);

impl<'a> OrdinaryBatch<'a> {
    pub(super) fn checked(events: &'a [ClientPaneInputEvent]) -> Result<Self, PaneInputFailures> {
        if events
            .iter()
            .any(|e| matches!(e, ClientPaneInputEvent::Dictation(_)))
        {
            return Err(PaneInputFailures {
                errors: vec![(PaneInputError::UnacknowledgedDictation, events.len())],
                refused: events.iter().filter(|e| must_be_repeated(e)).count(),
                ..Default::default()
            });
        }
        Ok(Self(events))
    }
}

/// Applies a batch of client pane input events in order.
///
/// Every event is attempted even after one fails, so a dropped press never
/// takes the matching release (or any later input) down with it. The error
/// carries every failure from the batch.
pub(super) fn apply_client_pane_input_events(
    runtime: &shepr_mux::pane::PaneRuntime,
    events: &[ClientPaneInputEvent],
) -> Result<SurfaceChange, PaneInputFailures> {
    apply_host_pane_input_events(runtime, events, shepr_core::geometry::HostCell::Unknown)
}

pub(super) fn apply_host_pane_input_events(
    runtime: &shepr_mux::pane::PaneRuntime,
    events: &[ClientPaneInputEvent],
    host: shepr_core::geometry::HostCell,
) -> Result<SurfaceChange, PaneInputFailures> {
    route_batch(runtime, OrdinaryBatch::checked(events)?, host, None)
}

pub(super) fn apply_shell_batch(
    runtime: &shepr_mux::pane::PaneRuntime,
    events: OrdinaryBatch<'_>,
    host: shepr_core::geometry::HostCell,
    client: &mut super::clients::ClientConnection,
    target: shepr_protocol::PublicPaneId,
    visible: bool,
) -> Result<SurfaceChange, PaneInputFailures> {
    route_batch(runtime, events, host, Some((client, target, visible)))
}

fn route_batch(
    runtime: &shepr_mux::pane::PaneRuntime,
    OrdinaryBatch(events): OrdinaryBatch<'_>,
    host: shepr_core::geometry::HostCell,
    mut shell: Option<(
        &mut super::clients::ClientConnection,
        shepr_protocol::PublicPaneId,
        bool,
    )>,
) -> Result<SurfaceChange, PaneInputFailures> {
    let mut failures = PaneInputFailures::default();
    for event in events {
        let mut send = || {
            let admitted =
                apply_client_pane_input_event(runtime, event, host, &mut failures.changed)?;
            failures.admitted += usize::from(admitted != Admission::Local);
            Ok(admitted)
        };
        let result = if let Some((client, target, visible)) = &mut shell {
            client.route_shell_input(*target, runtime.generation(), *visible, event, send)
        } else {
            send().map(|_| ())
        };
        if let Err(error) = result {
            if !matches!(error, PaneInputError::Backpressure(_)) && must_be_repeated(event) {
                failures.refused += 1;
            }
            failures.record(error);
        }
    }
    if failures.errors.is_empty() {
        Ok(failures.surface_change())
    } else {
        Err(failures)
    }
}

/// Whether losing `event` costs the sender something to do again. Releases,
/// motion and the wheel do not count: the release of the Enter that ended a
/// shell regularly arrives after the shell, and is no loss.
fn must_be_repeated(event: &ClientPaneInputEvent) -> bool {
    match event {
        ClientPaneInputEvent::Key { .. } => !super::clients::releases_press(event),
        ClientPaneInputEvent::TextCommit(_)
        | ClientPaneInputEvent::Paste(_)
        | ClientPaneInputEvent::Dictation(_) => true,
        ClientPaneInputEvent::Mouse { kind, .. } => {
            matches!(kind, shepr_protocol::ClientMouseKind::Down(_))
        }
    }
}

fn empty_agent_prompt(
    read: shepr_mux::pane::PaneRead<'_>,
    revision: Option<shepr_mux::pane::ContentRevision>,
    agent: shepr_agent::Agent,
    screen: &str,
) -> bool {
    shepr_detect::manifest::empty_prompt(agent, screen, |column| {
        read.blank_or_faint_cursor_row(revision?, column)
    })
    .is_some()
}

fn input_detection(
    agent: shepr_agent::Agent,
    input: &shepr_mux::pane::AgentDetectionInputs,
) -> shepr_detect::AgentDetection {
    shepr_detect::manifest::input_detection(
        agent,
        shepr_detect::manifest::DetectionInput {
            screen: &input.screen_text,
            osc_title: input.osc_title.as_deref(),
            osc_progress: input.osc_progress.as_deref(),
        },
    )
}

pub(super) fn foreground_agent(
    runtime: &shepr_mux::pane::PaneRuntime,
) -> Option<shepr_agent::Agent> {
    // Use the detector's comm rule alone. Resolving a wrapper's argv could
    // wait on a mount, and cached ownership can outlive a foreground change.
    // Claude Code is a binary named claude. The npm launcher for Codex execs
    // the codex binary in place of node, so each leads its job under its own
    // name. Where node lacks process.execve that launcher stays the leader:
    // dictation then only pastes and an interrupt is refused.
    let comm = shepr_platform::foreground_leader_comm(runtime.child_pid()?)?;
    shepr_agent::parse_agent_label(&comm)
}

/// Every refusal precedes queueing. Losing the reply after dispatch cannot
/// establish a refusal and must never cause a second Escape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterruptRefusal {
    Inactive,
    Closed,
    LostFocus,
    AwaitingResume,
    Unavailable,
    Unsupported,
    WorkChanged,
    Duplicate,
    ScreenUnavailable,
    NotWorking,
    MissingHint,
    ForegroundChanged,
    ScreenChanged,
    QueueFailed,
}

impl std::fmt::Display for InterruptRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Inactive => "Inactive surface",
            Self::Closed => "Pane closed",
            Self::LostFocus => "Pane lost focus",
            Self::AwaitingResume => "Agent awaiting resume",
            Self::Unavailable => "Pane unavailable",
            Self::Unsupported => "No verified interrupt key for this agent",
            Self::WorkChanged => "Working agent changed or unavailable",
            Self::Duplicate => "Already interrupted this work",
            Self::ScreenUnavailable => "Agent screen unavailable",
            Self::NotWorking => "Cannot confirm agent is still working",
            Self::MissingHint => "No current Escape interrupt hint",
            Self::ForegroundChanged => "Foreground agent changed or unavailable",
            Self::ScreenChanged => "Agent screen changed",
            Self::QueueFailed => "Interrupt key could not be queued",
        })
    }
}

pub(super) fn check_interrupt(
    q: &shepr_protocol::command::InterruptParams,
    agent: Option<shepr_agent::Agent>,
    state: shepr_agent::AgentState,
    seq: Option<shepr_agent::StateChangeSeq>,
    previous: Option<shepr_agent::StateChangeSeq>,
) -> Result<(), InterruptRefusal> {
    use shepr_agent::{Agent, AgentState, StateChangeSeq};
    if !matches!(q.agent, Agent::Claude | Agent::Codex) {
        return Err(InterruptRefusal::Unsupported);
    }
    if agent != Some(q.agent)
        || state != AgentState::Working
        || q.state_change_seq == StateChangeSeq::NEVER
        || seq != Some(q.state_change_seq)
    {
        return Err(InterruptRefusal::WorkChanged);
    }
    if previous == seq {
        return Err(InterruptRefusal::Duplicate);
    }
    Ok(())
}

pub(super) fn interrupt(
    foreground: impl FnOnce(&shepr_mux::pane::PaneRuntime) -> Option<shepr_agent::Agent>,
    runtime: &shepr_mux::pane::PaneRuntime,
    agent: shepr_agent::Agent,
    changed: &mut bool,
) -> Result<(), InterruptRefusal> {
    let revision = runtime
        .read()
        .content_revision()
        .ok_or(InterruptRefusal::ScreenUnavailable)?;
    let input = runtime
        .read()
        .agent_detection_inputs()
        .map_err(|_| InterruptRefusal::ScreenUnavailable)?;
    if input_detection(agent, &input).state() != shepr_agent::AgentState::Working {
        return Err(InterruptRefusal::NotWorking);
    }
    // A working title alone can also mean background work. Codex can
    // remap this key. Require the agent's current interrupt hint.
    if shepr_detect::manifest::escape_hint_row(
        agent,
        &input.screen_text,
        crate::limits::INTERRUPT_HINT_LINES,
    )
    .is_none()
    {
        return Err(InterruptRefusal::MissingHint);
    }
    if foreground(runtime) != Some(agent) {
        return Err(InterruptRefusal::ForegroundChanged);
    }
    match runtime.try_send_interrupt(revision) {
        Ok(true) => {
            // Leaving scrollback counts as a new screen, so only do it once
            // the key is queued.
            *changed |= runtime.scroll_reset().is_changed();
            Ok(())
        }
        Ok(false) => Err(InterruptRefusal::ScreenChanged),
        Err(_) => Err(InterruptRefusal::QueueFailed),
    }
}

/// Whether the fresh screen verdict leaves an empty prompt free to submit.
/// Unknown does: the Codex manifest reads idle from the window title alone, so
/// an idle Codex without a title has no verdict while its empty composer is in
/// plain view. The composer match, the foreground check and the owner's state
/// carry the decision then. A blocker forbids Enter, and so does Skip, where
/// the prompt belongs to a history viewer.
fn verdict_allows_enter(detection: shepr_detect::AgentDetection) -> bool {
    use shepr_detect::{AgentDetection, Detection};
    match detection {
        AgentDetection::State(Detection::Idle { .. } | Detection::Working | Detection::Unknown) => {
            true
        }
        AgentDetection::Skip | AgentDetection::State(Detection::Blocked { .. }) => false,
    }
}

/// Keep the revision local to the runtime that produced it. The mux
/// checks it again under the screen lock while queuing a single payload.
pub(super) fn dictate(
    foreground: impl FnOnce(&shepr_mux::pane::PaneRuntime) -> Option<shepr_agent::Agent>,
    runtime: &shepr_mux::pane::PaneRuntime,
    line: DictationLine,
    intent: DictationIntent,
    agent: Option<shepr_agent::Agent>,
    state: shepr_agent::AgentState,
) -> Result<SurfaceChange, PaneInputFailures> {
    use shepr_agent::AgentState;
    let mut failures = PaneInputFailures {
        changed: runtime.scroll_reset().is_changed(),
        ..Default::default()
    };
    let candidate = match (intent, agent, state) {
        (DictationIntent::PasteOnly, _, _)
        | (_, None, _)
        | (_, _, AgentState::Unknown | AgentState::Blocked) => None,
        (DictationIntent::CheckForEnter, Some(agent), AgentState::Idle | AgentState::Working) => {
            Some(agent).filter(|agent| agent.supports_dictation_enter())
        }
    };
    let submit = candidate.and_then(|agent| {
        let revision = runtime.read().content_revision()?;
        let input = runtime.read().agent_detection_inputs().ok()?;
        (verdict_allows_enter(input_detection(agent, &input))
            && empty_agent_prompt(runtime.read(), Some(revision), agent, &input.screen_text)
            // A shell can already be back before the next detection tick.
            && foreground(runtime) == Some(agent))
        .then_some(revision)
    });
    if let Err(e) = runtime.try_send_dictation(line.into_string(), submit) {
        failures.record(send_error(&e, InputKind::Paste));
        return Err(failures);
    }
    Ok(failures.surface_change())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    Local,
    LegacyKey,
    Sent,
}

fn apply_client_pane_input_event(
    runtime: &shepr_mux::pane::PaneRuntime,
    event: &ClientPaneInputEvent,
    host: shepr_core::geometry::HostCell,
    changed: &mut bool,
) -> Result<Admission, PaneInputError> {
    match event {
        ClientPaneInputEvent::Key {
            code,
            modifiers,
            kind,
            shifted_codepoint,
            generated_text,
        } => {
            let mut key = TerminalKey::new(code.to_host(), modifiers.to_host())
                .with_kind(kind.to_host())
                .with_generated_text(generated_text.clone());
            if let Some(shifted_codepoint) = shifted_codepoint {
                key = key.with_shifted_codepoint(*shifted_codepoint);
            }
            apply_key(runtime, key, changed)
        }
        ClientPaneInputEvent::TextCommit(text) => {
            *changed |= runtime.scroll_reset().is_changed();
            send_input(
                runtime,
                Bytes::copy_from_slice(text.as_bytes()),
                InputKind::Text,
            )
            .map(|()| Admission::Sent)
        }
        ClientPaneInputEvent::Mouse {
            kind,
            position,
            modifiers,
            lines,
            ..
        } => apply_mouse(
            runtime,
            kind.to_host(),
            *position,
            modifiers.to_host(),
            *lines,
            host,
            changed,
        ),
        ClientPaneInputEvent::Dictation(_) => {
            // Only a pane.observe request is answered, and only an answer
            // lets the sender keep words that were refused.
            Err(PaneInputError::UnacknowledgedDictation)
        }
        ClientPaneInputEvent::Paste(text) => {
            *changed |= runtime.scroll_reset().is_changed();
            send_paste(runtime, text.clone(), InputKind::Paste).map(|()| Admission::Sent)
        }
    }
}

fn apply_key(
    runtime: &shepr_mux::pane::PaneRuntime,
    key: TerminalKey,
    changed: &mut bool,
) -> Result<Admission, PaneInputError> {
    let key_event = key.as_key_event();
    let input_modes = runtime.read().input_modes();
    if matches!(key_event.code, KeyCode::PageUp | KeyCode::PageDown)
        && key_event.modifiers.is_empty()
        && input_modes.is_some_and(shepr_vt::InputModes::plain_page_keys_use_host_scrollback)
    {
        match key_event.kind {
            KeyEventKind::Release => {}
            KeyEventKind::Press | KeyEventKind::Repeat => {
                let lines = usize::from(runtime.grid_size().rows.get());
                if key_event.code == KeyCode::PageUp {
                    *changed |= runtime.scroll_up(lines).is_changed();
                } else {
                    *changed |= runtime.scroll_down(lines).is_changed();
                }
            }
        }
        return Ok(Admission::Local);
    }

    let bytes = match shepr_mux::pane::PaneRuntime::encode_terminal_key(key, input_modes) {
        KeyEncoding::Bytes(bytes) => bytes,
        KeyEncoding::SuppressedRelease => return Ok(Admission::Local),
        // A key the pane's protocol cannot spell, such as F13 or a lock key,
        // is not lost input: an error here would put a notice before the owner.
        KeyEncoding::Unsupported => {
            tracing::debug!("key without an encoding dropped");
            return Ok(Admission::Local);
        }
    };
    // No release leaves history, here or for a button below. It ends a press
    // that already did, so the owner scrolled since, or another viewer of the
    // pane did, and lifting a finger must not lose their place. The sender
    // may even have left the pane or disconnected.
    if key_event.kind != KeyEventKind::Release {
        *changed |= runtime.scroll_reset().is_changed();
    }
    send_input(runtime, Bytes::from(bytes), InputKind::Key)?;
    // Legacy presses have no matching report. A later mode switch must
    // never turn one into a release for a different foreground program.
    if input_modes.is_some_and(|modes| {
        modes
            .kitty_keyboard_flags()
            .contains(shepr_term::KittyKeyboardFlags::REPORT_EVENT_TYPES)
    }) {
        Ok(Admission::Sent)
    } else {
        Ok(Admission::LegacyKey)
    }
}

fn apply_mouse(
    runtime: &shepr_mux::pane::PaneRuntime,
    kind: MouseEventKind,
    position: shepr_protocol::ClientMousePosition,
    modifiers: KeyModifiers,
    lines: u16,
    host: shepr_core::geometry::HostCell,
    changed: &mut bool,
) -> Result<Admission, PaneInputError> {
    let input_modes = runtime.read().input_modes();
    let position = match position {
        shepr_protocol::ClientMousePosition::Cell { column, row } => {
            shepr_term::mouse::Position::Cell { column, row }
        }
        shepr_protocol::ClientMousePosition::Pixels {
            column,
            row,
            report,
        } => match input_modes {
            Some(modes) => {
                shepr_term::mouse::admit_position(host, modes.pixel_mouse(), column, row, report)
            }
            None => shepr_term::mouse::Position::Cell { column, row },
        },
    };
    let bytes = match kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let direction = if kind == MouseEventKind::ScrollUp {
                ScrollDirection::Up
            } else {
                ScrollDirection::Down
            };
            return apply_scroll(
                runtime,
                input_modes,
                direction,
                lines,
                position,
                modifiers,
                changed,
            );
        }
        MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => input_modes
            .and_then(|modes| {
                runtime.encode_mouse_wheel_with_modes(modes, kind, position, modifiers)
            })
            .unwrap_or_default(),
        MouseEventKind::Down(_) | MouseEventKind::Up(_) | MouseEventKind::Drag(_) => input_modes
            .and_then(|modes| {
                runtime.encode_mouse_button_with_modes(modes, kind, position, modifiers)
            })
            .unwrap_or_default(),
        MouseEventKind::Moved => input_modes
            .and_then(|modes| {
                runtime.encode_mouse_motion_with_modes(modes, kind, position, modifiers)
            })
            .unwrap_or_default(),
    };
    if bytes.is_empty() {
        return Ok(Admission::Local);
    }
    if !matches!(kind, MouseEventKind::Moved | MouseEventKind::Up(_)) {
        *changed |= runtime.scroll_reset().is_changed();
    }
    send_input(runtime, Bytes::from(bytes), InputKind::Mouse).map(|()| Admission::Sent)
}

#[cfg(test)]
impl PaneInputFailures {
    pub(super) fn errors(&self) -> &[(PaneInputError, usize)] {
        &self.errors
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use shepr_term::mouse::PanePixelMouse;

    fn extent(
        width: u16,
        height: u16,
        cols: u16,
        rows: u16,
    ) -> Option<shepr_core::geometry::PanePixelExtent> {
        shepr_core::geometry::PanePixelExtent::new(
            shepr_core::geometry::GridSize::clamped(cols, rows),
            width,
            height,
        )
    }

    fn pixels_at(
        x: u32,
        y: u32,
        column: u16,
        row: u16,
        extent: Option<shepr_core::geometry::PanePixelExtent>,
    ) -> shepr_protocol::ClientMousePosition {
        shepr_protocol::ClientMousePosition::Pixels {
            column,
            row,
            report: shepr_term::mouse::PixelReport::new(x, y, extent.expect("test extent")),
        }
    }

    fn exact_host() -> shepr_core::geometry::HostCell {
        shepr_core::geometry::HostCell::Exact(
            shepr_core::geometry::CellPx::new(10, 20).expect("test cell"),
        )
    }

    #[test]
    fn unacknowledged_speech_refuses_the_entire_batch() {
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(40, 5, 0, b"", 3);
        let events = [
            ClientPaneInputEvent::TextCommit("first".into()),
            ClientPaneInputEvent::Dictation("words".into()),
            ClientPaneInputEvent::Paste("last".into()),
        ];
        for batch in [&events[..], &events[1..2]] {
            let failures = apply_client_pane_input_events(&runtime, batch).expect_err("speech");
            assert_eq!(failures.refused(), batch.len());
            assert_eq!(failures.surface_change(), SurfaceChange::Unchanged);
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn typed_window_capability_agrees_with_the_composers() {
        let rule = "\u{2500}".repeat(30);
        let claude = format!("{rule}\n\u{276f} hint\n{rule}");
        for agent in shepr_agent::Agent::all() {
            let recognized = [claude.as_str(), "above\n\u{203a} hint"]
                .into_iter()
                .any(|screen| {
                    shepr_detect::manifest::empty_prompt(agent, screen, |_| Some((1, None)))
                        .is_some()
                });
            assert_eq!(agent.supports_dictation_enter(), recognized, "{agent}");
        }
    }

    #[test]
    fn an_empty_composer_submits_without_a_verdict_but_never_against_one() {
        use shepr_agent::Agent::Codex;
        use shepr_agent::AgentState::{Blocked, Idle, Unknown, Working};
        use shepr_detect::{AgentDetection, Detection};
        use shepr_protocol::DictationIntent::{CheckForEnter, PasteOnly};
        assert!(!verdict_allows_enter(AgentDetection::Skip));
        for visible in [true, false] {
            let blocked = AgentDetection::State(Detection::Blocked { visible });
            assert!(!verdict_allows_enter(blocked));
        }
        let title = "\x1b]0;Codex\x07";
        for (intent, agent, state, osc, expected) in [
            (PasteOnly, Some(Codex), Idle, title, "words"),
            (CheckForEnter, None, Idle, title, "words"),
            (CheckForEnter, Some(Codex), Unknown, title, "words"),
            (CheckForEnter, Some(Codex), Blocked, title, "words"),
            // Codex without a window title gets no verdict from its manifest.
            (CheckForEnter, Some(Codex), Idle, "", "words\r"),
            (CheckForEnter, Some(Codex), Unknown, "", "words"),
            (CheckForEnter, Some(Codex), Idle, title, "words\r"),
            (CheckForEnter, Some(Codex), Working, title, "words\r"),
        ] {
            let screen = format!("{osc}\u{203a} \x1b[2mAsk Codex\x1b[0m\x1b[1;3H");
            let (runtime, mut rx) =
                shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
                    40,
                    5,
                    0,
                    screen.as_bytes(),
                    1,
                );
            dictate(
                |_| Some(Codex),
                &runtime,
                DictationLine::checked("words").expect("line"),
                intent,
                agent,
                state,
            )
            .expect("queue");
            assert_eq!(
                rx.try_recv().expect("one write"),
                Bytes::from_static(expected.as_bytes())
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn scroll_change_survives_a_failed_send_and_a_reset_in_the_same_batch() {
        let (runtime, _input_rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
                20,
                5,
                4096,
                b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n",
                1,
            );
        let events = [
            ClientPaneInputEvent::TextCommit("fill".to_owned()),
            ClientPaneInputEvent::Mouse {
                kind: shepr_protocol::ClientMouseKind::ScrollUp,
                position: shepr_protocol::ClientMousePosition::Cell { column: 0, row: 0 },
                modifiers: shepr_protocol::WireModifiers::NONE,
                lines: 1,
            },
            ClientPaneInputEvent::TextCommit("dropped".to_owned()),
        ];
        let failures = apply_client_pane_input_events(&runtime, &events)
            .expect_err("full queue rejects the final send");
        assert_eq!(failures.surface_change(), SurfaceChange::Changed);
        assert_eq!(failures.dropped_for_backpressure(), 1);
        assert_eq!(runtime.scroll_reset(), SurfaceChange::Unchanged);
    }

    #[test]
    fn interrupt_requires_the_same_work_and_refuses_a_second_escape() {
        use shepr_agent::{Agent, AgentState, StateChangeSeq};
        let mut seq = StateChangeSeq::NEVER;
        seq.advance();
        let mut q = shepr_protocol::command::InterruptParams {
            id: 1,
            pane_id: shepr_protocol::PublicPaneId::new(
                &crate::test_support::test_workspace_id("w1"),
                shepr_protocol::PanePublicNumber::new(1).expect("number"),
            ),
            agent: Agent::Claude,
            state_change_seq: seq,
        };
        for state in [AgentState::Blocked, AgentState::Idle, AgentState::Unknown] {
            assert!(check_interrupt(&q, Some(q.agent), state, Some(seq), None).is_err());
        }
        let working = AgentState::Working;
        for agent in [None, Some(Agent::Codex)] {
            assert!(check_interrupt(&q, agent, working, Some(seq), None).is_err());
        }
        let mut next = seq;
        next.advance();
        for seen in [None, Some(next)] {
            assert!(check_interrupt(&q, Some(q.agent), working, seen, None).is_err());
        }
        assert!(check_interrupt(&q, Some(q.agent), working, Some(seq), None).is_ok());
        q.id += 1;
        assert_eq!(
            check_interrupt(&q, Some(q.agent), working, Some(seq), Some(seq)),
            Err(InterruptRefusal::Duplicate)
        );
        q.state_change_seq = next;
        assert!(check_interrupt(&q, Some(q.agent), working, Some(next), Some(seq)).is_ok());
        q.agent = Agent::Gemini;
        assert!(check_interrupt(&q, Some(q.agent), working, Some(next), None).is_err());
    }

    #[test]
    fn interrupt_rechecks_foreground_and_screen_before_one_owner_key() {
        use shepr_agent::Agent;
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
                60,
                5,
                0,
                b"Working (1s \xe2\x80\xa2 esc to interrupt)\r\n\xe2\x80\xba ",
                1,
            );
        let send = |probe: fn(&shepr_mux::pane::PaneRuntime) -> Option<Agent>| {
            interrupt(probe, &runtime, Agent::Codex, &mut false)
        };
        assert!(send(foreground_agent).is_err());
        assert_eq!(
            send(|_| Some(Agent::Claude)),
            Err(InterruptRefusal::ForegroundChanged)
        );
        assert!(
            send(|r| {
                r.test_process_pty_bytes(b"x");
                Some(Agent::Codex)
            })
            .is_err()
        );
        assert!(rx.try_recv().is_err());
        send(|_| Some(Agent::Codex)).expect("working");
        assert_eq!(
            send(|_| Some(Agent::Codex)),
            Err(InterruptRefusal::QueueFailed)
        );
        assert_eq!(rx.try_recv().expect("one key"), Bytes::from_static(b"\x1b"));
        runtime
            .test_process_pty_bytes(b"Allow command?\r\npress enter to confirm or esc to cancel");
        assert!(send(|_| Some(Agent::Codex)).is_err());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn redraw_after_interrupt_verification_refuses_escape() {
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(40, 5, 0, b"", 1);
        let revision = runtime.read().content_revision().expect("screen");
        runtime.test_process_pty_bytes(b"new turn");
        assert!(!runtime.try_send_interrupt(revision).expect("queue"));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_scrolled_back_pane_can_be_interrupted() {
        use shepr_agent::Agent;
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
                60,
                3,
                4096,
                b"1\r\n2\r\n3\r\n4\r\nWorking (1s \xe2\x80\xa2 esc to interrupt)\r\n\xe2\x80\xba ",
                1,
            );
        assert_eq!(runtime.scroll_up(2), SurfaceChange::Changed);
        let mut changed = false;
        interrupt(|_| Some(Agent::Codex), &runtime, Agent::Codex, &mut changed).expect("working");
        assert!(changed);
        assert_eq!(rx.try_recv().expect("key"), Bytes::from_static(b"\x1b"));
        assert_eq!(runtime.scroll_reset(), SurfaceChange::Unchanged);
    }

    /// Codex 0.180.0 fills its composer and one row of padding below it, or
    /// rules both off when the terminal does not report its background. Its
    /// footer follows, in ordinary ink.
    #[test]
    fn a_codex_footer_is_told_from_a_draft_by_where_the_composer_ends() {
        use shepr_agent::Agent::Codex;
        let fill = "\x1b[48;5;236m";
        let footer = "\x1b[0m\r\n  gpt-5 \u{b7} ~/code";
        let rule = "\u{2500}".repeat(40);
        for (composer, empty) in [
            (
                format!("{fill}\u{203a} \x1b[2mAsk Codex\x1b[22m\x1b[K\r\n\x1b[K"),
                true,
            ),
            // Without its hint the composer holds something, if only blank lines.
            (format!("{fill}\u{203a} \x1b[K\r\n\x1b[K"), false),
            (
                format!("{fill}\u{203a} \x1b[K\r\n\x1b[K\r\n  keep this\x1b[K\r\n\x1b[K"),
                false,
            ),
            (
                format!("{fill}\u{203a} \x1b[2mAsk\x1b[22m\x1b[K\r\n\x1b[K\r\n  draft\x1b[K"),
                false,
            ),
            (format!("\u{203a} \x1b[2mAsk Codex\x1b[0m\r\n{rule}"), true),
            (format!("\u{203a} \r\n  keep this\r\n{rule}"), false),
            // No boundary is visible, so the later text could be a draft.
            ("\u{203a} \x1b[2mAsk Codex\x1b[0m\r\n".to_owned(), false),
        ] {
            let screen = format!("{composer}{footer}\x1b[1;3H");
            let runtime =
                shepr_mux::pane::PaneRuntime::test_with_screen_bytes(40, 8, screen.as_bytes());
            let read = runtime.read();
            assert_eq!(
                empty_agent_prompt(
                    read,
                    read.content_revision(),
                    Codex,
                    &read.agent_detection_inputs().expect("screen").screen_text,
                ),
                empty,
                "{screen:?}"
            );
        }
    }

    #[test]
    fn dictation_distinguishes_hints_from_drafts_even_at_home() {
        use shepr_agent::Agent::{Claude, Codex};
        let rule = "\u{2500}".repeat(30);
        for (agent, marker) in [(Claude, "\u{276f}\u{a0}"), (Codex, "\u{203a} ")] {
            for (body, empty) in [
                ("", true),
                ("\x1b[2mexample", true),
                ("example", false),
                ("\r\n\r\n  keep this draft", false),
                ("\x1b[7me\x1b[27mxample", false),
                ("\x1b[2mexampl\x1b[0me", false),
                ("\x1b[2mexample\r\n  draft", false),
            ] {
                let bottom = if agent == Claude { rule.as_str() } else { "" };
                let screen = format!("{rule}\r\n{marker}{body}\x1b[0m\r\n{bottom}\x1b[2;3H");
                let runtime =
                    shepr_mux::pane::PaneRuntime::test_with_screen_bytes(40, 6, screen.as_bytes());
                let read = runtime.read();
                assert_eq!(
                    empty_agent_prompt(
                        read,
                        read.content_revision(),
                        agent,
                        &read.agent_detection_inputs().expect("screen").screen_text
                    ),
                    empty,
                    "{screen:?}"
                );
            }
        }
    }

    #[test]
    fn dictation_requires_a_fresh_leader_match_on_the_same_empty_prompt() {
        use shepr_agent::{Agent, AgentState};
        let rule = "\u{2500}".repeat(30);
        let screen = format!("{rule}\r\n\u{276f}\u{a0}\r\n{rule}\x1b[2;3H");
        for (leader, redraw, expected) in [
            (None, false, "hello"),
            (Some(Agent::Codex), false, "hello"),
            (Some(Agent::Claude), true, "hello"),
            (Some(Agent::Claude), false, "hello\r"),
        ] {
            let (runtime, mut rx) =
                shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
                    40,
                    6,
                    0,
                    screen.as_bytes(),
                    1,
                );
            dictate(
                |pane| {
                    if redraw {
                        pane.test_process_pty_bytes(b"x");
                    }
                    leader
                },
                &runtime,
                DictationLine::checked("hello").expect("line"),
                DictationIntent::CheckForEnter,
                Some(Agent::Claude),
                AgentState::Idle,
            )
            .expect("dictation");
            assert_eq!(
                rx.try_recv().expect("one paste"),
                Bytes::from_static(expected.as_bytes())
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn dictation_pastes_without_enter_even_before_the_dialog_state_tick() {
        use shepr_agent::{Agent, AgentState};
        let (runtime, mut rx) = shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
            60, 5, 0, b"\x1b]0;\xe2\xa0\x8b Working\x07Allow command?\r\npress enter to confirm or esc to cancel", 2,
        );
        let input = runtime.read().agent_detection_inputs().expect("screen");
        assert_eq!(
            input_detection(Agent::Codex, &input).state(),
            AgentState::Blocked
        );
        for state in [AgentState::Blocked, AgentState::Idle, AgentState::Working] {
            dictate(
                |_| Some(Agent::Codex),
                &runtime,
                DictationLine::checked("hello").expect("line"),
                DictationIntent::CheckForEnter,
                Some(Agent::Codex),
                state,
            )
            .expect("dialog");
            assert_eq!(
                rx.try_recv().expect("paste only"),
                Bytes::from_static(b"hello")
            );
        }
        apply_client_pane_input_events(&runtime, &[ClientPaneInputEvent::Paste("one\ntwo".into())])
            .expect("ordinary paste");
        assert_eq!(
            rx.try_recv().expect("unchanged paste"),
            Bytes::from_static(b"one\ntwo")
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn queued_input_revokes_enter_even_after_the_consumer_drains() {
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(40, 5, 0, b"", 3);
        let revision = runtime.read().content_revision();
        send_input(&runtime, Bytes::from_static(b"click"), InputKind::Mouse).expect("click");
        runtime
            .try_send_dictation("first".into(), revision)
            .expect("send");
        assert_eq!(rx.try_recv().expect("click"), Bytes::from_static(b"click"));
        assert_eq!(
            rx.try_recv().expect("a click keeps Enter"),
            Bytes::from_static(b"first\r")
        );
        runtime.try_send_paste("draft".into()).expect("draft");
        runtime
            .try_send_dictation("speech".into(), revision)
            .expect("queued");
        assert_eq!(rx.try_recv().expect("draft"), Bytes::from_static(b"draft"));
        assert_eq!(rx.try_recv().expect("paste"), Bytes::from_static(b"speech"));
        runtime
            .try_send_dictation("more".into(), revision)
            .expect("drained");
        assert_eq!(rx.try_recv().expect("paste"), Bytes::from_static(b"more"));
    }

    #[tokio::test]
    async fn dictation_has_one_queue_slot_and_redraw_revokes_enter() {
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(
                40,
                5,
                0,
                b"\x1b[?2004h",
                1,
            );
        let revision = runtime.read().content_revision();
        runtime
            .try_send_dictation("hello".into(), revision)
            .expect("send");
        assert_eq!(
            rx.try_recv().expect("one write"),
            Bytes::from_static(b"\x1b[200~hello\x1b[201~\r")
        );
        runtime.test_process_pty_bytes(b"Allow?");
        runtime
            .try_send_dictation("hello".into(), revision)
            .expect("paste");
        assert_eq!(
            rx.try_recv().expect("paste only"),
            Bytes::from_static(b"\x1b[200~hello\x1b[201~")
        );
        for state in [
            shepr_agent::AgentState::Unknown,
            shepr_agent::AgentState::Blocked,
            shepr_agent::AgentState::Idle,
        ] {
            dictate(
                foreground_agent,
                &runtime,
                DictationLine::checked("hello\r\n").expect("line"),
                DictationIntent::CheckForEnter,
                Some(shepr_agent::Agent::Claude),
                state,
            )
            .expect("no live foreground agent");
            assert_eq!(
                rx.try_recv().expect("no enter"),
                Bytes::from_static(b"\x1b[200~hello\x1b[201~")
            );
        }
    }

    #[tokio::test]
    async fn full_batches_bound_failure_text_for_closed_and_full_queues() {
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(20, 5, 0, b"", 1);
        let events = vec![
            ClientPaneInputEvent::TextCommit("private".into());
            shepr_protocol::MAX_INPUT_EVENT_BATCH
        ];
        for admitted in [1, 0] {
            let failures = apply_client_pane_input_events(&runtime, &events).expect_err("rejected");
            let log = failures.to_string();
            assert!(log.len() < 128 && !log.contains("private"));
            assert_eq!(failures.admitted, admitted);
            assert_eq!(failures.errors[0].1, events.len() - admitted);
            // Only the closed queue is a refusal, a full one has its own notice.
            assert_eq!(
                failures.refused(),
                if admitted == 1 { 0 } else { events.len() }
            );
            if admitted == 1 {
                rx.close();
            }
        }
        let release = ClientPaneInputEvent::Mouse {
            kind: shepr_protocol::ClientMouseKind::Up(shepr_protocol::ClientMouseButton::Left),
            position: shepr_protocol::ClientMousePosition::Cell { column: 0, row: 0 },
            modifiers: shepr_protocol::WireModifiers::NONE,
            lines: 1,
        };
        runtime.test_process_pty_bytes(b"\x1b[?1000h\x1b[?1006h");
        let failures = apply_client_pane_input_events(&runtime, &[release]).expect_err("closed");
        assert_eq!(failures.refused(), 0, "a lost release needs no repeat");
    }

    #[tokio::test]
    async fn a_key_without_an_encoding_is_dropped_without_a_failure() {
        let (runtime, mut rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(20, 5, 0, b"", 1);
        let events = [
            shepr_protocol::ClientKeyKind::Press,
            shepr_protocol::ClientKeyKind::Release,
        ]
        .map(|kind| ClientPaneInputEvent::Key {
            code: shepr_protocol::ClientKeyCode::F(13),
            modifiers: shepr_protocol::WireModifiers::NONE,
            kind,
            shifted_codepoint: None,
            generated_text: None,
        });

        apply_client_pane_input_events(&runtime, &events).expect("nothing to report");
        assert!(rx.try_recv().is_err(), "no bytes reach the pane");
    }

    #[tokio::test]
    async fn a_full_input_queue_reports_every_dropped_event_without_aborting_the_batch() {
        // Input queue capacity 4: the fifth and later sends find it full.
        let (runtime, mut input_rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(20, 5, 0, b"", 4);
        let events = ["a", "b", "c", "d", "e", "f"]
            .into_iter()
            .map(|text| ClientPaneInputEvent::TextCommit(text.to_owned()))
            .collect::<Vec<_>>();

        // Both overflowing events are attempted and reported: the batch is not
        // cut short at the first failure.
        let failures =
            apply_client_pane_input_events(&runtime, &events).expect_err("queue overflows");
        assert_eq!(failures.dropped_for_backpressure(), 2);
        assert_eq!(
            failures.errors(),
            [(PaneInputError::Backpressure(InputKind::Text), 2)]
        );
        for expected in ["a", "b", "c", "d"] {
            assert_eq!(
                input_rx.try_recv().expect("queued input"),
                Bytes::from(expected)
            );
        }
        assert!(input_rx.try_recv().is_err(), "dropped input was delivered");

        apply_client_pane_input_events(
            &runtime,
            &[ClientPaneInputEvent::TextCommit("g".to_owned())],
        )
        .expect("room again after the queue drained");
    }

    #[tokio::test]
    async fn dropped_input_errors_do_not_carry_the_typed_text() {
        let (runtime, _input_rx) =
            shepr_mux::pane::PaneRuntime::test_with_channel_and_scrollback_bytes(20, 5, 0, b"", 1);
        let secret = "hunter2-secret";
        let events = [
            ClientPaneInputEvent::TextCommit("x".to_owned()),
            ClientPaneInputEvent::TextCommit(secret.to_owned()),
            ClientPaneInputEvent::Paste(secret.to_owned()),
            ClientPaneInputEvent::Key {
                code: shepr_protocol::ClientKeyCode::Char('h'),
                modifiers: shepr_protocol::WireModifiers::NONE,
                kind: shepr_protocol::ClientKeyKind::Press,
                shifted_codepoint: None,
                generated_text: Some(secret.to_owned()),
            },
        ];

        // The server logs this text on failure.
        let failures =
            apply_client_pane_input_events(&runtime, &events).expect_err("queue overflows");
        assert_eq!(failures.dropped_for_backpressure(), 3);
        let logged = failures.to_string();
        assert!(!logged.contains(secret), "{logged}");
    }

    #[test]
    fn stale_shell_pixel_geometry_uses_the_original_cell() {
        let position = pixels_at(121, 81, 12, 4, extent(200, 100, 20, 5));
        let shepr_protocol::ClientMousePosition::Pixels {
            column,
            row,
            report,
        } = position
        else {
            panic!("expected pixels");
        };
        assert_eq!(
            shepr_term::mouse::admit_position(
                exact_host(),
                PanePixelMouse::new(true, extent(200, 120, 20, 6)),
                column,
                row,
                report,
            ),
            shepr_term::mouse::Position::Cell { column: 12, row: 4 }
        );
    }
}
