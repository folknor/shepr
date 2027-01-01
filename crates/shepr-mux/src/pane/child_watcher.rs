use std::io;
use std::process::ExitStatus;
use std::sync::Arc;

use shepr_pty::backend::PaneChild;

use super::exit_arbiter::{PaneEndReason, PaneEnding, PaneExitArbiter, RecordedEnding};
use super::teardown::ChildLiveness;
use shepr_core::layout::PaneId;

/// Watches an owned child independently of detection and PTY parsing. The
/// watcher must keep reaping after the pane runtime has been dropped. Once
/// the child is reaped it records the exit with `arbiter` at once, without
/// waiting on the launch or the app: the launch coordinator publishes it after
/// the launch's settlement.
///
/// It awaits the child's pidfd and reaps through it. Wherever that fails (no
/// pidfd, no registration, a failed `waitid`) it probes with a nonblocking
/// `waitpid` at an interval instead, never a blocking wait: that would hold a
/// blocking-pool thread for as long as the pane lives.
pub(super) fn spawn(
    pane_id: PaneId,
    child: PaneChild,
    child_liveness: Arc<ChildLiveness>,
    arbiter: Arc<PaneExitArbiter>,
) {
    // Wrapped before the task exists, so a watcher dropped before its first
    // poll still hands the child to a reaper thread.
    let child = UnreapedChild(Some(child));
    tokio::spawn(async move {
        let result = wait_for_child_exit(pane_id, child).await;
        // clock-io-ok: the time the child's death was observed, which a
        // checkpoint compares with an agent's exit just before it.
        let ended_at = std::time::Instant::now();
        child_liveness.mark_wait_completed();
        // Recorded before logging, so nothing delays the decision. A failed
        // wait proves nothing about the child, which may still be alive.
        let (ending, logged) = match result {
            Ok(status) => (
                RecordedEnding::Observed {
                    ending: PaneEnding::new(shepr_platform::classify_child_exit(&status).into()),
                    child_exit_confirmed: true,
                    ended_at,
                },
                Ok(status),
            ),
            Err(error) => (
                RecordedEnding::Observed {
                    ending: PaneEnding::new(PaneEndReason::WaitFailed),
                    child_exit_confirmed: false,
                    ended_at,
                },
                Err(error),
            ),
        };
        arbiter.decide(ending);
        match logged {
            Ok(status) => super::logging::pane_exited(pane_id, &status),
            Err(error) => super::logging::pane_exit_failed(pane_id, &error.to_string()),
        }
    });
}

/// Reap a child whose pane runtime could not be assembled. There is no pane
/// runtime for the normal watcher to own, but the failed launch still needs
/// its child collected without waiting on the synchronous startup caller.
pub(super) fn reap_after_startup_failure(
    pane_id: PaneId,
    child: PaneChild,
    child_liveness: Option<Arc<ChildLiveness>>,
) {
    child.reap_detached(move |result| {
        match result {
            Ok(status) => super::logging::pane_exited(pane_id, &status),
            Err(err) => super::logging::pane_exit_failed(pane_id, &err.to_string()),
        }
        if let Some(child_liveness) = child_liveness {
            child_liveness.mark_wait_completed();
        }
    });
}

/// Owns the pane child while its watcher awaits the pidfd. If the watcher is
/// dropped before it reaps (the runtime shutting down while the child still
/// runs), the child is handed to a detached thread that waits for it, so it
/// can still be collected unless the system cannot create a reaper thread.
struct UnreapedChild(Option<PaneChild>);

impl Drop for UnreapedChild {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(err) => {
                shepr_platform::structured_log!(
                    WARN, event = pane.child_probe, outcome = Error,
                    pid = %child.process_id(),
                    error = %err,
                    "could not check an abandoned pane child before reaping"
                );
            }
        }
        // The pane is gone, so its exit status has no reader; only a failed
        // reap (a possible zombie) is worth a line.
        let pid = child.process_id();
        child.reap_detached(move |result| {
            if let Err(err) = result {
                shepr_platform::structured_log!(
                    ERROR, event = pane.child_reap, outcome = Error,
                    %pid,
                    error = %err,
                    "could not reap an abandoned pane child"
                );
            }
        });
    }
}

async fn wait_for_child_exit(pane_id: PaneId, mut child: UnreapedChild) -> io::Result<ExitStatus> {
    let Some(owned) = child.0.as_mut() else {
        return Err(io::Error::other("pane child was already reaped"));
    };
    match reap_when_ready(owned).await {
        Ok(status) => {
            child.0 = None;
            Ok(status)
        }
        Err((stage, error)) => {
            tracing::debug!(
                pane = %pane_id,
                pid = %owned.process_id(),
                stage,
                %error,
                "child pidfd failed; falling back to child polling"
            );
            wait_for_child_exit_by_polling(child).await
        }
    }
}

async fn reap_when_ready(child: &mut PaneChild) -> Result<ExitStatus, (&'static str, io::Error)> {
    let pidfd = child.watch_pidfd().map_err(|err| ("duplicate", err))?;
    // SAFETY: ChildPidfd owns one fixed descriptor until deregistration.
    // Reaping through get_inner_mut only writes the borrowed child status.
    let mut registered = unsafe { tokio::io::unix::AsyncFd::register(pidfd) }
        .map_err(|err| ("register", err.into_parts().1))?;
    let mut ready = registered
        .readable_mut()
        .await
        .map_err(|err| ("readiness", err))?;
    ready.get_inner_mut().reap().map_err(|err| ("waitid", err))
}

async fn wait_for_child_exit_by_polling(
    mut child: UnreapedChild,
) -> std::io::Result<std::process::ExitStatus> {
    // A failed pidfd path must not park one shared blocking-pool worker for
    // each affected pane. `try_wait` polls waitpid without blocking, and the async
    // delay yields between probes while this guard retains reaping ownership.
    loop {
        let Some(owned_child) = child.0.as_mut() else {
            return Err(std::io::Error::other("pane child was already reaped"));
        };
        if let Some(status) = owned_child.try_wait()? {
            return Ok(status);
        }
        tokio::time::sleep(crate::limits::CHILD_WAIT_FALLBACK_POLL_INTERVAL).await;
    }
}
