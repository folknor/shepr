//! The session's files on disk: path layout, the regular-file policy, atomic
//! publication, and reading and writing the layout file.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::lock::DataDirLease;
use super::schema::{SessionSnapshot, parse_session_file};
use crate::limits::{MAX_SESSION_FILE_BYTES, MAX_SESSION_PATH_SYMLINK_HOPS};

/// The session layout file in `data_dir`: the file restore reads and every
/// save replaces.
#[must_use]
pub fn session_path(data_dir: &Path) -> PathBuf {
    shepr_paths::session_file_path(data_dir)
}

pub(super) fn snapshot_directory(path: &Path) -> PathBuf {
    let data_dir = path.parent().unwrap_or_else(|| Path::new("."));
    shepr_paths::session_snapshot_directory(data_dir)
}

pub(super) fn backup_directory(path: &Path) -> PathBuf {
    let data_dir = path.parent().unwrap_or_else(|| Path::new("."));
    shepr_paths::session_backup_directory(data_dir)
}

/// Only a real child directory falls under the data directory lease.
/// A link can point at a second writer's live staging files, or at copies that
/// pruning would delete for it. So a linked one is refused, also for a backup
/// that saving waits for, and the message says how to repair it. Writing
/// through the link without ever cleaning up was the alternative, and would
/// grow without a bound where nobody looks.
pub(super) fn check_recovery_directory(directory: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(directory)?.is_dir() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotADirectory,
            format!(
                "{} must be a directory of its own, not a link or a file. \
                 Move it aside and restart the server, which creates a new one",
                directory.display()
            ),
        ))
    }
}

/// Removes the staging files a server that exited mid-publication left in the
/// data directory and its two recovery directories. Holding `lease` is what
/// makes this safe: no other writer publishes in those directories, so every
/// staging name there is a leftover.
///
/// The parent of a symlinked session file's target is not swept. It lies
/// outside the lease (servers with different XDG state roots can share it,
/// and it may be an agent config directory, where the detached integration
/// installer stages files with the same names), so a staging file there may
/// belong to a live publication. The staging name's shape cannot distinguish a
/// leftover from a live writer; reclaiming it needs ownership shared by every
/// writer of that directory.
pub(super) fn sweep_staging_leftovers(lease: &DataDirLease) {
    let path = session_path(lease.directory());
    let directories = [
        lease.directory().to_path_buf(),
        snapshot_directory(&path),
        backup_directory(&path),
    ];

    let mut removed = 0_usize;
    for directory in directories {
        if directory != lease.directory() && check_recovery_directory(&directory).is_err() {
            continue;
        }
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                shepr_platform::structured_log!(
                    WARN, event = persist.cleanup, outcome = Error,
                    directory = %directory.display(), %error,
                    "failed to inspect a session publication directory"
                );
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    shepr_platform::structured_log!(
                        WARN, event = persist.cleanup, outcome = Error,
                        directory = %directory.display(), %error,
                        "failed to inspect a session publication entry"
                    );
                    continue;
                }
            };
            let name = entry.file_name();
            if !name
                .to_str()
                .is_some_and(shepr_platform::publish_file::is_staging_name)
            {
                continue;
            }
            match entry.file_type() {
                Ok(file_type) if file_type.is_file() => {}
                Ok(_) => continue,
                Err(error) => {
                    shepr_platform::structured_log!(
                        WARN, event = persist.cleanup, outcome = Error,
                        path = %entry.path().display(), %error,
                        "failed to inspect a session publication artifact"
                    );
                    continue;
                }
            }
            match std::fs::remove_file(entry.path()) {
                Ok(()) => removed = removed.saturating_add(1),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => shepr_platform::structured_log!(
                    WARN, event = persist.cleanup, outcome = Error,
                    path = %entry.path().display(), %error,
                    "failed to remove an interrupted session publication artifact"
                ),
            }
        }
    }
    if removed > 0 {
        shepr_platform::structured_log!(
            INFO,
            event = persist.cleanup,
            outcome = Ok,
            removed,
            "removed interrupted session publication artifacts"
        );
    }
}

#[derive(Debug)]
struct SessionPathResolveError {
    path: PathBuf,
    source: std::io::Error,
}

impl std::fmt::Display for SessionPathResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "failed to resolve session path {}: {}",
            self.path.display(),
            self.source
        )
    }
}

impl std::error::Error for SessionPathResolveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[derive(Debug)]
struct SessionFileTooLarge {
    limit_bytes: usize,
}

impl std::fmt::Display for SessionFileTooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "session file exceeds {} bytes", self.limit_bytes)
    }
}

impl std::error::Error for SessionFileTooLarge {}

fn session_file_size_limit(error: &std::io::Error) -> Option<usize> {
    error
        .get_ref()?
        .downcast_ref::<SessionFileTooLarge>()
        .map(|too_large| too_large.limit_bytes)
}

enum SessionPathState {
    Absent,
    Regular,
    NotRegular(std::fs::FileType),
}

/// The inspected target and state of one session path.
///
/// All persistence operations use this resolver so startup checks, reads and
/// replacement checks classify the same target through the same bounded
/// symlink walk. Opening still goes through the platform's
/// nonblocking regular-file open, which checks the object actually opened.
///
/// The configured path determines recovery placement: snapshots and damaged
/// backups stay beside the data-directory session path. Writes follow the
/// resolved symlink target, so staging files, created parent directories and
/// directory syncs use that target's parent instead. With a symlinked session
/// file, recovery copies can therefore remain in the data directory while the
/// live file and its staging file are in the symlink target's directory.
///
/// Accepted: the lease covers the data directory and not a target outside it.
/// Another program can replace the target between this inspection and the
/// rename that publishes a save, and loses its content. Two data roots whose
/// links share one target overwrite each other's layout in turn, last writer
/// wins, each save still whole. Only the owner of these hosts can set up
/// either, by linking the file there, and a lease on the target would bind no
/// program but shepr.
pub(super) struct SessionPath {
    requested: PathBuf,
    target: PathBuf,
    state: SessionPathState,
}

impl SessionPath {
    pub(super) fn resolve(path: &Path) -> std::io::Result<Self> {
        Self::resolve_inner(path).map_err(|source| {
            let kind = source.kind();
            std::io::Error::new(
                kind,
                SessionPathResolveError {
                    path: path.to_path_buf(),
                    source,
                },
            )
        })
    }

    fn resolve_inner(path: &Path) -> std::io::Result<Self> {
        let mut target = path.to_path_buf();
        for _ in 0..MAX_SESSION_PATH_SYMLINK_HOPS {
            let metadata = match std::fs::symlink_metadata(&target) {
                Ok(metadata) => metadata,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Self {
                        requested: path.to_path_buf(),
                        target,
                        state: SessionPathState::Absent,
                    });
                }
                // Only absence means that the target is missing. An
                // unsearchable parent or other stat failure leaves it unknown.
                Err(err) => return Err(err),
            };
            if !metadata.file_type().is_symlink() {
                return Ok(Self::from_metadata(path, target, &metadata));
            }
            let link = std::fs::read_link(&target)?;
            target = if link.is_absolute() {
                link
            } else {
                target.parent().unwrap_or_else(|| Path::new(".")).join(link)
            };
        }
        match std::fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_symlink() => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "session path still resolves through a symlink after the hop limit",
            )),
            Ok(metadata) => Ok(Self::from_metadata(path, target, &metadata)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self {
                requested: path.to_path_buf(),
                target,
                state: SessionPathState::Absent,
            }),
            Err(err) => Err(err),
        }
    }

    fn from_metadata(requested: &Path, target: PathBuf, metadata: &std::fs::Metadata) -> Self {
        let state = if metadata.file_type().is_file() {
            SessionPathState::Regular
        } else {
            SessionPathState::NotRegular(metadata.file_type())
        };
        Self {
            requested: requested.to_path_buf(),
            target,
            state,
        }
    }

    pub(super) fn target(&self) -> &Path {
        &self.target
    }

    fn not_regular(&self, file_type: std::fs::FileType) -> std::io::Error {
        std::io::Error::other(
            shepr_platform::NotRegularFile::new(&self.target, file_type)
                .with_requested_path(&self.requested),
        )
    }

    pub(super) fn ensure_replaceable(&self) -> std::io::Result<()> {
        match &self.state {
            SessionPathState::NotRegular(file_type) => Err(self.not_regular(*file_type)),
            SessionPathState::Absent | SessionPathState::Regular => Ok(()),
        }
    }

    fn open_regular(&self) -> std::io::Result<std::fs::File> {
        self.ensure_replaceable()?;
        shepr_platform::open_regular_file(&self.target)?
            .map_err(|error| std::io::Error::other(error.with_requested_path(&self.requested)))
    }
}

/// Opens `path` for reading only if it resolves to a regular file (see
/// `shepr_platform::open_regular_file`): a FIFO in its place never blocks a
/// read, and anything other than a regular file is a
/// [`shepr_platform::NotRegularFile`] error.
pub(super) fn open_regular(path: &Path) -> std::io::Result<std::fs::File> {
    SessionPath::resolve(path)?.open_regular()
}

pub(super) fn read_session_file(path: &Path) -> std::io::Result<String> {
    let file = open_regular(path)?;
    let mut content = Vec::new();
    file.take((MAX_SESSION_FILE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut content)?;
    if content.len() > MAX_SESSION_FILE_BYTES {
        return Err(session_file_too_large(MAX_SESSION_FILE_BYTES));
    }
    String::from_utf8(content)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
}

pub(super) fn session_file_too_large(limit_bytes: usize) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        SessionFileTooLarge { limit_bytes },
    )
}

/// The directory holding `path`; a bare file name lives in `.`.
pub(super) fn containing_directory(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Publication syncs the leaf. This syncs what holds each directory above it.
/// Even an existing directory may have been created by lease acquisition or a
/// failed save, including in a previous boot, so nothing on disk says where
/// the created ones end: walk to the root.
///
/// An ancestor that may be traversed but not opened is passed over. Everything
/// shepr creates is readable by its owner, so that directory was there before,
/// and no retry could ever open it. Failing there would report every save as
/// not durable and hold each pane exit through its whole retry schedule.
fn sync_session_parents(
    directory: &Path,
    mut sync: impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    for ancestor in directory.ancestors() {
        if ancestor.parent().is_none() || ancestor == Path::new(".") {
            break;
        }
        match sync(containing_directory(ancestor)) {
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
            result => result?,
        }
    }
    Ok(())
}

/// A save whose new content is in place at the target path.
pub(super) use shepr_platform::publish_file::Published;

/// What [`publish_private_file`] does with a target that already exists.
pub(super) use shepr_platform::publish_file::PublishTarget;

/// Publishes `source` at `target` through a private (0600) temporary named by
/// the platform's publication path: write, fsync the file, publish, fsync the
/// directory. A crash leaves either the previous file or the complete new
/// one, never a truncated one. The staging name is unpredictable and
/// exclusively created, so a leftover from an interrupted publish is never
/// reused here. Startup sweeps staging names in the leased data and recovery
/// directories. A live session path that resolves through a symlink may stage
/// beside a target outside those directories; that target parent is not swept
/// because the lease does not own it. Recovery paths are derived from the
/// configured session path and remain in its recovery directories.
///
/// With `PublishTarget::CreateOnly` an existing `target` is atomically refused with `AlreadyExists`,
/// and that mode only ever returns `Published::Durable` or an error. When the
/// directory sync fails it tries to withdraw the published target. If that
/// fails too, the error carries `WithdrawalFailed` and a complete copy, not
/// known to be durable, stays at `target`. A retry takes another name, and
/// pruning counts the stray like any other recovery copy.
/// With `PublishTarget::ReplaceExisting` the target is overwritten, and a completed rename is
/// kept even when the directory sync then reports an error; that comes back
/// as `Published::NotDurable`.
///
/// Both the live session file and the recovery copies go through here, so
/// they share one durability and permission policy. A saved layout names
/// working directories, labels and agent session references, so nothing here
/// may be group- or world-readable.
pub(super) fn publish_private_file(
    source: &mut impl std::io::Read,
    target: &Path,
    existing: PublishTarget,
) -> std::io::Result<Published> {
    shepr_platform::publish_file::publish_private(target, source, 0o600, existing)
}

/// Best-effort removal of a file a failed publish left behind. The publish
/// error is what the caller acts on, so a failed removal is logged rather than
/// returned; an operator should be able to see the stray private file. Keep
/// this recovery-copy path's persist event here: platform staging cleanup runs
/// from `PreparedFile::drop` and cannot report the recovery operation that
/// caused the artifact.
pub(super) fn remove_after_failed_publish(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => shepr_platform::structured_log!(
            WARN, event = persist.cleanup, outcome = Error,
            path = %path.display(), error = %err,
            "failed to remove a file left by a failed session publish"
        ),
    }
}

/// A sink that keeps output only while it is within `cap`, then counts the
/// rest without retaining it. Oversized JSON costs no more buffer memory than
/// a value that fits, and its full size is still known.
struct CappedBuf {
    bytes: Vec<u8>,
    cap: usize,
    /// Bytes written, kept or not.
    len: usize,
}

impl CappedBuf {
    fn new(cap: usize) -> Self {
        Self {
            bytes: Vec::new(),
            cap,
            len: 0,
        }
    }
}

impl Write for CappedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.len = self.len.saturating_add(buf.len());
        if self.len <= self.cap {
            self.bytes.extend_from_slice(buf);
        } else {
            // Over the cap: nothing kept is of use any more.
            self.bytes = Vec::new();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The directory whose parents one writer has synced. They need it once: later
/// saves change only the leaf, which publication syncs. A failed walk leaves
/// this empty, so the next save tries again.
#[derive(Default)]
pub(super) struct SyncedParents(Option<PathBuf>);

pub(super) fn save_with_parents(
    path: &Path,
    snapshot: &SessionSnapshot,
    parents: &mut SyncedParents,
) -> std::io::Result<Published> {
    save_to_path_with_size_limit(path, snapshot, MAX_SESSION_FILE_BYTES, parents)
}

fn save_to_path_with_size_limit(
    path: &Path,
    snapshot: &SessionSnapshot,
    size_limit_bytes: usize,
    parents: &mut SyncedParents,
) -> std::io::Result<Published> {
    let mut json = CappedBuf::new(size_limit_bytes);
    serde_json::to_writer_pretty(&mut json, snapshot)?;
    if json.len > size_limit_bytes {
        return Err(session_file_too_large(size_limit_bytes));
    }
    let resolved = SessionPath::resolve(path)?;
    resolved.ensure_replaceable()?;
    let target = resolved.target();
    let directory = containing_directory(target);
    // A symlinked session file can change target, and a removed directory is
    // created again below. Both need their parents synced again.
    if parents.0.as_deref() != Some(directory) || !directory.try_exists()? {
        parents.0 = None;
    }
    // The session root may already have been created by DataDirLease before
    // this save runs; that earlier creator must apply the same private mode.
    shepr_platform::create_private_directory_all(directory)?;
    let mut source = json.bytes.as_slice();
    let published = publish_private_file(&mut source, target, PublishTarget::ReplaceExisting)?;
    if matches!(published, Published::Durable) && parents.0.is_none() {
        if let Err(err) = sync_session_parents(directory, shepr_platform::sync_directory) {
            return Ok(Published::NotDurable(err));
        }
        parents.0 = Some(directory.to_path_buf());
    }
    Ok(published)
}

/// The unlink state, including whether its containing directory was synced.
#[derive(Debug)]
pub(super) enum ClearOutcome {
    Durable,
    NotDurable(std::io::Error),
}

/// Removes what a save to `path` would have written. Saves write through
/// symlinks (stow users keep the session file in a dotfiles tree), so a clear
/// removes the file the link points at and leaves the link in place, dangling
/// until the next save writes through it again. Removing the link instead
/// would strand the stale target with the old session and turn the next save
/// into a plain file where the link was.
pub(super) fn clear_path(path: &Path) -> std::io::Result<ClearOutcome> {
    clear_path_with_directory_sync(path, shepr_platform::sync_directory)
}

pub(super) fn clear_path_with_directory_sync(
    path: &Path,
    mut sync_directory: impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<ClearOutcome> {
    let resolved = SessionPath::resolve(path)?;
    resolved.ensure_replaceable()?;
    let target = resolved.target();
    match std::fs::remove_file(target) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    match sync_directory(containing_directory(target)) {
        Ok(()) => Ok(ClearOutcome::Durable),
        // If the containing directory itself is gone, the target cannot be
        // present there; retain the established no-op result for that case.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ClearOutcome::Durable),
        Err(error) => Ok(ClearOutcome::NotDurable(error)),
    }
}

/// What reading the saved session found.
pub enum SessionLoad {
    /// No session file: a fresh start.
    Missing,
    Loaded(SessionSnapshot),
    /// A session file exists but could not be read or parsed; the reason.
    /// Nothing of it is restored, and the first save backs it up before
    /// replacing it.
    Unusable(shepr_protocol::SessionRestoreFailure),
}

/// Refuses a session path that holds something other than a regular file (a
/// directory, a FIFO, a socket, a device). No save could ever replace it, so a
/// server that started anyway would run panes whose layout can never be
/// saved; the server refuses to start instead, before anything is restored.
/// Symlinks are followed, as saves follow them.
pub fn check_session_target(lease: &DataDirLease) -> std::io::Result<()> {
    let path = session_path(lease.directory());
    // Use the shared resolver so startup and later saves apply the same
    // symlink hop limit, including dangling links.
    let resolved = SessionPath::resolve(&path)?;
    resolved.ensure_replaceable()
}

/// The directory a session file is backed up to before a save replaces one
/// that restore could not fully use.
#[must_use]
pub(super) fn session_backup_directory(data_dir: &Path) -> PathBuf {
    shepr_paths::session_backup_directory(data_dir)
}

/// Reads the saved layout while the caller owns the data directory.
pub fn load(lease: &DataDirLease) -> SessionLoad {
    let path = session_path(lease.directory());
    let content = match read_session_file(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            shepr_platform::structured_log!(
                INFO, event = persist.restore, outcome = Missing,
                path = %path.display(), "session file is missing"
            );
            return SessionLoad::Missing;
        }
        Err(err) => {
            let detail = if let Some(limit_bytes) = session_file_size_limit(&err) {
                format!("it exceeds the {limit_bytes}-byte session file limit")
            } else {
                format!("it could not be read: {err}")
            };
            let failure = shepr_protocol::SessionRestoreFailure {
                path: shepr_protocol::RemotePath::from(path.as_path()),
                detail,
            };
            shepr_platform::structured_log!(
                WARN, event = persist.restore, outcome = Error,
                path = %path.display(), stage = "read", error = %err,
                "failed to read session file"
            );
            return SessionLoad::Unusable(failure);
        }
    };
    match parse_session_file(&content) {
        Ok(snapshot) => SessionLoad::Loaded(snapshot),
        Err(err) => {
            shepr_platform::structured_log!(
                WARN, event = persist.restore, outcome = Error,
                path = %path.display(), stage = "parse", error = %err,
                "failed to parse session file; retaining it for first-save recovery"
            );
            SessionLoad::Unusable(shepr_protocol::SessionRestoreFailure {
                path: shepr_protocol::RemotePath::from(path.as_path()),
                detail: format!("it could not be parsed: {err}"),
            })
        }
    }
}

#[cfg(test)]
pub(super) fn save_to_path(path: &Path, snapshot: &SessionSnapshot) -> std::io::Result<Published> {
    save_with_parents(path, snapshot, &mut SyncedParents::default())
}

#[cfg(test)]
fn resolve_write_target(path: &Path) -> std::io::Result<PathBuf> {
    Ok(SessionPath::resolve(path)?.target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::schema::SNAPSHOT_VERSION;

    /// Whether `error` says a session path is not a regular file.
    fn is_not_regular(error: &std::io::Error) -> bool {
        error.get_ref().is_some_and(
            <dyn std::error::Error + Send + Sync>::is::<shepr_platform::NotRegularFile>,
        )
    }

    fn too_large_limit(error: &std::io::Error) -> Option<usize> {
        super::session_file_size_limit(error)
    }

    #[test]
    fn a_session_path_still_a_symlink_after_the_hop_limit_is_refused() {
        let scratch = shepr_test_support::ScratchDir::new("session-symlink-loop");
        let first = scratch.path().join("first.json");
        let second = scratch.path().join("second.json");
        std::os::unix::fs::symlink(&second, &first).expect("test precondition");
        std::os::unix::fs::symlink(&first, &second).expect("test precondition");

        let error = resolve_write_target(&first).expect_err("a symlink loop is refused");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains(&first.display().to_string()));
    }

    #[test]
    fn an_oversized_session_file_is_refused() {
        let scratch = shepr_test_support::ScratchDir::new("session-oversized");
        let path = session_path(scratch.path());
        // Sparse, so the test writes no real data.
        std::fs::File::create(&path)
            .and_then(|file| file.set_len(MAX_SESSION_FILE_BYTES as u64 + 1))
            .expect("test precondition");

        let error = read_session_file(&path).expect_err("an oversized file is refused");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(too_large_limit(&error), Some(MAX_SESSION_FILE_BYTES));
    }

    #[test]
    fn saving_an_oversized_session_returns_the_same_typed_limit_error() {
        let path = temp_session_path("oversized-save");

        let error = save_to_path_with_size_limit(
            &path,
            &empty_snapshot(),
            1,
            &mut SyncedParents::default(),
        )
        .expect_err("an oversized save is refused");

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(too_large_limit(&error), Some(1));
    }

    /// A session file whose data directory does not exist yet, so saves
    /// exercise creating it.
    fn temp_session_path(name: &str) -> PathBuf {
        let scratch = shepr_test_support::ScratchDir::new(name);
        session_path(&scratch.join("data"))
    }

    fn empty_snapshot() -> SessionSnapshot {
        SessionSnapshot {
            version: SNAPSHOT_VERSION,
            host_theme: Default::default(),
            workspaces: vec![],
            active: None,
        }
    }

    #[test]
    fn reacquiring_after_release_loads_the_existing_session() {
        let scratch = shepr_test_support::ScratchDir::new("released-session-lease");
        let lease = DataDirLease::acquire(&scratch).expect("lease");
        save_to_path(&session_path(lease.directory()), &empty_snapshot()).expect("save");
        assert!(matches!(load(&lease), SessionLoad::Loaded(_)));
        drop(lease);
        let lease = DataDirLease::acquire(&scratch).expect("lease after release");
        assert!(matches!(load(&lease), SessionLoad::Loaded(_)));
    }

    #[test]
    fn the_startup_sweep_removes_only_staging_files_in_owned_directories() {
        let scratch = shepr_test_support::ScratchDir::new("staging-sweep");
        let lease = DataDirLease::acquire(&scratch).expect("lease");
        let snapshots = snapshot_directory(&session_path(lease.directory()));
        std::fs::create_dir_all(&snapshots).expect("snapshot directory");
        let leftover = lease.directory().join(".shepr-0123456789abcdef-3.tmp");
        let snapshot_leftover = snapshots.join(".shepr-fedcba9876543210-0.tmp");
        let unrelated = lease.directory().join(".shepr-not-staging.tmp");
        for file in [&leftover, &snapshot_leftover, &unrelated] {
            std::fs::write(file, b"partial").expect("test precondition");
        }
        let staging_shaped_directory = lease.directory().join(".shepr-00000000000000aa-1.tmp");
        std::fs::create_dir(&staging_shaped_directory).expect("test precondition");

        let other = shepr_test_support::ScratchDir::new("other-writer");
        let live = other.path().join(".shepr-0123456789abcdef-3.tmp");
        std::fs::write(&live, b"live").expect("live staging file");
        let backups = backup_directory(&session_path(lease.directory()));
        std::os::unix::fs::symlink(other.path(), &backups).expect("aliased backups");

        sweep_staging_leftovers(&lease);

        assert!(live.try_exists().expect("stat"));
        let refusal = check_recovery_directory(&backups).expect_err("linked");
        assert!(refusal.to_string().contains(&backups.display().to_string()));
        assert!(refusal.to_string().contains("Move it aside"));

        assert!(!leftover.try_exists().expect("stat"));
        assert!(!snapshot_leftover.try_exists().expect("stat"));
        assert!(
            unrelated.try_exists().expect("stat"),
            "only staging names go"
        );
        assert!(
            staging_shaped_directory.try_exists().expect("stat"),
            "only regular files go"
        );
    }

    #[test]
    fn a_session_path_that_is_not_a_regular_file_is_reported_without_blocking() {
        let scratch = shepr_test_support::ScratchDir::new("session-not-regular");
        let lease = DataDirLease::acquire(&scratch).expect("lease");
        let session = session_path(lease.directory());
        check_session_target(&lease).expect("an absent session is fine");
        std::fs::create_dir(&session).expect("test precondition");
        let error = check_session_target(&lease).expect_err("a directory is refused");
        assert!(is_not_regular(&error), "{error}");
        assert!(error.to_string().contains("a directory"), "{error}");
        // A save neither replaces it nor a clear removes it.
        let save_error = save_to_path(&session, &empty_snapshot()).expect_err("refused");
        let clear_error = clear_path(&session).expect_err("refused");
        assert!(is_not_regular(&save_error));
        assert!(is_not_regular(&clear_error));
        assert_eq!(error.to_string(), save_error.to_string());
        assert_eq!(error.to_string(), clear_error.to_string());
        assert!(std::fs::metadata(&session).expect("test stat").is_dir());
        std::fs::remove_dir(&session).expect("test precondition");

        let fifo = std::ffi::CString::new(session.as_os_str().as_encoded_bytes()).expect("path");
        // SAFETY: a valid NUL-terminated path; mkfifo writes no memory of ours.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        // Reading a FIFO would block forever; these return at once.
        assert!(is_not_regular(
            &check_session_target(&lease).expect_err("a fifo is refused")
        ));
        assert!(matches!(load(&lease), SessionLoad::Unusable(_)));
        assert!(is_not_regular(
            &read_session_file(&session).expect_err("not read")
        ));
    }

    #[test]
    fn a_session_file_that_does_not_parse_is_unusable_not_missing() {
        // Both restore nothing, but only a missing file is a fresh start; an
        // unusable one is a whole saved session the user has to be told about.
        let scratch = shepr_test_support::ScratchDir::new("unusable-session");
        let lease = DataDirLease::acquire(&scratch).expect("lease");
        assert!(matches!(load(&lease), SessionLoad::Missing));
        std::fs::write(session_path(lease.directory()), b"{ not a session").expect("write");
        let SessionLoad::Unusable(failure) = load(&lease) else {
            panic!("a damaged session file is unusable");
        };
        assert_eq!(
            failure.path.as_path(),
            session_path(lease.directory()).as_path()
        );
        assert!(failure.detail.contains("it could not be parsed"));
    }

    #[test]
    fn clear_path_removes_existing_session_file() {
        let path = temp_session_path("clear-existing");
        save_to_path(&path, &empty_snapshot()).expect("test precondition");

        assert!(matches!(clear_path(&path), Ok(ClearOutcome::Durable)));

        assert!(!path.try_exists().expect("test stat"));
    }

    #[test]
    fn clear_path_ignores_missing_session_file() {
        let path = temp_session_path("clear-missing");

        assert!(matches!(clear_path(&path), Ok(ClearOutcome::Durable)));

        assert!(!path.try_exists().expect("test stat"));
    }

    #[test]
    fn save_to_path_preserves_existing_symlink() {
        let target = temp_session_path("symlink-target");
        let link = target.with_file_name("link.json");
        save_to_path(&target, &empty_snapshot()).expect("test precondition");
        std::os::unix::fs::symlink(&target, &link).expect("test precondition");

        let mut snap = empty_snapshot();
        snap.active = Some(7);
        save_to_path(&link, &snap).expect("test precondition");

        assert!(
            std::fs::symlink_metadata(&link)
                .expect("test precondition")
                .file_type()
                .is_symlink()
        );
        let parsed =
            parse_session_file(&std::fs::read_to_string(&target).expect("test precondition"))
                .expect("test precondition");
        assert_eq!(parsed.active, Some(7));
    }

    #[test]
    fn retry_syncs_existing_parents_after_an_ancestor_failure() {
        let scratch = shepr_test_support::ScratchDir::new("session-sync-retry");
        let leaf = scratch.path().join("data/target");
        std::fs::create_dir_all(&leaf).expect("created before publication");
        let mut calls = Vec::new();
        let mut record = |path: &Path| {
            calls.push(path.to_owned());
            if calls.len() == 2 {
                return Err(std::io::Error::other("ancestor sync failed"));
            }
            Ok(())
        };
        assert!(sync_session_parents(&leaf, &mut record).is_err());
        sync_session_parents(&leaf, record).expect("retry");
        assert_eq!(&calls[..2], &calls[2..4]);
        assert_eq!(calls[1], scratch.path());
    }

    #[test]
    fn an_ancestor_that_cannot_be_opened_does_not_fail_the_walk() {
        let mut calls = 0;
        sync_session_parents(Path::new("/a/b/c"), |path| {
            calls += 1;
            if path == Path::new("/a") {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        })
        .expect("nothing shepr created is unreadable");
        assert_eq!(calls, 3, "the walk goes on above it");
    }

    #[test]
    fn the_synced_parents_belong_to_one_directory() {
        let path = temp_session_path("parents-once");
        let mut parents = SyncedParents::default();
        save_with_parents(&path, &empty_snapshot(), &mut parents).expect("save");
        assert_eq!(parents.0.as_deref(), path.parent());

        let other = temp_session_path("parents-other");
        save_with_parents(&other, &empty_snapshot(), &mut parents).expect("save elsewhere");
        assert_eq!(parents.0.as_deref(), other.parent());
    }

    #[test]
    fn save_to_path_writes_through_dangling_symlink() {
        let target = temp_session_path("dangling-target");
        let link = target.with_file_name("link.json");
        std::fs::create_dir_all(target.parent().expect("test precondition"))
            .expect("test precondition");
        std::os::unix::fs::symlink(&target, &link).expect("test precondition");

        save_to_path(&link, &empty_snapshot()).expect("test precondition");

        assert!(
            std::fs::symlink_metadata(&link)
                .expect("test precondition")
                .file_type()
                .is_symlink()
        );
        assert!(target.try_exists().expect("test stat"));
    }

    /// The names in `directory`, sorted.
    fn entry_names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .expect("test precondition")
            .map(|entry| {
                entry
                    .expect("test precondition")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_saved_session_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let data_dir = shepr_test_support::ScratchDir::new("private-mode").join("data");
        let session = session_path(&data_dir);
        save_to_path(&session, &empty_snapshot()).expect("create private session directory");
        // Publishing renames a fresh private file over the target, so an
        // existing file with a broader mode is replaced, not reused.
        std::fs::set_permissions(&session, std::fs::Permissions::from_mode(0o644))
            .expect("test precondition");

        save_to_path(&session, &empty_snapshot()).expect("test precondition");

        let mode = std::fs::metadata(&session)
            .expect("test precondition")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(
            entry_names(&data_dir),
            [shepr_paths::SESSION_FILE_NAME],
            "no staging file is left behind"
        );
        let directory_mode = std::fs::metadata(&data_dir)
            .expect("data directory")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(directory_mode, 0o700);
    }

    #[test]
    fn an_unrelated_leftover_beside_the_session_is_not_touched_by_saves() {
        let path = temp_session_path("unrelated-leftover");
        let directory = path.parent().expect("test precondition");
        std::fs::create_dir_all(directory).expect("test precondition");
        // Publication must leave staging files owned by another writer untouched.
        let leftover = directory.join(".shepr-unrelated-1.tmp");
        std::fs::write(&leftover, b"{\"trunc").expect("test precondition");

        let mut snap = empty_snapshot();
        snap.active = Some(3);
        save_to_path(&path, &snap).expect("test precondition");

        let parsed =
            parse_session_file(&std::fs::read_to_string(&path).expect("test precondition"))
                .expect("test precondition");
        assert_eq!(parsed.active, Some(3));
        assert_eq!(
            std::fs::read(&leftover).expect("test precondition"),
            b"{\"trunc"
        );
        assert_eq!(
            entry_names(directory),
            [".shepr-unrelated-1.tmp", shepr_paths::SESSION_FILE_NAME]
        );
    }

    #[test]
    fn clear_path_removes_symlink_target_and_keeps_the_link() {
        let session = temp_session_path("clear-symlink");
        let dir = session.parent().expect("test precondition");
        std::fs::create_dir_all(dir).expect("test precondition");
        let target = dir.join("real.json");
        let link = dir.join("link.json");
        std::os::unix::fs::symlink("real.json", &link).expect("test precondition");
        save_to_path(&link, &empty_snapshot()).expect("test precondition");
        assert!(target.try_exists().expect("test stat"));

        assert!(matches!(clear_path(&link), Ok(ClearOutcome::Durable)));

        assert!(
            std::fs::symlink_metadata(&link)
                .expect("test precondition")
                .file_type()
                .is_symlink()
        );
        assert!(!target.try_exists().expect("test stat"));
        // Clearing again with the link dangling is a no-op.
        assert!(matches!(clear_path(&link), Ok(ClearOutcome::Durable)));
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("test precondition")
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn resolve_write_target_returns_a_stat_error_other_than_not_found() {
        use std::os::unix::fs::PermissionsExt;

        let session = temp_session_path("unsearchable");
        let dir = session.parent().expect("test precondition");
        let locked = dir.join("locked");
        std::fs::create_dir_all(&locked).expect("test precondition");
        let path = session_path(&locked);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .expect("test precondition");
        let inspectable = !std::fs::symlink_metadata(&path)
            .is_err_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied);

        let resolved = resolve_write_target(&path);
        let cleared = clear_path(&path);

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
            .expect("test cleanup");
        // A privileged runner can search the directory anyway; there is no
        // stat error to observe then.
        assert!(
            !inspectable,
            "permission test requires a runner without DAC override privileges"
        );
        let resolve_error = resolved.expect_err("an unreadable path is not absent");
        let clear_error = cleared.expect_err("a clear must not guess");
        assert_eq!(resolve_error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(clear_error.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(
            resolve_error
                .to_string()
                .contains(&path.display().to_string())
        );
        assert!(
            clear_error
                .to_string()
                .contains(&path.display().to_string())
        );
    }

    #[test]
    fn non_regular_symlink_errors_report_the_target_and_link_consistently() {
        let scratch = shepr_test_support::ScratchDir::new("session-non-regular-link");
        let lease = DataDirLease::acquire(&scratch).expect("lease");
        let link = session_path(lease.directory());
        let target = scratch.path().join("session-directory");
        std::fs::create_dir(&target).expect("test precondition");
        std::os::unix::fs::symlink(&target, &link).expect("test precondition");

        let startup_error = check_session_target(&lease).expect_err("directory target is refused");
        let read_error = read_session_file(&link).expect_err("directory target is not read");
        let save_error =
            save_to_path(&link, &empty_snapshot()).expect_err("directory not replaced");
        let clear_error = clear_path(&link).expect_err("directory not removed");
        let message = startup_error.to_string();

        assert!(message.contains(&target.display().to_string()), "{message}");
        assert!(message.contains(&link.display().to_string()), "{message}");
        assert_eq!(message, read_error.to_string());
        assert_eq!(message, save_error.to_string());
        assert_eq!(message, clear_error.to_string());
    }

    #[test]
    fn save_to_path_resolves_relative_symlink() {
        let session = temp_session_path("relative-symlink");
        let dir = session.parent().expect("test precondition");
        std::fs::create_dir_all(dir).expect("test precondition");
        let target = dir.join("real.json");
        let link = dir.join("link.json");
        std::os::unix::fs::symlink("real.json", &link).expect("test precondition");

        save_to_path(&link, &empty_snapshot()).expect("test precondition");

        assert!(
            std::fs::symlink_metadata(&link)
                .expect("test precondition")
                .file_type()
                .is_symlink()
        );
        assert!(target.try_exists().expect("test stat"));
    }
}
