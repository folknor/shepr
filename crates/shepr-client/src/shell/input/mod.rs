use crate::shell::notices::{NoticeCause, TextRefusal};
use crate::shell::overlays::Overlay;
use crossterm::event::KeyEventKind;
pub(in crate::shell) mod events;
pub(in crate::shell) mod hit_test;
mod mouse;
pub(in crate::shell) mod pointer;
pub(in crate::shell) mod scroll_lanes;
pub(in crate::shell) mod selection;
mod word_bounds;
mod word_selection;

use crate::shell::state::{
    ClientInputContext, ClientShellInput, ClientShellMode, ClientShellRequest, ClientShellState,
};

use crate::shell::input::events::PaneInputBatchAccounting;

use crate::input_wire::WirePaneInput;
use crossterm::event::{KeyCode, KeyModifiers};
use shepr_protocol::ClientPaneInputEvent;
use shepr_termio::input::fixed_keys::{self, FixedKey, KeyBinding, ModifierMatch};
use shepr_termio::input::raw_input::RawInputEvent;

use crate::limits::{
    CLIPBOARD_RESULT_QUEUE_CAPACITY, MODAL_PASTE_CLIPBOARD_TIMEOUT, MOUSE_WHEEL_SCROLL_LINES,
};
use crate::shell::copy::CopyInput;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeCommand {
    Finish,
    Left,
    Down,
    Up,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum ResizeHelpGroup {
    Width,
    Height,
    Finish,
}

const fn resize_binding(
    command: ResizeCommand,
    code: KeyCode,
    help_group: Option<ResizeHelpGroup>,
) -> KeyBinding<ResizeCommand, ResizeHelpGroup> {
    KeyBinding {
        command,
        key: FixedKey::RawCode(code, ModifierMatch::Any),
        help_group,
    }
}

// The mode bar names one key per action; arrows and Enter stay unlisted.
const RESIZE_BINDINGS: &[KeyBinding<ResizeCommand, ResizeHelpGroup>] = &[
    resize_binding(
        ResizeCommand::Finish,
        KeyCode::Esc,
        Some(ResizeHelpGroup::Finish),
    ),
    resize_binding(ResizeCommand::Finish, KeyCode::Enter, None),
    resize_binding(
        ResizeCommand::Left,
        KeyCode::Char('h'),
        Some(ResizeHelpGroup::Width),
    ),
    resize_binding(ResizeCommand::Left, KeyCode::Left, None),
    resize_binding(
        ResizeCommand::Down,
        KeyCode::Char('j'),
        Some(ResizeHelpGroup::Height),
    ),
    resize_binding(ResizeCommand::Down, KeyCode::Down, None),
    resize_binding(
        ResizeCommand::Up,
        KeyCode::Char('k'),
        Some(ResizeHelpGroup::Height),
    ),
    resize_binding(ResizeCommand::Up, KeyCode::Up, None),
    resize_binding(
        ResizeCommand::Right,
        KeyCode::Char('l'),
        Some(ResizeHelpGroup::Width),
    ),
    resize_binding(ResizeCommand::Right, KeyCode::Right, None),
];

pub(in crate::shell) fn resize_help_keys(group: ResizeHelpGroup) -> String {
    fixed_keys::help_keys(RESIZE_BINDINGS, group, "/")
}

// limits-exempt: this fixed tag identifies the local input source in the lease table.
const LOCAL_INPUT_SOURCE: u8 = 0;

fn is_user_input(event: &RawInputEvent) -> bool {
    match event {
        RawInputEvent::Key(key) => key.kind() != KeyEventKind::Release,
        RawInputEvent::Paste(_) | RawInputEvent::PasteStalled | RawInputEvent::PasteTooLarge => {
            true
        }
        RawInputEvent::Mouse(mouse) => mouse.kind != crossterm::event::MouseEventKind::Moved,
        RawInputEvent::OuterFocusGained
        | RawInputEvent::OuterFocusLost
        | RawInputEvent::HostDefaultColor { .. }
        | RawInputEvent::HostPaletteColors { .. }
        | RawInputEvent::HostColorSchemeChanged(_)
        | RawInputEvent::HostCellSizeReport { .. }
        | RawInputEvent::Unsupported => false,
    }
}

fn is_retained_selection_copy_key(key: &shepr_term::key::TerminalKey) -> bool {
    matches!(key.code, KeyCode::Char('c' | 'C'))
        && matches!(key.modifiers, KeyModifiers::CONTROL | KeyModifiers::SUPER)
}

/// Set while a clipboard helper thread is still running, including one abandoned after a
/// timeout, so a hung helper is waited on once rather than once per keypress.
static CLIPBOARD_READ_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

struct ClipboardReadGuard(&'static std::sync::atomic::AtomicBool);

impl Drop for ClipboardReadGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

// The platform reader owns its helper timeout. Keep the slot until it
// exits, even if the caller has already abandoned this paste.
fn read_clipboard_text_bounded() -> Option<String> {
    read_clipboard_text_bounded_with(
        &CLIPBOARD_READ_IN_FLIGHT,
        MODAL_PASTE_CLIPBOARD_TIMEOUT,
        crate::clipboard_forwarding::clipboard_route()?,
        shepr_platform::read_clipboard_text,
    )
}

/// Reads the primary selection for a middle-click paste, bounded the same way
/// as [`read_clipboard_text_bounded`] and sharing its in-flight guard.
pub(in crate::shell) fn read_primary_text_bounded() -> Option<String> {
    read_clipboard_text_bounded_with(
        &CLIPBOARD_READ_IN_FLIGHT,
        MODAL_PASTE_CLIPBOARD_TIMEOUT,
        crate::clipboard_forwarding::clipboard_route()?,
        shepr_platform::read_primary_text,
    )
}

fn read_clipboard_text_bounded_with(
    in_flight: &'static std::sync::atomic::AtomicBool,
    timeout: std::time::Duration,
    route: shepr_platform::ClipboardRoute,
    read: impl FnOnce(shepr_platform::ClipboardRoute) -> Option<String> + Send + 'static,
) -> Option<String> {
    use std::sync::atomic::Ordering;

    if in_flight.swap(true, Ordering::AcqRel) {
        shepr_platform::structured_log!(
            WARN,
            event = clipboard.paste,
            outcome = Busy,
            "an earlier clipboard read is still running; paste skipped"
        );
        return None;
    }
    let guard = ClipboardReadGuard(in_flight);
    let (sender, receiver) = std::sync::mpsc::sync_channel(CLIPBOARD_RESULT_QUEUE_CAPACITY);
    let spawned = std::thread::Builder::new()
        // Linux exposes at most 15 bytes through `pthread_setname_np`.
        .name("clip-read".into())
        .spawn(move || {
            // Release the slot before disconnecting the channel on unwind.
            let reply = sender;
            let slot = guard;
            let text = read(route);
            drop(slot);
            // The receiver is gone only after the wait below timed out, which already
            // logged the skipped paste; the late text is correctly dropped.
            reply.send(text).ok();
        });
    if let Err(error) = spawned {
        shepr_platform::structured_log!(WARN, event = clipboard.paste, outcome = Error, %error, "could not start the clipboard reader; paste skipped");
        return None;
    }
    // The channel's timed wait is the deadline boundary here; this helper does not read or
    // compare a clock, so a separate clock seam would duplicate timeout behavior.
    match receiver.recv_timeout(timeout) {
        Ok(text) => text,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            shepr_platform::structured_log!(
                WARN,
                event = clipboard.paste,
                outcome = Error,
                "clipboard reader exited without a result; paste skipped"
            );
            None
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            shepr_platform::structured_log!(
                WARN,
                event = clipboard.paste,
                outcome = Timeout,
                timeout_ms = timeout.as_millis(),
                "clipboard helper did not answer in time; paste skipped"
            );
            None
        }
    }
}

shepr_config::keybinding_rows! {
    $ define_navigate_actions;
    navigate(variant = $navigate_variant)
    => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum NavigateAction {
            $($navigate_variant,)*
        }
    }
}

fn resolve_navigate_binding(
    keybinds: &shepr_config::Keybinds,
    key: &shepr_term::key::TerminalKey,
) -> Option<NavigateAction> {
    shepr_config::keybinding_rows! {
        $ resolve_navigate;
        navigate(field = $navigate_field, variant = $navigate_variant)
        => {
            $(
                if keybinds.navigate.$navigate_field.matches_direct_key(key) {
                    return Some(NavigateAction::$navigate_variant);
                }
            )*
        }
    }
    None
}

fn is_modal_paste_shortcut(key: &shepr_term::key::TerminalKey) -> bool {
    key.generated_text().is_none_or(str::is_empty)
        && matches!(key.code, KeyCode::Char('v' | 'V'))
        && key.modifiers.difference(KeyModifiers::SHIFT) == KeyModifiers::CONTROL
}

fn host_theme_update(event: &RawInputEvent) -> Option<shepr_protocol::ClientHostThemeUpdate> {
    use shepr_protocol::ClientHostThemeUpdate;

    match event {
        RawInputEvent::HostDefaultColor { kind, color } => {
            Some(ClientHostThemeUpdate::DefaultColor {
                kind: *kind,
                color: *color,
            })
        }
        RawInputEvent::HostPaletteColors { colors } => {
            Some(ClientHostThemeUpdate::PaletteColors(colors.clone()))
        }
        RawInputEvent::HostColorSchemeChanged(appearance) => {
            Some(ClientHostThemeUpdate::Appearance(*appearance))
        }
        _ => None,
    }
}

fn push_host_theme_update(
    outcome: &mut ClientShellInput,
    update: shepr_protocol::ClientHostThemeUpdate,
) {
    if let shepr_protocol::ClientHostThemeUpdate::PaletteColors(colors) = &update
        && let Some(ClientShellRequest::HostTheme(
            shepr_protocol::ClientHostThemeUpdate::PaletteColors(pending),
        )) = outcome.adjacent_request()
        && pending.len() + colors.len() <= shepr_core::limits::PALETTE_COLOR_COUNT
    {
        pending.extend_from_slice(colors);
        return;
    }
    outcome.push_request(ClientShellRequest::HostTheme(update));
}

impl ClientShellState {
    pub(crate) fn host_keyboard_report_all_requested(&self) -> bool {
        self.master_open()
            || matches!(
                self.mode.kind(),
                ClientShellMode::Prefix | ClientShellMode::Navigate
            )
    }

    pub(crate) fn handle_host_input(
        &mut self,
        inputs: Vec<crate::events::ParsedHostInput>,
        now: std::time::Instant,
    ) -> ClientShellInput {
        self.now = now;
        let mut outcome = ClientShellInput::default();
        let mut accounting = PaneInputBatchAccounting::default();
        for input in inputs {
            if let Some(pixels) = input.pixel_mouse {
                let RawInputEvent::Mouse(mut mouse) = input.event else {
                    continue;
                };
                let Some((column, row)) = pixels
                    .geometry
                    .cell_for_event(pixels.x, pixels.y, mouse.kind)
                else {
                    continue;
                };
                let pixels = if matches!(
                    mouse.kind,
                    crossterm::event::MouseEventKind::Drag(_)
                        | crossterm::event::MouseEventKind::Up(_)
                ) {
                    shepr_termio::input::mouse::HostPixels {
                        x: pixels.x.clamp(1, pixels.geometry.width_px()),
                        y: pixels.y.clamp(1, pixels.geometry.height_px()),
                        ..pixels
                    }
                } else {
                    pixels
                };
                mouse.column = column;
                mouse.row = row;
                let previous = self.pointer.host_mouse_pixels.replace(pixels);
                self.handle_raw_event(
                    RawInputEvent::Mouse(mouse),
                    input.keyboard_mode,
                    now,
                    &mut outcome,
                    &mut accounting,
                );
                self.pointer.host_mouse_pixels = previous;
            } else {
                self.handle_raw_event(
                    input.event,
                    input.keyboard_mode,
                    now,
                    &mut outcome,
                    &mut accounting,
                );
            }
        }
        outcome
    }

    fn dismiss_endpoint_error_for_input(
        &mut self,
        event: &RawInputEvent,
        outcome: &mut ClientShellInput,
    ) {
        if is_user_input(event) && self.endpoint_error.dismiss() {
            outcome.repaint = true;
        }
    }

    fn handle_raw_event(
        &mut self,
        event: RawInputEvent,
        mode: shepr_termio::input::HostKeyboardInputMode,
        now: std::time::Instant,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        self.dismiss_endpoint_error_for_input(&event, outcome);
        let for_master = self.master_open()
            || matches!(&event, RawInputEvent::Mouse(mouse) if self.master_owns_gesture(mouse.kind));
        if !for_master && self.handle_machine_badge_event(&event, outcome) {
            return;
        }
        if let Some(update) = host_theme_update(&event) {
            push_host_theme_update(outcome, update);
        }
        match event {
            RawInputEvent::Key(key) => self.route_key(key, mode, outcome, accounting),
            RawInputEvent::Paste(text) => {
                self.route_committed_text(text, ClientPaneInputEvent::Paste, outcome, accounting);
            }
            // No text came with these, so no pane, draft or queue gets any.
            RawInputEvent::PasteStalled => self.refuse_text(TextRefusal::Stalled, outcome),
            RawInputEvent::PasteTooLarge => self.refuse_text(TextRefusal::TooLarge, outcome),
            RawInputEvent::Mouse(mouse) => {
                if for_master {
                    self.master_mouse(mouse, outcome);
                } else {
                    self.handle_mouse_with_accounting(mouse, now, outcome, accounting);
                }
            }
            RawInputEvent::OuterFocusGained => {
                outcome.query_host_appearance = true;
                outcome.repaint = true;
                outcome.full_redraw = true;
                self.report_focus(true, outcome);
            }
            RawInputEvent::OuterFocusLost => {
                // A drag's release may or may not arrive once focus is gone,
                // so the drag stays recorded; a sidebar drag's owed resize and
                // persistence are done now in case it never does.
                self.settle_sidebar_drag_in_place(outcome);
                self.pointer.master_press = None;
                self.pointer.master_gesture = false;
                self.release_input_leases(outcome, accounting);
                self.report_focus(false, outcome);
            }
            RawInputEvent::HostDefaultColor {
                kind: shepr_term::host::DefaultColorKind::Background,
                color,
            } => {
                if self.host_theme.background != Some(color) {
                    self.host_theme.background = Some(color);
                    // The selection highlight follows the background, and so do
                    // the palette and the per-host sidebar colours.
                    self.refresh_host_colors();
                    outcome.repaint = true;
                }
            }
            RawInputEvent::HostDefaultColor {
                kind: shepr_term::host::DefaultColorKind::Foreground,
                color,
            } => {
                if self.host_theme.foreground != Some(color) {
                    self.host_theme.foreground = Some(color);
                    outcome.repaint |= self.refresh_host_colors();
                }
            }
            RawInputEvent::HostPaletteColors { colors } => {
                // The palette and the per-host colours read only the named ANSI
                // slots, so the rest of the 256 replies do not rederive them.
                let mut named_slot_changed = false;
                for (index, color) in colors {
                    let Some(slot) = self.host_theme.palette.get_mut(usize::from(index)) else {
                        continue;
                    };
                    if *slot != Some(color) {
                        *slot = Some(color);
                        named_slot_changed |= usize::from(index) < shepr_term::NAMED_COLOR_COUNT;
                    }
                }
                if named_slot_changed {
                    outcome.repaint |= self.refresh_host_colors();
                }
            }
            RawInputEvent::HostColorSchemeChanged(_) => {
                // A dark/light switch changes the host's default and palette
                // colours too. Re-query them so panes, the palette, the
                // selection highlight and the per-host sidebar colours (all
                // from `host_theme`) follow. The stdin framer arms itself for the replies
                // whenever it tracks scheme changes.
                outcome.query_host_theme = true;
            }
            RawInputEvent::HostCellSizeReport { .. } | RawInputEvent::Unsupported => {}
        }
    }

    fn prepare_committed_text(&mut self, text: &str, outcome: &mut ClientShellInput) -> bool {
        // Copy search owns text only in Copy mode, so Navigate never reaches it.
        if self.insert_copy_search_text(text) {
            outcome.repaint = true;
            return true;
        }
        self.dismiss_selection_for_input(outcome);
        false
    }

    fn dismiss_selection_for_input(&mut self, outcome: &mut ClientShellInput) {
        // Typing can dismiss the highlight while a released copy still needs its row.
        if let Some(gesture) = self.mouse_selection.word_gesture.as_mut()
            && gesture.copy_requested
        {
            gesture.dismissed = true;
            outcome.repaint |= self.mouse_selection.selection.take().is_some();
            return;
        }
        self.mouse_selection.word_gesture = None;
        if self.copy_or_terminal_mode() != ClientShellMode::Copy {
            let had_selection = self.mouse_selection.selection.is_some();
            self.mouse_selection.clear_range();
            outcome.repaint |= had_selection;
        }
    }

    // Replay resolves the target after preceding input has changed modes.
    fn queue_copy_input(
        &mut self,
        input: CopyInput,
        outcome: &mut ClientShellInput,
    ) -> Option<CopyInput> {
        if !self.copy_mode_owns_input() {
            return Some(input);
        }
        let Some(session) = self.copy.as_mut().filter(|s| s.pipeline().in_flight()) else {
            return Some(input);
        };
        let Err(input) = session.pipeline_mut().enqueue(input) else {
            return None;
        };
        outcome.repaint = true;
        if let CopyInput::Key(key, _) = &input
            && self.copy_mode_interrupt_key(key)
        {
            self.abandon_copy_operation();
            self.set_endpoint_error(
                "copy-mode input queue was full; queued input was discarded",
                self.now,
            );
            return Some(input);
        }
        self.set_endpoint_error(
            "copy-mode input queue is full; later input was ignored",
            self.now,
        );
        None
    }

    pub(in crate::shell) fn route_key(
        &mut self,
        key: shepr_term::key::TerminalKey,
        mode: shepr_termio::input::HostKeyboardInputMode,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        let Some(CopyInput::Key(key, host_keyboard_mode)) =
            self.queue_copy_input(CopyInput::Key(key, mode), outcome)
        else {
            return;
        };
        match key.kind() {
            KeyEventKind::Press => {
                let press =
                    self.input_leases
                        .prepare_press(LOCAL_INPUT_SOURCE, &key, host_keyboard_mode);
                let initial_context = self.input_context();
                let target = self.route_key_press(&key, outcome);
                let resulting_context = self.input_context();
                for lease in self.input_leases.complete_press(
                    press,
                    Some(&initial_context),
                    Some(&resulting_context),
                    target,
                ) {
                    self.push_pane_key(lease.target, lease.key, outcome, accounting);
                }
                if let Some(target) = target {
                    self.push_pane_key(target, key, outcome, accounting);
                }
            }
            KeyEventKind::Repeat => {
                let lease_key = shepr_termio::input::InputLeaseKey::new(LOCAL_INPUT_SOURCE, &key);
                let context = self.input_context();
                match self.input_leases.plan_repeat(lease_key, Some(&context)) {
                    shepr_termio::input::RepeatPlan::Forwarded(target) => {
                        self.push_pane_key(target, key, outcome, accounting);
                    }
                    shepr_termio::input::RepeatPlan::Reprocess => {
                        if let Some(target) = self.route_key_press(&key, outcome) {
                            self.push_pane_key(target, key, outcome, accounting);
                        }
                    }
                    shepr_termio::input::RepeatPlan::Ignore => {}
                }
            }
            KeyEventKind::Release => {
                let lease_key = shepr_termio::input::InputLeaseKey::new(LOCAL_INPUT_SOURCE, &key);
                if let Some(lease) = self.input_leases.remove_forwarded(&lease_key) {
                    let release = lease.key.with_modifiers(key.modifiers);
                    self.push_pane_key(lease.target, release, outcome, accounting);
                }
            }
        }
    }

    pub(in crate::shell) fn release_input_leases(
        &mut self,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        for lease in self.input_leases.remove_source(LOCAL_INPUT_SOURCE) {
            self.push_pane_key(lease.target, lease.key, outcome, accounting);
        }
        if let Some(gesture) = self.pointer.pane_mouse_gesture.take() {
            let modifiers = gesture.last_event.modifiers;
            crate::shell::input::events::push_target_event(
                gesture.hit.pane_id,
                ClientPaneInputEvent::Mouse {
                    kind: shepr_protocol::ClientMouseKind::Up(
                        shepr_protocol::ClientMouseButton::from_host(gesture.button),
                    ),
                    position: gesture.last_position,
                    modifiers: shepr_protocol::WireModifiers::from_host(modifiers),
                    lines: MOUSE_WHEEL_SCROLL_LINES,
                },
                outcome,
                accounting,
            );
        }
        if let Some(session) = self.copy.as_mut() {
            session.pipeline_mut().clear_keys();
        }
    }

    pub(in crate::shell) fn modal_paste_target_active(&self) -> bool {
        if self.master_open() {
            return true;
        }
        if self.copy_mode_owns_input()
            && self
                .copy
                .as_ref()
                .and_then(|copy_mode| copy_mode.search.as_ref())
                .is_some_and(|search| search.prompt.is_some())
        {
            return true;
        }
        self.overlay
            .as_ref()
            .is_some_and(Overlay::accepts_modal_paste)
    }

    /// The clipboard-paste shortcut, with the clipboard read passed in so tests can stand
    /// in for the host clipboard.
    fn handle_modal_paste_shortcut_with(
        &mut self,
        key: &shepr_term::key::TerminalKey,
        outcome: &mut ClientShellInput,
        read_clipboard_text: impl FnOnce() -> Option<String>,
    ) -> bool {
        if !is_modal_paste_shortcut(key) || !self.modal_paste_target_active() {
            return false;
        }
        if let Some(text) = read_clipboard_text() {
            if self.refuse_text_over_editor_limit(&text, outcome) {
                return true;
            }
            let inserted = self.master_paste(&text)
                || self.insert_copy_search_text(&text)
                || self.insert_overlay_text(&text);
            outcome.repaint |= inserted;
        }
        true
    }

    fn route_key_press(
        &mut self,
        key: &shepr_term::key::TerminalKey,
        outcome: &mut ClientShellInput,
    ) -> Option<shepr_protocol::PublicPaneId> {
        // A direct Master toggle owns its chord even when the editor accepts paste.
        if !self.config.native_window
            && !(self.master_open() && self.config.keybinds.keybinds.master.matches_direct_key(key))
            && self.handle_modal_paste_shortcut_with(key, outcome, read_clipboard_text_bounded)
        {
            return None;
        }
        if self.master_open() {
            self.master_key(key, outcome);
            return None;
        }
        if self.overlay.is_some() {
            self.route_overlay_key(key, outcome);
            return None;
        }
        if matches!(key.code, KeyCode::Modifier(_)) {
            return None;
        }
        // Navigate mode takes only its own keys; every other key, the prefix
        // included, does nothing, not even clear or copy a mouse selection.
        if self.mode.is(ClientShellMode::Navigate) {
            self.route_navigate_key(key, outcome);
            return None;
        }
        if self.copy_or_terminal_mode() != ClientShellMode::Copy
            && !self.config.native_window
            && !self.config.copy_on_select
            && is_retained_selection_copy_key(key)
        {
            if let Some(gesture) = self.mouse_selection.word_gesture.as_mut()
                && gesture.released
            {
                gesture.copy_requested = true;
                return None;
            }
            if self
                .mouse_selection
                .selection
                .as_ref()
                .is_some_and(shepr_term::selection::Selection::is_visible)
            {
                self.request_selection_copy(outcome);
                self.mouse_selection.clear_range();
                outcome.repaint = true;
                return None;
            }
        }
        self.dismiss_selection_for_input(outcome);

        match self.mode.kind() {
            ClientShellMode::Terminal => {
                if let Some(binding) =
                    shepr_termio::input::resolve_direct_binding(&self.config.keybinds.keybinds, key)
                {
                    self.record_binding(&binding, outcome);
                    return None;
                }
                if self.config.keybinds.prefix.matches(key) {
                    self.mode.set(ClientShellMode::Prefix);
                    outcome.repaint = true;
                    return None;
                }
                self.focused_pane_id()
            }
            ClientShellMode::Prefix => {
                let return_mode = if self.copy.as_ref().is_some_and(|copy_mode| {
                    copy_mode.pane_is_focused(self.focused_pane_id().as_ref())
                }) {
                    ClientShellMode::Copy
                } else {
                    ClientShellMode::Terminal
                };
                if self.config.keybinds.prefix.matches(key) {
                    self.mode.set(return_mode);
                    outcome.repaint = true;
                    return self.focused_pane_id();
                }
                if let Some(binding) =
                    shepr_termio::input::resolve_prefix_binding(&self.config.keybinds.keybinds, key)
                {
                    self.mode.set(return_mode);
                    outcome.repaint = true;
                    self.record_binding(&binding, outcome);
                    return None;
                }
                self.mode.set(return_mode);
                outcome.repaint = true;
                None
            }
            // Routed above, before any mode-independent key handling.
            ClientShellMode::Navigate => None,
            ClientShellMode::Resize => {
                self.route_resize_key(key, outcome);
                None
            }
            ClientShellMode::Copy => {
                if self
                    .copy
                    .as_ref()
                    .and_then(|copy_mode| copy_mode.search.as_ref())
                    .is_none_or(|search| search.prompt.is_none())
                    && self.config.keybinds.prefix.matches(key)
                {
                    self.mode.set(ClientShellMode::Prefix);
                    outcome.repaint = true;
                } else {
                    self.route_copy_mode_key(key, outcome);
                }
                None
            }
        }
    }

    /// Return the copy session's mode when leaving a temporary mode. This does
    /// not decide whether copy currently owns input; `copy_mode_owns_input` does.
    pub(in crate::shell) fn copy_or_terminal_mode(&self) -> ClientShellMode {
        if self
            .copy
            .as_ref()
            .is_some_and(|copy_mode| copy_mode.pane_is_focused(self.focused_pane_id().as_ref()))
        {
            ClientShellMode::Copy
        } else {
            ClientShellMode::Terminal
        }
    }

    /// A key in navigate mode. Only the navigate bindings act: move the
    /// selection, open it, or leave. Every other key does nothing.
    fn route_navigate_key(
        &mut self,
        key: &shepr_term::key::TerminalKey,
        outcome: &mut ClientShellInput,
    ) {
        let Some(action) = resolve_navigate_binding(&self.config.keybinds.keybinds, key) else {
            return;
        };
        self.pending_workspace_highlight = None;
        match action {
            NavigateAction::Back => {
                self.mode.set(self.copy_or_terminal_mode());
                outcome.repaint = true;
            }
            NavigateAction::Up => {
                self.move_navigate_selection(-1);
                outcome.repaint = true;
            }
            NavigateAction::Down => {
                self.move_navigate_selection(1);
                outcome.repaint = true;
            }
            NavigateAction::Open => self.accept_navigate_selection(outcome),
        }
    }

    fn route_resize_key(
        &mut self,
        key: &shepr_term::key::TerminalKey,
        outcome: &mut ClientShellInput,
    ) {
        let resize_bindings = &self.config.keybinds.keybinds.resize_mode;
        if resize_bindings.matches_prefix_key(key) || resize_bindings.matches_direct_key(key) {
            self.mode.set(self.copy_or_terminal_mode());
            outcome.repaint = true;
            return;
        }
        match fixed_keys::command_for(RESIZE_BINDINGS, key) {
            Some(ResizeCommand::Finish) => {
                self.mode.set(self.copy_or_terminal_mode());
                outcome.repaint = true;
            }
            Some(ResizeCommand::Left) => {
                self.record_binding(&shepr_termio::input::KeybindAction::ResizePaneLeft, outcome);
            }
            Some(ResizeCommand::Down) => {
                self.record_binding(&shepr_termio::input::KeybindAction::ResizePaneDown, outcome);
            }
            Some(ResizeCommand::Up) => {
                self.record_binding(&shepr_termio::input::KeybindAction::ResizePaneUp, outcome);
            }
            Some(ResizeCommand::Right) => self.record_binding(
                &shepr_termio::input::KeybindAction::ResizePaneRight,
                outcome,
            ),
            None => {}
        }
    }

    fn input_context(&self) -> ClientInputContext {
        ClientInputContext {
            master: self.master_open(),
            mode: self.mode.kind(),
            overlay: self.overlay.as_ref().map(Overlay::kind),
            retained_selection: self
                .mouse_selection
                .selection
                .as_ref()
                .is_some_and(shepr_term::selection::Selection::is_visible),
        }
    }

    pub(in crate::shell) fn focused_pane_id(&self) -> Option<shepr_protocol::PublicPaneId> {
        self.endpoints
            .active
            .snapshot()
            .and_then(|snapshot| snapshot.focused_pane_id)
    }

    fn push_pane_key(
        &self,
        target: shepr_protocol::PublicPaneId,
        key: shepr_term::key::TerminalKey,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        if let Some(event) = ClientPaneInputEvent::from_terminal_key(key) {
            crate::shell::input::events::push_target_event(target, event, outcome, accounting);
        }
    }

    /// Text goes to the active editor first. Only the pane distinguishes
    /// a paste (possibly bracketed) from committed input method text.
    pub(in crate::shell) fn route_committed_text(
        &mut self,
        text: String,
        event: fn(String) -> ClientPaneInputEvent,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        let Some(CopyInput::Text(text, event)) =
            self.queue_copy_input(CopyInput::Text(text, event), outcome)
        else {
            return;
        };
        if self.refuse_text_over_editor_limit(&text, outcome) {
            return;
        }
        if self.master_paste(&text) {
            outcome.repaint = true;
            return;
        }
        if self.prepare_committed_text(&text, outcome) {
            return;
        }
        if self.insert_overlay_text(&text) {
            outcome.repaint = true;
        } else if self.overlay.is_none()
            && self.mode.is(ClientShellMode::Terminal)
            && let Some(pane_id) = self.focused_pane_id()
        {
            self.push_text_to(pane_id, event(text), outcome, accounting);
        }
    }

    /// The bytes in the editor that text goes to now, and the most it takes.
    /// `None` when the text goes to a pane, whose limit `push_text_to` checks.
    fn text_editor_room(&self) -> Option<(usize, usize)> {
        if let Some(len) = self.master_draft_len() {
            return Some((len, shepr_api::MAX_MASTER_ORDER_BYTES));
        }
        let search = self
            .copy
            .as_ref()
            .filter(|_| self.copy_mode_owns_input())
            .and_then(|copy| copy.search.as_ref()?.prompt.as_ref())
            .map(|prompt| prompt.query.len());
        let len = search.or_else(|| match self.overlay.as_ref()? {
            overlay if !overlay.accepts_modal_paste() => None,
            Overlay::Rename(rename) => Some(rename.input().used_bytes()),
            Overlay::Help(help) => Some(help.query().len()),
            Overlay::Navigator(navigator) => Some(navigator.query.len()),
            _ => None,
        })?;
        Some((len, shepr_protocol::MAX_SEARCH_TEXT_BYTES))
    }

    /// Refuses text its editor has no room for, leaving the editor as it was.
    /// A part of it would read as the whole.
    fn refuse_text_over_editor_limit(
        &mut self,
        text: &str,
        outcome: &mut ClientShellInput,
    ) -> bool {
        let Some((used, max)) = self.text_editor_room() else {
            return false;
        };
        if text.len() <= max.saturating_sub(used) {
            return false;
        }
        self.refuse_text(
            TextRefusal::EditorRoom {
                bytes: text.len(),
                used,
                max,
            },
            outcome,
        );
        true
    }

    pub(in crate::shell) fn editor_full(&mut self, outcome: &mut ClientShellInput) {
        if let Some((_, max)) = self.text_editor_room() {
            self.refuse_text(TextRefusal::EditorFull { max }, outcome);
        }
    }

    pub(in crate::shell) fn refuse_text(
        &mut self,
        reason: TextRefusal,
        outcome: &mut ClientShellInput,
    ) {
        let message = reason.message();
        outcome.repaint |= self.warn_in_master(&message)
            || self.notices.push(
                NoticeCause::PasteRejected(reason),
                "Paste rejected",
                message,
            );
    }

    pub(in crate::shell) fn push_paste_to(
        &mut self,
        pane_id: shepr_protocol::PublicPaneId,
        text: String,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        self.push_text_to(
            pane_id,
            ClientPaneInputEvent::Paste(text),
            outcome,
            accounting,
        );
    }

    // Reject an oversized event before framing. A fitting event that would
    // overflow the pending batch starts a fresh message in push_target_event.
    fn push_text_to(
        &mut self,
        pane_id: shepr_protocol::PublicPaneId,
        event: ClientPaneInputEvent,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        let charge = shepr_protocol::InputBatchCharge::of(&event);
        if !charge.fits() {
            use shepr_protocol::{Limit, LimitExceeded, LimitKind, NoticeKind};

            let error = if !charge.bytes_fit() {
                LimitExceeded::new(
                    Limit::new(
                        LimitKind::InputPayloadBytes,
                        shepr_protocol::MAX_INPUT_PAYLOAD,
                    ),
                    charge.text_bytes(),
                )
            } else {
                LimitExceeded::new(
                    Limit::new(
                        LimitKind::CollectionItems,
                        shepr_protocol::MAX_INPUT_EVENT_BATCH,
                    ),
                    charge.expanded_events(),
                )
            };
            outcome.repaint |= self.receive_server_notice(&NoticeKind::LimitExceeded(error));
            return;
        }
        crate::shell::input::events::push_target_event(pane_id, event, outcome, accounting);
    }
}

#[cfg(test)]
impl ClientShellState {
    pub(in crate::shell) fn handle_key(
        &mut self,
        key: shepr_term::key::TerminalKey,
        outcome: &mut ClientShellInput,
        accounting: &mut PaneInputBatchAccounting,
    ) {
        self.route_key(key, self.host_keyboard_mode, outcome, accounting);
    }

    pub(super) fn handle_input_bytes(&mut self, data: &[u8]) -> ClientShellInput {
        self.handle_raw_events(shepr_test_fixtures::parse_raw_input_bytes_sync(data))
    }

    fn handle_pixel_mouse(
        &mut self,
        mut mouse: crossterm::event::MouseEvent,
        pixels: shepr_termio::input::mouse::HostPixels,
    ) -> ClientShellInput {
        let Some((column, row)) = pixels.geometry.cell(pixels.x, pixels.y) else {
            return ClientShellInput::default();
        };
        mouse.column = column;
        mouse.row = row;
        let mut outcome = ClientShellInput::default();
        let mut accounting = PaneInputBatchAccounting::default();
        let previous = self.pointer.host_mouse_pixels.replace(pixels);
        // clock-io-ok: this test-only entry stands in for the client loop.
        let now = std::time::Instant::now();
        self.now = now;
        self.handle_raw_event(
            RawInputEvent::Mouse(mouse),
            self.host_keyboard_mode,
            now,
            &mut outcome,
            &mut accounting,
        );
        self.pointer.host_mouse_pixels = previous;
        outcome
    }

    pub(super) fn handle_pixel_mouse_bytes(
        &mut self,
        data: &[u8],
        geometry: shepr_termio::input::mouse::HostPixelExtent,
    ) -> ClientShellInput {
        let Some((x, y)) = shepr_test_fixtures::parse_sgr_mouse_report(data) else {
            return ClientShellInput::default();
        };
        let mut events = shepr_test_fixtures::parse_raw_input_bytes_sync(data);
        if events.len() != 1 {
            return ClientShellInput::default();
        }
        let Some(RawInputEvent::Mouse(mouse)) = events.pop() else {
            return ClientShellInput::default();
        };
        self.handle_pixel_mouse(
            mouse,
            shepr_termio::input::mouse::HostPixels { x, y, geometry },
        )
    }

    pub(super) fn handle_raw_events(&mut self, events: Vec<RawInputEvent>) -> ClientShellInput {
        // clock-io-ok: this test-only entry stands in for the client loop.
        let now = std::time::Instant::now();
        self.now = now;
        let mut outcome = ClientShellInput::default();
        let mut accounting = PaneInputBatchAccounting::default();
        for event in events {
            self.handle_raw_event(
                event,
                self.host_keyboard_mode,
                now,
                &mut outcome,
                &mut accounting,
            );
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use crate::shell::config::ClientShellConfig;
    use shepr_config::ClientConfig;
    use shepr_protocol::ClientPaneInputEvent;

    use super::{is_modal_paste_shortcut, read_clipboard_text_bounded_with};
    use crate::shell::overlays::Overlay;
    use crate::shell::state::{
        ClientShellInput, ClientShellMode, ClientShellRequest, ClientShellState,
    };
    use crate::shell::tests::{
        enter_navigation, fill_prompt, press, preview_key, prompt_shell, prompt_text,
        state_with_remote, surface,
    };
    use crossterm::event::{KeyCode, KeyModifiers};
    use shepr_protocol::ClientMessage;
    use shepr_protocol::MAX_INPUT_PAYLOAD;
    use shepr_term::key::TerminalKey;
    use shepr_termio::input::raw_input::RawInputEvent;

    #[test]
    fn configured_keys_take_priority_over_prefix_cancel_and_chat_paste() {
        let config: ClientConfig = toml::from_str(
            r#"[keys]
help = "prefix+esc"
master = "ctrl+v"
"#,
        )
        .expect("valid shortcut settings");
        let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
        state.set_snapshot(Box::new(crate::shell::tests::snapshot()));
        press(&mut state, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert!(state.master_open());
        press(&mut state, KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert!(!state.master_open());
        press(&mut state, KeyCode::Char('a'), KeyModifiers::CONTROL);
        press(&mut state, KeyCode::Esc, KeyModifiers::empty());
        assert!(matches!(state.overlay, Some(Overlay::Help(_))));
    }

    fn shell() -> ClientShellState {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        state.set_snapshot(Box::new(crate::shell::tests::snapshot()));
        state
    }

    #[test]
    fn modal_paste_shortcut_is_ctrl_v() {
        let key = |code, modifiers| shepr_term::key::TerminalKey::new(code, modifiers);
        assert!(!is_modal_paste_shortcut(&key(
            KeyCode::Char('v'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )));
        assert!(is_modal_paste_shortcut(&key(
            KeyCode::Char('v'),
            KeyModifiers::CONTROL
        )));
        assert!(is_modal_paste_shortcut(&key(
            KeyCode::Char('V'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        )));
        assert!(!is_modal_paste_shortcut(&key(
            KeyCode::Char('v'),
            KeyModifiers::SUPER
        )));
    }

    #[test]
    fn modal_paste_inserts_clipboard_text_through_overlay_text_path() {
        let mut state =
            ClientShellState::new(ClientShellConfig::from_config(&ClientConfig::default()));
        // With no snapshot the new-workspace prompt opens on its default suggestion, which
        // the first typed or pasted text replaces.
        state.open_new_workspace_overlay();
        let mut outcome = ClientShellInput::default();
        let key = shepr_term::key::TerminalKey::new(KeyCode::Char('v'), KeyModifiers::CONTROL);

        assert!(
            state.handle_modal_paste_shortcut_with(&key, &mut outcome, || {
                Some("feature/pasted".into())
            })
        );
        assert!(outcome.repaint);
        assert!(matches!(
            state.overlay.as_ref(),
            Some(Overlay::Rename(rename)) if rename.input().as_str() == "feature/pasted"
        ));
    }

    #[test]
    fn text_delivery_paths_insert_at_the_cursor() {
        for delivery in 0..3 {
            let mut state = prompt_shell(0);
            fill_prompt(&mut state, "ab");
            press(&mut state, KeyCode::Left, KeyModifiers::NONE);
            let result = match delivery {
                0 => state.handle_raw_events(vec![RawInputEvent::Key(
                    TerminalKey::new(KeyCode::Char('x'), KeyModifiers::NONE)
                        .with_generated_text(Some("X".into())),
                )]),
                1 => state.handle_raw_events(vec![RawInputEvent::Paste("X".into())]),
                _ => {
                    let mut result = ClientShellInput::default();
                    assert!(state.handle_modal_paste_shortcut_with(
                        &TerminalKey::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
                        &mut result,
                        || Some("X".into())
                    ));
                    result
                }
            };
            assert!(result.repaint, "delivery {delivery}");
            assert!(result.requests.is_empty() && result.actions.is_empty());
            assert_eq!(prompt_text(&state).as_str(), "aXb");
        }
    }

    #[test]
    fn copy_search_owns_prefix_but_parked_prompt_does_not_steal_input() {
        let mut state = prompt_shell(5);
        fill_prompt(&mut state, "ab");
        // The prefix key edits the search (start of line) instead of entering
        // prefix mode.
        press(&mut state, KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(state.mode.kind(), ClientShellMode::Copy);
        state.handle_raw_events(vec![RawInputEvent::Paste("X".into())]);
        assert_eq!(prompt_text(&state).as_str(), "Xab");
        state.open_rename_pane_overlay();
        assert!(state.modal_paste_target_active());
        state.handle_raw_events(vec![RawInputEvent::Paste("name".into())]);
        assert_eq!(prompt_text(&state).as_str(), "name");
        // Escape closes the name prompt; the copy search parked behind it is untouched.
        press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(prompt_text(&state).as_str(), "Xab");
        // Focus moving to another pane parks the session with its prompt, and a paste
        // goes to that pane.
        let copy_pane = crate::tests::test_pane_id("w1:p1");
        let other_pane = crate::tests::test_pane_id("w1:p2");
        let mut two_panes = crate::shell::tests::snapshot();
        let mut second = two_panes.panes[0].clone();
        second.pane_id = other_pane;
        two_panes.panes.push(second);
        two_panes.focused_pane_id = Some(other_pane);
        state.set_snapshot(Box::new(two_panes.clone()));
        assert_eq!(state.mode.kind(), ClientShellMode::Terminal);
        assert!(!state.modal_paste_target_active());
        let input = state.handle_raw_events(vec![RawInputEvent::Paste("terminal".into())]);
        assert!(
            matches!(&input.requests[..], [ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { pane_id, events })] if *pane_id == other_pane && matches!(&events[..], [ClientPaneInputEvent::Paste(text)] if text == "terminal"))
        );
        assert_eq!(prompt_text(&state).as_str(), "Xab");
        // Focus coming back resumes the session.
        two_panes.focused_pane_id = Some(copy_pane);
        state.set_snapshot(Box::new(two_panes));
        assert_eq!(state.mode.kind(), ClientShellMode::Copy);
        press(&mut state, KeyCode::Esc, KeyModifiers::NONE);
        press(&mut state, KeyCode::Char('a'), KeyModifiers::CONTROL);
        assert_eq!(state.mode.kind(), ClientShellMode::Prefix);
    }

    #[test]
    fn foreign_workspace_preview_blocks_paste_into_hidden_copy_search() {
        let (mut state, _) = state_with_remote();
        let mut pane_surface = surface();
        pane_surface.panes[0].scroll = Some(shepr_protocol::PaneSurfaceScrollMetrics::new(
            0,
            20,
            2,
            shepr_term::AbsRow(0),
        ));
        state.receive_pane_surface_from(
            pane_surface,
            state
                .endpoints
                .active
                .generation()
                .unwrap_or(shepr_protocol::ConnectionGeneration::FIRST),
        );
        state.compose(100, 28).expect("test precondition");
        assert!(state.enter_copy_mode(&mut ClientShellInput::default()));
        state.handle_input_bytes(b"/original");
        // The open prompt takes every key while its pane has focus. Focus moving to
        // another pane parks it, open, and the prefix then reaches navigation.
        let mut two_panes = state
            .endpoints
            .active
            .snapshot()
            .expect("test precondition")
            .clone();
        let mut second = two_panes.panes[0].clone();
        second.pane_id = crate::tests::test_pane_id("w1:p2");
        two_panes.focused_pane_id = Some(second.pane_id);
        two_panes.panes.push(second);
        state.set_snapshot(Box::new(two_panes));
        assert_eq!(state.mode.kind(), ClientShellMode::Terminal);
        enter_navigation(&mut state);
        preview_key(&mut state, b"\x1b[B");
        assert!(state.workspace_preview_action_blocked());
        assert!(!state.modal_paste_target_active());
        let key = shepr_term::key::TerminalKey::new(KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert!(!state.handle_modal_paste_shortcut_with(
            &key,
            &mut ClientShellInput::default(),
            || { panic!("hidden search must not read the clipboard") }
        ));
        let paste = state.handle_raw_events(vec![RawInputEvent::Paste("unexpected".into())]);
        assert!(paste.actions.is_empty() && paste.requests.is_empty());
        assert_eq!(
            state
                .copy
                .expect("test precondition")
                .search
                .expect("test precondition")
                .prompt
                .expect("test precondition")
                .query,
            "original".into()
        );
    }

    fn message_text_bytes(request: &ClientShellRequest) -> usize {
        let ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. }) = request
        else {
            panic!("expected targeted pane input, got {request:?}");
        };
        events.iter().map(ClientPaneInputEvent::text_bytes).sum()
    }

    #[test]
    fn committed_text_preserves_the_wire_event_and_respects_navigation() {
        let mut state = shell();
        let commit = |state: &mut ClientShellState| {
            let mut outcome = ClientShellInput::default();
            state.route_committed_text(
                "abc".into(),
                ClientPaneInputEvent::TextCommit,
                &mut outcome,
                &mut Default::default(),
            );
            outcome.requests
        };
        assert!(matches!(
            &commit(&mut state)[..],
            [ClientShellRequest::Shown(ClientMessage::ClientShellPaneInput { events, .. })]
                if matches!(&events[..], [ClientPaneInputEvent::TextCommit(text)] if text == "abc")
        ));
        enter_navigation(&mut state);
        assert!(commit(&mut state).is_empty());
    }

    #[test]
    fn paste_over_the_input_limit_is_rejected_locally_and_never_sent() {
        let mut state = shell();
        let outcome = state.handle_raw_events(vec![RawInputEvent::Paste(
            "x".repeat(MAX_INPUT_PAYLOAD + 1),
        )]);
        assert!(outcome.requests.is_empty());

        let same_limit =
            shepr_protocol::NoticeKind::LimitExceeded(shepr_protocol::LimitExceeded::new(
                shepr_protocol::Limit::new(
                    shepr_protocol::LimitKind::InputPayloadBytes,
                    MAX_INPUT_PAYLOAD,
                ),
                MAX_INPUT_PAYLOAD + 1,
            ));
        assert_eq!(state.visible_notice_title(), Some("Paste rejected"));
        assert!(!state.receive_server_notice(&same_limit));

        let at_limit =
            state.handle_raw_events(vec![RawInputEvent::Paste("x".repeat(MAX_INPUT_PAYLOAD))]);
        assert_eq!(at_limit.requests.len(), 1);
        assert_eq!(message_text_bytes(&at_limit.requests[0]), MAX_INPUT_PAYLOAD);
    }

    #[test]
    fn refused_pastes_are_announced_and_reach_no_pane_or_editor() {
        for event in [
            || RawInputEvent::PasteStalled,
            || RawInputEvent::PasteTooLarge,
        ] {
            let mut state = shell();
            let outcome = state.handle_raw_events(vec![event()]);
            assert!(outcome.repaint && outcome.requests.is_empty() && outcome.actions.is_empty());
            assert!(state.notices.visible().is_some());

            // The chat covers the cards and shows it itself.
            let mut state = shell();
            state.open_master(&mut ClientShellInput::default());
            let outcome = state.handle_raw_events(vec![event()]);
            assert!(outcome.repaint && state.notices.visible().is_none());
            assert_eq!(state.master_draft_len(), Some(0));
        }
    }

    #[test]
    fn text_over_an_editors_limit_leaves_it_unchanged() {
        let max = shepr_protocol::MAX_SEARCH_TEXT_BYTES;
        for prompt in [0, 5] {
            let mut state = prompt_shell(prompt);
            fill_prompt(&mut state, "ab");
            state.handle_raw_events(vec![RawInputEvent::Paste("x".repeat(max - 1))]);
            assert_eq!(prompt_text(&state).as_str(), "ab");
            assert!(state.notices.visible().is_some());
            state.handle_raw_events(vec![RawInputEvent::Paste("x".repeat(max - 2))]);
            assert_eq!(prompt_text(&state).len(), max);
        }

        let mut state = shell();
        state.open_master(&mut ClientShellInput::default());
        let max = shepr_api::MAX_MASTER_ORDER_BYTES;
        state.handle_raw_events(vec![RawInputEvent::Paste("x".repeat(max + 1))]);
        assert_eq!(state.master_draft_len(), Some(0));
        state.handle_raw_events(vec![RawInputEvent::Paste("x".repeat(max))]);
        assert_eq!(state.master_draft_len(), Some(max));
    }

    #[test]
    fn pastes_that_would_overflow_one_message_go_out_separately() {
        let mut state = shell();
        let half = MAX_INPUT_PAYLOAD / 2 + 1;
        let outcome = state.handle_raw_events(vec![
            RawInputEvent::Paste("a".repeat(half)),
            RawInputEvent::Paste("b".repeat(half)),
        ]);
        assert_eq!(outcome.requests.len(), 2);
        for request in &outcome.requests {
            assert!(message_text_bytes(request) <= MAX_INPUT_PAYLOAD);
        }

        let small = state.handle_raw_events(vec![
            RawInputEvent::Paste("a".into()),
            RawInputEvent::Paste("b".into()),
        ]);
        assert_eq!(small.requests.len(), 1, "small pastes still batch");
    }

    #[test]
    fn disconnected_reader_releases_the_paste_slot() {
        static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let result = read_clipboard_text_bounded_with(
            &IN_FLIGHT,
            std::time::Duration::from_secs(5),
            shepr_platform::ClipboardRoute::Osc52,
            |_| panic!("reader disconnected"),
        );
        assert_eq!(result, None);
        assert!(!IN_FLIGHT.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn bounded_clipboard_read_returns_a_prompt_answer() {
        static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let text = read_clipboard_text_bounded_with(
            &IN_FLIGHT,
            std::time::Duration::from_secs(5),
            shepr_platform::ClipboardRoute::Osc52,
            |_| Some("clip".to_owned()),
        );
        assert_eq!(text.as_deref(), Some("clip"));
    }

    #[test]
    fn bounded_clipboard_read_passes_the_selected_route_to_its_worker() {
        static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let route =
            shepr_platform::ClipboardRoute::Helpers(shepr_platform::ClipboardSession::none());
        let text = read_clipboard_text_bounded_with(
            &IN_FLIGHT,
            std::time::Duration::from_secs(5),
            route,
            move |selected_route| {
                assert_eq!(selected_route, route);
                Some("clip".to_owned())
            },
        );
        assert_eq!(text.as_deref(), Some("clip"));
    }

    #[test]
    fn hung_clipboard_helper_is_abandoned_and_not_waited_on_again() {
        static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let (started_sender, started_receiver) = std::sync::mpsc::channel();
        let (release_sender, release_receiver) = std::sync::mpsc::channel();
        let (finished_sender, finished_receiver) = std::sync::mpsc::channel();
        let gated_read = move |_| {
            started_sender.send(()).expect("test receiver is waiting");
            release_receiver
                .recv()
                .expect("test releases the clipboard reader");
            finished_sender.send(()).expect("test receiver is waiting");
            Some("late".to_owned())
        };

        let first = read_clipboard_text_bounded_with(
            &IN_FLIGHT,
            std::time::Duration::ZERO,
            shepr_platform::ClipboardRoute::Osc52,
            gated_read,
        );
        assert!(first.is_none());
        started_receiver
            .recv()
            .expect("clipboard reader starts before the retry");
        // The abandoned reader is still running: the next paste gives up at once.
        let second = read_clipboard_text_bounded_with(
            &IN_FLIGHT,
            std::time::Duration::from_secs(5),
            shepr_platform::ClipboardRoute::Osc52,
            |_| Some("should not run".to_owned()),
        );
        assert!(second.is_none());

        release_sender
            .send(())
            .expect("clipboard reader is still waiting");
        finished_receiver
            .recv()
            .expect("clipboard reader returns after release");
        while IN_FLIGHT.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::yield_now();
        }
        // Once the helper exits, reads work again.
        let third = read_clipboard_text_bounded_with(
            &IN_FLIGHT,
            std::time::Duration::from_secs(5),
            shepr_platform::ClipboardRoute::Osc52,
            |_| Some("clip".to_owned()),
        );
        assert_eq!(third.as_deref(), Some("clip"));
    }
}
