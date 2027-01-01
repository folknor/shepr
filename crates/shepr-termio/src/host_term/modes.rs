use shepr_term::{DecMode, KittyKeyboardFlags, ModifyOtherKeysLevel};
use std::io::{self, Write};

/// Host mouse modes cleared on exit, in this order: SGR, SGR pixels, urxvt,
/// UTF-8, any motion, button motion, press and release, X10. This is a host
/// list, not the emulator's: urxvt (1015) is cleared for legacy hosts although
/// the pane core does not model it.
const HOST_MOUSE_REPORTING_DISABLE_MODES: &[u16] = &[
    DecMode::MouseSgr.number(),
    DecMode::MouseSgrPixels.number(),
    1015,
    DecMode::MouseUtf8.number(),
    DecMode::MouseAnyMotion.number(),
    DecMode::MouseButtonMotion.number(),
    DecMode::MousePressRelease.number(),
    DecMode::X10Mouse.number(),
];

pub const HOST_KEYBOARD_QUERY_SEQUENCE: &[u8] = shepr_term::seq::HOST_KEYBOARD_QUERY_SEQUENCE;
pub const HOST_CELL_SIZE_QUERY_SEQUENCE: &[u8] = shepr_term::seq::HOST_CELL_SIZE_QUERY_SEQUENCE;
pub const HOST_MODIFY_OTHER_KEYS_RESET_SEQUENCE: &[u8] = ModifyOtherKeysLevel::Off.set_sequence();
pub const HOST_KITTY_KEYBOARD_POP_SEQUENCE: &[u8] =
    shepr_term::seq::HOST_KITTY_KEYBOARD_POP_SEQUENCE;
pub const HOST_CURSOR_SHAPE_DEFAULT_SEQUENCE: &[u8] =
    shepr_term::seq::HOST_CURSOR_SHAPE_DEFAULT_SEQUENCE;
pub const HOST_MOUSE_SGR_PIXELS_ENABLE_SEQUENCE: shepr_term::seq::DecModeSequence =
    shepr_term::seq::HOST_MOUSE_SGR_PIXELS_ENABLE_SEQUENCE;
pub const HOST_WINDOW_TITLE_PUSH_SEQUENCE: &[u8] = shepr_term::seq::HOST_WINDOW_TITLE_PUSH_SEQUENCE;
pub const HOST_WINDOW_TITLE_POP_SEQUENCE: &[u8] = shepr_term::seq::HOST_WINDOW_TITLE_POP_SEQUENCE;

pub fn clear_host_mouse_reporting<W: Write>(writer: &mut W) -> io::Result<()> {
    for mode in HOST_MOUSE_REPORTING_DISABLE_MODES {
        write!(writer, "\x1b[?{mode}l")?;
    }
    writer.flush()
}

pub fn enable_host_sgr_pixel_mouse_reporting<W: Write>(writer: &mut W) -> io::Result<()> {
    writer.write_all(HOST_MOUSE_SGR_PIXELS_ENABLE_SEQUENCE.as_bytes())?;
    writer.flush()
}

/// Resets the host's modifyOtherKeys mode.
pub fn restore_host_modify_other_keys<W: Write>(writer: &mut W) -> io::Result<()> {
    writer
        .write_all(HOST_MODIFY_OTHER_KEYS_RESET_SEQUENCE)
        .and_then(|()| writer.flush())
}

/// Pops the kitty keyboard entry the client pushed onto the host's stack.
pub fn restore_host_kitty_keyboard_entry<W: Write>(writer: &mut W) -> io::Result<()> {
    writer
        .write_all(HOST_KITTY_KEYBOARD_POP_SEQUENCE)
        .and_then(|()| writer.flush())
}

/// The modifyOtherKeys mode the host terminal wants, from `TMUX`,
/// `TERM_PROGRAM` and `WEZTERM_PANE` read under the environment policy.
///
/// # Errors
///
/// Raw and presence values have no content-based refusals. Padded and
/// non-UTF-8 `TERM_PROGRAM` values do not match the name shepr recognizes and
/// cannot fail setup.
pub fn host_modify_other_keys_mode()
-> Result<Option<ModifyOtherKeysLevel>, shepr_core::env::EnvError> {
    use shepr_core::env::{EnvVar, read_os, read_present};
    use std::os::unix::ffi::OsStrExt;

    let term_program = read_os(EnvVar::TermProgram)?;
    let (level, reason) = host_modify_other_keys_mode_for_env(
        read_present(EnvVar::Tmux)?,
        term_program.as_deref().map(OsStrExt::as_bytes),
        read_present(EnvVar::WeztermPane)?,
    );
    tracing::debug!(reason, ?level, "resolved host modifyOtherKeys mode");
    Ok(level)
}

fn host_modify_other_keys_mode_for_env(
    in_tmux: bool,
    term_program: Option<&[u8]>,
    wezterm_pane: bool,
) -> (Option<ModifyOtherKeysLevel>, &'static str) {
    if in_tmux {
        (Some(ModifyOtherKeysLevel::All), "TMUX")
    } else if wezterm_pane {
        (
            Some(ModifyOtherKeysLevel::ExceptWellDefined),
            "WEZTERM_PANE",
        )
    } else if term_program.is_some_and(|program| program.eq_ignore_ascii_case(b"wezterm")) {
        (
            Some(ModifyOtherKeysLevel::ExceptWellDefined),
            "TERM_PROGRAM",
        )
    } else {
        (None, "no match")
    }
}

pub fn ime_compatible_keyboard_enhancement_flags() -> KittyKeyboardFlags {
    KittyKeyboardFlags::DISAMBIGUATE
        | KittyKeyboardFlags::REPORT_EVENT_TYPES
        | KittyKeyboardFlags::REPORT_ALTERNATE_KEYS
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardModes {
    kitty_flags: KittyKeyboardFlags,
    modify_other_keys_level: ModifyOtherKeysLevel,
}

impl KeyboardModes {
    pub fn has_kitty_keyboard_entry(self) -> bool {
        !self.kitty_flags.is_empty()
    }

    pub fn modify_other_keys_active(self) -> bool {
        self.modify_other_keys_level != ModifyOtherKeysLevel::Off
    }
}

#[derive(Clone, Copy)]
pub enum HostKeyboardUpdate {
    EnhancementFlags(KittyKeyboardFlags),
    ModifyOtherKeys(ModifyOtherKeysLevel),
    ReportAll(bool),
}

#[derive(Debug, Default, PartialEq, Eq)]
enum PendingWrite {
    #[default]
    None,
    CancelPrefix,
    Flush,
}

/// The host writer is a direct file descriptor. A CSI changes ownership only
/// when its final byte is accepted. Publish each such change before another
/// fallible operation, including flush. This tracks accepted bytes, with no
/// claim that the terminal received or understood them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HostKeyboardState {
    written: KeyboardModes,
    flushed: KeyboardModes,
    pending: PendingWrite,
}

impl HostKeyboardState {
    pub fn reports_all_keys(&self) -> bool {
        // A completed pop invalidates the old input mode even when the
        // replacement push is still blocked.
        self.pending != PendingWrite::Flush
            && self.written.kitty_flags == self.flushed.kitty_flags
            && self
                .flushed
                .kitty_flags
                .contains(KittyKeyboardFlags::REPORT_ALL_KEYS)
    }

    /// Publish the restore obligation after each complete sequence. On
    /// error, keep this state and apply the latest request on retry.
    pub fn apply(
        &mut self,
        writer: &mut impl Write,
        update: HostKeyboardUpdate,
        publish: impl FnMut(KeyboardModes),
    ) -> io::Result<()> {
        let mut next = self.written;
        match update {
            HostKeyboardUpdate::EnhancementFlags(flags) => next.kitty_flags = flags,
            HostKeyboardUpdate::ModifyOtherKeys(level) => next.modify_other_keys_level = level,
            HostKeyboardUpdate::ReportAll(enabled) => {
                // A completed pop can leave a gap before the replacement push.
                // Even a reversal must reinstall the base entry in that gap.
                if enabled
                    || self.written.has_kitty_keyboard_entry()
                    || self.flushed.has_kitty_keyboard_entry()
                {
                    next.kitty_flags = ime_compatible_keyboard_enhancement_flags();
                    if enabled {
                        next.kitty_flags.insert(KittyKeyboardFlags::REPORT_ALL_KEYS);
                        next.kitty_flags
                            .insert(KittyKeyboardFlags::REPORT_ASSOCIATED_TEXT);
                    }
                }
            }
        }
        self.transition(writer, next, publish)
    }

    fn transition(
        &mut self,
        writer: &mut impl Write,
        next: KeyboardModes,
        mut publish: impl FnMut(KeyboardModes),
    ) -> io::Result<()> {
        if self.pending == PendingWrite::Flush {
            self.flush(writer)?;
        }
        // Other terminal traffic (including mouse retries) can intervene.
        // Never resume a CSI suffix. CAN cancels even a lone ESC when the
        // request reverses and there would otherwise be no new sequence.
        if self.pending == PendingWrite::CancelPrefix {
            writer.write_all(b"\x18")?;
            self.pending = PendingWrite::None;
        } else if self.written == next {
            return Ok(());
        }
        if self.written.kitty_flags != next.kitty_flags {
            if self.written.has_kitty_keyboard_entry() {
                self.sequence(writer, HOST_KITTY_KEYBOARD_POP_SEQUENCE)?;
                self.written.kitty_flags = KittyKeyboardFlags::NONE;
                publish(self.written);
            }
            if next.has_kitty_keyboard_entry() {
                let push = shepr_term::seq::KittyPush(next.kitty_flags.bits()).to_string();
                self.sequence(writer, push.as_bytes())?;
                self.written.kitty_flags = next.kitty_flags;
                publish(self.written);
            }
        }
        if self.written.modify_other_keys_level != next.modify_other_keys_level {
            self.sequence(writer, next.modify_other_keys_level.set_sequence())?;
            self.written.modify_other_keys_level = next.modify_other_keys_level;
            publish(self.written);
        }
        self.flush(writer)
    }

    fn flush(&mut self, writer: &mut impl Write) -> io::Result<()> {
        self.pending = PendingWrite::Flush;
        writer.flush()?;
        self.pending = PendingWrite::None;
        self.flushed = self.written;
        Ok(())
    }

    fn sequence(&mut self, writer: &mut impl Write, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match writer.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    bytes = &bytes[count..];
                    self.pending = if bytes.is_empty() {
                        PendingWrite::None
                    } else {
                        PendingWrite::CancelPrefix
                    };
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_host_keyboard_protocol(
        writer: &mut impl Write,
        active: &mut HostKeyboardState,
        kitty_flags: KittyKeyboardFlags,
        modify_other_keys_level: ModifyOtherKeysLevel,
    ) -> io::Result<()> {
        active.transition(
            writer,
            KeyboardModes {
                kitty_flags,
                modify_other_keys_level,
            },
            |_| {},
        )
    }

    #[test]
    fn keyboard_enhancement_flags_stay_ime_compatible() {
        let flags = ime_compatible_keyboard_enhancement_flags();
        assert!(flags.contains(KittyKeyboardFlags::DISAMBIGUATE));
        assert!(flags.contains(KittyKeyboardFlags::REPORT_EVENT_TYPES));
        assert!(flags.contains(KittyKeyboardFlags::REPORT_ALTERNATE_KEYS));
        assert!(!flags.contains(KittyKeyboardFlags::REPORT_ALL_KEYS));
    }

    #[test]
    fn host_keyboard_report_all_replaces_the_current_shepr_stack_entry() {
        let mut output = Vec::new();
        let mut active = HostKeyboardState::default();

        active
            .apply(&mut output, HostKeyboardUpdate::ReportAll(true), |_| {})
            .expect("test precondition");
        active
            .apply(&mut output, HostKeyboardUpdate::ReportAll(false), |_| {})
            .expect("test precondition");

        assert_eq!(output, b"\x1b[>31u\x1b[<1u\x1b[>7u");
    }

    #[test]
    fn a_popped_report_all_entry_stops_reporting_and_can_be_reinstated() {
        let mut active = HostKeyboardState::default();
        let mut output = Vec::new();
        active
            .apply(&mut output, HostKeyboardUpdate::ReportAll(true), |_| {})
            .expect("push");
        let mut pop = [0; HOST_KITTY_KEYBOARD_POP_SEQUENCE.len()];
        active
            .apply(
                &mut pop.as_mut_slice(),
                HostKeyboardUpdate::ReportAll(false),
                |_| {},
            )
            .expect_err("no room for the replacement");
        assert_eq!(pop.as_slice(), HOST_KITTY_KEYBOARD_POP_SEQUENCE);
        assert!(!active.reports_all_keys());

        output.clear();
        active
            .apply(&mut output, HostKeyboardUpdate::ReportAll(true), |_| {})
            .expect("reversed request");
        assert_eq!(output, b"\x1b[>31u");
        assert!(active.reports_all_keys());
    }

    #[test]
    fn keyboard_protocol_owns_exactly_one_stack_entry_and_modify_other_keys() {
        let mut output = Vec::new();
        let mut active = HostKeyboardState::default();

        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(3),
            ModifyOtherKeysLevel::Off,
        )
        .expect("test precondition");
        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(15),
            ModifyOtherKeysLevel::All,
        )
        .expect("test precondition");
        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(0),
            ModifyOtherKeysLevel::Off,
        )
        .expect("test precondition");

        assert_eq!(
            output,
            b"\x1b[>3u\x1b[<1u\x1b[>15u\x1b[>4;2m\x1b[<1u\x1b[>4;0m"
        );
        assert_eq!(active, HostKeyboardState::default());
    }

    #[test]
    fn modify_other_keys_works_without_kitty_flags() {
        let mut output = Vec::new();
        let mut active = HostKeyboardState::default();

        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(0),
            ModifyOtherKeysLevel::ExceptWellDefined,
        )
        .expect("test precondition");
        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(0),
            ModifyOtherKeysLevel::All,
        )
        .expect("test precondition");
        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(0),
            ModifyOtherKeysLevel::Off,
        )
        .expect("test precondition");

        assert_eq!(output, b"\x1b[>4;1m\x1b[>4;2m\x1b[>4;0m");
        assert_eq!(active, HostKeyboardState::default());
    }

    #[test]
    fn legacy_keyboard_mode_does_not_pop_the_host_stack() {
        let mut output = Vec::new();
        let mut active = HostKeyboardState::default();

        set_host_keyboard_protocol(
            &mut output,
            &mut active,
            KittyKeyboardFlags::from_bits_retain(0),
            ModifyOtherKeysLevel::Off,
        )
        .expect("test precondition");

        assert!(output.is_empty());
        assert_eq!(active, HostKeyboardState::default());
    }

    #[test]
    fn keyboard_restore_flushes_what_it_writes() {
        let mut output = io::BufWriter::new(Vec::new());
        restore_host_modify_other_keys(&mut output).expect("test precondition");
        assert_eq!(output.buffer(), b"", "nothing is left in the buffer");
        assert_eq!(output.get_ref().as_slice(), b"\x1b[>4;0m");
        restore_host_kitty_keyboard_entry(&mut output).expect("test precondition");
        assert_eq!(output.buffer(), b"", "nothing is left in the buffer");
        assert_eq!(output.get_ref().as_slice(), b"\x1b[>4;0m\x1b[<1u");
    }

    #[test]
    fn modify_other_keys_mode_is_enabled_for_tmux() {
        assert_eq!(
            host_modify_other_keys_mode_for_env(true, Some(&b"WezTerm"[..]), true),
            (Some(ModifyOtherKeysLevel::All), "TMUX")
        );
    }

    #[test]
    fn modify_other_keys_mode_is_enabled_for_wezterm_hosts() {
        assert_eq!(
            host_modify_other_keys_mode_for_env(false, Some(&b"WezTerm"[..]), false),
            (
                Some(ModifyOtherKeysLevel::ExceptWellDefined),
                "TERM_PROGRAM"
            )
        );
        assert_eq!(
            host_modify_other_keys_mode_for_env(false, None, true),
            (
                Some(ModifyOtherKeysLevel::ExceptWellDefined),
                "WEZTERM_PANE"
            )
        );
    }

    #[test]
    fn modify_other_keys_mode_is_not_enabled_for_unknown_hosts() {
        assert_eq!(
            host_modify_other_keys_mode_for_env(false, Some(&b"ghostty"[..]), false),
            (None, "no match")
        );
        assert_eq!(
            host_modify_other_keys_mode_for_env(false, None, false),
            (None, "no match")
        );
    }

    #[test]
    fn unknown_or_malformed_terminal_names_do_not_enable_modify_other_keys() {
        assert_eq!(
            host_modify_other_keys_mode_for_env(false, Some(&b" WezTerm"[..]), false),
            (None, "no match")
        );
        assert_eq!(
            host_modify_other_keys_mode_for_env(false, Some(&b"WezTerm\xff"[..]), false),
            (None, "no match")
        );
    }

    #[test]
    fn clears_all_known_host_mouse_modes() {
        let mut output = Vec::new();
        clear_host_mouse_reporting(&mut output).expect("test precondition");
        let mut expected = Vec::new();
        expected.extend_from_slice(b"\x1b[?1006l\x1b[?1016l\x1b[?1015l\x1b[?1005l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?9l");
        assert_eq!(output, expected);
    }
}
