use super::*;
use serde::{Deserialize, Serialize};
use shepr_core::{geometry::BoundedGridSize, limits::PALETTE_COLOR_COUNT};
pub use shepr_term::KittyKeyboardFlags;

// ---------------------------------------------------------------------------
// Client → Server messages
// ---------------------------------------------------------------------------

/// Size of the pane surface requested by a client-owned shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSurfaceSize {
    pub cols: u16,
    pub rows: u16,
}

impl ClientSurfaceSize {
    /// Fit a requested grid into the server's surface limits. Keep its width
    /// first so the shell layout tracks the host; trim excess height.
    pub fn clamped(self) -> Self {
        let grid = BoundedGridSize::clamped(self.cols, self.rows);
        Self {
            cols: grid.cols(),
            rows: grid.rows(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientKeyKind {
    Press,
    Repeat,
    Release,
}

impl ClientKeyKind {
    /// Converts this wire key kind to the host terminal event kind.
    pub fn to_host(self) -> crossterm::event::KeyEventKind {
        match self {
            Self::Press => crossterm::event::KeyEventKind::Press,
            Self::Repeat => crossterm::event::KeyEventKind::Repeat,
            Self::Release => crossterm::event::KeyEventKind::Release,
        }
    }

    /// Converts a host terminal event kind to its wire representation.
    pub fn from_host(kind: crossterm::event::KeyEventKind) -> Self {
        match kind {
            crossterm::event::KeyEventKind::Press => Self::Press,
            crossterm::event::KeyEventKind::Repeat => Self::Repeat,
            crossterm::event::KeyEventKind::Release => Self::Release,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClientKeyCode {
    Backspace,
    Enter,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Delete,
    Insert,
    Esc,
    Char(char),
    F(u8),
    Null,
}

impl ClientKeyCode {
    /// Converts this wire key code to the host terminal key code.
    pub fn to_host(&self) -> crossterm::event::KeyCode {
        use crossterm::event::KeyCode;
        match self {
            Self::Backspace => KeyCode::Backspace,
            Self::Enter => KeyCode::Enter,
            Self::Left => KeyCode::Left,
            Self::Right => KeyCode::Right,
            Self::Up => KeyCode::Up,
            Self::Down => KeyCode::Down,
            Self::Home => KeyCode::Home,
            Self::End => KeyCode::End,
            Self::PageUp => KeyCode::PageUp,
            Self::PageDown => KeyCode::PageDown,
            Self::Tab => KeyCode::Tab,
            Self::BackTab => KeyCode::BackTab,
            Self::Delete => KeyCode::Delete,
            Self::Insert => KeyCode::Insert,
            Self::Esc => KeyCode::Esc,
            Self::Char(ch) => KeyCode::Char(*ch),
            Self::F(n) => KeyCode::F(*n),
            Self::Null => KeyCode::Null,
        }
    }

    /// Converts a host terminal key code when the wire model represents it.
    pub fn from_host(code: crossterm::event::KeyCode) -> Option<Self> {
        use crossterm::event::KeyCode;
        Some(match code {
            KeyCode::Backspace => Self::Backspace,
            KeyCode::Enter => Self::Enter,
            KeyCode::Left => Self::Left,
            KeyCode::Right => Self::Right,
            KeyCode::Up => Self::Up,
            KeyCode::Down => Self::Down,
            KeyCode::Home => Self::Home,
            KeyCode::End => Self::End,
            KeyCode::PageUp => Self::PageUp,
            KeyCode::PageDown => Self::PageDown,
            KeyCode::Tab => Self::Tab,
            KeyCode::BackTab => Self::BackTab,
            KeyCode::Delete => Self::Delete,
            KeyCode::Insert => Self::Insert,
            KeyCode::Esc => Self::Esc,
            KeyCode::Char(ch) => Self::Char(ch),
            KeyCode::F(n) => Self::F(n),
            KeyCode::Null => Self::Null,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClientMouseButton {
    Left,
    Right,
    Middle,
}

impl ClientMouseButton {
    /// Converts this wire mouse button to the host terminal button.
    pub fn to_host(self) -> crossterm::event::MouseButton {
        match self {
            Self::Left => crossterm::event::MouseButton::Left,
            Self::Right => crossterm::event::MouseButton::Right,
            Self::Middle => crossterm::event::MouseButton::Middle,
        }
    }

    /// Converts a host terminal mouse button to its wire representation.
    pub fn from_host(button: crossterm::event::MouseButton) -> Self {
        match button {
            crossterm::event::MouseButton::Left => Self::Left,
            crossterm::event::MouseButton::Right => Self::Right,
            crossterm::event::MouseButton::Middle => Self::Middle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMouseKind {
    Down(ClientMouseButton),
    Up(ClientMouseButton),
    Drag(ClientMouseButton),
    Moved,
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
}

impl ClientMouseKind {
    /// Converts this wire mouse kind to the host terminal event kind.
    pub fn to_host(self) -> crossterm::event::MouseEventKind {
        use crossterm::event::MouseEventKind;
        match self {
            Self::Down(button) => MouseEventKind::Down(button.to_host()),
            Self::Up(button) => MouseEventKind::Up(button.to_host()),
            Self::Drag(button) => MouseEventKind::Drag(button.to_host()),
            Self::Moved => MouseEventKind::Moved,
            Self::ScrollUp => MouseEventKind::ScrollUp,
            Self::ScrollDown => MouseEventKind::ScrollDown,
            Self::ScrollLeft => MouseEventKind::ScrollLeft,
            Self::ScrollRight => MouseEventKind::ScrollRight,
        }
    }

    /// Converts a host terminal mouse kind to its wire representation.
    pub fn from_host(kind: crossterm::event::MouseEventKind) -> Self {
        use crossterm::event::MouseEventKind;
        match kind {
            MouseEventKind::Down(button) => Self::Down(ClientMouseButton::from_host(button)),
            MouseEventKind::Up(button) => Self::Up(ClientMouseButton::from_host(button)),
            MouseEventKind::Drag(button) => Self::Drag(ClientMouseButton::from_host(button)),
            MouseEventKind::Moved => Self::Moved,
            MouseEventKind::ScrollUp => Self::ScrollUp,
            MouseEventKind::ScrollDown => Self::ScrollDown,
            MouseEventKind::ScrollLeft => Self::ScrollLeft,
            MouseEventKind::ScrollRight => Self::ScrollRight,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMousePosition {
    Cell {
        column: u16,
        row: u16,
    },
    /// A pixel position mapped into the pane's extent. The report echoes the
    /// extent it mapped against, so the server can recognise one that crossed
    /// a resize.
    Pixels {
        column: u16,
        row: u16,
        report: shepr_term::mouse::PixelReport,
    },
}

/// Modifier bits carried by semantic input messages.
/// The host input edge translates these bits to and from crossterm.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireModifiers(u8);

impl WireModifiers {
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(1);
    pub const CONTROL: Self = Self(2);
    pub const ALT: Self = Self(4);
    pub const SUPER: Self = Self(8);
    pub const HYPER: Self = Self(16);
    pub const META: Self = Self(32);

    pub const fn from_bits_retain(bits: u8) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Converts to host modifiers while preserving bits unknown to this build.
    pub fn to_host(self) -> crossterm::event::KeyModifiers {
        crossterm::event::KeyModifiers::from_bits_retain(self.bits())
    }

    /// Converts host modifiers while preserving bits unknown to this build.
    pub fn from_host(modifiers: crossterm::event::KeyModifiers) -> Self {
        Self::from_bits_retain(modifiers.bits())
    }
}

impl std::ops::BitOr for WireModifiers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for WireModifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// Pane-domain input after the client has classified and consumed shell actions.
///
/// Keys are semantic rather than outer-terminal VT bytes so the target pane can
/// encode them for the child application's negotiated keyboard protocol.
/// A key carries no physical key identity: the Linux host terminal reports
/// none, so a key is identified by its code alone, and a press that committed
/// `generated_text` gets no release.
///
/// `Key` is deliberately not `shepr_term::key::TerminalKey`: that type holds
/// crossterm's `KeyCode`, `KeyModifiers` and `KeyEventKind`, which have no
/// wire form, and the wire carries only the closed key set `ClientKeyCode`
/// names, with the conversions to and from the host model beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientPaneInputEvent {
    Key {
        code: ClientKeyCode,
        modifiers: WireModifiers,
        kind: ClientKeyKind,
        shifted_codepoint: Option<char>,
        generated_text: Option<String>,
    },
    TextCommit(String),
    Mouse {
        kind: ClientMouseKind,
        position: ClientMousePosition,
        modifiers: WireModifiers,
        lines: u16,
    },
    Paste(String),
    /// Only in an acknowledged observer request, never in a shell batch.
    Dictation(String),
}

/// A client may veto Enter. Only the owning server can authorize it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationIntent {
    PasteOnly,
    CheckForEnter,
}

/// Composer support is independent of the interrupt key and display name.
/// Both the window hint and server admission use this ceiling. Detection
/// must still locate the live composer for this particular screen.
pub fn supports_dictation_enter(agent: shepr_agent::Agent) -> bool {
    use shepr_agent::Agent;
    matches!(agent, Agent::Claude | Agent::Codex)
}

/// Charge the original payload before collapsing separators, using the
/// same word boundaries as the preview. Clipboard paste stays separate.
pub struct DictationLine(String);

impl DictationLine {
    pub fn checked(text: &str) -> Result<Self, &'static str> {
        if text.len() > MAX_INPUT_PAYLOAD {
            return Err("Oversized dictation");
        }
        let line = crate::names::single_line(text);
        if line.is_empty() {
            return Err("Empty dictation");
        }
        Ok(Self(line))
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// Messages sent from the client to the server over the client protocol socket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMessage {
    /// Graceful disconnect request.
    Detach,

    /// Resize the pane viewport of a client-owned shell.
    ClientShellResize { geometry: super::TerminalGeometry },

    /// Deliver client-classified semantic input directly to a stable pane target.
    ClientShellPaneInput {
        pane_id: PublicPaneId,
        #[serde(
            serialize_with = "codec::serialize_bounded_vec::<MAX_INPUT_EVENT_BATCH, _, _>",
            deserialize_with = "codec::deserialize_bounded_vec::<MAX_INPUT_EVENT_BATCH, _, _>"
        )]
        events: Vec<ClientPaneInputEvent>,
    },

    /// Invoke one endpoint operation through this client shell's selected
    /// connection. The server answers with one `ClientShellEndpointResponse`
    /// naming the same boot and request id.
    ClientShellEndpointRequest {
        boot_id: BootId,
        request_id: RequestId,
        command: crate::command::EndpointCommand,
    },

    /// Publish one host terminal color or appearance update observed by a client-owned shell.
    ClientShellHostTheme { update: ClientHostThemeUpdate },

    /// Publish whether the outer terminal containing a client shell has focus.
    ClientShellFocus { focused: bool },

    /// Open a client-owned shell connection.
    EndpointHello(super::endpoint::EndpointClientHello),
    /// Replay this viewed connection's current mouse capture, keyboard mode and title.
    ReplayHostEffects,
    /// Check that a connected endpoint is responsive.
    HealthPing,
}

// The host's colours and appearance are the terminal vocabulary of
// `shepr-term`, carried on the wire as they are.
pub use shepr_term::ColorScheme as ClientHostAppearance;
pub use shepr_term::DefaultColor as ClientHostDefaultColorKind;
pub use shepr_term::RgbColor as ClientHostColor;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientHostThemeUpdate {
    DefaultColor {
        kind: ClientHostDefaultColorKind,
        color: ClientHostColor,
    },
    PaletteColors(
        #[serde(
            serialize_with = "codec::serialize_bounded_vec::<PALETTE_COLOR_COUNT, _, _>",
            deserialize_with = "codec::deserialize_bounded_vec::<PALETTE_COLOR_COUNT, _, _>"
        )]
        Vec<(u8, ClientHostColor)>,
    ),
    Appearance(ClientHostAppearance),
}

#[cfg(test)]
mod host_mapping_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};

    #[test]
    fn every_wire_key_code_round_trips_through_the_host_model() {
        let codes = [
            ClientKeyCode::Backspace,
            ClientKeyCode::Enter,
            ClientKeyCode::Left,
            ClientKeyCode::Right,
            ClientKeyCode::Up,
            ClientKeyCode::Down,
            ClientKeyCode::Home,
            ClientKeyCode::End,
            ClientKeyCode::PageUp,
            ClientKeyCode::PageDown,
            ClientKeyCode::Tab,
            ClientKeyCode::BackTab,
            ClientKeyCode::Delete,
            ClientKeyCode::Insert,
            ClientKeyCode::Esc,
            ClientKeyCode::Char('x'),
            ClientKeyCode::F(12),
            ClientKeyCode::Null,
        ];
        for code in codes {
            assert_eq!(ClientKeyCode::from_host(code.to_host()), Some(code.clone()));
        }
        assert_eq!(ClientKeyCode::from_host(KeyCode::CapsLock), None);
    }

    #[test]
    fn key_kinds_mouse_kinds_and_buttons_round_trip_through_the_host_model() {
        for kind in [
            KeyEventKind::Press,
            KeyEventKind::Repeat,
            KeyEventKind::Release,
        ] {
            assert_eq!(ClientKeyKind::from_host(kind).to_host(), kind);
        }
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            assert_eq!(ClientMouseButton::from_host(button).to_host(), button);
            for kind in [
                MouseEventKind::Down(button),
                MouseEventKind::Up(button),
                MouseEventKind::Drag(button),
            ] {
                assert_eq!(ClientMouseKind::from_host(kind).to_host(), kind);
            }
        }
        for kind in [
            MouseEventKind::Moved,
            MouseEventKind::ScrollUp,
            MouseEventKind::ScrollDown,
            MouseEventKind::ScrollLeft,
            MouseEventKind::ScrollRight,
        ] {
            assert_eq!(ClientMouseKind::from_host(kind).to_host(), kind);
        }
    }

    /// Named wire bits match crossterm's, and bits this build does not name
    /// survive both directions.
    #[test]
    fn modifiers_keep_named_and_unknown_bits_in_both_directions() {
        for (wire, host) in [
            (WireModifiers::SHIFT, KeyModifiers::SHIFT),
            (WireModifiers::CONTROL, KeyModifiers::CONTROL),
            (WireModifiers::ALT, KeyModifiers::ALT),
            (WireModifiers::SUPER, KeyModifiers::SUPER),
            (WireModifiers::HYPER, KeyModifiers::HYPER),
            (WireModifiers::META, KeyModifiers::META),
        ] {
            assert_eq!(wire.to_host(), host);
            assert_eq!(WireModifiers::from_host(host), wire);
        }
        let unknown = WireModifiers::from_bits_retain(0b1100_0001);
        assert_eq!(WireModifiers::from_host(unknown.to_host()), unknown);
    }

    #[test]
    fn text_bytes_charges_generated_text_and_pastes() {
        let key = ClientPaneInputEvent::Key {
            code: ClientKeyCode::Char('a'),
            modifiers: WireModifiers::NONE,
            kind: ClientKeyKind::Press,
            shifted_codepoint: None,
            generated_text: Some("ab".into()),
        };
        assert_eq!(key.text_bytes(), 2);
        assert_eq!(ClientPaneInputEvent::Paste("hello".into()).text_bytes(), 5);
    }
}
