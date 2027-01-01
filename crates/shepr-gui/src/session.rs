//! Only the latest presentation crosses to GPUI. The worker owns the socket,
//! drives timers even when the window is idle and never waits for paint.
use shepr_client::{
    ClientEndpointId, MachineAction, WindowAction, WindowDestination, WindowReceipt, WindowSession,
};
use shepr_core::geometry::HostGeometry;
use shepr_launch::{guidance, restart::RestartDecision};
use shepr_protocol::FrameData;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{mpsc, watch};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panes {
    Hidden,
    Opening,
    Visible,
}

use shepr_client::WindowTarget;
use shepr_protocol::{
    ClientShellAgent,
    command::{CommandKind, InterruptOutcome, Observation},
    names,
};
use tokio::sync::oneshot;

/// The answer to one Master request. A channel that closes without one means
/// the request was dispatched and its delivery is unknown.
pub(super) enum MasterReply {
    Answer(String),
    /// Never dispatched, so the server cannot have acted on it.
    NotSent,
}

/// The answer to one dictation. A channel that closes without one means the
/// words were sent and their delivery is unknown.
pub(super) enum SpeechReply {
    /// Never sent.
    Refused,
    /// The server wrote nothing, and says why.
    Rejected(String),
    Queued,
}

pub(super) enum Verification {
    Live,
    Changed,
    NoFrame,
}

/// One allocation per observation, even if the same boot is offered twice.
/// The worker retains the observed server for the conditional stop.
#[derive(Clone)]
pub(super) struct RestartOffer(Arc<String>);

impl RestartOffer {
    pub(super) fn message(&self) -> &str {
        &self.0
    }
}

impl PartialEq for RestartOffer {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(super) enum Action {
    Verify(
        WindowTarget,
        shepr_client::MasterPane,
        oneshot::Sender<Verification>,
    ),
    Speech(
        WindowDestination,
        String,
        shepr_protocol::DictationIntent,
        oneshot::Sender<SpeechReply>,
    ),
    Master(WindowTarget, String, oneshot::Sender<MasterReply>),
    Names(WindowTarget, names::Query, oneshot::Sender<names::Answer>),
    Interrupt(
        WindowTarget,
        ClientShellAgent,
        u64,
        oneshot::Sender<InterruptOutcome>,
    ),
    Reattach(HostGeometry, Panes),
    Resize(HostGeometry),
    Panes(Panes),
    Decide(RestartOffer, RestartDecision),
    Dispatch(WindowAction),
    Machine(ClientEndpointId, MachineAction),
    Close,
}

pub(super) struct Surface {
    pub frame: FrameData,
    pub accent: shepr_protocol::WireColor,
    pub destination: WindowDestination,
    pub modal_paste: bool,
    receipt: Mutex<Option<WindowReceipt>>,
}

impl Surface {
    // Only paint consumes this exact surface's receipt. The slot has no
    // intermediate state to repair after poison, just pending or taken.
    pub(super) fn take_receipt(&self) -> Option<WindowReceipt> {
        self.receipt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn pending(&self) -> bool {
        self.receipt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }
}

#[derive(Clone, Default)]
pub(super) struct Display {
    pub nav: Arc<crate::sidebar::Navigation>,
    pub accounts: Arc<Vec<shepr_client::usage::Account>>,
    pub codex_reset: Option<shepr_protocol::usage::CodexReset>,
    pub split_cursor: Option<shepr_protocol::PaneSurfaceSplitDirection>,
    /// Kept apart from the surface, which is parked while Master is open.
    pub collapsed: bool,
    pub surface: Option<Arc<Surface>>,
    parked: Option<Arc<Surface>>,
    pub reattach: bool,
    pub detached: bool,
    pub status: String,
    pub startup: String,
    pub dialog: Option<Arc<crate::login::Dialog>>,
    pub question: Option<RestartOffer>,
    /// The latest pane copy wins between watch reads. Clones of a snapshot
    /// share one delivery even when unrelated updates republish it.
    clipboard: Option<Arc<Mutex<Option<String>>>>,
}

// Only wakeups cross the channel. Keep the bounded FIFO available to
// producers so adjacent motion and geometry updates can replace one another.
use crate::limits::{WINDOW_ACTION_BYTES as BYTES, WINDOW_ACTIONS as ACTIONS};

#[derive(Default)]
struct Queue {
    items: std::collections::VecDeque<Action>,
    bytes: usize,
    refused: bool,
    closing: bool,
}

#[derive(Clone)]
pub(super) struct Sender {
    queue: Arc<std::sync::Mutex<Queue>>,
    wake: mpsc::Sender<()>,
}

struct Receiver {
    queue: Arc<std::sync::Mutex<Queue>>,
    wake: mpsc::Receiver<()>,
}

fn channel() -> (Sender, Receiver) {
    let queue = Arc::new(std::sync::Mutex::new(Queue::default()));
    let (wake, rx) = mpsc::channel(1);
    (
        Sender {
            queue: Arc::clone(&queue),
            wake,
        },
        Receiver { queue, wake: rx },
    )
}

impl Action {
    fn bytes(&self) -> usize {
        use shepr_client::WindowInput;
        match self {
            Self::Names(_, query, _) => match &query.operation {
                names::Operation::Vocabulary { .. } => 0,
                names::Operation::Match { text, triggers } => triggers.iter().fold(
                    text.capacity().saturating_add(
                        triggers.capacity() * std::mem::size_of::<(String, names::Kind)>(),
                    ),
                    |sum, (word, _)| sum.saturating_add(word.capacity()),
                ),
            },
            Self::Decide(offer, _) => offer.0.capacity(),
            Self::Speech(_, text, ..)
            | Self::Master(_, text, _)
            | Self::Dispatch(WindowAction::Host(
                _,
                WindowInput::Commit(text) | WindowInput::Paste(text),
            )) => text.capacity(),
            Self::Dispatch(WindowAction::Host(_, WindowInput::Mouse { primary, .. })) => {
                primary.as_ref().map_or(0, String::capacity)
            }
            Self::Dispatch(WindowAction::Host(_, WindowInput::Key(key))) => {
                key.generated_text_capacity()
            }
            _ => 0,
        }
    }

    /// State the worker must learn. Losing it would leave a pane hidden, at the
    /// wrong size or focused, or leave a program seeing a key or button held.
    fn kept(&self) -> bool {
        self.replaces(self)
    }

    /// Whether only the newer of two kept actions matters.
    fn replaces(&self, old: &Self) -> bool {
        match (self, old) {
            (Self::Resize(_), Self::Resize(_))
            | (Self::Panes(_), Self::Panes(_))
            | (Self::Dispatch(WindowAction::Focus(_)), Self::Dispatch(WindowAction::Focus(_))) => {
                true
            }
            (
                Self::Dispatch(WindowAction::Host(to, input)),
                Self::Dispatch(WindowAction::Host(old_to, old)),
            ) => to == old_to && same_release(input, old),
            _ => false,
        }
    }

    fn motion(&self) -> Option<&WindowDestination> {
        use shepr_client::WindowInput;
        if let Self::Dispatch(WindowAction::Host(
            dest,
            WindowInput::Mouse {
                kind: shepr_protocol::ClientMouseKind::Moved,
                ..
            },
        )) = self
        {
            Some(dest)
        } else {
            None
        }
    }
}

/// Whether both release the same key or button.
fn same_release(new: &shepr_client::WindowInput, old: &shepr_client::WindowInput) -> bool {
    use shepr_client::WindowInput;
    use shepr_protocol::{ClientKeyKind, ClientMouseKind};
    let released = |kind| ClientKeyKind::from_host(kind) == ClientKeyKind::Release;
    match (new, old) {
        (WindowInput::Key(new), WindowInput::Key(old)) => {
            new.code == old.code && released(new.kind()) && released(old.kind())
        }
        (
            WindowInput::Mouse {
                kind: ClientMouseKind::Up(new),
                ..
            },
            WindowInput::Mouse {
                kind: ClientMouseKind::Up(old),
                ..
            },
        ) => new == old,
        _ => false,
    }
}

impl Sender {
    pub(super) fn clear_refusal(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.refused = false;
        }
    }

    pub(super) fn refused(&self) -> bool {
        self.queue.lock().is_ok_and(|q| q.refused)
    }

    pub(super) fn send(&self, action: Action) -> Result<(), ()> {
        let mut q = self.queue.lock().map_err(|_| ())?;
        if q.closing || self.wake.is_closed() {
            q.refused = true;
            return Err(());
        }
        if matches!(action, Action::Close) {
            q.closing = true;
        } else if let Some(last) = q.items.back()
            && (matches!((last, &action), (Action::Resize(_), Action::Resize(_)))
                || action.motion().is_some() && last.motion() == action.motion())
            && let Some(old) = q.items.pop_back()
        {
            q.bytes -= old.bytes();
        }
        let bytes = action.bytes();
        let full = q.items.len() >= ACTIONS;
        if action.kept() {
            if full
                && let Some(at) = q.items.iter().position(|old| action.replaces(old))
                && let Some(old) = q.items.remove(at)
            {
                q.bytes -= old.bytes();
            }
        } else if matches!(
            action,
            Action::Close | Action::Dispatch(WindowAction::Drawn(_))
        ) {
            // The worker composes no frame while it is stalled, so the receipts
            // that can wait here are few. A lost one could stop a pane from drawing.
        } else if full || bytes > BYTES.saturating_sub(q.bytes) {
            // A refused paste is still on the clipboard.
            q.refused = true;
            return Err(());
        }
        q.bytes += bytes;
        q.items.push_back(action);
        // A full wake channel already guarantees a drain.
        if let Err(mpsc::error::TrySendError::Closed(())) = self.wake.try_send(()) {
            q.items.clear();
            q.bytes = 0;
            q.refused = true;
            return Err(());
        }
        Ok(())
    }
}

impl Receiver {
    fn discard(&self, action: Action, updates: &watch::Sender<Display>) {
        // The old surface is gone. Its receipts and releases have no
        // destination. Reattach carries current geometry and visibility.
        if action.kept()
            || action.motion().is_some()
            || matches!(action, Action::Dispatch(WindowAction::Drawn(_)))
        {
            return;
        }
        if let Action::Speech(_, _, _, reply) = action {
            let _result = reply.send(SpeechReply::Refused);
        }
        if let Ok(mut queue) = self.queue.lock() {
            queue.refused = true;
        }
        updates.send_modify(|_| {});
    }

    fn pop(&self) -> Option<Action> {
        let mut q = self.queue.lock().ok()?;
        let action = q.items.pop_front()?;
        q.bytes -= action.bytes();
        Some(action)
    }

    async fn recv(&mut self) -> Option<Action> {
        loop {
            if let Some(action) = self.pop() {
                return Some(action);
            }
            self.wake.recv().await?;
        }
    }

    fn blocking_recv(&mut self) -> Option<Action> {
        loop {
            if let Some(action) = self.pop() {
                return Some(action);
            }
            self.wake.blocking_recv()?;
        }
    }
}

pub(super) fn start(
    grid: HostGeometry,
    startup: String,
    config: shepr_config::ValidatedClientConfig,
) -> (
    Sender,
    watch::Receiver<Display>,
    std::io::Result<crate::Worker>,
) {
    let (tx, rx) = channel();
    let (updates, display) = watch::channel(Display {
        status: "Connecting to the local server".into(),
        startup,
        ..Default::default()
    });
    let worker = std::thread::Builder::new().spawn(move || {
        let result = connect(grid, rx, &updates, &config).map_err(|error| error.to_string());
        if let Err(error) = &result {
            updates.send_modify(|d| d.offline(error.clone(), false));
        }
        shepr_remote::release_ssh_resources_before_exit(shepr_remote::SSH_CLEANUP_GRACE);
        updates.send_modify(|d| d.detached = true);
        result
    });
    (tx, display, worker)
}

fn connect(
    mut grid: HostGeometry,
    mut actions: Receiver,
    updates: &watch::Sender<Display>,
    config: &shepr_config::ValidatedClientConfig,
) -> Result<(), Box<dyn std::error::Error>> {
    // Layout recovery is local even while the first attach is waiting.
    updates.send_modify(|d| {
        d.nav = Arc::new(crate::sidebar::Navigation::disconnected(Some(Arc::clone(
            &config.window_keys,
        ))));
    });
    // The first background attach doubles as the login check. A refusal
    // parks that supervisor until the operator chooses Log in.
    let machines = config.machines();
    let mut connectors = shepr_client::admitted_connectors(config)?;
    let mut panes = Panes::Visible;
    let mut closed = false;
    let restart = shepr_client::offer_local_restart(
        config.paths(),
        |message| updates.send_modify(|d| d.status = message.to_owned()),
        Some(&mut |server| {
            let question = RestartOffer(Arc::new(guidance::local_question(server)));
            updates.send_modify(|d| {
                d.question = Some(question.clone());
                d.status = "Local server".into();
            });
            loop {
                match actions.blocking_recv() {
                    Some(Action::Decide(prompt, decision)) if prompt == question => {
                        return decision;
                    }
                    Some(Action::Resize(size)) => grid = size,
                    Some(Action::Close) | None => {
                        closed = true;
                        return RestartDecision::Keep;
                    }
                    Some(Action::Panes(next)) => panes = next,
                    Some(action) => actions.discard(action, updates),
                }
            }
        }),
    );
    if closed {
        return Ok(());
    }
    updates.send_modify(|d| {
        d.question = None;
        d.status = "Attaching".into();
        if let Some(notice) = guidance::local_notice(&restart) {
            if !d.startup.is_empty() {
                d.startup.push('\n');
            }
            d.startup.push_str(&notice);
        }
    });
    if let Some(message) = shepr_client::ensure_local(config.paths(), machines)? {
        updates.send_modify(|d| d.startup.push_str(&format!("\n{message}")));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let guard = runtime.enter();
    // Only the first launch may offer a restart or ensure a server. A
    // local-only retry acquires a new surface on an existing socket.
    let result = loop {
        let attempt = (|| -> Result<_, Box<dyn std::error::Error>> {
            let mut session = WindowSession::fleet(
                config,
                grid,
                std::mem::take(&mut connectors),
                crate::menus::help_rows(&config.window_keys),
            )?;
            for update in crate::terminal::theme() {
                session.dispatch(WindowAction::Theme(update), Instant::now())?;
            }
            let outcome =
                runtime.block_on(drive(&mut session, &mut actions, updates, config, panes));
            session.detach();
            Ok(outcome?)
        })();
        match attempt {
            Ok(Some(next)) => (grid, panes) = next,
            Ok(None) => break Ok(()),
            Err(error) if !machines.is_empty() => break Err(error),
            Err(error) => {
                updates.send_modify(|d| d.offline(error.to_string(), true));
                let Some(next) = wait_for_reattach(&mut actions, updates) else {
                    break Ok(());
                };
                (grid, panes) = next;
            }
        }
        updates.send_modify(|d| d.offline("Attaching".into(), false));
    };
    drop(guard);
    runtime.shutdown_timeout(crate::limits::WORKER_SHUTDOWN);
    result
}

// Drop queued input from the lost connection. Only the operator may
// request another attach, and closing the window cancels the wait.
fn wait_for_reattach(
    actions: &mut Receiver,
    updates: &watch::Sender<Display>,
) -> Option<(HostGeometry, Panes)> {
    loop {
        match actions.blocking_recv() {
            Some(Action::Reattach(grid, panes)) => return Some((grid, panes)),
            Some(Action::Close) | None => return None,
            Some(action) => actions.discard(action, updates),
        }
    }
}

fn keep_waiter<T>(
    session: &mut WindowSession,
    kind: CommandKind,
    id: u64,
    tx: &oneshot::Sender<T>,
) -> bool {
    if tx.is_closed() {
        session.forget_reply(kind, id);
        return false;
    }
    true
}

async fn drive(
    session: &mut WindowSession,
    actions: &mut Receiver,
    updates: &watch::Sender<Display>,
    config: &shepr_config::ValidatedClientConfig,
    mut panes: Panes,
) -> Result<Option<(HostGeometry, Panes)>, shepr_client::LoopExit> {
    // Speech and pane checks share the Observe reply namespace. Only
    // the most recent visit can still move this window.
    let mut visit: Option<(u64, oneshot::Sender<Verification>)> = None;
    let mut observe_id = 0_u64;
    let mut speech = std::collections::HashMap::<u64, oneshot::Sender<SpeechReply>>::new();
    let mut master_id = 0_u64;
    let mut master =
        std::collections::HashMap::<u64, (WindowTarget, oneshot::Sender<MasterReply>)>::new();
    let mut queries = std::collections::HashMap::<u64, oneshot::Sender<names::Answer>>::new();
    let mut interrupts = std::collections::HashMap::<u64, oneshot::Sender<InterruptOutcome>>::new();
    let mut pending = None;
    let mut fleet = None;
    let mut deferred = false;
    loop {
        tokio::select! {
            () = async {
                match &mut visit {
                    Some((_, tx)) => tx.closed().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some((id, _)) = visit.take() {
                    session.forget_reply(CommandKind::Observe, id);
                }
            }
            result = async { match &mut pending {
                Some(task) => task.await,
                None => std::future::pending().await,
            }} => {
                pending = None;
                if let Some(action) = result {session.dispatch(action, Instant::now())?;}
            }
            action = actions.recv() => match action {
                Some(Action::Verify(target, link, tx)) => {
                    if let Some((id, _)) = visit.take() {
                        session.forget_reply(CommandKind::Observe, id);
                    }
                    observe_id += 1;
                    if !tx.is_closed() && session.verify_follow(&target, &link, observe_id) {
                        visit = Some((observe_id, tx));
                    }
                }
                Some(Action::Speech(destination, text, intent, tx)) => {
                    use shepr_protocol::{ClientPaneInputEvent, DictationIntent};
                    speech.retain(|id, tx| keep_waiter(session, CommandKind::Observe, *id, tx));
                    // The waiter has already given the words back for review.
                    if tx.is_closed() { continue; }
                    let event = match intent {
                        DictationIntent::CheckForEnter => ClientPaneInputEvent::Dictation(text),
                        DictationIntent::PasteOnly => ClientPaneInputEvent::Paste(text),
                    };
                    observe_id += 1;
                    if session.speech(&destination, observe_id, event) {
                        speech.insert(observe_id, tx);
                    } else {
                        drop(tx.send(SpeechReply::Refused));
                    }
                }
                Some(Action::Master(target, body, tx)) => {
                    master.retain(|id, (_, tx)| keep_waiter(session, CommandKind::Master, *id, tx));
                    master_id += 1;
                    let query = shepr_protocol::command::MasterMessage { id: master_id, body };
                    if !tx.is_closed() && session.master(&target, query) {
                        master.insert(master_id, (target, tx));
                    } else {
                        drop(tx.send(MasterReply::NotSent));
                    }
                }
                Some(Action::Names(target, query, tx)) => {
                    queries.retain(|id, tx| keep_waiter(session, CommandKind::Names, *id, tx));
                    let id = query.id;
                    if !tx.is_closed() && session.names(&target, query) {
                        queries.insert(id, tx);
                    }
                }
                Some(Action::Interrupt(target, agent, id, tx)) => {
                    interrupts.retain(|id, tx| keep_waiter(session, CommandKind::Interrupt, *id, tx));
                    if !tx.is_closed() && session.interrupt(&target, &agent, id) {
                        interrupts.insert(id, tx);
                    } else {
                        drop(tx.send(InterruptOutcome::Refused("Pane unavailable".into())));
                    }
                }
                Some(Action::Machine(id, action)) if pending.is_none() => {
                    if session.endpoints().any(|e| *e.id == id && e.machine.and_then(shepr_client::MachineState::action) == Some(action)) {
                        pending = Some(Box::pin(crate::login::request(id,action,config,updates)));
                    }
                }
                Some(Action::Resize(grid)) => session.resize(grid, Instant::now())?,
                Some(Action::Panes(next)) if next != panes => {
                    let previous = panes;
                    panes = next;
                    if previous == Panes::Opening && next == Panes::Visible {
                        continue;
                    }
                    deferred = false;
                    let mut display = updates.borrow().clone();
                    if panes != Panes::Hidden {
                        // Retain the last image through a pairing gap.
                        if previous == Panes::Hidden { display.surface = display.parked.take(); }
                        display.compose(session);
                    } else {
                        display.parked = display.surface.take();
                    }
                    updates.send_replace(display);
                }
                Some(Action::Dispatch(action)) => {
                    let painted = matches!(action, WindowAction::Drawn(_));
                    session.dispatch(action,Instant::now())?;
                    if painted && deferred {
                        deferred = false;
                        let mut display = updates.borrow().clone();
                        if display.compose(session) {
                            updates.send_replace(display);
                        }
                    }
                    let collapsed = session.sidebar_collapsed();
                    if updates.borrow().collapsed != collapsed {
                        updates.send_modify(|d| d.collapsed = collapsed);
                    }
                    let cursor = session.split_cursor();
                    if updates.borrow().split_cursor != cursor {
                        updates.send_modify(|d| d.split_cursor = cursor);
                    }
                }
                Some(Action::Reattach(grid, panes)) if updates.borrow().reattach => {
                    return Ok(Some((grid, panes)));
                }
                Some(Action::Close) | None => return Ok(None),
                Some(Action::Panes(_)) => {}
                Some(action) => actions.discard(action, updates),
            },
            update = session.next_update() => {
                let Some(update) = update? else { return Ok(None); };
                // Closing a waiter leaves delivery unknown, including for mutations.
                for (kind, id) in update.lost_replies {
                    match kind {
                        CommandKind::Observe if visit.as_ref().is_some_and(|v| v.0 == id) => visit = None,
                        CommandKind::Observe => drop(speech.remove(&id)),
                        CommandKind::Master => drop(master.remove(&id)),
                        CommandKind::Names => drop(queries.remove(&id)),
                        CommandKind::Interrupt => drop(interrupts.remove(&id)),
                        _ => {}
                    }
                }
                for answer in update.observed {
                    if visit.as_ref().is_some_and(|v| v.0 == answer.id)
                        && let Some((_, tx)) = visit.take()
                    {
                        // Follow currently proves identity with its first text
                        // frame. Only the verdict crosses to the window.
                        let result = match answer.result {
                            Ok(Observation::Text { .. }) => Verification::Live,
                            Ok(_) => Verification::NoFrame,
                            Err(_) => Verification::Changed,
                        };
                        drop(tx.send(result));
                        continue;
                    }
                    let Some(tx) = speech.remove(&answer.id) else { continue };
                    match answer.result {
                        Ok(Observation::Queued) => drop(tx.send(SpeechReply::Queued)),
                        Err(reason) => drop(tx.send(SpeechReply::Rejected(reason))),
                        // Dropping the sender reports uncertainty.
                        Ok(_) => {}
                    }
                }
                for answer in update.master {
                    if let Some((_, tx)) = master.remove(&answer.id) {
                        drop(tx.send(MasterReply::Answer(answer.body)));
                    }
                }
                for answer in update.names {
                    if let Some(tx) = queries.remove(&answer.id) {
                        drop(tx.send(answer));
                    }
                }
                for reply in update.interrupts {
                    if let Some(tx) = interrupts.remove(&reply.id)
                        && let Some(outcome) = reply.into_outcome()
                    {
                        drop(tx.send(outcome));
                    }
                }
                let mut display = updates.borrow().clone();
                let mut changed = false;
                if let Some(bytes) = update.clipboard && let Ok(text) = String::from_utf8(bytes) {
                    changed = true;
                    display.copy(text);
                }
                if update.redraw {
                    // Endpoint order and labels are fixed for this session. Only
                    // the shell projection, connection and navigation affect the
                    // rail. A new paired surface alone needs none of its maps.
                    let inputs = session.endpoints().map(|e| (
                        e.snapshot.map(|s| (s.boot_id.clone(), s.revision)),
                        e.target, e.status, e.machine, e.preview,
                        e.diagnostic.map(str::to_owned),
                    )).collect::<Vec<_>>();
                    let key = (session.view().presented.clone(), inputs);
                    if fleet.as_ref() != Some(&key) {
                        display.nav = Arc::new(crate::sidebar::Navigation::read(session));
                        // Unblock pending reads immediately on disconnect.
                        // A lost mutation response remains unknown.
                        master.retain(|_, (target, _)| display.nav.machines.iter()
                            .any(|m| m.target.as_ref() == Some(target)));
                        let (accounts, reset) = session.usage();
                        display.accounts = Arc::new(accounts);
                        display.codex_reset = reset;
                        fleet = Some(key);
                        changed = true;
                    }
                    let collapsed = session.sidebar_collapsed();
                    changed |= display.collapsed != collapsed;
                    display.collapsed = collapsed;
                    let view = session.view();
                    let status = if view.live.is_none() {
                        let label = view.presented.display_label(config.local_label());
                        format!("{label} is disconnected. Input is paused.")
                    } else {
                        view.error.unwrap_or_default().into()
                    };
                    let reattach = view.live.is_none() && config.machines().is_empty();
                    changed |= display.reattach != reattach;
                    display.reattach = reattach;
                    changed |= display.status != status;
                    display.status = status;
                    // Leave one frame outstanding. While the canvas is hidden
                    // keep decoding and pairing, then compose the latest pair
                    // on its first paint. Never suppress fleet or clipboard work.
                    // During Open pane Master still owns the canvas. No
                    // paint receipt can arrive for an intermediate frame.
                    deferred = panes == Panes::Visible && !changed
                        && display.surface.as_deref().is_some_and(Surface::pending);
                    if panes != Panes::Hidden && !deferred {
                        changed |= display.compose(session);
                    }
                }
                if changed {
                    updates.send_replace(display);
                }
            }
        }
    }
}

impl Display {
    fn copy(&mut self, text: String) {
        self.clipboard = Some(Arc::new(Mutex::new(Some(text))));
    }

    pub(super) fn take_clipboard(&self) -> Option<String> {
        self.clipboard
            .as_ref()?
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn offline(&mut self, status: String, reattach: bool) {
        *self = Self {
            nav: Arc::new(crate::sidebar::Navigation::disconnected(
                self.nav.bindings.clone(),
            )),
            startup: std::mem::take(&mut self.startup),
            status,
            reattach,
            ..Default::default()
        };
    }

    // Chrome survives parking. Only an active surface can acknowledge
    // navigation, paint a receipt or receive terminal input.
    pub(super) fn chrome_surface(&self) -> Option<&Surface> {
        self.surface.as_deref().or(self.parked.as_deref())
    }

    pub(super) fn destination(&self) -> Option<&WindowDestination> {
        self.chrome_surface().map(|s| &s.destination)
    }

    fn compose(&mut self, session: &WindowSession) -> bool {
        let Some(frame) = session.frame() else {
            return false;
        };
        self.surface = Some(Arc::new(Surface {
            accent: frame.accent,
            frame: frame.frame,
            destination: frame.destination,
            modal_paste: frame.modal_paste,
            receipt: std::sync::Mutex::new(Some(frame.receipt)),
        }));
        true
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn latest_copy_is_consumed_once_across_snapshots() {
        let (updates, mut reader) = watch::channel(Display::default());
        updates.send_modify(|d| d.copy("first".into()));
        updates.send_modify(|d| d.copy("second".into()));
        let snapshot = reader.borrow_and_update().clone();
        assert_eq!(snapshot.take_clipboard().as_deref(), Some("second"));
        assert!(reader.borrow().take_clipboard().is_none());
    }

    #[test]
    fn delayed_consent_cannot_answer_an_identical_offer() {
        let first = RestartOffer(Arc::new("Restart?".into()));
        let next = RestartOffer(Arc::new("Restart?".into()));
        let (tx, mut rx) = channel();
        tx.send(Action::Decide(first.clone(), RestartDecision::Restart))
            .expect("queued");
        let Some(Action::Decide(answer, _)) = rx.blocking_recv() else {
            panic!("missing decision");
        };
        assert!(answer == first);
        assert!(answer != next);
    }

    #[test]
    fn failure_clears_reset_and_split_feedback() {
        let mut display = Display {
            codex_reset: Some(shepr_protocol::usage::CodexReset {
                check: shepr_protocol::usage::ResetCheck::Checked,
                announcement: Some(shepr_protocol::usage::Announcement::Banked(
                    shepr_protocol::usage::ResetTime::Unspecified,
                )),
            }),
            split_cursor: Some(shepr_protocol::PaneSurfaceSplitDirection::Horizontal),
            startup: "notice".into(),
            ..Default::default()
        };
        display.offline("lost connection".into(), false);
        assert_eq!(display.startup, "notice");
        assert_eq!(display.status, "lost connection");
        assert!(display.destination().is_none());
        assert!(display.accounts.is_empty());
        assert!(display.codex_reset.is_none());
        assert!(display.split_cursor.is_none());
        assert!(!display.reattach);
    }

    #[test]
    fn oversized_input_never_takes_a_slot() {
        let (tx, mut rx) = channel();
        let huge = String::with_capacity(BYTES + 1);
        let offer = RestartOffer(Arc::new(huge));
        assert!(
            tx.send(Action::Decide(offer, RestartDecision::Keep))
                .is_err()
        );
        tx.send(Action::Panes(Panes::Visible))
            .expect("still usable");
        assert!(matches!(
            rx.blocking_recv(),
            Some(Action::Panes(Panes::Visible))
        ));
    }

    #[test]
    fn stalled_worker_reserves_close_and_rejects_after_drop() {
        let (tx, mut rx) = channel();
        for _ in 0..ACTIONS {
            tx.send(Action::Dispatch(WindowAction::Focus(true)))
                .expect("room");
        }
        let offer = RestartOffer(Arc::new(String::new()));
        assert!(
            tx.send(Action::Decide(offer, RestartDecision::Keep))
                .is_err()
        );
        assert!(tx.refused());
        // State past the limit replaces its older value and is never refused.
        for panes in [Panes::Hidden, Panes::Opening, Panes::Visible] {
            tx.send(Action::Panes(panes)).expect("window state");
            tx.send(Action::Dispatch(WindowAction::Focus(false)))
                .expect("window state");
        }
        tx.send(Action::Close).expect("reserved");
        for _ in 1..ACTIONS {
            assert!(matches!(
                rx.blocking_recv(),
                Some(Action::Dispatch(WindowAction::Focus(_)))
            ));
        }
        let rest = [rx.blocking_recv(), rx.blocking_recv()];
        assert!(
            rest.iter()
                .any(|a| matches!(a, Some(Action::Panes(Panes::Visible))))
        );
        assert!(matches!(rx.blocking_recv(), Some(Action::Close)));
        let (other, worker) = channel();
        drop(worker);
        assert!(other.send(Action::Close).is_err());
    }

    #[test]
    fn only_releases_of_one_key_or_button_replace_each_other() {
        use shepr_client::WindowInput;
        use shepr_protocol::{ClientKeyCode, ClientKeyKind, ClientMouseButton, ClientMouseKind};
        let key = |code: ClientKeyCode, kind: ClientKeyKind| {
            WindowInput::Key(
                shepr_term::key::TerminalKey::new(
                    code.to_host(),
                    shepr_protocol::WireModifiers::NONE.to_host(),
                )
                .with_kind(kind.to_host()),
            )
        };
        let mouse = |kind| WindowInput::Mouse {
            kind,
            modifiers: shepr_protocol::WireModifiers::NONE,
            grid: HostGeometry::new(
                shepr_core::geometry::GridSize::clamped(80, 24),
                shepr_core::geometry::HostCell::Unknown,
            ),
            x: 1,
            y: 1,
            primary: None,
        };
        let release = key(ClientKeyCode::Enter, ClientKeyKind::Release);
        assert!(same_release(&release, &release));
        assert!(!same_release(
            &release,
            &key(ClientKeyCode::Esc, ClientKeyKind::Release)
        ));
        let press = key(ClientKeyCode::Enter, ClientKeyKind::Press);
        assert!(!same_release(&press, &press));
        let up = mouse(ClientMouseKind::Up(ClientMouseButton::Left));
        assert!(same_release(&up, &up));
        assert!(!same_release(
            &up,
            &mouse(ClientMouseKind::Up(ClientMouseButton::Right))
        ));
        let down = mouse(ClientMouseKind::Down(ClientMouseButton::Left));
        assert!(!same_release(&down, &down));
    }

    #[test]
    fn disconnected_input_sets_the_window_warning() {
        let (tx, mut rx) = channel();
        let (updates, display) = watch::channel(Display::default());
        let offer = RestartOffer(Arc::new("old".into()));
        tx.send(Action::Decide(offer, RestartDecision::Keep))
            .expect("decision");
        tx.send(Action::Close).expect("close");
        assert!(wait_for_reattach(&mut rx, &updates).is_none());
        assert!(tx.refused());
        assert!(display.has_changed().expect("notification"));
    }

    #[test]
    fn queued_input_cannot_authorize_an_attach() {
        let (tx, mut rx) = channel();
        tx.send(Action::Panes(Panes::Visible)).expect("visibility");
        tx.send(Action::Close).expect("close");
        let (updates, _display) = watch::channel(Display::default());
        assert!(wait_for_reattach(&mut rx, &updates).is_none());
        assert!(!tx.refused());
    }
}
