use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::debug;

use crate::ApiRequestSender;

mod api_service;
pub use api_service::ReportProbe;
mod client_protocol;
mod listener;
mod socket_owner;
pub use client_protocol::{
    ClientGate, ClientHandshakeOutcome, ClientHandshakeSilence, ClientProtocolHandler,
    ConnectionSlot, read_client_handshake,
};
use socket_owner::SocketOwner;

pub struct ServerHandle {
    thread: Option<std::thread::JoinHandle<()>>,
    socket: Arc<SocketOwner>,
    running: Arc<AtomicBool>,
    gate: ClientGate,
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        // Only the listener binds. A restore already in flight can publish a
        // new claim after this wake-up, so retire it before choosing the file
        // to remove. A missed wake costs a poll interval. Filesystem work
        // (including a bind in progress) has no duration bound.
        if let Some(file) = self.socket.file() {
            self.wake_listener(&file);
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            shepr_platform::structured_log!(
                WARN,
                event = ipc.listener_join,
                outcome = Panicked,
                "server listener thread panicked"
            );
        }

        let socket_file = self.socket.file();
        if let Some(Err(err)) = socket_file.map(|file| file.remove_if_still_ours())
            && err.kind() != std::io::ErrorKind::NotFound
        {
            shepr_platform::structured_log!(WARN, event = ipc.socket_remove, outcome = Error, path = %self.socket.path().display(), error = %err, "failed to remove server socket on shutdown");
        }

        // Last, once the socket file is removed and the listener joined: a
        // racing server cannot claim the path while this one still owns it.
        self.socket.release();
    }
}

impl ServerHandle {
    /// The gate through which the server installs its TUI protocol once its
    /// panes are restored; until then `ping` answers `starting`.
    pub fn client_gate(&self) -> ClientGate {
        self.gate.clone()
    }

    /// Unblocks the listener's `accept` with a throwaway connection. Skipped
    /// when the socket path no longer names this listener's socket (removed,
    /// or replaced by another server), since connecting would then reach
    /// somebody else.
    fn wake_listener(&self, socket_file: &shepr_platform::ipc::OwnedSocketFile) {
        if !socket_file.is_still_ours() {
            return;
        }
        match shepr_platform::ipc::connect_local_stream(self.socket.path()) {
            Ok(_stream) => {}
            // It can see the stop flag and close the socket before we
            // connect, while still holding its other thread resources.
            Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => {}
            Err(err) => {
                debug!(error = %err, "could not wake server listener for shutdown");
            }
        }
    }
}

/// Binds the server socket and starts its listener. `boot_id` is the boot of
/// the server lifetime this socket belongs to: `ping` reports it and
/// `server.stop_if_boot` compares against it, answered on the connection
/// thread without reaching the server loop.
pub fn start_server(
    api_tx: ApiRequestSender,
    server_stop: Arc<crate::ServerStopSignal>,
    paths: &shepr_paths::AppPaths,
    boot_id: shepr_protocol::BootId,
) -> Result<ServerHandle, shepr_platform::ipc::BindError> {
    let (socket, listener) = SocketOwner::bind(
        paths.server_address().socket_path(),
        &paths.server_socket_startup_lock_path(),
        crate::limits::SOCKET_FILE_CHECK_INTERVAL,
    )?;
    shepr_platform::structured_log!(INFO, event = ipc.socket_listen, outcome = Ok, path = %socket.path().display(), "server socket listening");
    let running = Arc::new(AtomicBool::new(true));
    let gate = ClientGate::default();
    // Nothing restarts the listener. Recoverable accept and spawn failures
    // keep it serving; a fatal accept requests orderly server shutdown.
    let thread = listener::start_listener(
        listener,
        Arc::clone(&socket),
        Arc::clone(&running),
        api_tx,
        server_stop,
        boot_id,
        gate.clone(),
    )?;
    Ok(ServerHandle {
        thread: Some(thread),
        socket,
        running,
        gate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_platform::ipc::bind_owned_private_socket;
    use shepr_test_support::ScratchDir;
    use std::path::Path;
    use std::time::Duration;
    use tokio::sync::mpsc;

    fn serve(path: &Path, check_interval: Duration) -> ServerHandle {
        let socket_path =
            shepr_platform::ipc::SocketPath::new(path.to_path_buf()).expect("socket path");
        let (socket, listener) = SocketOwner::bind(
            &socket_path,
            &shepr_paths::socket_startup_lock_path(path),
            check_interval,
        )
        .expect("bind");
        let running = Arc::new(AtomicBool::new(true));
        let gate = ClientGate::default();
        let (tx, _rx) = mpsc::channel(1);
        let thread = listener::start_listener(
            listener,
            Arc::clone(&socket),
            Arc::clone(&running),
            tx,
            Arc::default(),
            shepr_protocol::BootId::from_process_clock(1, Ok(Duration::ZERO)),
            gate.clone(),
        )
        .expect("listener thread");
        ServerHandle {
            thread: Some(thread),
            socket,
            running,
            gate,
        }
    }

    #[test]
    fn dropping_the_handle_stops_the_listener_thread() {
        let path = ScratchDir::new("listener-drop").socket_root().join("s");
        let socket_path = shepr_platform::ipc::SocketPath::new(path.clone()).expect("socket path");
        let handle = serve(&path, crate::limits::SOCKET_FILE_CHECK_INTERVAL);
        let alive = Arc::clone(&handle.running);
        let refusal =
            bind_owned_private_socket(&socket_path, &shepr_paths::socket_startup_lock_path(&path))
                .err()
                .expect("path stays locked");
        let shepr_platform::ipc::BindError::Busy(busy) = refusal else {
            panic!("expected a busy socket")
        };
        assert_eq!(busy.path(), path);
        drop(handle);
        assert_eq!(Arc::strong_count(&alive), 1, "listener has exited");
        assert!(!path.try_exists().expect("socket removed"));
        bind_owned_private_socket(&socket_path, &shepr_paths::socket_startup_lock_path(&path))
            .expect("released lock and listener")
            .remove_if_still_ours()
            .expect("cleanup");
    }

    #[test]
    fn recovery_and_retirement_leave_a_replacement_alone() {
        let scratch = ScratchDir::new("socket-replaced");
        let path = scratch.socket_root().join("s");
        let handle = serve(&path, Duration::from_secs(1));
        std::fs::remove_file(&path).expect("unlink");
        std::os::unix::fs::symlink("missing", &path).expect("replacement");
        let mut failed = false;
        assert!(
            handle
                .socket
                .restore_if_missing(&handle.running, &mut failed)
                .is_none()
        );
        drop(handle);
        assert_eq!(
            std::fs::read_link(path).expect("replacement"),
            Path::new("missing")
        );
    }

    /// logind removes the runtime directory of a user with no session left,
    /// and a later login makes it again.
    #[test]
    fn a_removed_runtime_directory_gets_its_socket_back() {
        let scratch = ScratchDir::new("socket-restore");
        let root = scratch.socket_root().join("run");
        let path = root.join("shepr").join("s");
        let handle = serve(&path, Duration::from_millis(10));

        // A file where the directory was keeps it from being made again.
        std::fs::remove_dir_all(&root).expect("remove the runtime directory");
        std::fs::write(&root, "").expect("block the runtime directory");
        let mut failed = false;
        assert!(
            handle
                .socket
                .restore_if_missing(&handle.running, &mut failed)
                .is_none()
        );
        assert!(
            failed,
            "a non-directory ancestor must report a probe failure"
        );
        std::fs::remove_file(&root).expect("unblock the runtime directory");

        let client = crate::client::ApiClient::for_socket(&path);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while client.ping().is_err() {
            assert!(
                std::time::Instant::now() < deadline,
                "the socket did not come back"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(handle);
        assert!(!path.try_exists().expect("the restored socket is removed"));
    }
}
