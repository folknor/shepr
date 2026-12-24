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
    /// `None` after a failed attempt to bind a vanished socket again, and once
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

    /// The socket file as last bound. Once `running` is false it changes no
    /// more, since [`Self::restore_if_missing`] reads that under the claim.
    pub(super) fn file(&self) -> Option<OwnedSocketFile> {
        self.claim().as_ref().map(|claim| claim.file.clone())
    }

    /// Gives up the startup lock, so another server may claim the path.
    pub(super) fn release(&self) {
        drop(self.claim().take());
    }

    /// Binds the socket again when nothing is left at its path, returning the
    /// listener to serve from then on. A path that holds anything is left
    /// alone. A failure (the directory is still missing) is logged once and
    /// tried again on the next call. The server's data-directory lease keeps
    /// other servers of this profile off the path meanwhile.
    pub(super) fn restore_if_missing(&self, running: &AtomicBool) -> Option<UnixListener> {
        let mut claim = self.claim();
        if !running.load(Ordering::Acquire) || !matches!(self.path().try_exists(), Ok(false)) {
            return None;
        }
        // The old lock goes first: its file may still be there, and a second
        // lock on it would be refused.
        let first_attempt = claim.take().is_some();
        match bind_claim(&self.path, &self.lock_path) {
            Ok((bound, listener)) => {
                *claim = Some(bound);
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
