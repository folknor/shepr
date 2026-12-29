//! The server's ownership of its socket path, shared by the handle that
//! removes the socket and the listener that binds it again when it vanishes.
//!
//! The runtime directory is logind's, which removes `/run/user/<uid>` once a
//! user without lingering has no session left. The server and its panes
//! outlive that, so the listener puts the socket back rather than leave them
//! unreachable.

use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use shepr_platform::ipc::{
    BindError, BoundSocketParts, OwnedSocketFile, SocketPath, SocketStartupLock,
    bind_owned_private_socket,
};

/// The socket file this server bound and the startup lock beside it.
struct Claim {
    file: OwnedSocketFile,
    _lock: SocketStartupLock,
}

pub(super) struct SocketOwner {
    path: SocketPath,
    lock_path: PathBuf,
    check_interval: Duration,
    /// `None` during a bind, after a failed attempt to bind a vanished socket again, and once
    /// released.
    claim: Mutex<Option<Claim>>,
}

impl SocketOwner {
    pub(super) fn bind(
        path: &SocketPath,
        lock_path: &Path,
        check_interval: Duration,
    ) -> Result<(Arc<Self>, UnixListener), BindError> {
        let (claim, listener) = bind_claim(path, lock_path)?;
        let owner = Self {
            path: path.clone(),
            lock_path: lock_path.to_path_buf(),
            check_interval,
            claim: Mutex::new(Some(claim)),
        };
        Ok((Arc::new(owner), listener))
    }

    pub(super) fn path(&self) -> &Path {
        self.path.as_path()
    }

    pub(super) fn check_interval(&self) -> Duration {
        self.check_interval
    }

    fn claim(&self) -> MutexGuard<'_, Option<Claim>> {
        self.claim.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A wake-up hint until the listener joins, then the final binding.
    pub(super) fn file(&self) -> Option<OwnedSocketFile> {
        self.claim().as_ref().map(|claim| claim.file.clone())
    }

    /// Gives up the startup lock, so another server may claim the path.
    pub(super) fn release(&self) {
        let retired = self.claim().take();
        drop(retired);
    }

    /// Binds the socket again when nothing is left at its path, returning the
    /// listener to serve from then on. A path that holds anything is left
    /// alone. A failure (the directory is still missing) is logged once and
    /// tried again on the next call. The server's data-directory lease keeps
    /// other servers of this profile off the path meanwhile.
    pub(super) fn restore_if_missing(
        &self,
        running: &AtomicBool,
        probe_failed: &mut bool,
    ) -> Option<UnixListener> {
        if !running.load(Ordering::Acquire) {
            return None;
        }
        // A dangling symlink is a replacement too.
        match self.path().symlink_metadata() {
            Ok(_) => {
                *probe_failed = false;
                return None;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                *probe_failed = false;
            }
            Err(error) => {
                if !*probe_failed {
                    shepr_platform::structured_log!(WARN, event = ipc.socket_restore, outcome = Retry, path = %self.path().display(), %error, "cannot inspect server socket yet; retrying");
                    *probe_failed = true;
                }
                return None;
            }
        }
        if !running.load(Ordering::Acquire) {
            return None;
        }
        // The old lock goes first: its file may still be there, and a second
        // lock on it would be refused.
        let previous = self.claim().take();
        let first_attempt = previous.is_some();
        drop(previous);
        match bind_claim(&self.path, &self.lock_path) {
            Ok((bound, listener)) => {
                *self.claim() = Some(bound);
                shepr_platform::structured_log!(WARN, event = ipc.socket_restore, outcome = Recovered, path = %self.path().display(), "the server socket file was removed; bound it again");
                Some(listener)
            }
            Err(error) => {
                if first_attempt {
                    shepr_platform::structured_log!(WARN, event = ipc.socket_restore, outcome = Retry, path = %self.path().display(), %error, "the server socket file was removed and cannot be bound again yet; retrying");
                }
                None
            }
        }
    }
}

fn bind_claim(path: &SocketPath, lock_path: &Path) -> Result<(Claim, UnixListener), BindError> {
    let BoundSocketParts {
        listener,
        file,
        lock,
    } = bind_owned_private_socket(path, lock_path)?.into_parts();
    Ok((Claim { file, _lock: lock }, listener))
}
