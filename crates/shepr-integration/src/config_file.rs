//! Protected writes for user-owned integration configuration, not managed assets.

use crate::types::{InstallError, InstallResult};
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use shepr_platform::ipc::{FlockLock, LockWait, acquire_flock_lock, keyed_lock_path};

use crate::limits::MAX_CONFIG_SYMLINK_DEPTH;

use super::atomic_replace::{AtomicReplace, PermissionPolicy};
use super::env::AgentIntegrationPaths;

/// Holds the persistent lock for one user-owned config file.
pub(super) struct ConfigUpdateLock {
    _lock: FlockLock,
    target: PathBuf,
    contents: Option<Vec<u8>>,
}

impl ConfigUpdateLock {
    pub(super) fn snapshot(&self) -> InstallResult<Option<&str>> {
        self.contents
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|error| {
                let cause = io::Error::new(io::ErrorKind::InvalidData, error);
                InstallError::at("decode", &self.target)(cause)
            })
    }
}

/// Serializes Shepr's read-modify-write of a user config across processes and
/// snapshots it after acquiring the lock. Since agent processes do not use
/// this lock, publication compares against the snapshot before replacing it.
pub(super) fn lock_config_for_update(
    path: &Path,
    paths: &AgentIntegrationPaths,
) -> InstallResult<ConfigUpdateLock> {
    check_config_target(path)?;
    let target = resolve_target(path)?;
    let lock = lock_target(&target, paths)?;
    let contents = read_config_snapshot(&target)?;
    Ok(ConfigUpdateLock {
        _lock: lock,
        target,
        contents,
    })
}

/// Excludes every other installer of this user from publishing `target`, a
/// config file or a managed asset.
///
/// No lock means no edit: a lock directory that cannot be created or a lock
/// that cannot be taken fails the change instead of editing unlocked. A busy
/// installer must not stall all later agents in the detached worker, so this
/// target is then skipped with a logged error; the next launch can retry.
pub(super) fn lock_target(
    target: &Path,
    paths: &AgentIntegrationPaths,
) -> InstallResult<FlockLock> {
    let lock_path = target_lock_path(target, paths)?;
    acquire_flock_lock(&lock_path, LockWait::FailIfHeld).map_err(|error| {
        InstallError::from(io::Error::new(
            error.kind(),
            format!(
                "could not lock {} for editing ({}): {error}",
                target.display(),
                lock_path.display()
            ),
        ))
    })
}

fn target_lock_path(target: &Path, paths: &AgentIntegrationPaths) -> InstallResult<PathBuf> {
    // Resolve an existing target or parent so two symlinked agent config
    // directories still key the same persistent lock file.
    let key = canonicalize_config_target(target)?;
    Ok(keyed_lock_path(&paths.lock_dir()?, &key))
}

/// Resolves existing ancestors while allowing the target or its parent to be
/// absent before the first integration install.
fn canonicalize_config_target(target: &Path) -> InstallResult<PathBuf> {
    let mut current = target;
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(current) {
            Ok(mut canonical) => {
                for component in missing.iter().rev() {
                    canonical.push(component);
                }
                return Ok(canonical);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(file_name) = current.file_name() else {
                    return Err(InstallError::from(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "integration config target has no file name",
                    )));
                };
                missing.push(PathBuf::from(file_name));
                current = match current
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                {
                    Some(parent) => parent,
                    None => Path::new("."),
                };
            }
            Err(error) => return Err(InstallError::at("canonicalize", target)(error)),
        }
    }
}

pub(super) fn check_config_target(path: &Path) -> InstallResult<()> {
    reject_hard_links(path)?;
    resolve_target(path).map(|_| ())
}

fn reject_hard_links(path: &Path) -> InstallResult<()> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(InstallError::at("inspect", path)(error)),
    };
    if !metadata.is_file() {
        return Ok(());
    }
    let links = shepr_platform::config_file_link_count(path)
        .map_err(InstallError::at("count links to", path))?;
    if links > 1 {
        return Err(InstallError::hard_linked(format!(
            "cannot update {}: config has multiple hard links; use a separate file or a symlink before retrying",
            path.display()
        )));
    }
    Ok(())
}

// Unlike canonicalize, this also follows dangling symlinks on a first install.
fn resolve_target(path: &Path) -> InstallResult<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_CONFIG_SYMLINK_DEPTH {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link =
                    fs::read_link(&current).map_err(InstallError::at("read symlink", &current))?;
                current = if link.is_absolute() {
                    link
                } else {
                    current.parent().unwrap_or(Path::new(".")).join(link)
                };
            }
            Ok(metadata) if !metadata.is_file() => {
                return Err(
                    shepr_platform::NotRegularFile::new(&current, metadata.file_type())
                        .with_requested_path(path)
                        .into(),
                );
            }
            Ok(_) => return Ok(current),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(error) => return Err(InstallError::at("inspect", &current)(error)),
        }
    }
    Err(InstallError::too_many_symlinks(format!(
        "cannot update {}: too many symbolic links",
        path.display()
    )))
}

pub(super) fn write_config_for_update(
    path: &Path,
    update_lock: &ConfigUpdateLock,
    contents: impl AsRef<[u8]>,
) -> InstallResult<()> {
    check_config_target(path)?;
    let target = resolve_target(path)?;
    if target != update_lock.target {
        return Err(config_changed_error(path));
    }
    let replacement = Replacement::prepare(&target, contents.as_ref())?;
    replacement.commit_after(|target| {
        check_config_target(path)?;
        let current_target = resolve_target(path)?;
        if current_target.as_path() != target
            || current_target != update_lock.target
            || read_config_snapshot(&current_target)? != update_lock.contents
        {
            return Err(config_changed_error(path));
        }
        Ok(())
    })
}

fn read_config_snapshot(path: &Path) -> InstallResult<Option<Vec<u8>>> {
    super::file_ops::read_config_bytes(path)
}

fn config_changed_error(path: &Path) -> super::types::InstallError {
    InstallError::ConfigChanged(path.to_path_buf())
}

struct Replacement {
    inner: AtomicReplace,
}

impl Replacement {
    fn prepare(path: &Path, contents: &[u8]) -> InstallResult<Self> {
        reject_hard_links(path)?;
        let target = resolve_target(path)?;
        let existing = match fs::metadata(&target) {
            Ok(_) => {
                // A writable parent must not let rename bypass file write permissions.
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&target)
                    .map_err(InstallError::at("open for writing", &target))?;
                Some(target.as_path())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(InstallError::at("inspect", &target)(error)),
        };
        let inner = AtomicReplace::prepare_with_policy(
            &target,
            PermissionPolicy::UserConfig { existing },
            contents,
        )?;
        Ok(Self { inner })
    }

    fn commit_after(
        self,
        before_publish: impl FnOnce(&Path) -> InstallResult<()>,
    ) -> InstallResult<()> {
        self.inner.commit_after(before_publish)
    }

    #[cfg(test)]
    fn commit(self) -> InstallResult<()> {
        self.inner.commit_after(reject_hard_links)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl Replacement {
    fn temporary(&self) -> &Path {
        self.inner.temporary_path()
    }
}

#[cfg(test)]
pub(super) fn write_config(path: &Path, contents: impl AsRef<[u8]>) -> InstallResult<()> {
    check_config_target(path)?;
    let target = resolve_target(path)?;
    let replacement = Replacement::prepare(&target, contents.as_ref())?;
    replacement.commit()
}
