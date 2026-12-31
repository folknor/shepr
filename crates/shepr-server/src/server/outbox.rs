//! Everything the server sends one client.
//!
//! A `ClientOutbox` owns the connection's queue, which the socket writer
//! thread drains: a bounded control lane (FIFO, items and bytes counted while
//! queued and in flight) and a one-frame surface slot that the writer takes
//! after control. Loop-side, it holds endpoint replies until the render pass
//! that follows their command has projected the change (`ReplyQueue`), and
//! remembers which presentation state the client was last told (`Told`).
//!
//! Closure is a state of the queue, not an event. Every way a connection ends
//! from the server side (control overflow, a failed socket write, a failed
//! health pong, an unencodable message, an explicit close) goes through
//! `OutboxQueue::end`, which shuts the socket and wakes the
//! server loop; the loop's reap then removes the client.

use super::ClientId;
use crate::limits::{
    CLIENT_CONTROL_QUEUE_MAX_BYTES, CLIENT_CONTROL_QUEUE_MAX_ITEMS, MAX_HELD_ENDPOINT_REPLIES,
    MAX_HELD_ENDPOINT_REPLY_BYTES,
};
use shepr_platform::ipc::LocalStream;
use shepr_protocol::{FramedMessage, ServerMessage};
use shepr_term::mouse::HostMouseCapture;
use std::collections::VecDeque;
use std::io;
use std::net::Shutdown;
use std::sync::mpsc::{SendError, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use tokio::sync::Notify;
use tracing::debug;

/// What happened to a message offered to a client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Queued,
    /// The outbox is closed (or never connected); nothing was queued.
    Closed,
}

/// What happened to a surface frame offered to a client.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SurfaceOffer {
    Queued,
    /// The writer has not taken the previous frame yet; nothing was queued.
    Occupied,
    Closed,
}

/// Everything the server sends one client. Owned by its `ClientConnection`
/// and deliberately not `Clone`: it owns the loop-side reply queue and told
/// state, and counts as one sender on the queue until it is dropped.
#[derive(Debug)]
pub(crate) struct ClientOutbox {
    sender: Arc<ControlSender>,
    replies: ReplyQueue,
    told: Told,
}

impl ClientOutbox {
    fn from_queue(queue: Arc<OutboxQueue>) -> Self {
        Self {
            sender: Arc::new(ControlSender { queue }),
            replies: ReplyQueue::default(),
            told: Told::default(),
        }
    }

    pub(crate) fn for_connection(
        client_id: ClientId,
        stream: LocalStream,
        wake: Arc<Notify>,
    ) -> Self {
        Self::from_queue(OutboxQueue::new_for_connection(client_id, stream, wake))
    }

    /// The queue the socket writer thread drains.
    pub(crate) fn queue_handle(&self) -> Arc<OutboxQueue> {
        Arc::clone(&self.sender.queue)
    }

    /// The reader thread's handle, for health pongs.
    pub(crate) fn control_sender(&self) -> Arc<ControlSender> {
        Arc::clone(&self.sender)
    }

    /// Whether the writer has closed. The loop reaps closed connections.
    pub(crate) fn is_closed(&self) -> bool {
        !self.sender.queue.lock_state().writer_alive
    }

    pub(crate) fn close(&self) {
        self.sender.queue.close_connection();
    }

    /// Drops a surface frame the writer has not taken yet.
    pub(crate) fn discard_pending_surface(&self) {
        self.sender.queue.discard_pending_render();
    }

    /// Only the last notice needs a barrier. Earlier refusals share its FIFO.
    pub(crate) fn shutdown(&self) -> Option<ClosingClient> {
        let notice = self.sender.frame(&ServerMessage::server_shutdown())?;
        Some(ClosingClient {
            ack: self.sender.queue.send_shutdown(notice.into_bytes())?,
            queue: Arc::clone(&self.sender.queue),
        })
    }

    pub(crate) fn surface_slot_free(&self) -> bool {
        let state = self.sender.queue.lock_state();
        state.writer_alive && state.render.is_none()
    }

    /// The only way a surface frame enters the slot.
    pub(crate) fn offer_surface(&self, framed: Vec<u8>) -> SurfaceOffer {
        match self.sender.queue.try_send_render(framed) {
            Ok(()) => SurfaceOffer::Queued,
            Err(TrySendError::Full(_)) => SurfaceOffer::Occupied,
            Err(TrySendError::Disconnected(_)) => SurfaceOffer::Closed,
        }
    }

    /// Encodes and queues a message on the control lane. A message past the
    /// lane's remaining budget closes the outbox (the slow-reader policy), as
    /// does one that cannot be encoded: the client could never receive it.
    pub(crate) fn send(&self, message: &ServerMessage) -> Delivery {
        self.sender.send(message)
    }
}

/// The outbox and reader share one sender. Only its last Arc ends input.
/// The writer and shutdown waiter hold the queue directly, so neither can
/// keep its own input open.
#[derive(Debug)]
pub(crate) struct ControlSender {
    queue: Arc<OutboxQueue>,
}

impl Drop for ControlSender {
    fn drop(&mut self) {
        self.queue.lock_state().senders_gone = true;
        self.queue.ready.notify_all();
    }
}

impl ControlSender {
    fn frame<M: serde::Serialize>(&self, message: &M) -> Option<FramedMessage> {
        if !self.queue.lock_state().writer_alive {
            return None;
        }
        match FramedMessage::encode(message) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                self.queue.fail(CloseCause::Encode(error.to_string()));
                None
            }
        }
    }

    #[must_use = "a closed client connection is reaped by the server loop"]
    pub(crate) fn send(&self, message: &ServerMessage) -> Delivery {
        let Some(framed) = self.frame(message) else {
            return Delivery::Closed;
        };
        if self.queue.send_control(framed.into_bytes()).is_ok() {
            Delivery::Queued
        } else {
            Delivery::Closed
        }
    }
}

/// A stuck write is interrupted when the shared deadline drops the waiter.
/// Successful writers exit independently as soon as their own lane drains.
#[derive(Debug)]
pub(crate) struct ClosingClient {
    pub(crate) ack: tokio::sync::oneshot::Receiver<()>,
    queue: Arc<OutboxQueue>,
}

impl Drop for ClosingClient {
    fn drop(&mut self) {
        // Socketless queues are drained by test observers after shutdown.
        if self.queue.has_socket {
            self.queue.close_connection();
        }
    }
}

#[derive(Debug)]
pub(crate) enum CloseCause {
    Departure,
    Control,
    HeldReplies { items: usize, bytes: usize },
    Encode(String),
    Write(io::Error),
}

/// One connection's queue, shared by its outbox, the reader's control sender
/// and the socket writer thread.
#[derive(Debug)]
pub(crate) struct OutboxQueue {
    client_id: Option<ClientId>,
    has_socket: bool,
    state: Mutex<OutboxQueueState>,
    ready: Condvar,
    shutdown_stream: Mutex<Option<LocalStream>>,
    max_control_items: usize,
    max_control_bytes: usize,
    /// The server loop's outbox wake: raised on close, and when the writer
    /// frees control-lane room a held reply is waiting for.
    wake: Arc<Notify>,
}

#[derive(Debug, Default)]
struct OutboxQueueState {
    control: VecDeque<ClientControlItem>,
    /// Queued and in-flight control items share the same bound.
    control_items: usize,
    /// Queued and in-flight control bytes share the same bound.
    control_bytes: usize,
    render: Option<Vec<u8>>,
    senders_gone: bool,
    writer_alive: bool,
    draining: bool,
    /// A held reply was handed back for lack of room; the writer wakes the
    /// loop when it next finishes a control item.
    room_wanted: bool,
}

#[derive(Debug)]
pub(crate) enum ClientWriteItem<'a> {
    Control(ChargedControl<'a>),
    Render(Vec<u8>),
}

#[derive(Debug)]
pub(crate) enum ClientControlItem {
    Data(Vec<u8>),
    Flush(tokio::sync::oneshot::Sender<()>),
}

impl ClientControlItem {
    fn bytes(&self) -> usize {
        match self {
            Self::Data(data) => data.len(),
            Self::Flush(_) => 0,
        }
    }
}

/// Moving the item out leaves the charge in scope through the write.
#[derive(Debug)]
pub(crate) struct ChargedControl<'a> {
    pub(crate) item: ClientControlItem,
    _charge: ControlCharge<'a>,
}

/// A dequeue transfers one outstanding charge to the writer. Close only
/// discards queued charges, so even a racing write releases its own once.
#[derive(Debug)]
struct ControlCharge<'a> {
    queue: &'a OutboxQueue,
    bytes: usize,
}

impl OutboxQueueState {
    fn release_control(&mut self, bytes: usize) {
        self.control_items -= 1;
        self.control_bytes -= bytes;
    }
}

impl Drop for ControlCharge<'_> {
    fn drop(&mut self) {
        let mut state = self.queue.lock_state();
        state.release_control(self.bytes);
        if state.room_wanted {
            state.room_wanted = false;
            self.queue.wake.notify_one();
        }
    }
}

impl OutboxQueue {
    fn new_for_connection(
        client_id: ClientId,
        shutdown_stream: LocalStream,
        wake: Arc<Notify>,
    ) -> Arc<Self> {
        Self::build(
            Some(client_id),
            Some(shutdown_stream),
            wake,
            CLIENT_CONTROL_QUEUE_MAX_ITEMS,
            CLIENT_CONTROL_QUEUE_MAX_BYTES,
        )
    }

    fn build(
        client_id: Option<ClientId>,
        shutdown_stream: Option<LocalStream>,
        wake: Arc<Notify>,
        max_control_items: usize,
        max_control_bytes: usize,
    ) -> Arc<Self> {
        Arc::new(Self {
            client_id,
            has_socket: shutdown_stream.is_some(),
            state: Mutex::new(OutboxQueueState {
                writer_alive: true,
                ..OutboxQueueState::default()
            }),
            ready: Condvar::new(),
            shutdown_stream: Mutex::new(shutdown_stream),
            max_control_items,
            max_control_bytes,
            wake,
        })
    }

    /// Whether `len` more control bytes fit the lane's remaining budget.
    fn control_fits(&self, state: &OutboxQueueState, len: usize) -> bool {
        state.control_items < self.max_control_items
            && len <= self.max_control_bytes.saturating_sub(state.control_bytes)
    }

    fn push_control(&self, state: &mut OutboxQueueState, item: ClientControlItem) {
        state.control_items += 1;
        state.control_bytes += item.bytes();
        state.control.push_back(item);
        self.ready.notify_one();
    }

    /// Queues `data` only if it fits the remaining budget. Otherwise hands it
    /// back without closing anything and asks the writer to wake the loop
    /// once it has drained an item, so a held reply waits loop-side for room
    /// instead of exceeding the backlog bound or closing the client.
    fn try_send_control_within_budget(&self, data: FramedMessage) -> Result<(), FramedMessage> {
        let mut state = self.lock_state();
        if !state.writer_alive || state.draining {
            return Err(data);
        }
        if !self.control_fits(&state, data.wire_len()) {
            if state.control_items == 0 {
                // Nothing is queued or in flight, so no drain will ever make
                // room: the reply is past the lane's whole budget, which
                // `response_message` rules out. Close rather than hold it
                // forever with its client waiting out its command timeout.
                self.end(state, CloseCause::Control, 1, data.wire_len());
                return Err(data);
            }
            state.room_wanted = true;
            return Err(data);
        }
        self.push_control(&mut state, ClientControlItem::Data(data.into_bytes()));
        Ok(())
    }

    pub(crate) fn send_control(&self, data: Vec<u8>) -> Result<(), SendError<Vec<u8>>> {
        let mut state = self.lock_state();
        if !state.writer_alive || state.draining {
            return Err(SendError(data));
        }
        // Control items share the byte budget while queued and in flight.
        // Immediate control traffic that exceeds the remaining budget closes
        // the connection. Held endpoint replies instead wait for lane room
        // (`try_send_control_within_budget`), without admitting any bytes
        // past this queued plus in-flight bound.
        if !self.control_fits(&state, data.len()) {
            self.end(state, CloseCause::Control, 1, data.len());
            return Err(SendError(data));
        }
        self.push_control(&mut state, ClientControlItem::Data(data));
        Ok(())
    }

    /// Queues a held reply at shutdown whatever room the lane has left. Closing
    /// a full lane here would lose the reply and the notice behind it.
    fn push_final_reply(&self, data: FramedMessage) -> Result<(), FramedMessage> {
        let mut state = self.lock_state();
        if !state.writer_alive || state.draining {
            return Err(data);
        }
        self.push_control(&mut state, ClientControlItem::Data(data.into_bytes()));
        Ok(())
    }

    // One fixed notice and its barrier have dedicated room beyond the normal
    // budget. Seal the lane under the same lock so no reader can interleave.
    fn send_shutdown(&self, notice: Vec<u8>) -> Option<tokio::sync::oneshot::Receiver<()>> {
        let (ack, receiver) = tokio::sync::oneshot::channel();
        let mut state = self.lock_state();
        if !state.writer_alive || state.draining {
            return None;
        }
        state.render = None;
        state.draining = true;
        self.push_control(&mut state, ClientControlItem::Data(notice));
        self.push_control(&mut state, ClientControlItem::Flush(ack));
        Some(receiver)
    }

    pub(crate) fn try_send_render(&self, data: Vec<u8>) -> Result<(), TrySendError<Vec<u8>>> {
        let mut state = self.lock_state();
        if !state.writer_alive || state.draining {
            return Err(TrySendError::Disconnected(data));
        }
        if state.render.is_some() {
            return Err(TrySendError::Full(data));
        }
        state.render = Some(data);
        self.ready.notify_one();
        Ok(())
    }

    fn discard_pending_render(&self) {
        let mut state = self.lock_state();
        state.render = None;
        self.ready.notify_all();
    }

    fn pop_control(&self, state: &mut OutboxQueueState) -> Option<ChargedControl<'_>> {
        let item = state.control.pop_front()?;
        let charge = ControlCharge {
            queue: self,
            bytes: item.bytes(),
        };
        Some(ChargedControl {
            item,
            _charge: charge,
        })
    }

    /// The writer thread's next item: control first, then the surface slot.
    /// A terminal flush ends the lane even while the reader holds a sender.
    pub(crate) fn recv(&self) -> Option<ClientWriteItem<'_>> {
        let mut state = self.lock_state();
        loop {
            if let Some(control) = self.pop_control(&mut state) {
                return Some(ClientWriteItem::Control(control));
            }
            if let Some(data) = state.render.take() {
                return Some(ClientWriteItem::Render(data));
            }
            if state.draining || state.senders_gone || !state.writer_alive {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Ordinary departures share the first-close gate with failures.
    /// The one place a connection ends from the server side: drops whatever
    /// is queued, shuts both socket directions so the reader and writer
    /// threads stop, and wakes the loop to reap the client. Idempotent: a
    /// second call shuts nothing again and stores no second wake.
    pub(crate) fn close_connection(&self) {
        self.fail(CloseCause::Departure);
    }

    pub(crate) fn fail(&self, cause: CloseCause) {
        self.end(self.lock_state(), cause, 0, 0);
    }

    fn end(
        &self,
        mut state: std::sync::MutexGuard<'_, OutboxQueueState>,
        cause: CloseCause,
        attempted_items: usize,
        attempted_bytes: usize,
    ) {
        if !state.writer_alive {
            return;
        }
        let (outstanding_items, outstanding_bytes) = match &cause {
            CloseCause::HeldReplies { items, bytes } => (*items, *bytes),
            _ => (state.control_items, state.control_bytes),
        };
        state.writer_alive = false;
        state.render = None;
        state.room_wanted = false;
        while let Some(item) = state.control.pop_front() {
            state.release_control(item.bytes());
        }
        self.ready.notify_all();
        drop(state);
        self.wake.notify_one();
        let stream = self
            .shutdown_stream
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(stream) = stream
            && let Err(error) = stream.shutdown(Shutdown::Both)
            && error.kind() != io::ErrorKind::NotConnected
        {
            debug!(error = %error, "failed to shut down client connection");
        }
        let Some(client_id) = self.client_id else {
            return;
        };
        match cause {
            CloseCause::Departure => debug!(?client_id, "client connection closed"),
            // A client that exits while output is on its way is no fault.
            CloseCause::Write(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                ) =>
            {
                debug!(?client_id, %error, "client left during a write");
            }
            CloseCause::Encode(error) => {
                shepr_platform::structured_log!(WARN, event = connection.message_encode, outcome = Error, ?client_id, %error, "failed to encode client message");
            }
            CloseCause::Write(error) => {
                shepr_platform::structured_log!(WARN, event = connection.write, outcome = Error, ?client_id, %error, "client write failed");
            }
            budget => {
                let (max_items, max_bytes) = match budget {
                    CloseCause::HeldReplies { .. } => {
                        (MAX_HELD_ENDPOINT_REPLIES, MAX_HELD_ENDPOINT_REPLY_BYTES)
                    }
                    _ => (self.max_control_items, self.max_control_bytes),
                };
                shepr_platform::structured_log!(
                    WARN,
                    event = connection.reply_budget,
                    outcome = Exhausted,
                    ?client_id,
                    ?budget,
                    outstanding_items,
                    outstanding_bytes,
                    attempted_items,
                    attempted_bytes,
                    max_items,
                    max_bytes,
                    "client queue budget exhausted"
                );
            }
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, OutboxQueueState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// How held replies enter the control lane.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ReleaseMode {
    /// Only into room the lane has; a reply that does not fit waits
    /// loop-side, with everything behind it, until the writer drains.
    WithinBudget,
    /// Past the lane's budget if need be: the connection is ending, the held
    /// bounds already limit these bytes, and the shutdown notice must follow
    /// the replies.
    Shutdown,
}

/// Endpoint replies held loop-side, in command order. Entries hold framed
/// bytes, so their size is known while they are held.
#[derive(Debug, Default)]
struct ReplyQueue {
    entries: VecDeque<FramedMessage>,
    /// Sum of every held buffer.
    held_bytes: usize,
}

impl ClientOutbox {
    /// Checks the held-reply bounds after an addition; past either, closes
    /// the outbox (a client that piles up replies past any legitimate
    /// backlog is dropped rather than buffered for).
    fn admission(&self, count: usize, bytes: usize) -> bool {
        if count > MAX_HELD_ENDPOINT_REPLIES || bytes > MAX_HELD_ENDPOINT_REPLY_BYTES {
            self.sender.queue.end(
                self.sender.queue.lock_state(),
                CloseCause::HeldReplies {
                    items: self.replies.entries.len(),
                    bytes: self.replies.held_bytes,
                },
                count.saturating_sub(self.replies.entries.len()),
                bytes.saturating_sub(self.replies.held_bytes),
            );
            false
        } else {
            true
        }
    }

    /// Holds a reply behind any earlier one until the next release, within
    /// the held-reply bounds. Encoding or held-budget failure closes the queue
    /// for the loop to reap.
    pub(crate) fn hold_reply(&mut self, message: &ServerMessage) {
        let Some(bytes) = self.sender.frame(message) else {
            return;
        };
        let total = self.replies.held_bytes.saturating_add(bytes.wire_len());
        if !self.admission(self.replies.entries.len().saturating_add(1), total) {
            return;
        }
        self.replies.held_bytes = total;
        self.replies.entries.push_back(bytes);
    }

    /// Moves held replies onto the control lane, in order, under `mode`.
    /// Within budget, stops at the first reply the lane has no room for. A
    /// closed queue wakes the loop to reap the client; a reply waiting for
    /// room also wakes it when the writer drains the lane.
    pub(crate) fn release_replies(&mut self, mode: ReleaseMode) {
        while let Some(bytes) = self.replies.entries.pop_front() {
            let len = bytes.wire_len();
            let result = match mode {
                ReleaseMode::WithinBudget => {
                    self.sender.queue.try_send_control_within_budget(bytes)
                }
                ReleaseMode::Shutdown => self.sender.queue.push_final_reply(bytes),
            };
            match result {
                Ok(()) => {
                    self.replies.held_bytes -= len;
                }
                Err(bytes) => {
                    self.replies.entries.push_front(bytes);
                    break;
                }
            }
        }
    }
}

/// What the control lane last told the client, so that sending a mode and
/// remembering it was sent are one operation. `None` is "not told since the
/// presentation was last reset".
#[derive(Debug, Default)]
struct Told {
    mouse_capture: Option<HostMouseCapture>,
    keyboard_report_all: Option<bool>,
}

impl ClientOutbox {
    /// Forgets everything told, so the next `tell_*` of each value sends it
    /// again (a surface activation or a host-effects replay requests them).
    pub(crate) fn forget_presentation(&mut self) {
        self.told = Told::default();
    }

    pub(crate) fn tell_mouse_capture(&mut self, mode: HostMouseCapture) {
        if self.told.mouse_capture == Some(mode) {
            return;
        }
        let result = self.send(&ServerMessage::MouseCapture { mode });
        if result == Delivery::Queued {
            self.told.mouse_capture = Some(mode);
        }
    }

    pub(crate) fn tell_keyboard_report_all(&mut self, enabled: bool) {
        if self.told.keyboard_report_all == Some(enabled) {
            return;
        }
        let result = self.send(&ServerMessage::ClientShellKeyboardReportAll { enabled });
        if result == Delivery::Queued {
            self.told.keyboard_report_all = Some(enabled);
        }
    }
}

#[cfg(test)]
pub(crate) use tests::RenderLaneReceiver;

#[cfg(test)]
impl ClientOutbox {
    /// A closed outbox for fixtures. It follows the same reap policy as a
    /// connection whose writer has exited.
    pub(crate) fn detached() -> Self {
        let queue = OutboxQueue::with_limits(
            None,
            Arc::new(Notify::new()),
            CLIENT_CONTROL_QUEUE_MAX_ITEMS,
            CLIENT_CONTROL_QUEUE_MAX_BYTES,
        );
        queue.close_connection();
        Self::from_queue(queue)
    }

    pub(crate) fn held_reply_count(&self) -> usize {
        self.replies.entries.len()
    }

    pub(crate) fn told_mouse_capture(&self) -> Option<HostMouseCapture> {
        self.told.mouse_capture
    }

    pub(crate) fn told_keyboard_report_all(&self) -> Option<bool> {
        self.told.keyboard_report_all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    /// How often a test reader re-checks the queue. The queue's condvar wakes one
    /// waiter, and a test can have two (the control drain and a render read), so
    /// test readers poll rather than rely on being the one woken.
    const TEST_LANE_POLL: Duration = Duration::from_millis(2);

    /// The test side of a writer's render slot, read the way the socket writer
    /// thread takes it. Mirrors the `std::sync::mpsc::Receiver` methods tests use.
    #[derive(Debug)]
    pub(crate) struct RenderLaneReceiver {
        queue: Arc<OutboxQueue>,
    }

    impl RenderLaneReceiver {
        pub(crate) fn try_recv(&self) -> Result<Vec<u8>, std::sync::mpsc::TryRecvError> {
            self.queue.take_render_for_test()
        }

        pub(crate) fn recv(&self) -> Result<Vec<u8>, std::sync::mpsc::RecvError> {
            loop {
                match self.queue.take_render_for_test() {
                    Ok(data) => return Ok(data),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        return Err(std::sync::mpsc::RecvError);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.queue.wait_for_test(TEST_LANE_POLL);
                    }
                }
            }
        }

        pub(crate) fn recv_timeout(
            &self,
            timeout: Duration,
        ) -> Result<Vec<u8>, std::sync::mpsc::RecvTimeoutError> {
            let deadline = std::time::Instant::now() + timeout;
            loop {
                match self.queue.take_render_for_test() {
                    Ok(data) => return Ok(data),
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        return Err(std::sync::mpsc::RecvTimeoutError::Disconnected);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(std::sync::mpsc::RecvTimeoutError::Timeout);
                }
                self.queue
                    .wait_for_test(TEST_LANE_POLL.min(deadline.saturating_duration_since(now)));
            }
        }
    }

    impl ClientOutbox {
        /// An attached outbox nobody drains, raising `wake` like a connection.
        pub(crate) fn test_buffered(wake: Arc<Notify>, max_items: usize, max_bytes: usize) -> Self {
            Self::from_queue(OutboxQueue::with_limits(None, wake, max_items, max_bytes))
        }

        /// A writer over the production queue whose far side a test reads in
        /// place of the socket writer thread: control items arrive on the
        /// returned channel (flush barriers are acknowledged as they are
        /// reached), and the render slot is read through [`RenderLaneReceiver`].
        /// The server side sends through exactly the code production uses, so the
        /// one-slot render backpressure a test sees is the real one: a render the
        /// test has not read keeps the slot full.
        pub(crate) fn test_pair() -> (Self, std::sync::mpsc::Receiver<Vec<u8>>, RenderLaneReceiver)
        {
            let queue = OutboxQueue::with_limits(
                None,
                Arc::new(Notify::new()),
                CLIENT_CONTROL_QUEUE_MAX_ITEMS,
                CLIENT_CONTROL_QUEUE_MAX_BYTES,
            );
            let writer = ClientOutbox::from_queue(Arc::clone(&queue));
            let (control_tx, control_rx) = std::sync::mpsc::channel();
            let drain = Arc::clone(&queue);
            std::thread::spawn(move || {
                while let Some(control) = drain.recv_control_for_test() {
                    match control.item {
                        ClientControlItem::Data(data) => {
                            if control_tx.send(data).is_err() {
                                // The test dropped its control receiver: the
                                // client is gone, as a failed socket write says.
                                drain.close_connection();
                                return;
                            }
                        }
                        ClientControlItem::Flush(ack) => {
                            // Same contract as the socket writer: a waiter that
                            // stopped waiting dropped its receiver, and the
                            // barrier was reached either way.
                            ack.send(()).ok();
                        }
                    }
                }
            });
            (writer, control_rx, RenderLaneReceiver { queue })
        }
    }

    /// The far side of the queue as a test reads it, standing in for
    /// `client_writer_loop`. Only the consumer side is replaced; every send goes
    /// through the production methods above.
    impl OutboxQueue {
        /// The next control item, or `None` once the lane can produce no more.
        fn recv_control_for_test(&self) -> Option<ChargedControl<'_>> {
            let mut state = self.lock_state();
            loop {
                if let Some(item) = self.pop_control(&mut state) {
                    return Some(item);
                }
                if state.senders_gone || !state.writer_alive {
                    return None;
                }
                state = self
                    .ready
                    .wait_timeout(state, TEST_LANE_POLL)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
        }

        /// Takes the render slot, as the writer thread does before writing it.
        fn take_render_for_test(&self) -> Result<Vec<u8>, std::sync::mpsc::TryRecvError> {
            let mut state = self.lock_state();
            if let Some(data) = state.render.take() {
                return Ok(data);
            }
            if state.senders_gone || !state.writer_alive {
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            } else {
                Err(std::sync::mpsc::TryRecvError::Empty)
            }
        }

        fn wait_for_test(&self, timeout: Duration) {
            let state = self.lock_state();
            drop(
                self.ready
                    .wait_timeout(state, timeout)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }

    /// A queue with its own wake and no socket, as the tests drive it.
    fn test_queue(max_items: usize, max_bytes: usize) -> Arc<OutboxQueue> {
        OutboxQueue::with_limits(None, Arc::new(Notify::new()), max_items, max_bytes)
    }

    fn test_queue_writer() -> (ClientOutbox, Arc<OutboxQueue>) {
        let queue = test_queue(
            CLIENT_CONTROL_QUEUE_MAX_ITEMS,
            CLIENT_CONTROL_QUEUE_MAX_BYTES,
        );
        (ClientOutbox::from_queue(Arc::clone(&queue)), queue)
    }

    fn single_frame(message: &ServerMessage) -> Vec<u8> {
        shepr_protocol::encode_frame(message).expect("frame")
    }

    impl ClosingClient {
        pub(crate) fn wait_for_ack(mut self) {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("test runtime")
                .block_on(&mut self.ack)
                .expect("shutdown flushed");
        }
    }

    impl OutboxQueue {
        pub(super) fn with_limits(
            shutdown_stream: Option<LocalStream>,
            wake: Arc<Notify>,
            max_control_items: usize,
            max_control_bytes: usize,
        ) -> Arc<Self> {
            Self::build(
                None,
                shutdown_stream,
                wake,
                max_control_items,
                max_control_bytes,
            )
        }
    }

    #[test]
    fn competing_overflows_report_the_first_budget_once() {
        use crate::server::log_capture::Capture;

        let queue = OutboxQueue::build(
            Some(ClientId::test_new(42)),
            None,
            Arc::new(Notify::new()),
            2,
            4,
        );
        queue.send_control(vec![1; 3]).expect("first item");
        let events = Arc::new(Mutex::new(Vec::new()));
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    tracing::subscriber::with_default(Capture(Arc::clone(&events)), || {
                        barrier.wait();
                        assert!(queue.send_control(vec![2; 2]).is_err());
                        queue.close_connection();
                    });
                });
            }
        });
        let logs = events.lock().expect("capture");
        assert_eq!(logs.len(), 1);
        for field in [
            "client_id",
            "42",
            "Control",
            "outstanding_items=1",
            "outstanding_bytes=3",
            "attempted_items=1",
            "attempted_bytes=2",
            "max_items=2",
            "max_bytes=4",
        ] {
            assert!(logs[0].contains(field), "{field} missing from {logs:?}");
        }
    }

    #[test]
    fn terminal_flush_discards_render_and_ends_with_a_live_reader() {
        let reply = single_frame(&payload("reply"));
        let queue = test_queue(1, reply.len());
        let writer = ClientOutbox::from_queue(Arc::clone(&queue));
        let reader = writer.control_sender();
        queue.try_send_render(vec![1]).expect("pending render");
        assert_eq!(writer.send(&payload("reply")), Delivery::Queued);
        let closing = writer.shutdown().expect("shutdown");
        assert_eq!(reader.send(&payload("late")), Delivery::Closed);
        for expected in [reply, single_frame(&ServerMessage::server_shutdown())] {
            let Some(ClientWriteItem::Control(control)) = queue.recv() else {
                panic!("expected control item");
            };
            let ClientControlItem::Data(bytes) = control.item else {
                panic!("expected control frame");
            };
            assert_eq!(bytes, expected);
        }
        {
            let Some(ClientWriteItem::Control(control)) = queue.recv() else {
                panic!("expected control item");
            };
            let ClientControlItem::Flush(ack) = control.item else {
                panic!("expected terminal flush");
            };
            assert_eq!(queue.lock_state().control_items, 1);
            assert_eq!(queue.lock_state().control_bytes, 0);
            ack.send(()).expect("waiter alive");
        }
        assert_eq!(queue.lock_state().control_items, 0);
        assert!(queue.recv().is_none());
        closing.wait_for_ack();
    }

    #[test]
    fn client_writer_queue_keeps_render_slot_bounded() {
        let (writer, _queue) = test_queue_writer();
        let first = single_frame(&payload("first"));
        let second = single_frame(&payload("second"));

        writer
            .queue_handle()
            .try_send_render(first)
            .expect("first render fits");
        assert!(matches!(
            writer.queue_handle().try_send_render(second),
            Err(TrySendError::Full(_))
        ));
    }

    #[test]
    fn client_control_queue_bounds_outstanding_bytes_and_items() {
        let queue = test_queue(2, 5);
        let writer = ClientOutbox::from_queue(Arc::clone(&queue));
        writer
            .queue_handle()
            .send_control(vec![b'x'; 5])
            .expect("message within the byte bound fits");
        let Some(ClientWriteItem::Control(control)) = queue.recv() else {
            panic!("expected control item");
        };
        let ClientControlItem::Data(data) = control.item else {
            panic!("expected the queued control message");
        };
        assert_eq!(data.len(), 5);
        assert!(matches!(
            writer.queue_handle().send_control(vec![b'y']),
            Err(SendError(_))
        ));
        assert!(matches!(
            writer.queue_handle().try_send_render(vec![b'z']),
            Err(TrySendError::Disconnected(_))
        ));

        let queue = test_queue(2, 10);
        let writer = ClientOutbox::from_queue(Arc::clone(&queue));
        writer
            .queue_handle()
            .send_control(vec![b'a'])
            .expect("first item fits");
        writer
            .queue_handle()
            .send_control(vec![b'b'])
            .expect("second item fits");
        let _in_flight = queue.recv().expect("in-flight control");
        assert!(matches!(
            writer.queue_handle().send_control(vec![b'c']),
            Err(SendError(_))
        ));
    }

    #[test]
    fn client_control_queue_closes_when_endpoint_reply_exceeds_remaining_byte_budget() {
        let reply =
            shepr_protocol::encode_message(&crate::server::client_commands::response_message(
                shepr_test_fixtures::fixed_boot_id(1),
                shepr_protocol::RequestId::allocate(),
                Ok(shepr_protocol::command::EndpointReply::Done),
            ))
            .expect("endpoint response frames");
        let byte_cap = reply.len();
        let empty_queue = test_queue(4, byte_cap);
        let empty_writer = ClientOutbox::from_queue(Arc::clone(&empty_queue));
        empty_writer
            .queue_handle()
            .send_control(reply.clone())
            .expect("the endpoint reply fits an empty queue");

        let queue = test_queue(4, byte_cap);
        let writer = ClientOutbox::from_queue(Arc::clone(&queue));

        writer
            .queue_handle()
            .send_control(vec![b'x'])
            .expect("first control item fits");
        assert!(matches!(
            writer.queue_handle().send_control(reply),
            Err(SendError(_))
        ));
        assert!(matches!(
            writer.queue_handle().try_send_render(vec![b'z']),
            Err(TrySendError::Disconnected(_))
        ));
    }

    fn queued_outbox() -> ClientOutbox {
        ClientOutbox::from_queue(test_queue(
            CLIENT_CONTROL_QUEUE_MAX_ITEMS,
            CLIENT_CONTROL_QUEUE_MAX_BYTES,
        ))
    }

    /// A control message carrying `value`, for tests that need a distinct
    /// payload of a chosen size.
    fn payload(value: &str) -> ServerMessage {
        ServerMessage::Clipboard {
            data: value.as_bytes().to_vec(),
        }
    }

    #[tokio::test]
    async fn control_overflow_closes_the_outbox_and_wakes_the_loop() {
        let queue = test_queue(1, 1);
        let outbox = ClientOutbox::from_queue(Arc::clone(&queue));
        assert_eq!(outbox.send(&payload("too large")), Delivery::Closed);
        assert!(outbox.is_closed());
        tokio::time::timeout(Duration::from_millis(100), queue.wake.notified())
            .await
            .expect("close wakes loop");
    }

    #[tokio::test]
    async fn a_closed_outbox_refuses_every_later_send_and_closing_twice_is_a_no_op() {
        let outbox = queued_outbox();
        outbox.close();
        outbox.sender.queue.wake.notified().await;
        assert_eq!(outbox.send(&payload("late")), Delivery::Closed);
        assert_eq!(outbox.offer_surface(vec![1]), SurfaceOffer::Closed);
        outbox.close();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(10),
                outbox.sender.queue.wake.notified()
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn a_closed_fixture_outbox_refuses_sends_and_is_reaped() {
        let outbox = ClientOutbox::detached();
        assert!(outbox.is_closed());
        assert_eq!(outbox.send(&payload("late")), Delivery::Closed);
        assert_eq!(outbox.offer_surface(vec![1]), SurfaceOffer::Closed);
    }

    #[test]
    fn held_replies_leave_in_command_order() {
        let mut outbox = queued_outbox();
        outbox.hold_reply(&payload("first"));
        outbox.hold_reply(&payload("second"));
        assert_eq!(outbox.held_reply_count(), 2);
        assert!(outbox.sender.queue.lock_state().control.is_empty());
        outbox.release_replies(ReleaseMode::WithinBudget);
        assert_eq!(outbox.held_reply_count(), 0);
        for expected in ["first", "second"] {
            let Some(ClientWriteItem::Control(control)) = outbox.sender.queue.recv() else {
                panic!("expected control item");
            };
            let ClientControlItem::Data(data) = control.item else {
                panic!("control reply");
            };
            let message: ServerMessage =
                shepr_protocol::read_message(&mut data.as_slice()).expect("decode");
            assert_eq!(message, payload(expected));
        }
    }

    #[test]
    fn held_reply_count_over_the_bound_closes_the_outbox() {
        let mut outbox = queued_outbox();
        for _ in 0..MAX_HELD_ENDPOINT_REPLIES {
            outbox.hold_reply(&payload("held"));
            assert!(!outbox.is_closed());
        }
        outbox.hold_reply(&payload("overflow"));
        assert!(outbox.is_closed());
    }

    #[test]
    fn held_reply_bytes_over_the_bound_closes_the_outbox() {
        let mut outbox = queued_outbox();
        let message = payload(&"x".repeat(MAX_HELD_ENDPOINT_REPLY_BYTES / 2));
        outbox.hold_reply(&message);
        assert!(!outbox.is_closed());
        outbox.hold_reply(&message);
        assert!(outbox.is_closed());
    }

    #[tokio::test]
    async fn a_reply_that_fits_the_lane_waits_for_room_instead_of_closing() {
        let bytes = shepr_protocol::encode_message(&payload("reply")).expect("frame");
        let queue = test_queue(2, bytes.len());
        let mut outbox = ClientOutbox::from_queue(Arc::clone(&queue));
        queue.send_control(vec![1]).expect("occupy part of budget");
        let in_flight = queue.recv().expect("in flight");
        outbox.hold_reply(&payload("reply"));
        outbox.release_replies(ReleaseMode::WithinBudget);
        assert_eq!(outbox.held_reply_count(), 1);
        assert_eq!(outbox.replies.held_bytes, bytes.len());
        assert_eq!(queue.lock_state().control_bytes, 1);
        assert!(!outbox.is_closed());
        drop(in_flight); // Abandon before writing.
        tokio::time::timeout(Duration::from_millis(100), queue.wake.notified())
            .await
            .expect("lane room wakes loop");
        outbox.release_replies(ReleaseMode::WithinBudget);
        assert_eq!(outbox.held_reply_count(), 0);
        assert!(!outbox.is_closed());
    }

    #[test]
    fn close_discards_only_queued_charges_while_a_write_is_in_flight() {
        let queue = test_queue(2, 5);
        queue.send_control(vec![1; 3]).expect("first");
        queue.send_control(vec![2; 2]).expect("second");
        let in_flight = queue.recv().expect("first item");
        std::thread::scope(|scope| {
            scope.spawn(|| queue.close_connection());
        });
        assert_eq!(queue.lock_state().control_items, 1);
        assert_eq!(queue.lock_state().control_bytes, 3);
        drop(in_flight);
        assert_eq!(queue.lock_state().control_items, 0);
        assert_eq!(queue.lock_state().control_bytes, 0);
    }

    #[test]
    fn a_reply_past_the_whole_lane_closes_instead_of_waiting_forever() {
        let bytes = shepr_protocol::encode_message(&payload("reply")).expect("frame");
        let mut outbox = ClientOutbox::from_queue(test_queue(2, bytes.len() - 1));
        outbox.hold_reply(&payload("reply"));
        assert!(!outbox.is_closed());
        outbox.release_replies(ReleaseMode::WithinBudget);
        assert!(outbox.is_closed());
    }

    #[test]
    fn told_values_send_only_changes_and_forget_on_presentation_reset() {
        let mut outbox = queued_outbox();
        outbox.tell_mouse_capture(HostMouseCapture::Pixels);
        outbox.tell_keyboard_report_all(false);
        outbox.tell_mouse_capture(HostMouseCapture::Pixels);
        outbox.tell_keyboard_report_all(false);
        assert_eq!(outbox.sender.queue.lock_state().control_items, 2);
        outbox.forget_presentation();
        outbox.tell_mouse_capture(HostMouseCapture::Pixels);
        outbox.tell_keyboard_report_all(false);
        assert_eq!(outbox.sender.queue.lock_state().control_items, 4);
    }

    #[test]
    fn the_surface_slot_holds_one_frame_and_frees_when_the_writer_takes_it() {
        let outbox = queued_outbox();
        assert!(outbox.surface_slot_free());
        assert_eq!(outbox.offer_surface(vec![1]), SurfaceOffer::Queued);
        assert!(!outbox.surface_slot_free());
        assert_eq!(outbox.offer_surface(vec![2]), SurfaceOffer::Occupied);
        assert!(
            matches!(outbox.sender.queue.recv(), Some(ClientWriteItem::Render(data)) if data == vec![1])
        );
        assert!(outbox.surface_slot_free());
    }

    #[test]
    fn an_unencodable_message_closes_the_outbox() {
        struct Unencodable;
        impl serde::Serialize for Unencodable {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("injected encoding failure"))
            }
        }
        let outbox = queued_outbox();
        assert!(outbox.sender.frame(&Unencodable).is_none());
        assert!(outbox.is_closed());
        assert_eq!(outbox.send(&payload("later")), Delivery::Closed);
    }

    #[test]
    fn shutdown_delivers_held_replies_and_the_notice_past_a_full_lane() {
        let first = single_frame(&payload("first"));
        let queue = test_queue(1, first.len());
        let mut outbox = ClientOutbox::from_queue(Arc::clone(&queue));
        assert_eq!(outbox.send(&payload("first")), Delivery::Queued);
        outbox.hold_reply(&payload("held"));
        outbox.release_replies(ReleaseMode::Shutdown);
        assert_eq!(outbox.held_reply_count(), 0);
        let _closing = outbox.shutdown().expect("shutdown");
        let held = single_frame(&payload("held"));
        let notice = single_frame(&ServerMessage::server_shutdown());
        for expected in [first, held, notice] {
            let Some(ClientWriteItem::Control(control)) = queue.recv() else {
                panic!("expected control item");
            };
            let ClientControlItem::Data(bytes) = control.item else {
                panic!("expected control frame");
            };
            assert_eq!(bytes, expected);
        }
        assert!(matches!(
            queue.recv(),
            Some(ClientWriteItem::Control(ChargedControl {
                item: ClientControlItem::Flush(_),
                ..
            }))
        ));
    }

    #[test]
    fn shutdown_release_admits_replies_ahead_of_the_shutdown_notice() {
        let mut outbox = queued_outbox();
        outbox.hold_reply(&payload("reply"));
        outbox.release_replies(ReleaseMode::Shutdown);
        assert_eq!(outbox.send(&payload("shutdown")), Delivery::Queued);
        for expected in ["reply", "shutdown"] {
            let Some(ClientWriteItem::Control(control)) = outbox.sender.queue.recv() else {
                panic!("expected control item");
            };
            let ClientControlItem::Data(bytes) = control.item else {
                panic!("control item");
            };
            let actual: ServerMessage =
                shepr_protocol::read_message(&mut bytes.as_slice()).expect("decode");
            assert_eq!(actual, payload(expected));
        }
    }
}
