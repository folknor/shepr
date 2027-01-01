use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers, MediaKeyCode, ModifierKeyCode};
use shepr_term::key::TerminalKey;
use shepr_term::key::tables::{FUNCTIONAL_KEYS, control_char, modified_key, modifiers_from_bits};

pub fn parse_terminal_key_sequence(data: &str) -> Option<TerminalKey> {
    let mut key = parse_kitty_key_sequence(data)
        .or_else(|| parse_modify_other_keys_sequence(data))
        .or_else(|| parse_legacy_key_sequence(data))?;

    // Keep the parser's two Shift+Tab spellings in the same form used by
    // binding dispatch and legacy pane encoding. Kitty panes restore Tab+Shift
    // when their keyboard protocol is selected.
    if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) {
        let canonical = key.canonical_key();
        key.code = canonical.code();
        key.modifiers = canonical.modifiers();
    }
    Some(key)
}

fn parse_kitty_key_sequence(data: &str) -> Option<TerminalKey> {
    let body = data.strip_prefix("\x1b[")?.strip_suffix('u')?;

    let mut fields = body.split(';');
    let key_part = fields.next()?;
    let (mut modifiers, kind) = parse_kitty_modifiers(fields.next().unwrap_or(""))?;
    let associated_text = fields.next();
    if fields.next().is_some() {
        return None;
    }

    let mut key_fields = key_part.split(':');
    let codepoint = kitty_number(key_fields.next()?)?;
    let shifted = key_fields.next();
    let base = key_fields.next();
    let shifted_codepoint = match shifted {
        None => None,
        // The shifted slot can be omitted before a base-layout key.
        Some("") if base.is_some() => None,
        Some(value) => Some(char::from_u32(kitty_number(value)?)?),
    };
    // Binding identity ignores the base layout, but a malformed alternate
    // must never turn into an ordinary unshifted command.
    if let Some(base) = base {
        char::from_u32(kitty_number(base)?)?;
    }
    if key_fields.next().is_some() {
        return None;
    }

    let code = kitty_codepoint_to_keycode(codepoint)?;
    let associated_text = match associated_text {
        Some(value) => match parse_kitty_associated_text(value) {
            Some(text) => Some(text),
            None if matching_control_associated_text(value, code) => None,
            None => return None,
        },
        None => None,
    };
    // Kitty permits the shifted alternate only while Shift is active. Normalize
    // contradictory reports here so they cannot dispatch an unshifted command.
    if matches!(code, KeyCode::Char(_))
        && shifted_codepoint.is_some_and(|shifted| u32::from(shifted) != codepoint)
    {
        modifiers |= KeyModifiers::SHIFT;
    }

    let mut key = TerminalKey::new(code, modifiers).with_kind(kind);
    if let Some(shifted_codepoint) = shifted_codepoint {
        key = key.with_shifted_codepoint(shifted_codepoint);
    }
    Some(key.with_generated_text(associated_text))
}

fn parse_kitty_associated_text(value: &str) -> Option<String> {
    let mut text = String::new();
    for codepoint in value.split(':') {
        let ch = char::from_u32(kitty_number(codepoint)?)?;
        if ch.is_control() {
            return None;
        }
        text.push(ch);
    }
    (!text.is_empty()).then_some(text)
}

// WezTerm can attach the matching legacy control code in report-all mode even
// though the Kitty protocol forbids control characters in associated text.
// Keep the unambiguous key event, but never expose that field as generated text.
fn matching_control_associated_text(value: &str, code: KeyCode) -> bool {
    matches!(
        (code, value),
        (KeyCode::Enter, "13")
            | (KeyCode::Backspace, "8")
            | (KeyCode::Tab, "9")
            | (KeyCode::Esc, "27")
    )
}

fn parse_modify_other_keys_sequence(data: &str) -> Option<TerminalKey> {
    let body = data.strip_prefix("\x1b[27;")?.strip_suffix('~')?;
    let (modifier_part, codepoint_part) = body.split_once(';')?;
    let modifier = modifier_part.parse::<u8>().ok()?.checked_sub(1)?;
    let codepoint = codepoint_part.parse::<u32>().ok()?;

    Some(TerminalKey::new(
        kitty_codepoint_to_keycode(codepoint)?,
        key_modifiers_from_u8(modifier),
    ))
}

fn parse_legacy_key_sequence(data: &str) -> Option<TerminalKey> {
    if let Some(key) = parse_legacy_special_sequence(data) {
        return Some(key);
    }

    match data {
        // In raw mode, Enter is carriage return. A bare line feed is ambiguous in
        // terminal input and is commonly used for Ctrl+J or Shift+Enter workarounds.
        // Preserve LF by letting it fall through to legacy control-byte parsing.
        "\r" => Some(TerminalKey::new(KeyCode::Enter, KeyModifiers::empty())),
        "\t" => Some(TerminalKey::new(KeyCode::Tab, KeyModifiers::empty())),
        "\x1b" => Some(TerminalKey::new(KeyCode::Esc, KeyModifiers::empty())),
        "\x1b\x7f" => Some(TerminalKey::new(KeyCode::Backspace, KeyModifiers::ALT)),
        "\x7f" => Some(TerminalKey::new(KeyCode::Backspace, KeyModifiers::empty())),
        _ if data.starts_with('\x1b') => {
            let rest = data.strip_prefix('\x1b')?;
            if rest.chars().count() == 1 {
                let mut key = parse_legacy_key_sequence(rest)?;
                key.modifiers |= KeyModifiers::ALT;
                Some(key)
            } else {
                None
            }
        }
        _ if data.chars().count() == 1 => {
            let ch = data.chars().next()?;

            if let Some(ctrl_key) = parse_legacy_ctrl_char(ch) {
                return Some(ctrl_key);
            }

            let mut modifiers = KeyModifiers::empty();
            // Legacy bytes already contain the produced character. Recover
            // ASCII Shift identity without applying the US layout to it again.
            if ch.is_ascii_uppercase() {
                modifiers |= KeyModifiers::SHIFT;
            }
            Some(TerminalKey::new(KeyCode::Char(ch), modifiers))
        }
        _ => None,
    }
}

fn parse_legacy_ctrl_char(ch: char) -> Option<TerminalKey> {
    Some(TerminalKey::new(
        KeyCode::Char(control_char(ch as u32)?),
        KeyModifiers::CONTROL,
    ))
}

fn parse_legacy_special_sequence(data: &str) -> Option<TerminalKey> {
    if let Some(key) = FUNCTIONAL_KEYS
        .iter()
        .find(|key| key.legacy == data || key.aliases.contains(&data))
    {
        return Some(TerminalKey::new(key.code, KeyModifiers::empty()));
    }
    match data {
        "\x1b\x1b[A" => Some(TerminalKey::new(KeyCode::Up, KeyModifiers::ALT)),
        "\x1b\x1b[B" => Some(TerminalKey::new(KeyCode::Down, KeyModifiers::ALT)),
        "\x1b\x1b[C" => Some(TerminalKey::new(KeyCode::Right, KeyModifiers::ALT)),
        "\x1b\x1b[D" => Some(TerminalKey::new(KeyCode::Left, KeyModifiers::ALT)),
        "\x1bOp" => Some(TerminalKey::new(KeyCode::Char('0'), KeyModifiers::empty())),
        "\x1bOq" => Some(TerminalKey::new(KeyCode::Char('1'), KeyModifiers::empty())),
        "\x1bOr" => Some(TerminalKey::new(KeyCode::Char('2'), KeyModifiers::empty())),
        "\x1bOs" => Some(TerminalKey::new(KeyCode::Char('3'), KeyModifiers::empty())),
        "\x1bOt" => Some(TerminalKey::new(KeyCode::Char('4'), KeyModifiers::empty())),
        "\x1bOu" => Some(TerminalKey::new(KeyCode::Char('5'), KeyModifiers::empty())),
        "\x1bOv" => Some(TerminalKey::new(KeyCode::Char('6'), KeyModifiers::empty())),
        "\x1bOw" => Some(TerminalKey::new(KeyCode::Char('7'), KeyModifiers::empty())),
        "\x1bOx" => Some(TerminalKey::new(KeyCode::Char('8'), KeyModifiers::empty())),
        "\x1bOy" => Some(TerminalKey::new(KeyCode::Char('9'), KeyModifiers::empty())),
        "\x1bOn" => Some(TerminalKey::new(KeyCode::Char('.'), KeyModifiers::empty())),
        "\x1bOl" => Some(TerminalKey::new(KeyCode::Char(','), KeyModifiers::empty())),
        "\x1bOm" => Some(TerminalKey::new(KeyCode::Char('-'), KeyModifiers::empty())),
        "\x1bOk" => Some(TerminalKey::new(KeyCode::Char('+'), KeyModifiers::empty())),
        "\x1bOj" => Some(TerminalKey::new(KeyCode::Char('*'), KeyModifiers::empty())),
        "\x1bOo" => Some(TerminalKey::new(KeyCode::Char('/'), KeyModifiers::empty())),
        "\x1bOM" => Some(TerminalKey::new(KeyCode::Enter, KeyModifiers::empty())),
        "\x1b[Z" => Some(TerminalKey::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
        _ => parse_xterm_modified_special_sequence(data),
    }
}

fn parse_xterm_modified_special_sequence(data: &str) -> Option<TerminalKey> {
    let body = data.strip_prefix("\x1b[")?;

    let suffix = body.chars().next_back()?;
    let (number, fields) = body.strip_suffix(suffix)?.split_once(';')?;
    let code = modified_key(number, suffix)?;
    let modifier = if let Some((modifier, text)) = fields.split_once(';') {
        // Some terminals report function-key markers as associated text.
        // The sequence final already identifies the key, so ignore them.
        parse_kitty_associated_text(text)?;
        modifier
    } else {
        fields
    };
    let (modifiers, kind) = parse_kitty_modifiers(modifier)?;
    Some(TerminalKey::new(code, modifiers).with_kind(kind))
}

fn kitty_number(value: &str) -> Option<u32> {
    // Rust's unsigned parser also accepts a leading plus.
    if value.starts_with('+') {
        return None;
    }
    value.parse().ok()
}

// CSI u, letter and tilde finals share the same one-based field. Keep known
// bits even when a host sets bits above Num Lock.
fn parse_kitty_modifiers(field: &str) -> Option<(KeyModifiers, KeyEventKind)> {
    let (modifier, event) = field.split_once(':').unwrap_or((field, "1"));
    let bits = if field.is_empty() {
        0
    } else {
        kitty_number(modifier)?.checked_sub(1)?
    };
    let modifier = u8::try_from(bits & u32::from(u8::MAX)).ok()?;
    let kind = match event {
        "1" => KeyEventKind::Press,
        "2" => KeyEventKind::Repeat,
        "3" => KeyEventKind::Release,
        _ => return None,
    };
    Some((key_modifiers_from_u8(modifier), kind))
}

// Keypad digits, operators and navigation map to ordinary keys, losing their
// distinct keypad identity; agent and shell panes do not need full Kitty
// report-all keypad fidelity.
fn kitty_codepoint_to_keycode(codepoint: u32) -> Option<KeyCode> {
    if let Some(key) = FUNCTIONAL_KEYS
        .iter()
        .find(|key| key.kitty_codepoint == codepoint)
    {
        return Some(key.code);
    }
    // The remaining forms are decode-only host input, not pane encoder keys.
    match codepoint {
        8 | 127 => Some(KeyCode::Backspace),
        9 => Some(KeyCode::Tab),
        13 | 57414 => Some(KeyCode::Enter),
        27 => Some(KeyCode::Esc),
        57358 => Some(KeyCode::CapsLock),
        57359 => Some(KeyCode::ScrollLock),
        57360 => Some(KeyCode::NumLock),
        57361 => Some(KeyCode::PrintScreen),
        57362 => Some(KeyCode::Pause),
        57363 => Some(KeyCode::Menu),
        // The remaining function-key range is decode-only and bounded to F13-F35.
        57376..=57398 => Some(KeyCode::F(
            u8::try_from(codepoint - 57376 + 13).unwrap_or(u8::MAX),
        )),
        57399 => Some(KeyCode::Char('0')),
        57400 => Some(KeyCode::Char('1')),
        57401 => Some(KeyCode::Char('2')),
        57402 => Some(KeyCode::Char('3')),
        57403 => Some(KeyCode::Char('4')),
        57404 => Some(KeyCode::Char('5')),
        57405 => Some(KeyCode::Char('6')),
        57406 => Some(KeyCode::Char('7')),
        57407 => Some(KeyCode::Char('8')),
        57408 => Some(KeyCode::Char('9')),
        57409 => Some(KeyCode::Char('.')),
        57410 => Some(KeyCode::Char('/')),
        57411 => Some(KeyCode::Char('*')),
        57412 => Some(KeyCode::Char('-')),
        57413 => Some(KeyCode::Char('+')),
        57415 => Some(KeyCode::Char('=')),
        57416 => Some(KeyCode::Char(',')),
        57427 => Some(KeyCode::KeypadBegin),
        57428 => Some(KeyCode::Media(MediaKeyCode::Play)),
        57429 => Some(KeyCode::Media(MediaKeyCode::Pause)),
        57430 => Some(KeyCode::Media(MediaKeyCode::PlayPause)),
        57431 => Some(KeyCode::Media(MediaKeyCode::Reverse)),
        57432 => Some(KeyCode::Media(MediaKeyCode::Stop)),
        57433 => Some(KeyCode::Media(MediaKeyCode::FastForward)),
        57434 => Some(KeyCode::Media(MediaKeyCode::Rewind)),
        57435 => Some(KeyCode::Media(MediaKeyCode::TrackNext)),
        57436 => Some(KeyCode::Media(MediaKeyCode::TrackPrevious)),
        57437 => Some(KeyCode::Media(MediaKeyCode::Record)),
        57438 => Some(KeyCode::Media(MediaKeyCode::LowerVolume)),
        57439 => Some(KeyCode::Media(MediaKeyCode::RaiseVolume)),
        57440 => Some(KeyCode::Media(MediaKeyCode::MuteVolume)),
        57441 => Some(KeyCode::Modifier(ModifierKeyCode::LeftShift)),
        57442 => Some(KeyCode::Modifier(ModifierKeyCode::LeftControl)),
        57443 => Some(KeyCode::Modifier(ModifierKeyCode::LeftAlt)),
        57444 => Some(KeyCode::Modifier(ModifierKeyCode::LeftSuper)),
        57445 => Some(KeyCode::Modifier(ModifierKeyCode::LeftHyper)),
        57446 => Some(KeyCode::Modifier(ModifierKeyCode::LeftMeta)),
        57447 => Some(KeyCode::Modifier(ModifierKeyCode::RightShift)),
        57448 => Some(KeyCode::Modifier(ModifierKeyCode::RightControl)),
        57449 => Some(KeyCode::Modifier(ModifierKeyCode::RightAlt)),
        57450 => Some(KeyCode::Modifier(ModifierKeyCode::RightSuper)),
        57451 => Some(KeyCode::Modifier(ModifierKeyCode::RightHyper)),
        57452 => Some(KeyCode::Modifier(ModifierKeyCode::RightMeta)),
        57453 => Some(KeyCode::Modifier(ModifierKeyCode::IsoLevel3Shift)),
        57454 => Some(KeyCode::Modifier(ModifierKeyCode::IsoLevel5Shift)),
        value => char::from_u32(value).map(KeyCode::Char),
    }
}

// Kitty's Caps Lock and Num Lock modifier bits are dropped because agent and
// shell panes do not need lock-state fidelity.
fn key_modifiers_from_u8(modifier: u8) -> KeyModifiers {
    modifiers_from_bits(modifier)
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyModifiers, ModifierKeyCode};

    use super::*;
    use crossterm::event::KeyEvent;
    use shepr_term::KittyKeyboardFlags;
    use shepr_term::key::{
        KeyChord, KeyEncodeModes, KeyEncoding, KeyboardProtocol, encode_terminal_key,
    };

    fn kitty_protocol(flags: u16) -> KeyboardProtocol {
        KeyboardProtocol::from_flags(KittyKeyboardFlags::from_bits_retain(flags))
    }

    fn encode_key(key: impl Into<TerminalKey>, protocol: KeyboardProtocol) -> Vec<u8> {
        let modes = KeyEncodeModes {
            kitty_flags: protocol.kitty_flags(),
            ..KeyEncodeModes::default()
        };
        let KeyEncoding::Bytes(bytes) = encode_terminal_key(key.into(), modes) else {
            panic!("expected an encoded key");
        };
        bytes
    }

    fn assert_terminal_key_eq(
        actual: &TerminalKey,
        code: KeyCode,
        modifiers: KeyModifiers,
        kind: crossterm::event::KeyEventKind,
        shifted_codepoint: Option<char>,
    ) {
        assert_eq!(actual.code, code);
        assert_eq!(actual.modifiers, modifiers);
        assert_eq!(actual.kind, kind);
        assert_eq!(actual.shifted_codepoint, shifted_codepoint);
    }

    fn decode_hex(hex: &str) -> Vec<u8> {
        let hex = hex.trim();
        assert_eq!(hex.len() % 2, 0, "hex string must have even length");
        (0..hex.len())
            .step_by(2)
            .map(|idx| u8::from_str_radix(&hex[idx..idx + 2], 16).expect("test precondition"))
            .collect()
    }

    fn parse_fixture_key_code(value: &str) -> KeyCode {
        match value {
            "enter" => KeyCode::Enter,
            "tab" => KeyCode::Tab,
            "backspace" => KeyCode::Backspace,
            "esc" => KeyCode::Esc,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "insert" => KeyCode::Insert,
            "delete" => KeyCode::Delete,
            value if value.starts_with("char:") => KeyCode::Char(
                value
                    .trim_start_matches("char:")
                    .chars()
                    .next()
                    .expect("test precondition"),
            ),
            other => panic!("unsupported fixture key code: {other}"),
        }
    }

    fn parse_fixture_modifiers(value: &str) -> KeyModifiers {
        if value == "-" || value.is_empty() {
            return KeyModifiers::empty();
        }

        let mut modifiers = KeyModifiers::empty();
        for part in value.split('+') {
            match part {
                "shift" => modifiers |= KeyModifiers::SHIFT,
                "alt" => modifiers |= KeyModifiers::ALT,
                "control" => modifiers |= KeyModifiers::CONTROL,
                "super" => modifiers |= KeyModifiers::SUPER,
                "hyper" => modifiers |= KeyModifiers::HYPER,
                "meta" => modifiers |= KeyModifiers::META,
                other => panic!("unsupported fixture modifier: {other}"),
            }
        }
        modifiers
    }

    fn parse_fixture_kind(value: &str) -> crossterm::event::KeyEventKind {
        match value {
            "press" => crossterm::event::KeyEventKind::Press,
            "repeat" => crossterm::event::KeyEventKind::Repeat,
            "release" => crossterm::event::KeyEventKind::Release,
            other => panic!("unsupported fixture kind: {other}"),
        }
    }

    #[test]
    fn parse_legacy_f_keys() {
        let cases = [
            ("\x1bOP", KeyCode::F(1)),
            ("\x1b[11~", KeyCode::F(1)),
            ("\x1bOQ", KeyCode::F(2)),
            ("\x1b[12~", KeyCode::F(2)),
            ("\x1bOR", KeyCode::F(3)),
            ("\x1b[13~", KeyCode::F(3)),
            ("\x1bOS", KeyCode::F(4)),
            ("\x1b[14~", KeyCode::F(4)),
        ];

        for (sequence, code) in cases {
            assert_terminal_key_eq(
                &parse_terminal_key_sequence(sequence).expect("f key should parse"),
                code,
                KeyModifiers::empty(),
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }

        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[15~").expect("f5 should parse"),
            KeyCode::F(5),
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_eq!(parse_terminal_key_sequence("\x1b[10~"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[16~"), None);
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[1~").expect("home should parse"),
            KeyCode::Home,
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[4~").expect("end should parse"),
            KeyCode::End,
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[5~").expect("pageup should parse"),
            KeyCode::PageUp,
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[6~").expect("pagedown should parse"),
            KeyCode::PageDown,
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Press,
            None,
        );
    }

    #[test]
    fn parse_legacy_application_keypad_sequences() {
        let cases = [
            ("\x1bOp", KeyCode::Char('0')),
            ("\x1bOq", KeyCode::Char('1')),
            ("\x1bOr", KeyCode::Char('2')),
            ("\x1bOs", KeyCode::Char('3')),
            ("\x1bOt", KeyCode::Char('4')),
            ("\x1bOu", KeyCode::Char('5')),
            ("\x1bOv", KeyCode::Char('6')),
            ("\x1bOw", KeyCode::Char('7')),
            ("\x1bOx", KeyCode::Char('8')),
            ("\x1bOy", KeyCode::Char('9')),
            ("\x1bOn", KeyCode::Char('.')),
            ("\x1bOl", KeyCode::Char(',')),
            ("\x1bOm", KeyCode::Char('-')),
            ("\x1bOk", KeyCode::Char('+')),
            ("\x1bOj", KeyCode::Char('*')),
            ("\x1bOo", KeyCode::Char('/')),
            ("\x1bOM", KeyCode::Enter),
        ];

        for (sequence, code) in cases {
            assert_terminal_key_eq(
                &parse_terminal_key_sequence(sequence).expect("keypad sequence should parse"),
                code,
                KeyModifiers::empty(),
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }
    }

    #[test]
    fn parse_legacy_alt_shift_letter_preserves_shift() {
        let key = parse_terminal_key_sequence("\x1bA").expect("alt-shift letter should parse");
        assert_terminal_key_eq(
            &key,
            KeyCode::Char('A'),
            KeyModifiers::ALT | KeyModifiers::SHIFT,
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_eq!(encode_key(key, KeyboardProtocol::legacy()), b"\x1bA");
    }

    #[test]
    fn parse_legacy_alt_control_letter_composes_modifiers() {
        let key = parse_terminal_key_sequence("\x1b\x06")
            .expect("ctrl-alt-f legacy sequence should parse");
        assert_terminal_key_eq(
            &key,
            KeyCode::Char('f'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_eq!(encode_key(key, KeyboardProtocol::legacy()), b"\x1b\x06");
    }

    #[test]
    fn unknown_legacy_ss3_sequence_remains_unsupported() {
        assert!(parse_terminal_key_sequence("\x1bOz").is_none());
    }

    #[test]
    fn parse_modified_f_keys() {
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[1;2P").expect("shift+f1 should parse"),
            KeyCode::F(1),
            KeyModifiers::SHIFT,
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[1;3S").expect("alt+f4 should parse"),
            KeyCode::F(4),
            KeyModifiers::ALT,
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[1;4S").expect("shift+alt+f4 should parse"),
            KeyCode::F(4),
            KeyModifiers::SHIFT | KeyModifiers::ALT,
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_terminal_key_eq(
            &parse_terminal_key_sequence("\x1b[15;2~").expect("shift+f5 should parse"),
            KeyCode::F(5),
            KeyModifiers::SHIFT,
            crossterm::event::KeyEventKind::Press,
            None,
        );
    }

    #[test]
    fn parse_parameterized_csi_tilde_f1_through_f4() {
        // foot and some rxvt-style hosts emit F1-F4 as `CSI <code>;<mods>~`
        // (for example F3 as `\x1b[13;1:1~`), reusing the same code table as the
        // unmodified `\x1b[11~`..`\x1b[14~` forms.
        let cases = [
            ("\x1b[11;2~", KeyCode::F(1), KeyModifiers::SHIFT),
            ("\x1b[12;1~", KeyCode::F(2), KeyModifiers::empty()),
            ("\x1b[13;1:1~", KeyCode::F(3), KeyModifiers::empty()),
            ("\x1b[13;2~", KeyCode::F(3), KeyModifiers::SHIFT),
            ("\x1b[14;3~", KeyCode::F(4), KeyModifiers::ALT),
        ];

        for (sequence, code, modifiers) in cases {
            let parsed = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_terminal_key_eq(
                &parsed,
                code,
                modifiers,
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }
    }

    #[test]
    fn parse_kitty_sequence_preserves_shifted_symbol_pair() {
        let key = parse_terminal_key_sequence("\x1b[49:33;2:1u").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('1'));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
        assert_eq!(key.shifted_codepoint, Some('!'));
        assert_eq!(
            key.canonical_key(),
            KeyChord::new(KeyCode::Char('!'), KeyModifiers::empty()).canonical()
        );
    }

    #[test]
    fn parse_shift_tab_uses_the_shared_backtab_identity() {
        for sequence in ["\x1b[9;2u", "\x1b[Z"] {
            let key = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_eq!(key.code, KeyCode::BackTab, "{sequence:?}");
            assert!(key.modifiers.is_empty(), "{sequence:?}");
            assert_eq!(
                key.canonical_key(),
                KeyChord::new(KeyCode::BackTab, KeyModifiers::empty()).canonical(),
                "{sequence:?}"
            );
        }
    }

    #[test]
    fn parse_kitty_sequence_preserves_shifted_letter_pair_and_release() {
        let key = parse_terminal_key_sequence("\x1b[108:76;2:3u").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('l'));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Release);
        assert_eq!(key.shifted_codepoint, Some('L'));
    }

    #[test]
    fn parse_kitty_sequence_recovers_omitted_shift_modifier() {
        for (sequence, kind) in [
            ("\x1b[114:82;1u", crossterm::event::KeyEventKind::Press),
            ("\x1b[114:82;1:2u", crossterm::event::KeyEventKind::Repeat),
            ("\x1b[114:82;1:3u", crossterm::event::KeyEventKind::Release),
        ] {
            let key = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_eq!(key.code, KeyCode::Char('r'));
            assert_eq!(key.modifiers, KeyModifiers::SHIFT);
            assert_eq!(key.kind, kind);
            assert_eq!(key.shifted_codepoint, Some('R'));
        }
    }

    #[test]
    fn parse_kitty_sequence_does_not_infer_shift_without_distinct_shifted_alternate() {
        for sequence in ["\x1b[114;1u", "\x1b[114:114;1u", "\x1b[114::113;1u"] {
            let key = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_eq!(key.code, KeyCode::Char('r'));
            assert_eq!(key.modifiers, KeyModifiers::empty());
        }
    }

    #[test]
    fn parse_kitty_sequence_preserves_non_us_shift_pairs() {
        for (sequence, base, shifted) in [
            ("\x1b[50:34;2:1u", '2', '"'),
            ("\x1b[38:49;2:1u", '&', '1'),
            ("\x1b[305:73;2:1u", 'ı', 'I'),
            ("\x1b[287:286;2:1u", 'ğ', 'Ğ'),
        ] {
            let key = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_eq!(key.code, KeyCode::Char(base));
            assert_eq!(key.modifiers, KeyModifiers::SHIFT);
            assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
            assert_eq!(key.shifted_codepoint, Some(shifted));
        }
    }

    #[test]
    fn parse_kitty_sequence_with_associated_emoji_text() {
        let key = parse_terminal_key_sequence("\x1b[128512;1;128512u").expect("test precondition");
        assert_terminal_key_eq(
            &key,
            KeyCode::Char('\u{1F600}'),
            KeyModifiers::empty(),
            crossterm::event::KeyEventKind::Press,
            None,
        );
        assert_eq!(key.generated_text.as_deref(), Some("\u{1F600}"));
    }

    #[test]
    fn parse_kitty_sequence_with_multicodepoint_ime_text() {
        let key = parse_terminal_key_sequence("\x1b[32;;20320:22909u").expect("test precondition");

        assert_eq!(key.code, KeyCode::Char(' '));
        assert_eq!(key.modifiers, KeyModifiers::empty());
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
        assert_eq!(key.generated_text.as_deref(), Some("你好"));
    }

    #[test]
    fn parse_wezterm_control_associated_text_keeps_report_all_key_events() {
        for (sequence, expected_code, expected_kind) in [
            (
                "\x1b[13;1;13u",
                KeyCode::Enter,
                crossterm::event::KeyEventKind::Press,
            ),
            (
                "\x1b[13;1:3u",
                KeyCode::Enter,
                crossterm::event::KeyEventKind::Release,
            ),
            (
                "\x1b[127::8;1;8u",
                KeyCode::Backspace,
                crossterm::event::KeyEventKind::Press,
            ),
            (
                "\x1b[127::8;1:3u",
                KeyCode::Backspace,
                crossterm::event::KeyEventKind::Release,
            ),
            (
                "\x1b[27;1;27u",
                KeyCode::Esc,
                crossterm::event::KeyEventKind::Press,
            ),
            (
                "\x1b[9;1;9u",
                KeyCode::Tab,
                crossterm::event::KeyEventKind::Press,
            ),
        ] {
            let key = parse_terminal_key_sequence(sequence).expect("captured key should parse");
            assert_eq!(key.code, expected_code);
            assert_eq!(key.modifiers, KeyModifiers::empty());
            assert_eq!(key.kind, expected_kind);
            assert_eq!(key.generated_text, None);
        }
    }

    #[test]
    fn reject_malformed_kitty_associated_text() {
        assert_eq!(parse_terminal_key_sequence("\x1b[32;;1114112u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[32;;20320:bad:u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[32;;27u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[32;;133u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[13;1;8u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[127::8;1;13u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[13;1;13:10u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[9;1;27u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[27;1;9u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[9;1;9:97u"), None);
        assert_eq!(parse_terminal_key_sequence("\x1b[27;1;27:27u"), None);
    }

    #[test]
    fn parse_kitty_alt_backspace_sequence() {
        let key = parse_terminal_key_sequence("\x1b[127;3u").expect("test precondition");
        assert_eq!(key.code, KeyCode::Backspace);
        assert_eq!(key.modifiers, KeyModifiers::ALT);
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
        assert_eq!(key.shifted_codepoint, None);
    }

    #[test]
    fn parse_modify_other_keys_sequence() {
        let key = parse_terminal_key_sequence("\x1b[27;6;108~").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('l'));
        assert_eq!(key.modifiers, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
        assert_eq!(key.shifted_codepoint, None);
    }

    #[test]
    fn parse_legacy_uppercase_letter_as_shifted_char() {
        let key = parse_terminal_key_sequence("L").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('L'));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
    }

    #[test]
    fn parse_legacy_up_arrow_sequence() {
        let key = parse_terminal_key_sequence("\x1b[A").expect("test precondition");
        assert_eq!(key.code, KeyCode::Up);
        assert_eq!(key.modifiers, KeyModifiers::empty());
    }

    #[test]
    fn parse_legacy_alt_backspace_sequence() {
        let key = parse_terminal_key_sequence("\x1b\x7f").expect("test precondition");
        assert_eq!(key.code, KeyCode::Backspace);
        assert_eq!(key.modifiers, KeyModifiers::ALT);
    }

    #[test]
    fn parse_kitty_modifier_sequence() {
        let key = parse_terminal_key_sequence("\x1b[57441;2:1u").expect("test precondition");
        assert_eq!(key.code, KeyCode::Modifier(ModifierKeyCode::LeftShift));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
    }

    #[test]
    fn kitty_modifiers_match_across_finals() {
        for (alias, number, suffix) in [("57419", "1", "A"), ("57426", "3", "~")] {
            for field in [
                "",
                "256",
                "258:2",
                "4294967295:3",
                "0",
                "4294967296",
                "1:4",
                "+1",
            ] {
                let kitty = parse_terminal_key_sequence(&format!("\x1b[{alias};{field}u"));
                let special =
                    parse_terminal_key_sequence(&format!("\x1b[{number};{field}{suffix}"));
                assert_eq!(special, kitty, "{field:?} {suffix}");
                assert_eq!(
                    kitty.is_some(),
                    matches!(field, "" | "256" | "258:2" | "4294967295:3")
                );
            }
        }
    }

    #[test]
    fn kitty_alternates_require_scalars_and_at_most_three_slots() {
        for fields in [
            "97:",
            "97::",
            "97:55296",
            "97:1114112",
            "97:+65",
            "97::bad",
            "97::55296",
            "97:65:1114112",
            "97:65:98:99",
        ] {
            assert_eq!(
                parse_terminal_key_sequence(&format!("\x1b[{fields}u")),
                None
            );
        }
        let key = parse_terminal_key_sequence("\x1b[97:65:98u").expect("valid alternates");
        assert_eq!(key.shifted_codepoint, Some('A'));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);
    }

    #[test]
    fn parse_kitty_modifier_field_keeps_only_defined_bits() {
        // 1 + (256 | 1): an undefined high bit plus shift.
        let key = parse_terminal_key_sequence("\x1b[97;258u").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('a'));
        assert_eq!(key.modifiers, KeyModifiers::SHIFT);

        let key = parse_terminal_key_sequence("\x1b[97;256u").expect("test precondition");

        assert_eq!(key.code, KeyCode::Char('a'));
        assert_eq!(
            key.modifiers,
            KeyModifiers::SHIFT
                | KeyModifiers::ALT
                | KeyModifiers::CONTROL
                | KeyModifiers::SUPER
                | KeyModifiers::HYPER
                | KeyModifiers::META
        );
    }

    #[test]
    fn parse_ghostty_enhanced_up_arrow_press_sequence() {
        let key = parse_terminal_key_sequence("\x1b[1;1:1A").expect("test precondition");
        assert_eq!(key.code, KeyCode::Up);
        assert_eq!(key.modifiers, KeyModifiers::empty());
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
    }

    #[test]
    fn parse_ghostty_enhanced_up_arrow_release_sequence() {
        let key = parse_terminal_key_sequence("\x1b[1;1:3A").expect("test precondition");
        assert_eq!(key.code, KeyCode::Up);
        assert_eq!(key.modifiers, KeyModifiers::empty());
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Release);
    }

    #[test]
    fn parse_ghostty_enhanced_pageup_press_sequence() {
        let key = parse_terminal_key_sequence("\x1b[5;1:1~").expect("test precondition");
        assert_eq!(key.code, KeyCode::PageUp);
        assert_eq!(key.modifiers, KeyModifiers::empty());
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
    }

    #[test]
    fn parse_ghostty_enhanced_pagedown_release_sequence() {
        let key = parse_terminal_key_sequence("\x1b[6;1:3~").expect("test precondition");
        assert_eq!(key.code, KeyCode::PageDown);
        assert_eq!(key.modifiers, KeyModifiers::empty());
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Release);
    }

    #[test]
    fn parse_ghostty_enhanced_delete_repeat_sequence() {
        let key = parse_terminal_key_sequence("\x1b[3;1:2~").expect("test precondition");
        assert_eq!(key.code, KeyCode::Delete);
        assert_eq!(key.modifiers, KeyModifiers::empty());
        assert_eq!(key.kind, crossterm::event::KeyEventKind::Repeat);
    }

    #[test]
    fn parse_xterm_alt_up_arrow_sequence() {
        let key = parse_terminal_key_sequence("\x1b[1;3A").expect("test precondition");
        assert_eq!(key.code, KeyCode::Up);
        assert_eq!(key.modifiers, KeyModifiers::ALT);
    }

    #[test]
    fn parse_xterm_alt_down_arrow_sequence() {
        let key = parse_terminal_key_sequence("\x1b[1;3B").expect("test precondition");
        assert_eq!(key.code, KeyCode::Down);
        assert_eq!(key.modifiers, KeyModifiers::ALT);
    }

    #[test]
    fn parse_xterm_special_sequences_with_associated_text() {
        for (sequence, expected_code) in [
            ("\x1b[1;1;63233B", KeyCode::Down),
            ("\x1b[5;1;63276~", KeyCode::PageUp),
        ] {
            let key = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_eq!(key.code, expected_code);
            assert_eq!(key.modifiers, KeyModifiers::empty());
            assert_eq!(key.kind, crossterm::event::KeyEventKind::Press);
            assert_eq!(key.generated_text, None);
        }

        assert_eq!(parse_terminal_key_sequence("\x1b[1;1;63233;63234B"), None);
    }

    #[test]
    fn parse_kitty_functional_up_arrow_sequence() {
        let key = parse_terminal_key_sequence("\x1b[57419;1u").expect("test precondition");
        assert_eq!(key.code, KeyCode::Up);
        assert_eq!(key.modifiers, KeyModifiers::empty());
    }

    #[test]
    fn parse_legacy_ctrl_b_sequence() {
        let key = parse_terminal_key_sequence("\x02").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('b'));
        assert_eq!(key.modifiers, KeyModifiers::CONTROL);
    }

    #[test]
    fn parse_legacy_ctrl_c_sequence() {
        let key = parse_terminal_key_sequence("\x03").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('c'));
        assert_eq!(key.modifiers, KeyModifiers::CONTROL);
    }

    #[test]
    fn parse_legacy_lf_sequence_as_ctrl_j() {
        let key = parse_terminal_key_sequence("\n").expect("test precondition");
        assert_eq!(key.code, KeyCode::Char('j'));
        assert_eq!(key.modifiers, KeyModifiers::CONTROL);
    }

    #[test]
    fn legacy_lf_roundtrips_as_lf() {
        let key = parse_terminal_key_sequence("\n").expect("test precondition");
        assert_eq!(encode_key(key, KeyboardProtocol::legacy()), b"\n");
    }

    #[test]
    fn legacy_ctrl_byte_matrix_is_covered() {
        for (byte, expected) in [
            (b'\x01', 'a'),
            (b'\x02', 'b'),
            (b'\x03', 'c'),
            (b'\x1a', 'z'),
        ] {
            let key = parse_terminal_key_sequence(
                std::str::from_utf8(&[byte]).expect("test precondition"),
            )
            .expect("test precondition");
            assert_terminal_key_eq(
                &key,
                KeyCode::Char(expected),
                KeyModifiers::CONTROL,
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }

        for (byte, expected) in [
            (b'\x1c', '\\'),
            (b'\x1d', ']'),
            (b'\x1e', '^'),
            (b'\x1f', '_'),
        ] {
            let key = parse_terminal_key_sequence(
                std::str::from_utf8(&[byte]).expect("test precondition"),
            )
            .expect("test precondition");
            assert_terminal_key_eq(
                &key,
                KeyCode::Char(expected),
                KeyModifiers::CONTROL,
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }
    }

    #[test]
    fn kitty_functional_key_matrix_is_covered() {
        let cases = [
            ("\x1b[57399;1u", KeyCode::Char('0')),
            ("\x1b[57400;1u", KeyCode::Char('1')),
            ("\x1b[57401;1u", KeyCode::Char('2')),
            ("\x1b[57402;1u", KeyCode::Char('3')),
            ("\x1b[57403;1u", KeyCode::Char('4')),
            ("\x1b[57404;1u", KeyCode::Char('5')),
            ("\x1b[57405;1u", KeyCode::Char('6')),
            ("\x1b[57406;1u", KeyCode::Char('7')),
            ("\x1b[57407;1u", KeyCode::Char('8')),
            ("\x1b[57408;1u", KeyCode::Char('9')),
            ("\x1b[57409;1u", KeyCode::Char('.')),
            ("\x1b[57410;1u", KeyCode::Char('/')),
            ("\x1b[57411;1u", KeyCode::Char('*')),
            ("\x1b[57412;1u", KeyCode::Char('-')),
            ("\x1b[57413;1u", KeyCode::Char('+')),
            ("\x1b[57414;1u", KeyCode::Enter),
            ("\x1b[57415;1u", KeyCode::Char('=')),
            ("\x1b[57416;1u", KeyCode::Char(',')),
            ("\x1b[57417;1u", KeyCode::Left),
            ("\x1b[57418;1u", KeyCode::Right),
            ("\x1b[57419;1u", KeyCode::Up),
            ("\x1b[57420;1u", KeyCode::Down),
            ("\x1b[57421;1u", KeyCode::PageUp),
            ("\x1b[57422;1u", KeyCode::PageDown),
            ("\x1b[57423;1u", KeyCode::Home),
            ("\x1b[57424;1u", KeyCode::End),
            ("\x1b[57425;1u", KeyCode::Insert),
            ("\x1b[57426;1u", KeyCode::Delete),
        ];

        for (sequence, code) in cases {
            let parsed = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_terminal_key_eq(
                &parsed,
                code,
                KeyModifiers::empty(),
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }
    }

    #[test]
    fn kitty_f1_through_f12_codepoints_are_recognized() {
        let cases = [
            ("\x1b[57364;1u", KeyCode::F(1)),
            ("\x1b[57365;1u", KeyCode::F(2)),
            ("\x1b[57366;1u", KeyCode::F(3)),
            ("\x1b[57367;1u", KeyCode::F(4)),
            ("\x1b[57368;1u", KeyCode::F(5)),
            ("\x1b[57375;1u", KeyCode::F(12)),
            ("\x1b[57376;1u", KeyCode::F(13)),
        ];

        for (sequence, code) in cases {
            let parsed = parse_terminal_key_sequence(sequence).expect("test precondition");
            assert_terminal_key_eq(
                &parsed,
                code,
                KeyModifiers::empty(),
                crossterm::event::KeyEventKind::Press,
                None,
            );
        }
    }

    fn assert_fixture_corpus_parses(corpus: &str) {
        for line in corpus.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            let mut columns: Vec<_> = line.split('\t').collect();
            if columns.len() == 5 {
                columns.push("");
            }

            let (family, bytes_hex, code, modifiers, kind, shifted) = match columns.len() {
                6 => {
                    if columns[1].chars().all(|ch| ch.is_ascii_hexdigit()) {
                        (
                            columns[0], columns[1], columns[2], columns[3], columns[4], columns[5],
                        )
                    } else {
                        (
                            columns[0], columns[2], columns[3], columns[4], columns[5], "",
                        )
                    }
                }
                7 => (
                    columns[0], columns[2], columns[3], columns[4], columns[5], columns[6],
                ),
                _ => panic!("fixture row must have 6 or 7 columns: {line}"),
            };

            assert!(
                bytes_hex.chars().all(|ch| ch.is_ascii_hexdigit()),
                "non-hex fixture bytes for {family}: {bytes_hex}"
            );
            let bytes = decode_hex(bytes_hex);
            let text = std::str::from_utf8(&bytes).expect("test precondition");
            let parsed = parse_terminal_key_sequence(text)
                .unwrap_or_else(|| panic!("fixture failed to parse: {family}"));

            assert_terminal_key_eq(
                &parsed,
                parse_fixture_key_code(code),
                parse_fixture_modifiers(modifiers),
                parse_fixture_kind(kind),
                if shifted.is_empty() {
                    None
                } else {
                    Some(
                        char::from_u32(shifted.parse::<u32>().expect("test precondition"))
                            .expect("test precondition"),
                    )
                },
            );
        }
    }

    fn read_fixture(name: &str) -> String {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()))
    }

    #[test]
    fn keyboard_protocol_corpus_fixture_parses() {
        assert_fixture_corpus_parses(&read_fixture("keyboard_protocol_corpus.tsv"));
    }

    #[test]
    fn linux_terminal_variants_fixture_parses() {
        assert_fixture_corpus_parses(&read_fixture("linux_terminal_variants.tsv"));
    }

    #[test]
    fn report_all_keys_encodes_committed_text_as_csi_u() {
        let committed = |text: &str| {
            parse_terminal_key_sequence(text)
                .expect("test precondition")
                .with_text_commit()
        };
        let lower = committed("a");
        let upper = committed("A");
        assert_eq!(lower.generated_text.as_deref(), Some("a"));
        assert_eq!(upper.generated_text.as_deref(), Some("A"));

        for (key, flags, expected) in [
            (&lower, 8, b"\x1b[97;1u".as_slice()),
            (&lower, 9, b"\x1b[97;1u".as_slice()),
            (&lower, 24, b"\x1b[97;1;97u".as_slice()),
            (&lower, 11, b"\x1b[97;1:1u".as_slice()),
            (&upper, 24, b"\x1b[97;2;65u".as_slice()),
            (&upper, 28, b"\x1b[97:65;2;65u".as_slice()),
            (&upper, 31, b"\x1b[97:65;2:1;65u".as_slice()),
        ] {
            assert_eq!(
                encode_key(key.clone(), kitty_protocol(flags)),
                expected,
                "flags={flags} key={key:?}"
            );
        }

        // Without REPORT_ALL_KEYS committed text stays plain text.
        for flags in [1, 3, 7, 17, 23] {
            assert_eq!(
                encode_key(upper.clone(), kitty_protocol(flags)),
                b"A",
                "flags={flags}"
            );
        }
    }

    #[test]
    fn legacy_alt_shift_punctuation_uses_shifted_text() {
        let key = parse_terminal_key_sequence("\x1b[44:60;4u").expect("test precondition");
        assert_eq!(encode_key(key, KeyboardProtocol::legacy()), b"\x1b<");
    }

    #[test]
    fn legacy_modified_special_roundtrip_matrix() {
        let cases = [
            KeyEvent::new(KeyCode::Up, KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Down, KeyModifiers::ALT),
            KeyEvent::new(KeyCode::Right, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::ALT),
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Insert, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Delete, KeyModifiers::ALT),
        ];

        for key in cases {
            let encoded = encode_key(key, KeyboardProtocol::legacy());
            let parsed = parse_terminal_key_sequence(
                std::str::from_utf8(&encoded).expect("test precondition"),
            )
            .expect("test precondition");
            assert_terminal_key_eq(&parsed, key.code, key.modifiers, key.kind, None);
        }
    }

    #[test]
    fn legacy_basic_special_roundtrip_matrix() {
        let cases = [
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Tab, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Backspace, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Left, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Right, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Home, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::End, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Insert, KeyModifiers::empty()),
            KeyEvent::new(KeyCode::Delete, KeyModifiers::empty()),
        ];

        for key in cases {
            let encoded = encode_key(key, KeyboardProtocol::legacy());
            let parsed = parse_terminal_key_sequence(
                std::str::from_utf8(&encoded).expect("test precondition"),
            )
            .expect("test precondition");
            assert_terminal_key_eq(&parsed, key.code, key.modifiers, key.kind, None);
        }
    }

    #[test]
    fn legacy_super_character_preserves_csi_u_chord() {
        let sequence = "\x1b[99;9u";
        let key = parse_terminal_key_sequence(sequence).expect("Super+C CSI-u key");

        assert_eq!(key.code, KeyCode::Char('c'));
        assert_eq!(key.modifiers, KeyModifiers::SUPER);
        assert_eq!(
            encode_key(key, KeyboardProtocol::legacy()),
            sequence.as_bytes()
        );
    }

    #[test]
    fn kitty_functional_keys_use_legacy_compatible_forms_not_keypad_codes() {
        use crossterm::event::KeyEventKind;

        let cases = [
            (KeyCode::Up, "\x1b[1;1:1A"),
            (KeyCode::Down, "\x1b[1;1:1B"),
            (KeyCode::Right, "\x1b[1;1:1C"),
            (KeyCode::Left, "\x1b[1;1:1D"),
            (KeyCode::Home, "\x1b[1;1:1H"),
            (KeyCode::End, "\x1b[1;1:1F"),
            (KeyCode::Insert, "\x1b[2;1:1~"),
            (KeyCode::Delete, "\x1b[3;1:1~"),
            (KeyCode::PageUp, "\x1b[5;1:1~"),
            (KeyCode::PageDown, "\x1b[6;1:1~"),
            (KeyCode::F(1), "\x1b[1;1:1P"),
            (KeyCode::F(3), "\x1b[13;1:1~"),
            (KeyCode::F(12), "\x1b[24;1:1~"),
        ];
        for (code, expected) in cases {
            let key = TerminalKey::new(code, KeyModifiers::empty());
            let encoded = encode_key(key, kitty_protocol(11));
            assert_eq!(encoded, expected.as_bytes(), "{code:?}");
            let parsed = parse_terminal_key_sequence(expected).expect("test precondition");
            assert_terminal_key_eq(
                &parsed,
                code,
                KeyModifiers::empty(),
                KeyEventKind::Press,
                None,
            );
        }

        let release = TerminalKey::new(KeyCode::Left, KeyModifiers::ALT | KeyModifiers::SHIFT)
            .with_kind(KeyEventKind::Release);
        let encoded = encode_key(release, kitty_protocol(3));
        assert_eq!(encoded, b"\x1b[1;4:3D");
        for keypad_code in 57417..=57426 {
            assert!(!String::from_utf8_lossy(&encoded).contains(&keypad_code.to_string()));
        }
    }

    #[test]
    fn all_shared_functional_forms_roundtrip() {
        assert_eq!(FUNCTIONAL_KEYS.len(), 22);
        for key in FUNCTIONAL_KEYS {
            for sequence in std::iter::once(&key.legacy).chain(key.aliases.iter()) {
                assert_eq!(
                    parse_terminal_key_sequence(sequence)
                        .expect("supported form")
                        .code,
                    key.code
                );
            }
            for modifiers in [
                KeyModifiers::empty(),
                KeyModifiers::ALT,
                KeyModifiers::SHIFT | KeyModifiers::CONTROL,
            ] {
                for protocol in [
                    KeyboardProtocol::legacy(),
                    KeyboardProtocol::from_flags(KittyKeyboardFlags::REPORT_ALL_KEYS),
                ] {
                    let encoded = encode_key(TerminalKey::new(key.code, modifiers), protocol);
                    let parsed = parse_terminal_key_sequence(
                        std::str::from_utf8(&encoded).expect("ASCII form"),
                    )
                    .expect("encoded form parses");
                    assert_eq!(parsed.code, key.code);
                    assert_eq!(parsed.modifiers, modifiers);
                }
            }
            let sequence = format!("\x1b[{};1u", key.kitty_codepoint);
            assert_eq!(
                parse_terminal_key_sequence(&sequence)
                    .expect("kitty alias")
                    .code,
                key.code
            );
        }
    }
}
