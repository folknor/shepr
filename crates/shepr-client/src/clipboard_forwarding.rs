use shepr_termio::host_term::title::ClipboardCarrier;
use std::io::{self, Write};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

static CLIPBOARD_ROUTE: OnceLock<shepr_platform::ClipboardRoute> = OnceLock::new();

pub(super) fn set_clipboard_route(route: shepr_platform::ClipboardRoute) {
    // One client loop owns the process. A repeated set is expected in launch
    // tests that build more than one loop; the first loop's route remains the
    // process route, matching the once-at-launch environment decision.
    if CLIPBOARD_ROUTE.set(route).is_err() {
        tracing::debug!("clipboard route already set; keeping the first");
    }
}

// Only the TUI installs a helper route. Native windows own both selections.
pub(super) fn clipboard_route() -> Option<shepr_platform::ClipboardRoute> {
    CLIPBOARD_ROUTE.get().copied()
}

/// A host writer shared by the event loop and the clipboard worker. Each write
/// is serialized as a whole so an OSC 52 sequence cannot be interleaved with a
/// frame or a host mode sequence.
#[derive(Clone)]
pub(super) struct SharedHostWriter(Arc<Mutex<Box<dyn Write + Send>>>);

impl SharedHostWriter {
    pub(super) fn new(writer: impl Write + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Box::new(writer))))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Box<dyn Write + Send>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Write for SharedHostWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.lock().write_all(bytes)?;
        Ok(bytes.len())
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.lock().write_all(bytes)
    }

    fn write_fmt(&mut self, fmt: std::fmt::Arguments<'_>) -> io::Result<()> {
        self.lock().write_fmt(fmt)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.lock().flush()
    }
}

#[derive(Default)]
struct PendingClipboardWrite {
    manual: std::collections::VecDeque<Vec<u8>>,
    program: Option<Vec<u8>>,
    manual_active: bool,
    stopping: bool,
    terminal_write_active: bool,
}

/// Clipboard writes must not wait for clipboard owner processes on the event
/// loop. The user's own copies are written in order. One copy from a program
/// waits behind them, and a newer one replaces it, so a burst cannot build an
/// unbounded queue of stale selections.
pub(super) struct ClipboardWriteWorker {
    pending: Arc<(Mutex<PendingClipboardWrite>, Condvar)>,
}

impl ClipboardWriteWorker {
    /// `unassisted` hears of each of the user's own copies that no helper took
    /// although the route has some, on the worker's thread. It gets the name of
    /// the helpers' package and must not block.
    pub(super) fn new(
        route: shepr_platform::ClipboardRoute,
        mut writer: SharedHostWriter,
        unassisted: impl Fn(&'static str) + Send + 'static,
    ) -> io::Result<Self> {
        let pending = Arc::new((Mutex::new(PendingClipboardWrite::default()), Condvar::new()));
        let worker_pending = Arc::clone(&pending);
        std::thread::Builder::new()
            .name("clip-write".into())
            .spawn(move || {
                let mut last_error = None;
                loop {
                    let Some((bytes, manual)) = take_pending_clipboard_write(&worker_pending)
                    else {
                        return;
                    };
                    let result =
                        write_server_clipboard(&bytes, route, &mut writer, &worker_pending);
                    if manual {
                        let (state, wake) = &*worker_pending;
                        let mut state = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        state.manual_active = false;
                        wake.notify_all();
                    }
                    match result {
                        Ok(carrier) => {
                            last_error = None;
                            if manual
                                && let Some(package) =
                                    carrier.and_then(|carrier| unassisted_package(route, carrier))
                            {
                                unassisted(package);
                            }
                        }
                        Err(error) => {
                            let kind = error.kind();
                            if last_error != Some(kind) {
                                shepr_platform::structured_log!(
                                    WARN,
                                    event = clipboard.copy,
                                    outcome = Error,
                                    bytes = bytes.len(),
                                    error_kind = ?kind,
                                    "clipboard copy did not reach the host clipboard"
                                );
                                last_error = Some(kind);
                            }
                        }
                    }
                }
            })?;
        Ok(Self { pending })
    }

    pub(super) fn submit(&self, bytes: Vec<u8>) {
        let (pending, wake) = &*self.pending;
        let mut pending = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.stopping {
            return;
        }
        pending.program = Some(bytes);
        wake.notify_one();
    }

    pub(super) fn copy(&self, bytes: Vec<u8>) {
        let (pending, wake) = &*self.pending;
        let mut pending = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // A program's waiting copy is older than this one, so it would be
        // replaced on the clipboard at once. Accepted: a clipboard history
        // never sees it. Writing it first would only delay the user's copy.
        pending.program = None;
        pending.manual.push_back(bytes);
        wake.notify_one();
    }
}

impl Drop for ClipboardWriteWorker {
    fn drop(&mut self) {
        let (pending, wake) = &*self.pending;
        let mut pending = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Quitting keeps the newest copy the user made. Each helper can take
        // its whole deadline, so a queue behind a stuck one must not hold the
        // exit. Accepted: copies the newest one replaces are not written.
        pending.program = None;
        let replaced = pending.manual.len().saturating_sub(1);
        pending.manual.drain(..replaced);
        // clock-io-ok: bounds a real wait for helper processes at exit.
        let deadline = std::time::Instant::now() + crate::limits::CLIPBOARD_EXIT_BUDGET;
        while pending.manual_active || !pending.manual.is_empty() {
            // clock-io-ok: the same wait.
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                shepr_platform::structured_log!(
                    WARN,
                    event = clipboard.copy,
                    outcome = Timeout,
                    "the last copy did not reach the host clipboard before exit"
                );
                break;
            }
            (pending, _) = wake
                .wait_timeout(pending, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        pending.manual.clear();
        pending.stopping = true;
        wake.notify_one();
        while pending.terminal_write_active {
            pending = wake
                .wait(pending)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

fn take_pending_clipboard_write(
    pending: &Arc<(Mutex<PendingClipboardWrite>, Condvar)>,
) -> Option<(Vec<u8>, bool)> {
    let (state, wake) = &**pending;
    let mut state = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        if state.stopping {
            return None;
        }
        if let Some(bytes) = state.manual.pop_front() {
            state.manual_active = true;
            return Some((bytes, true));
        }
        if let Some(bytes) = state.program.take() {
            return Some((bytes, false));
        }
        state = wake
            .wait(state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
}

/// The package of the helpers that were expected to take a copy, when it went
/// to the terminal instead.
pub(super) fn unassisted_package(
    route: shepr_platform::ClipboardRoute,
    carrier: ClipboardCarrier,
) -> Option<&'static str> {
    match carrier {
        ClipboardCarrier::Helper => None,
        ClipboardCarrier::Terminal => route.helper_package(),
    }
}

/// `None` when the client was already shutting down and nothing was written.
fn write_server_clipboard(
    bytes: &[u8],
    route: shepr_platform::ClipboardRoute,
    writer: &mut impl Write,
    pending: &Arc<(Mutex<PendingClipboardWrite>, Condvar)>,
) -> io::Result<Option<ClipboardCarrier>> {
    if route.write_with_helpers(bytes) {
        return Ok(Some(ClipboardCarrier::Helper));
    }
    // A helper may have occupied its full deadline while the client was
    // shutting down. Do not write a late OSC 52 sequence after terminal restore.
    {
        let (state, _) = &**pending;
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopping {
            return Ok(None);
        }
        state.terminal_write_active = true;
    }
    let active_write = ActiveTerminalWrite(Arc::clone(pending));
    let result = forward_clipboard(bytes, shepr_platform::ClipboardRoute::Osc52, writer);
    drop(active_write);
    result.map(Some)
}

struct ActiveTerminalWrite(Arc<(Mutex<PendingClipboardWrite>, Condvar)>);

impl Drop for ActiveTerminalWrite {
    fn drop(&mut self) {
        let (state, wake) = &*self.0;
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.terminal_write_active = false;
        wake.notify_all();
    }
}

/// Writes clipboard bytes from the server to the host clipboard.
/// The server sends bytes decoded from OSC 52 by its terminal parser.
pub(super) fn forward_clipboard(
    data: &[u8],
    route: shepr_platform::ClipboardRoute,
    writer: &mut impl io::Write,
) -> io::Result<ClipboardCarrier> {
    shepr_termio::host_term::title::write_clipboard_bytes(data, route, writer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn forward_clipboard_writes_osc52_to_the_supplied_test_sink() {
        let mut output = Vec::new();
        forward_clipboard(b"test", shepr_platform::ClipboardRoute::Osc52, &mut output)
            .expect("clipboard bytes are written through OSC 52");
        assert_eq!(output, b"\x1b]52;c;dGVzdA==\x07\x1b]52;p;dGVzdA==\x07");
    }

    /// The packages one manual copy reported, with `helpers` as the whole
    /// search path of an X11 session.
    fn reported_by_a_copy(helpers: &std::path::Path) -> Vec<&'static str> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(shepr_core::env::EnvVar::Path, helpers);
        env.set(shepr_core::env::EnvVar::Display, ":fixture");
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = ClipboardWriteWorker::new(
            shepr_platform::ClipboardRoute::from_env(),
            SharedHostWriter::new(io::sink()),
            move |package| {
                tx.send(package).ok();
            },
        )
        .expect("clipboard writer thread starts");
        worker.copy(b"text".to_vec());
        drop(worker);
        // Ends when the worker's thread, which owns the sender, has ended.
        rx.iter().collect()
    }

    #[test]
    fn only_a_copy_that_no_helper_took_is_reported() {
        use shepr_test_support::fixture::{Step, stand_in};

        let scratch = shepr_test_support::ScratchDir::new("clipboard-helpers");
        assert_eq!(reported_by_a_copy(scratch.path()), ["xclip or xsel"]);

        let _xclip = stand_in(scratch.path(), "xclip", &[Step::Drain]);
        assert!(reported_by_a_copy(scratch.path()).is_empty());
    }

    #[test]
    fn server_clipboard_worker_keeps_only_the_latest_pending_copy() {
        #[derive(Default)]
        struct GateState {
            output: Vec<u8>,
            started: bool,
            released: bool,
            writes: usize,
        }

        struct GateWriter(Arc<(Mutex<GateState>, Condvar)>);

        impl Write for GateWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let (state, wake) = &*self.0;
                let mut state = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.writes += 1;
                if state.writes == 1 {
                    state.started = true;
                    wake.notify_all();
                    while !state.released {
                        state = wake
                            .wait(state)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                }
                state.output.extend_from_slice(bytes);
                wake.notify_all();
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let shared = Arc::new((Mutex::new(GateState::default()), Condvar::new()));
        let worker = ClipboardWriteWorker::new(
            shepr_platform::ClipboardRoute::Osc52,
            SharedHostWriter::new(GateWriter(Arc::clone(&shared))),
            |package| panic!("OSC 52 is this route's way out, not {package}"),
        )
        .expect("clipboard writer thread starts");
        worker.submit(b"active".to_vec());

        let (state, wake) = &*shared;
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !state.started {
            state = wake
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(state);

        worker.submit(b"superseded".to_vec());
        worker.copy(b"one".to_vec());
        worker.copy(b"two".to_vec());
        worker.submit(b"old".to_vec());
        worker.submit(b"latest".to_vec());

        let mut state = shared
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.released = true;
        wake.notify_all();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !state.output.windows(8).any(|part| part == b"bGF0ZXN0")
            && std::time::Instant::now() < deadline
        {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let (next, _) = wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
        }
        drop(state);
        worker.copy(b"end".to_vec());
        drop(worker);
        let state = shared.0.lock().expect("output");
        let output = String::from_utf8(state.output.clone()).expect("OSC 52 is ASCII");
        assert!(output.contains("ZW5k"));

        assert!(output.contains("YWN0aXZl"));
        assert!(output.contains("bGF0ZXN0"));
        assert!(output.find("b25l").expect("one") < output.find("dHdv").expect("two"));
        assert!(output.rfind("dHdv") < output.find("bGF0ZXN0"));
        assert!(!output.contains("b2xk"));
        assert!(!output.contains("c3VwZXJzZWRlZA=="));
    }
}
