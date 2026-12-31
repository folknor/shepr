//! Host shutdown notification from logind.
//!
//! logind announces a shutdown with `PrepareForShutdown(true)`, then waits
//! for every delay inhibitor to be released (or for `InhibitDelayMaxSec`)
//! before it starts killing processes. It may also call the shutdown off
//! again with `PrepareForShutdown(false)`.
//!
//! The monitor holds a delay inhibitor while no shutdown is pending. On a
//! warning it publishes a generation and wakes the server, which
//! writes a checkpoint and then calls [`HostShutdownMonitor::release_delay_lock`];
//! only then is the inhibitor dropped, so the shutdown is held up exactly as
//! long as the checkpoint takes. A connection made after shutdown preparation
//! began cannot acquire a delay inhibitor; it still reports the warning and
//! asks the server to checkpoint, but cannot delay that shutdown. The monitor
//! keeps watching: on a cancellation it clears the warning, wakes the server
//! again and takes a fresh inhibitor for the next warning.

use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use tokio::sync::watch;

use super::WarningGeneration;
use crate::limits::{
    SHUTDOWN_RECONNECT_INITIAL_DELAY, SHUTDOWN_RECONNECT_MAX_DELAY, SHUTDOWN_RECONNECT_STABLE_TIME,
};
use shepr_core::backoff::Backoff;

/// Watches logind for host shutdown warnings and cancellations. Dropping it
/// stops the watch and releases any delay inhibitor it holds.
pub(in crate::server::headless) struct HostShutdownMonitor {
    task: tokio::task::JoinHandle<()>,
    shared: Arc<Shared>,
    /// The warning generation the server has checkpointed for.
    checkpointed: watch::Sender<Option<WarningGeneration>>,
}

impl HostShutdownMonitor {
    /// Publish each change before waking the server. Start inside Tokio.
    pub(in crate::server::headless) fn start(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            warning: Mutex::default(),
            wake: Box::new(wake),
        });
        let (checkpointed, checkpoints) = watch::channel(None);
        let task = tokio::spawn(monitor(Arc::clone(&shared), checkpoints));
        Self {
            task,
            shared,
            checkpointed,
        }
    }

    pub(super) fn warning(&self) -> Warning {
        *self.shared.warning()
    }

    /// Tell the monitor that the checkpoint attempt for the current warning
    /// has ended. The monitor checks the generation again before releasing
    /// the inhibitor in case a cancellation raced this acknowledgement.
    pub(in crate::server::headless) fn release_delay_lock(&self, generation: WarningGeneration) {
        if self.shared.warning_generation() == Some(generation) {
            self.checkpointed.send_replace(Some(generation));
        }
    }
}

impl Drop for HostShutdownMonitor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Keep the last number through cancellation so a rapid reannouncement
/// cannot reuse the identity of a checkpoint still in flight.
#[derive(Clone, Copy, Default)]
pub(in crate::server::headless) struct Warning {
    last: Option<WarningGeneration>,
    pub(super) pending: bool,
}

impl Warning {
    pub(super) fn generation(self) -> Option<WarningGeneration> {
        if self.pending { self.last } else { None }
    }
}

struct Shared {
    warning: Mutex<Warning>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn warning(&self) -> std::sync::MutexGuard<'_, Warning> {
        self.warning.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Report a pending shutdown, once per warning.
    fn announce(&self) {
        if self.warning_generation().is_some() {
            return;
        }
        let generation = self.start_warning();
        shepr_platform::structured_log!(
            INFO,
            event = shutdown.request,
            outcome = Pending,
            generation = generation.as_u64(),
            "host shutdown requested; preserving session before pane termination"
        );
    }

    /// Refresh a warning after reconnecting if the outage could have hidden a
    /// cancellation and a second warning while logind was unavailable.
    fn refresh_warning(&self) {
        let generation = self.start_warning();
        shepr_platform::structured_log!(
            INFO,
            event = shutdown.refresh,
            outcome = Pending,
            generation = generation.as_u64(),
            "host shutdown remains pending after reconnect; refreshing session checkpoint"
        );
    }

    fn start_warning(&self) -> WarningGeneration {
        // The monitor task is the only publisher. Never wake or log under
        // the lock that the server uses to sample the warning.
        let generation = {
            let mut warning = self.warning();
            let next = warning.last.map_or(1, |last| last.as_u64().wrapping_add(1));
            let generation = WarningGeneration(next);
            warning.last = Some(generation);
            warning.pending = true;
            generation
        };
        (self.wake)();
        generation
    }

    fn cancel(&self) {
        let pending = std::mem::take(&mut self.warning().pending);
        if pending {
            (self.wake)();
        }
    }

    fn warning_generation(&self) -> Option<WarningGeneration> {
        self.warning().generation()
    }

    fn checkpointed(&self, released_generation: Option<WarningGeneration>) -> bool {
        released_generation.is_some() && released_generation == self.warning_generation()
    }
}

async fn monitor(shared: Arc<Shared>, mut checkpoints: watch::Receiver<Option<WarningGeneration>>) {
    let reconnect_backoff = Backoff::new(
        SHUTDOWN_RECONNECT_INITIAL_DELAY,
        SHUTDOWN_RECONNECT_MAX_DELAY,
    );
    let mut failures = 0_u32;
    let mut refresh_pending_warning = false;
    // The sender lives in the handle, whose drop also aborts this task; a
    // closed channel only means the abort has not landed yet.
    while checkpoints.has_changed().is_ok() {
        let mut subscribed_at = None;
        let result = watch_shutdown(
            &shared,
            &mut checkpoints,
            refresh_pending_warning,
            &mut subscribed_at,
        )
        .await;
        let generation = shared.warning_generation();
        let shutdown_pending = generation.is_some();
        refresh_pending_warning |= shutdown_pending;
        let retry_delay = reconnect_delay(
            reconnect_backoff,
            &mut failures,
            shutdown_pending,
            subscribed_at,
            // headless-clock-sample-ok: end of the independent bus watch.
            tokio::time::Instant::now(),
        );
        match result {
            Ok(()) => {
                refresh_pending_warning = shutdown_pending;
                shepr_platform::structured_log!(
                    DEBUG,
                    event = shutdown.notification,
                    outcome = Disconnected,
                    retry_seconds = retry_delay.as_secs(),
                    "host shutdown notification stream ended"
                );
            }
            Err(err) => {
                // Missing logind is routine unless a shutdown warning is pending.
                if shutdown_pending {
                    shepr_platform::structured_log!(
                        WARN, event = shutdown.notification, outcome = Unavailable,
                        shutdown_pending,
                        generation = generation.map(WarningGeneration::as_u64),
                        error = %err, retry_seconds = retry_delay.as_secs(),
                        "host shutdown notification unavailable"
                    );
                } else {
                    shepr_platform::structured_log!(
                        DEBUG, event = shutdown.notification, outcome = Unavailable,
                        shutdown_pending,
                        generation = generation.map(WarningGeneration::as_u64),
                        error = %err, retry_seconds = retry_delay.as_secs(),
                        "host shutdown notification unavailable"
                    );
                }
            }
        }
        // Owner changes and clean stream ends also need spacing: a bus that
        // repeatedly accepts and drops watches must not spin this task.
        tokio::time::sleep(retry_delay).await;
    }
}

/// Pending warnings retry promptly without erasing the ordinary failure
/// streak. Only a connection that survived the stability interval resets it.
fn reconnect_delay(
    backoff: Backoff,
    failures: &mut u32,
    shutdown_pending: bool,
    subscribed_at: Option<tokio::time::Instant>,
    ended_at: tokio::time::Instant,
) -> std::time::Duration {
    if subscribed_at.is_some_and(|start| ended_at - start >= SHUTDOWN_RECONNECT_STABLE_TIME) {
        *failures = 0;
    }
    let delay = backoff.delay_after(if shutdown_pending { 0 } else { *failures });
    *failures = failures.saturating_add(1);
    delay
}

async fn watch_shutdown(
    shared: &Shared,
    checkpoints: &mut watch::Receiver<Option<WarningGeneration>>,
    refresh_pending_warning: bool,
    subscribed_at: &mut Option<tokio::time::Instant>,
) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    watch_connection(
        connection,
        shared,
        checkpoints,
        refresh_pending_warning,
        subscribed_at,
    )
    .await
}

async fn take_inhibitor(manager: &zbus::Proxy<'_>) -> zbus::Result<zbus::OwnedFd> {
    manager
        .call(
            "Inhibit",
            &("shutdown", "shepr", "Save shepr workspace layout", "delay"),
        )
        .await
}

fn shutdown_already_in_progress(error: &zbus::Error) -> bool {
    matches!(
        error,
        zbus::Error::MethodError(name, _, _)
            if name.as_str() == "org.freedesktop.login1.OperationInProgress"
    )
}

/// Follow one logind connection until it drops. Returns `Ok` when logind
/// goes away (the caller reconnects) and `Err` when a call fails.
async fn watch_connection(
    connection: zbus::Connection,
    shared: &Shared,
    checkpoints: &mut watch::Receiver<Option<WarningGeneration>>,
    refresh_pending_warning: bool,
    subscribed_at: &mut Option<tokio::time::Instant>,
) -> zbus::Result<()> {
    let manager = zbus::Proxy::new(
        &connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let mut owners = manager.receive_owner_changed().await?;
    let mut signals = manager.receive_signal("PrepareForShutdown").await?;
    let mut preparing: bool = manager.get_property("PreparingForShutdown").await?;
    // headless-clock-sample-ok: only a fully initialized bus watch can
    // reset the reconnect streak. Slow proxy and subscription failures cannot.
    *subscribed_at = Some(tokio::time::Instant::now());
    let mut inhibitor = None;
    let mut retry = None;
    let mut degraded = false;
    tracing::debug!("host shutdown notification ready");

    if preparing {
        if refresh_pending_warning && shared.warning_generation().is_some() {
            shared.refresh_warning();
        } else {
            shared.announce();
        }
    }
    loop {
        if preparing {
            shared.announce();
            if inhibitor.is_some() && shared.checkpointed(*checkpoints.borrow_and_update()) {
                shepr_platform::structured_log!(
                    DEBUG,
                    event = shutdown.delay_release,
                    outcome = Released,
                    generation = shared.warning_generation().map(WarningGeneration::as_u64),
                    "session checkpoint finished; releasing the shutdown delay lock"
                );
                inhibitor = None;
            }
        } else {
            shared.cancel();
        }
        // Keep reading signals even during a slow Inhibit call or its backoff.
        let manager_ref = &manager;
        let acquire = async move {
            if let Some(at) = retry {
                tokio::time::sleep_until(at).await;
            }
            take_inhibitor(manager_ref).await
        };
        tokio::select! {
            biased;
            _ = owners.next() => break,
            signal = signals.next() => {
                let Some(signal) = signal else { break };
                preparing = signal.body().deserialize()?;
                if preparing {
                    retry = None;
                }
            }
            result = acquire, if !preparing && inhibitor.is_none() => {
                match result {
                    Ok(lock) => {
                        if degraded {
                            shepr_platform::structured_log!(
                                INFO,
                                event = shutdown.delay_acquire,
                                outcome = Ok,
                                "host shutdown delay lock available again"
                            );
                            degraded = false;
                        }
                        retry = None;
                        inhibitor = Some(lock);
                    }
                    Err(error) if shutdown_already_in_progress(&error) => {
                        preparing = true;
                        retry = None;
                    }
                    Err(error) => {
                        if !degraded {
                            shepr_platform::structured_log!(
                                WARN,
                                event = shutdown.delay_acquire,
                                outcome = Error,
                                %error,
                                "watching host shutdown without a delay lock"
                            );
                            degraded = true;
                        }
                        // headless-clock-sample-ok: real bus retry outside the app loop.
                        retry = Some(tokio::time::Instant::now() + SHUTDOWN_RECONNECT_MAX_DELAY);
                    }
                }
            }
            changed = checkpoints.changed() => {
                if changed.is_err() {
                    // The handle is gone; see `monitor`.
                    break;
                }
            }
        }
    }
    drop(inhibitor);
    Ok(())
}

#[cfg(test)]
impl Warning {
    /// Bus-free phase tests inject a pending state without a logind identity.
    pub(in crate::server::headless) fn store(
        &mut self,
        pending: bool,
        _: std::sync::atomic::Ordering,
    ) {
        self.pending = pending;
    }
}

#[cfg(test)]
impl HostShutdownMonitor {
    pub(super) fn test_flag(&self) -> std::sync::MutexGuard<'_, Warning> {
        self.shared.warning()
    }

    /// A warning source without a bus, retaining the real generation and
    /// checkpoint acknowledgement machinery. The lifecycle regression needs
    /// only this boundary; injecting bus connections and reconnect delays
    /// would couple that test to transport behavior it does not exercise.
    pub(super) fn test_warning() -> (Self, watch::Receiver<Option<WarningGeneration>>) {
        let shared = Arc::new(Shared {
            warning: Mutex::default(),
            wake: Box::new(|| {}),
        });
        let (checkpointed, checkpoints) = watch::channel(None);
        let task = tokio::spawn(std::future::pending());
        (
            Self {
                task,
                shared,
                checkpointed,
            },
            checkpoints,
        )
    }

    pub(super) fn test_announce(&self) {
        self.shared.announce();
    }

    pub(super) fn test_cancel_warning(&self) {
        self.shared.cancel();
    }

    pub(super) fn test_refresh_warning(&self) {
        self.shared.refresh_warning();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Read};
    use std::os::unix::net::UnixStream;
    use std::process::{Child, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    #[test]
    fn short_watches_back_off_and_only_stable_watches_reset() {
        let retry = Backoff::new(
            SHUTDOWN_RECONNECT_INITIAL_DELAY,
            SHUTDOWN_RECONNECT_MAX_DELAY,
        );
        let start = tokio::time::Instant::now();
        let stable = start + SHUTDOWN_RECONNECT_STABLE_TIME;
        let mut failures = 0;
        for earlier in 0..4 {
            assert_eq!(
                reconnect_delay(retry, &mut failures, false, Some(start), start),
                retry.delay_after(earlier)
            );
        }
        assert_eq!(
            reconnect_delay(retry, &mut failures, true, Some(start), start),
            retry.delay_after(0)
        );
        assert_eq!(failures, 5, "a pending warning retains the failure streak");
        assert_eq!(
            reconnect_delay(retry, &mut failures, false, Some(start), start),
            retry.delay_after(5)
        );
        // Setup took the entire stability interval but failed before a
        // subscription became usable. Only a live watch earns a reset.
        assert_eq!(
            reconnect_delay(retry, &mut failures, false, None, stable),
            retry.delay_after(6)
        );
        assert_eq!(failures, 7);
        assert_eq!(
            reconnect_delay(retry, &mut failures, false, Some(start), stable),
            retry.delay_after(0)
        );
        assert_eq!(failures, 1);
    }

    #[tokio::test]
    async fn stale_checkpoint_cannot_release_a_new_warning() {
        let wakes = Arc::new(AtomicU64::new(0));
        let shared = Arc::new(shared(&wakes));
        let (checkpointed, receiver) = watch::channel(None);
        let monitor = HostShutdownMonitor {
            task: tokio::spawn(std::future::pending()),
            shared,
            checkpointed,
        };
        monitor.shared.announce();
        let first = monitor
            .warning()
            .generation()
            .expect("the first warning is pending");
        monitor.shared.cancel();
        monitor.shared.announce();
        let second = monitor
            .warning()
            .generation()
            .expect("the second warning is pending");
        assert_ne!(first, second);
        monitor.release_delay_lock(first);
        assert_eq!(*receiver.borrow(), None);
        monitor.release_delay_lock(second);
        assert_eq!(*receiver.borrow(), Some(second));
    }

    fn shared(wakes: &Arc<AtomicU64>) -> Shared {
        let wakes = Arc::clone(wakes);
        Shared {
            warning: Mutex::default(),
            wake: Box::new(move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }),
        }
    }

    #[test]
    fn warnings_and_cancellations_are_reported_once_each() {
        let wakes = Arc::new(AtomicU64::new(0));
        let shared = shared(&wakes);
        shared.cancel();
        assert_eq!(wakes.load(Ordering::Relaxed), 0, "nothing to cancel");
        shared.announce();
        shared.announce();
        assert!(shared.warning_generation().is_some());
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        shared.cancel();
        shared.cancel();
        assert!(shared.warning_generation().is_none());
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_release_only_counts_for_the_warning_still_pending() {
        let wakes = Arc::new(AtomicU64::new(0));
        let shared = shared(&wakes);
        assert!(!shared.checkpointed(None), "no warning, nothing to release");
        shared.announce();
        let first = shared.warning_generation().expect("warning is pending");
        assert!(!shared.checkpointed(None), "no checkpoint yet");
        assert!(shared.checkpointed(Some(first)));
        // The server's release for the first warning arrives after it was
        // cancelled and a second one began: it must not free the second.
        shared.cancel();
        shared.announce();
        assert!(!shared.checkpointed(Some(first)));
        assert!(shared.checkpointed(shared.warning_generation()));
    }

    struct PrivateBus(Child);

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let killed = self.0.kill();
            let reaped = self.0.wait();
            // Panicking again while a failed test unwinds would abort the
            // whole test binary and hide the original failure.
            if !std::thread::panicking() {
                killed.expect("kill the private bus daemon");
                reaped.expect("reap the private bus daemon");
            }
        }
    }

    struct LoginManager {
        preparing: Arc<AtomicBool>,
        denial: Mutex<Option<Arc<tokio::sync::Notify>>>,
        start_preparing_on_first_inhibit: AtomicBool,
        /// The peer end of every inhibitor handed out, newest last.
        peers: Arc<Mutex<Vec<UnixStream>>>,
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.freedesktop.login1")]
    enum LoginManagerError {
        #[zbus(name = "OperationInProgress")]
        OperationInProgress,
        Failed(String),
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl LoginManager {
        fn inhibit(
            &self,
            what: &str,
            _who: &str,
            _why: &str,
            mode: &str,
        ) -> Result<zbus::OwnedFd, LoginManagerError> {
            assert_eq!((what, mode), ("shutdown", "delay"));
            if let Some(denial) = self
                .denial
                .lock()
                .map_err(|err| LoginManagerError::Failed(err.to_string()))?
                .take()
            {
                denial.notify_one();
                return Err(LoginManagerError::Failed("denied".into()));
            }
            if self.preparing.load(Ordering::Acquire)
                || self
                    .start_preparing_on_first_inhibit
                    .swap(false, Ordering::AcqRel)
            {
                self.preparing.store(true, Ordering::Release);
                return Err(LoginManagerError::OperationInProgress);
            }
            let (lock, peer) =
                UnixStream::pair().map_err(|err| LoginManagerError::Failed(err.to_string()))?;
            peer.set_nonblocking(true)
                .map_err(|err| LoginManagerError::Failed(err.to_string()))?;
            self.peers
                .lock()
                .map_err(|err| LoginManagerError::Failed(err.to_string()))?
                .push(peer);
            Ok(std::os::fd::OwnedFd::from(lock).into())
        }

        #[zbus(property)]
        fn preparing_for_shutdown(&self) -> bool {
            self.preparing.load(Ordering::Acquire)
        }
    }

    /// Whether the inhibitor behind `peer` is still held.
    fn held(peer: &mut UnixStream) -> bool {
        match peer.read(&mut [0]) {
            Ok(0) => false,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => true,
            other => panic!("unexpected inhibitor peer read: {other:?}"),
        }
    }

    async fn emit(service: &zbus::Connection, preparing: bool) {
        service
            .emit_signal(
                None::<&str>,
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
                "PrepareForShutdown",
                &preparing,
            )
            .await
            .expect("test precondition");
    }

    // These waits observe a private D-Bus daemon and its real Unix-fd peers.
    // Their Tokio sleeps yield while external I/O changes; the timeouts guard
    // the integration harness rather than the retry-delay policy.
    async fn inhibitor_count(peers: &Mutex<Vec<UnixStream>>, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while peers.lock().expect("test precondition").len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("inhibitor taken");
    }

    #[tokio::test]
    // zbus accepts a UnixStream, but its server/peer setup is behind `p2p`,
    // disabled by this workspace. A peer pair also lacks the bus-generated
    // NameOwnerChanged signals this watch consumes; this test's `false`
    // argument also leaves the reconnect-only warning refresh untested.
    #[ignore = "requires dbus-daemon; uses a private bus, never requests host shutdown"]
    async fn delay_lock_is_held_until_checkpoint_and_retaken_after_cancellation() {
        for (already_preparing, shutdown_races_inhibit, denied) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            // host-program-ok: a private dbus-daemon is the subject of this D-Bus monitor test.
            let mut bus = PrivateBus(
                shepr_test_support::command_in_scratch("dbus-daemon", "private-dbus")
                    .args(["--session", "--nofork", "--print-address=1"])
                    .stdout(Stdio::piped())
                    .spawn()
                    .expect("test precondition"),
            );
            let mut address = String::new();
            std::io::BufReader::new(bus.0.stdout.take().expect("test precondition"))
                .read_line(&mut address)
                .expect("test precondition");
            let peers = Arc::new(Mutex::new(Vec::new()));
            let preparing = Arc::new(AtomicBool::new(already_preparing));
            let denial = Arc::new(tokio::sync::Notify::new());
            let service = zbus::connection::Builder::address(address.trim())
                .name("org.freedesktop.login1")
                .serve_at(
                    "/org/freedesktop/login1",
                    LoginManager {
                        preparing: Arc::clone(&preparing),
                        denial: Mutex::new(denied.then(|| Arc::clone(&denial))),
                        start_preparing_on_first_inhibit: AtomicBool::new(shutdown_races_inhibit),
                        peers: Arc::clone(&peers),
                    },
                )
                .build()
                .await
                .expect("test precondition");
            let client = zbus::connection::Builder::address(address.trim())
                .build()
                .await
                .expect("test precondition");
            let wake = Arc::new(tokio::sync::Notify::new());
            let shared = Arc::new(Shared {
                warning: Mutex::default(),
                wake: Box::new({
                    let wake = Arc::clone(&wake);
                    move || wake.notify_one()
                }),
            });
            let (checkpointed, mut checkpoints) = watch::channel(None);
            if denied {
                shared.announce();
                checkpointed.send_replace(shared.warning_generation());
                wake.notified().await;
            }
            let task = tokio::spawn({
                let shared = Arc::clone(&shared);
                async move {
                    watch_connection(client, &shared, &mut checkpoints, denied, &mut None)
                        .await
                        .expect("test precondition");
                }
            });

            let starts_without_lock = already_preparing || shutdown_races_inhibit || denied;
            if denied {
                tokio::time::timeout(Duration::from_secs(5), wake.notified())
                    .await
                    .expect("idle reconnect cancels the checkpoint");
                tokio::time::timeout(Duration::from_secs(5), denial.notified())
                    .await
                    .expect("inhibition denied");
                assert!(shared.warning_generation().is_none());
                emit(&service, true).await;
            }
            if !starts_without_lock {
                inhibitor_count(&peers, 1).await;
                assert!(shared.warning_generation().is_none());
                emit(&service, true).await;
            }
            tokio::time::timeout(Duration::from_secs(5), wake.notified())
                .await
                .expect("warning reported");
            assert!(shared.warning_generation().is_some());
            if starts_without_lock {
                assert!(peers.lock().expect("test precondition").is_empty());
                if shutdown_races_inhibit {
                    emit(&service, true).await;
                }
            } else {
                assert!(
                    held(&mut peers.lock().expect("test precondition")[0]),
                    "shutdown must remain inhibited while the server saves"
                );
            }

            // The server has checkpointed: the lock goes, the watch stays.
            checkpointed.send_replace(shared.warning_generation());
            if !starts_without_lock {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while held(&mut peers.lock().expect("test precondition")[0]) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("delay lock released after the checkpoint");
            }
            assert!(!task.is_finished());

            // The shutdown is called off: reported, and a new lock is taken.
            preparing.store(false, Ordering::Release);
            emit(&service, false).await;
            tokio::time::timeout(Duration::from_secs(5), wake.notified())
                .await
                .expect("cancellation reported");
            assert!(shared.warning_generation().is_none());
            let expected_inhibitors = if starts_without_lock { 1 } else { 2 };
            inhibitor_count(&peers, expected_inhibitors).await;
            assert!(held(
                &mut peers.lock().expect("test precondition")[expected_inhibitors - 1]
            ));

            task.abort();
            assert!(task.await.expect_err("test precondition").is_cancelled());
            assert!(!held(
                &mut peers.lock().expect("test precondition")[expected_inhibitors - 1]
            ));
        }
    }
}
