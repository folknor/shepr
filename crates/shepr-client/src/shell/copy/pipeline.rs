//! The one outstanding request of a copy session and the input queued behind it.

use crate::shell::ledger::Ticket;
use shepr_protocol::ClientPaneInputEvent;
use shepr_term::key::TerminalKey;
use std::collections::VecDeque;

pub(in crate::shell) enum CopyInput {
    Key(TerminalKey, shepr_termio::input::HostKeyboardInputMode),
    Text(String, fn(String) -> ClientPaneInputEvent),
}

#[derive(Default)]
pub(super) struct CopyQueue {
    items: VecDeque<CopyInput>,
    bytes: usize,
    overflowed: bool,
}

impl CopyInput {
    fn bytes(&self) -> usize {
        match self {
            CopyInput::Key(key, _) => key.generated_text.as_ref().map_or(0, String::len),
            CopyInput::Text(text, _) => text.len(),
        }
    }
}

impl CopyQueue {
    fn push(&mut self, input: CopyInput) -> Result<(), CopyInput> {
        let bytes = input.bytes();
        // Keep a prefix. Accepting Enter after losing a paste could run a partial command,
        // so later input is refused even when it would fit again. The refusal is shown, and
        // it lasts only until the queue replays or an interrupt key abandons the request.
        if self.overflowed
            || self.items.len() >= crate::limits::MAX_COPY_INPUT_QUEUE
            || bytes > shepr_protocol::MAX_INPUT_PAYLOAD - self.bytes
        {
            self.overflowed = true;
            return Err(input);
        }
        self.bytes += bytes;
        self.items.push_back(input);
        Ok(())
    }

    pub(super) fn append(&mut self, other: Self) {
        for input in other.items {
            if self.push(input).is_err() {
                break;
            }
        }
        self.overflowed |= other.overflowed;
    }

    pub(super) fn pop(&mut self) -> Option<CopyInput> {
        let input = self.items.pop_front()?;
        self.bytes -= input.bytes();
        Some(input)
    }
}

#[derive(Default)]
pub(in crate::shell) struct CopyPipeline {
    /// The one outstanding copy request. Only an answer carrying its ticket applies;
    /// a reset discards it, which is what makes a late answer stale.
    flight: Option<Ticket>,
    queue: CopyQueue,
}
impl CopyPipeline {
    pub(in crate::shell) fn in_flight(&self) -> bool {
        self.flight.is_some()
    }
    pub(super) fn holds(&self, flight: Ticket) -> bool {
        self.flight == Some(flight)
    }
    pub(super) fn begin(&mut self, flight: Ticket) {
        self.flight = Some(flight);
    }
    pub(super) fn finish(&mut self) {
        self.flight = None;
    }
    pub(super) fn reset(&mut self) {
        self.flight = None;
        self.clear_keys();
    }

    pub(in crate::shell) fn enqueue(&mut self, input: CopyInput) -> Result<(), CopyInput> {
        self.queue.push(input)
    }

    pub(super) fn take_queue(&mut self) -> CopyQueue {
        std::mem::take(&mut self.queue)
    }

    pub(super) fn resume_queue(&mut self, queue: CopyQueue) {
        self.queue = queue;
    }

    pub(in crate::shell) fn clear_keys(&mut self) {
        self.queue = CopyQueue::default();
    }

    #[cfg(test)]
    pub(super) fn keys_len(&self) -> usize {
        self.queue.items.len()
    }

    #[cfg(test)]
    pub(super) fn keys_is_empty(&self) -> bool {
        self.queue.items.is_empty()
    }
}

#[cfg(test)]
mod pipeline_tests {
    use crossterm::event::KeyCode;

    use super::{CopyInput, CopyPipeline};
    use crate::shell::ledger::Ticket;

    #[test]
    fn reset_clears_the_request_and_everything_queued() {
        let mut p = CopyPipeline::default();
        p.begin(Ticket::fixture(1));
        let key = shepr_term::key::TerminalKey::new(
            KeyCode::Char('j'),
            crossterm::event::KeyModifiers::empty(),
        );
        assert!(p.enqueue(CopyInput::Key(key, Default::default())).is_ok());
        p.reset();
        assert!(!p.in_flight());
        assert!(p.keys_is_empty());
    }
    #[test]
    fn a_finished_request_keeps_its_queued_keys_for_the_replay() {
        let mut p = CopyPipeline::default();
        p.begin(Ticket::fixture(1));
        let key = shepr_term::key::TerminalKey::new(
            KeyCode::Char('j'),
            crossterm::event::KeyModifiers::empty(),
        );
        assert!(
            p.enqueue(CopyInput::Key(key.clone(), Default::default()))
                .is_ok()
        );
        p.finish();
        assert!(!p.in_flight());
        assert!(matches!(p.take_queue().pop(), Some(CopyInput::Key(k, _)) if k == key));
    }
}
