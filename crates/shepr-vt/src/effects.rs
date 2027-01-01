//! The terminal's effects outbox: everything the child's output asks the host
//! to do, queued until the pane collects it with `Terminal::take_effects`.
//!
//! Two stages feed it. Alacritty events and the handler's own replies go
//! through one ordered queue shared with the emulator's [`Listener`], so
//! replies interleave in request order; [`Effects::drain`] sorts that queue
//! into the typed outputs after each parser batch. The byte scanner's
//! observations skip the queue and land in the outputs directly. Titles
//! have one slot shared by the listener and the handler across batches.

use std::mem;
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::term::ClipboardType;
use shepr_core::locks::lock_auxiliary;

use crate::limits::MAX_CLIPBOARD_BYTES;
use crate::{ColorQuery, Progress, WorkingDirectoryReport};

/// How many decoded bytes an OSC 52 clipboard store contained or was known to
/// contain before the parser cut it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardStoreSize {
    /// Alacritty decoded the complete payload.
    Exact(usize),
    /// The scanner cut the payload before decoding; this is a conservative
    /// lower bound derived from the complete base64 groups it had received.
    AtLeast(usize),
}

/// A reply the terminal wants written back to the child, in byte order.
#[derive(Debug)]
pub enum PtyResponse {
    Bytes(Vec<u8>),
    ColorQuery(ColorQuery),
}

/// A parsed title event; absence of an event is represented by `None` at the
/// collection boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleUpdate {
    Set(String),
    Reset,
}

/// Effects collected from the terminal since its previous effect drain.
#[must_use = "terminal effects must be handled or explicitly discarded"]
pub struct TerminalEffects {
    /// Replies to write to the child in parser order.
    pub pty_responses: Vec<PtyResponse>,
    /// Working-directory reports observed in child output.
    pub pwd_changes: Vec<WorkingDirectoryReport>,
    /// Clipboard stores requested by the child.
    pub clipboard_writes: Vec<Vec<u8>>,
    /// Decoded sizes of clipboard stores dropped for exceeding the configured
    /// limit, exact when decoded and a lower bound when cut off by the scanner.
    pub dropped_clipboard_store_sizes: Vec<ClipboardStoreSize>,
    /// The latest uncollected window-title change.
    pub title_update: Option<TitleUpdate>,
    /// The latest uncollected OSC 9;4 progress report.
    pub progress_update: Option<Progress>,
    /// Bodies of the complete OSCs the terminal saw, in byte order. Empty
    /// unless [`Terminal::set_osc_body_capture`](crate::Terminal::set_osc_body_capture)
    /// is on.
    pub osc_bodies: Vec<Vec<u8>>,
    /// Whether the child set a default foreground or background since the drain.
    pub default_color_set: bool,
}

/// Events retained by the adapter, in emission order.
pub(super) enum TerminalEvent {
    PtyWrite(Vec<u8>),
    ColorQuery(ColorQuery),
    ClipboardStore(ClipboardType, String),
}

#[derive(Default)]
struct Pending {
    events: Vec<TerminalEvent>,
    // A single synchronized replay can pop a large title thousands of
    // times even at stack depth one. Only its last update is observable.
    title: Option<TitleUpdate>,
}

/// Collects the alacritty events the adapter acts on, in emission order.
/// Bells are not among them: nothing in shepr surfaces a bell.
#[derive(Clone)]
pub(super) struct Listener(Arc<Mutex<Pending>>);

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => lock_auxiliary(&self.0)
                .events
                .push(TerminalEvent::PtyWrite(text.into_bytes())),
            Event::ClipboardStore(clipboard, text) => lock_auxiliary(&self.0)
                .events
                .push(TerminalEvent::ClipboardStore(clipboard, text)),
            Event::Title(title) => lock_auxiliary(&self.0).title = Some(TitleUpdate::Set(title)),
            Event::ResetTitle => lock_auxiliary(&self.0).title = Some(TitleUpdate::Reset),
            _ => {}
        }
    }
}

/// The ordered event queue and the typed outputs it drains into.
pub(super) struct Effects {
    queue: Arc<Mutex<Pending>>,
    responses: Vec<PtyResponse>,
    pwd_changes: Vec<WorkingDirectoryReport>,
    clipboard_writes: Vec<Vec<u8>>,
    dropped_clipboard_store_sizes: Vec<ClipboardStoreSize>,
    /// The latest OSC 9;4 progress report not yet collected.
    progress_update: Option<Progress>,
    osc_bodies: Vec<Vec<u8>>,
    /// The child set the default foreground or background since the last
    /// [`Effects::take`].
    default_color_set: bool,
}

impl Effects {
    pub(super) fn new() -> Self {
        Self {
            queue: Arc::default(),
            responses: Vec::new(),
            pwd_changes: Vec::new(),
            clipboard_writes: Vec::new(),
            dropped_clipboard_store_sizes: Vec::new(),
            progress_update: None,
            osc_bodies: Vec::new(),
            default_color_set: false,
        }
    }

    /// The emulator's event sink, feeding this outbox's ordered queue.
    pub(super) fn listener(&self) -> Listener {
        Listener(Arc::clone(&self.queue))
    }

    /// Queues an adapter event behind everything emitted so far.
    pub(super) fn queue(&self, event: TerminalEvent) {
        lock_auxiliary(&self.queue).events.push(event);
    }

    /// Queues a reply the handler computed, in request order with the
    /// emulator's own.
    pub(super) fn queue_pty_write(&self, bytes: Vec<u8>) {
        self.queue(TerminalEvent::PtyWrite(bytes));
    }

    pub(super) fn reset_title(&self) {
        lock_auxiliary(&self.queue).title = Some(TitleUpdate::Reset);
    }

    /// Changing history synchronously announces the current title under
    /// exclusive terminal access. Preserve any pending child update and
    /// leave ordered events alone. Never hold the listener lock across f.
    pub(super) fn preserve_title(&self, f: impl FnOnce()) {
        let pending = lock_auxiliary(&self.queue).title.take();
        f();
        lock_auxiliary(&self.queue).title = pending;
    }

    /// Appends a reply straight to the outputs, for scanner and host answers
    /// that do not go through the parser's order.
    pub(super) fn push_bytes(&mut self, bytes: Vec<u8>) {
        self.responses.push(PtyResponse::Bytes(bytes));
    }

    pub(super) fn push_working_directory(&mut self, report: WorkingDirectoryReport) {
        self.pwd_changes.push(report);
    }

    pub(super) fn set_progress(&mut self, progress: Progress) {
        self.progress_update = Some(progress);
    }

    pub(super) fn push_osc_body(&mut self, body: Vec<u8>) {
        self.osc_bodies.push(body);
    }

    pub(super) fn note_cut_oversized_clipboard_store(&mut self, minimum_bytes: usize) {
        self.dropped_clipboard_store_sizes
            .push(ClipboardStoreSize::AtLeast(minimum_bytes));
    }

    pub(super) fn note_default_color_set(&mut self) {
        self.default_color_set = true;
    }

    /// Sorts the queued events into the typed outputs, in emission order.
    pub(super) fn drain(&mut self) {
        let events = {
            let mut queue = lock_auxiliary(&self.queue);
            mem::take(&mut queue.events)
        };
        for event in events {
            match event {
                TerminalEvent::PtyWrite(bytes) => self.push_bytes(bytes),
                TerminalEvent::ColorQuery(query) => {
                    self.responses.push(PtyResponse::ColorQuery(query));
                }
                // Every nonempty accepted OSC 52 store is surfaced as a copy,
                // which the TUI sends to both clipboard and primary selection.
                // Alacritty reports OSC targets `p` and `s` as Selection.
                TerminalEvent::ClipboardStore(
                    ClipboardType::Clipboard | ClipboardType::Selection,
                    text,
                ) if !text.is_empty() && text.len() <= MAX_CLIPBOARD_BYTES => {
                    self.clipboard_writes.push(text.into_bytes());
                }
                TerminalEvent::ClipboardStore(
                    ClipboardType::Clipboard | ClipboardType::Selection,
                    text,
                ) if text.len() > MAX_CLIPBOARD_BYTES => {
                    // `text` is already decoded valid UTF-8, so `len()` is
                    // the decoded OSC 52 store size in bytes. Keep only that
                    // count for the pane's diagnostic; never retain the text.
                    // The drop is deliberate, logged and documented for the
                    // user, with no notice in the client.
                    self.dropped_clipboard_store_sizes
                        .push(ClipboardStoreSize::Exact(text.len()));
                }
                _ => {}
            }
        }
    }

    pub(super) fn take_responses(&mut self) -> Vec<PtyResponse> {
        mem::take(&mut self.responses)
    }

    /// Every drained output at one boundary.
    pub(super) fn take(&mut self) -> TerminalEffects {
        TerminalEffects {
            pty_responses: mem::take(&mut self.responses),
            pwd_changes: mem::take(&mut self.pwd_changes),
            clipboard_writes: mem::take(&mut self.clipboard_writes),
            dropped_clipboard_store_sizes: mem::take(&mut self.dropped_clipboard_store_sizes),
            title_update: lock_auxiliary(&self.queue).title.take(),
            progress_update: self.progress_update.take(),
            osc_bodies: mem::take(&mut self.osc_bodies),
            default_color_set: mem::take(&mut self.default_color_set),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_churn_never_grows_the_reply_queue() {
        let mut effects = Effects::new();
        let listener = effects.listener();
        effects.queue_pty_write(vec![1]);
        for _ in 0..1024 {
            listener.send_event(Event::ResetTitle);
            listener.send_event(Event::Title("held".into()));
            assert_eq!(lock_auxiliary(&effects.queue).events.len(), 1);
        }
        effects.preserve_title(|| {
            listener.send_event(Event::ResetTitle);
            listener.send_event(Event::PtyWrite("x".into()));
        });
        effects.queue_pty_write(vec![2]);
        effects.drain();
        let batch = effects.take();
        assert_eq!(batch.title_update, Some(TitleUpdate::Set("held".into())));
        assert!(matches!(
            batch.pty_responses.as_slice(),
            [PtyResponse::Bytes(a), PtyResponse::Bytes(b), PtyResponse::Bytes(c)]
                if a.as_slice() == [1] && b.as_slice() == b"x" && c.as_slice() == [2]
        ));
        assert_eq!(effects.take().title_update, None);
    }
}
