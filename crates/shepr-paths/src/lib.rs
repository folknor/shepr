//! Where a shepr process keeps its files and which server socket it targets.
//!
//! [`AppPaths`] resolves the XDG directories, the build profile's runtime and
//! data directories, the launch working directory and the [`ServerAddress`]
//! once at the process boundary. [`BuildProfile`] decides which of those
//! directories a build uses. Of the pane markers, `SHEPR_BUILD_PROFILE`
//! decides whether an inherited `SHEPR_SOCKET_PATH` applies; `SHEPR_ENV` says
//! the process runs in a pane at all, which with the profile decides whether
//! the TUI is refused there.
//! Nothing here reads a config file, so crates that only need the layout
//! (the API client, the SSH machinery, the CLI) do not link the settings.

mod address;
mod app_paths;
mod error;
mod layout;
mod profile;

pub use self::address::ServerAddress;
pub use self::app_paths::{AppPaths, xdg_runtime_dir_with};
pub use self::error::PathsError;
pub use self::layout::{
    BACKUP_DIRECTORY_NAME, BOOT_LOG_FILE_NAME, CLIENT_LOG_FILE_NAME, DATA_DIR_LEASE_FILE_NAME,
    LAUNCH_LOCK_FILE_NAME, SERVER_LOG_FILE_NAME, SERVER_SOCKET_FILE_NAME, SESSION_FILE_NAME,
    SNAPSHOT_DIRECTORY_NAME, USAGE_SOURCES_FILE_NAME, boot_log_path, client_log_path,
    data_dir_lease_path, launch_lock_path, server_log_path, server_socket_path,
    session_backup_directory, session_file_path, session_snapshot_directory,
    socket_startup_lock_path, ssh_metadata_directory, usage_sources_path,
};
pub use self::profile::{BuildProfile, in_own_profile_pane};

/// The integration installer lock directory beneath the XDG runtime root.
/// Agent config is shared by build profiles and by servers with different
/// state homes, so this root is one per user, and the locks need not outlive
/// the login.
pub fn integration_lock_dir(xdg_runtime_dir: &std::path::Path) -> std::path::PathBuf {
    xdg_runtime_dir
        .join(shepr_core::env::SHARED_APP_DIR_NAME)
        .join("integration-locks")
}

/// A durable Running event owns one file stem, even across server updates.
pub fn deploy_record(master: &std::path::Path, chat: &str, revision: usize) -> std::path::PathBuf {
    master.join(format!("deploy-{chat}-{revision}"))
}

/// The supervisor inherits the exclusive lock. Process numbers in stale
/// files are never evidence, and the observer never takes an exclusive lock.
pub fn deploy_running(lock: &std::path::Path) -> std::io::Result<bool> {
    use std::fs::{File, TryLockError};
    let file = File::open(lock)?;
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

/// Bound reads even when a build has written a very large log.
pub fn deploy_tail(record: &std::path::Path, limit: usize) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(record.with_extension("out"))?;
    let start = file.metadata()?.len().saturating_sub(limit as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
