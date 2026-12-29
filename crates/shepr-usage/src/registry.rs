//! Remembered sources: directories an agent was seen using, kept in a small
//! file in the server's data directory so an idle account stays tracked
//! after its pane exits. The file holds providers and paths only, never a
//! credential.
//!
//! Writes run on their own thread, never the scheduler's. They are
//! serialized and coalesced: the thread always writes the newest set it has
//! been given, so an older write cannot land after a newer one.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use shepr_platform::ipc::{LockWait, acquire_flock_lock};

use crate::limits::{MAX_REGISTRY_FILE_BYTES, MAX_REMEMBERED_SOURCES};
use crate::source::{Provider, SourceLocator};

// limits-exempt: the version of this file's own format.
const FORMAT_VERSION: u64 = 1;

/// Reads the remembered sources. A missing file is an empty set.
pub(crate) fn load(path: &Path) -> std::io::Result<Vec<SourceLocator>> {
    let file = match shepr_platform::open_regular_file(path) {
        Ok(Ok(file)) => file,
        Ok(Err(_)) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "remembered usage sources path is not a regular file",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_REGISTRY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_REGISTRY_FILE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "remembered usage sources file is too large",
        ));
    }
    let document: Document<serde_json::Value> = serde_json::from_slice(&bytes)
        .map_err(|_| invalid("invalid remembered usage sources document"))?;
    if document.version != FORMAT_VERSION {
        return Err(invalid("unsupported remembered usage sources version"));
    }
    // This build can never use a row with an unknown provider or a relative
    // directory. Failing the load for it would forget every other source and
    // suspend saving on each run until someone edits the file, so drop only
    // the row. The next save writes the list without it.
    let rows = document.sources.len();
    let sources: Vec<_> = document
        .sources
        .into_iter()
        .filter_map(|row| {
            let entry: Entry = serde_json::from_value(row).ok()?;
            let provider = Provider::from_tag(&entry.provider)?;
            entry.directory.is_absolute().then_some(SourceLocator {
                provider,
                directory: entry.directory,
            })
        })
        .collect();
    if sources.len() < rows {
        shepr_platform::structured_log!(
            WARN,
            event = usage.registry_read,
            outcome = Partial,
            dropped = rows - sources.len(),
            path = %path.display(),
            "dropped unusable remembered usage sources"
        );
    }
    Ok(sources)
}

#[derive(Serialize, Deserialize)]
struct Document<T> {
    version: u64,
    sources: Vec<T>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    provider: String,
    directory: PathBuf,
}

fn invalid(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

fn encode<'a>(sources: impl IntoIterator<Item = &'a SourceLocator>) -> std::io::Result<Vec<u8>> {
    let mut entries = Vec::new();
    for source in sources {
        if entries.len() >= MAX_REMEMBERED_SOURCES || !source.directory.is_absolute() {
            return Err(invalid(
                "invalid remembered usage source count or directory",
            ));
        }
        entries.push(Entry {
            provider: source.provider.tag().into(),
            directory: source.directory.clone(),
        });
    }
    let bytes = serde_json::to_vec(&Document {
        version: FORMAT_VERSION,
        sources: entries,
    })?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_REGISTRY_FILE_BYTES {
        return Err(invalid("remembered usage sources file is too large"));
    }
    Ok(bytes)
}

/// Live directories win over older entries. Within each tier the locator
/// order breaks ties, regardless of whether discovery or loading ran first.
pub(crate) fn merge(
    remembered: &mut BTreeSet<SourceLocator>,
    live: BTreeSet<SourceLocator>,
) -> bool {
    if live.is_subset(remembered) {
        return false;
    }
    let mut next = BTreeSet::new();
    remember(
        &mut next,
        live.into_iter().chain(remembered.iter().cloned()),
    );
    if next == *remembered {
        return false;
    }
    *remembered = next;
    true
}

/// Admit in discovery order before sorting for publication. Active agents
/// remain in discovery even when their directories cannot be persisted.
pub(crate) fn remember(
    remembered: &mut BTreeSet<SourceLocator>,
    candidates: impl IntoIterator<Item = SourceLocator>,
) -> bool {
    let mut changed = false;
    let mut omitted = 0;
    for candidate in candidates {
        if remembered.contains(&candidate) {
            continue;
        }
        if remembered.len() >= MAX_REMEMBERED_SOURCES
            || encode(remembered.iter().chain([&candidate])).is_err()
        {
            omitted += 1;
            continue;
        }
        changed |= remembered.insert(candidate);
    }
    if omitted > 0 {
        shepr_platform::structured_log!(
            WARN,
            event = usage.registry_admission,
            outcome = Error,
            omitted = omitted,
            "could not remember all usage sources"
        );
    }
    changed
}

/// The newest set waiting to be written, and whether the handle is gone.
#[derive(Default)]
struct Pending {
    newest: Option<Vec<SourceLocator>>,
    closed: bool,
}

/// The handle to the registry writer thread. It holds at most one waiting
/// set, the newest: saving replaces it, so nothing queues behind a slow or
/// stuck write.
pub(crate) struct RegistryWriter {
    pending: Arc<(Mutex<Pending>, Condvar)>,
}

fn lock_pending(pending: &Mutex<Pending>) -> MutexGuard<'_, Pending> {
    // The value is replaced or flagged whole.
    pending.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RegistryWriter {
    /// Starts the writer; `report` gets each write's success.
    pub(crate) fn start(
        path: PathBuf,
        report: impl Fn(bool) + Send + 'static,
    ) -> std::io::Result<Self> {
        let pending = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
        let shared = Arc::clone(&pending);
        std::thread::Builder::new()
            .name("usage-registry".into())
            .spawn(move || {
                // The server waits a bounded time for this thread before it
                // gives up the data directory. A write stalled for longer
                // still holds this lock, so a successor cannot publish while
                // the old write is pending. It can still read the last
                // complete file.
                let lock_path = path.with_extension("lock");
                let mut lease = None;
                loop {
                    let newest = {
                        let (lock, ready) = &*shared;
                        let mut pending = lock_pending(lock);
                        loop {
                            // A set still waiting is dropped: starting it now
                            // could outlive the data directory's lease. Its
                            // directories are discovered again.
                            if pending.closed {
                                return;
                            }
                            if let Some(newest) = pending.newest.take() {
                                break newest;
                            }
                            pending = ready.wait(pending).unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    if lease.is_none() {
                        match acquire_flock_lock(&lock_path, LockWait::FailIfHeld) {
                            Ok(owner) => lease = Some(owner),
                            Err(error) => {
                                shepr_platform::structured_log!(
                                    WARN,
                                    event = usage.registry_write,
                                    outcome = Error,
                                    error = %error,
                                    path = %lock_path.display(),
                                    "could not lock remembered usage sources"
                                );
                                report(false);
                                continue;
                            }
                        }
                    }
                    let written = encode(&newest).and_then(|bytes| {
                        shepr_platform::publish_file::publish_private(
                            &path,
                            &mut bytes.as_slice(),
                            0o600,
                            shepr_platform::publish_file::PublishTarget::ReplaceExisting,
                        )
                    });
                    if let Err(error) = &written {
                        shepr_platform::structured_log!(
                            WARN,
                            event = usage.registry_write,
                            outcome = Error,
                            error = %error,
                            path = %path.display(),
                            "could not save remembered usage sources"
                        );
                    }
                    report(written.is_ok());
                }
            })?;
        Ok(Self { pending })
    }

    pub(crate) fn save(&self, sources: Vec<SourceLocator>) {
        let (lock, ready) = &*self.pending;
        lock_pending(lock).newest = Some(sources);
        ready.notify_one();
    }
}

impl Drop for RegistryWriter {
    fn drop(&mut self) {
        let (lock, ready) = &*self.pending;
        lock_pending(lock).closed = true;
        ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_round_trip_and_a_missing_file_is_empty() {
        let scratch = shepr_test_support::ScratchDir::new("usage-registry");
        let path = scratch.join("usage-sources.json");
        assert_eq!(load(&path).expect("missing is empty"), Vec::new());
        let sources = vec![
            SourceLocator {
                provider: Provider::Claude,
                directory: PathBuf::from("/srv/claude-b"),
            },
            SourceLocator {
                provider: Provider::Codex,
                directory: PathBuf::from("/srv/codex-b"),
            },
        ];
        std::fs::write(&path, encode(&sources).expect("encode")).expect("write");
        assert_eq!(load(&path).expect("load"), sources);
    }

    #[test]
    fn admission_preserves_live_discoveries_and_fits_the_reader() {
        use std::os::unix::ffi::OsStringExt;
        let source = |directory: PathBuf| SourceLocator {
            provider: Provider::Codex,
            directory,
        };
        let mut set = BTreeSet::new();
        let live = source("/z".into());
        assert!(remember(&mut set, [live.clone()]));
        let odd = std::ffi::OsString::from_vec(vec![b'/', 255]);
        assert!(!remember(&mut set, [source(odd.into())]));
        let disk: BTreeSet<_> = (0..MAX_REMEMBERED_SOURCES)
            .map(|i| source(format!("/a{i}").into()))
            .collect();
        assert!(remember(&mut set, disk.iter().cloned()));
        assert_eq!(set.len(), MAX_REMEMBERED_SOURCES);
        assert!(set.contains(&live));

        let mut disk_first = BTreeSet::new();
        assert!(remember(&mut disk_first, disk));
        assert!(merge(&mut disk_first, BTreeSet::from([live])));
        assert_eq!(disk_first, set);

        let escaped: Vec<_> = (0..MAX_REMEMBERED_SOURCES)
            .map(|i| source(format!("/{i}{}", "\n".repeat(1024)).into()))
            .collect();
        assert!(encode(&escaped).is_err());
        set.clear();
        assert!(remember(&mut set, escaped));
        assert!(set.len() < MAX_REMEMBERED_SOURCES);
        let scratch = shepr_test_support::ScratchDir::new("usage-registry-size");
        let path = scratch.join("usage-sources.json");
        std::fs::write(&path, encode(&set).expect("bounded")).expect("write");
        assert_eq!(
            load(&path).expect("load"),
            set.into_iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_foreign_version_or_shape_is_refused_and_an_invalid_row_dropped() {
        let scratch = shepr_test_support::ScratchDir::new("usage-registry-bad");
        let path = scratch.join("usage-sources.json");
        std::fs::write(&path, br#"{"version": 9, "sources": []}"#).expect("write");
        assert!(load(&path).is_err());
        std::fs::write(
            &path,
            br#"{"version": 1, "sources": [{"provider": "codex", "directory": "rel"},
                {"provider": "other", "directory": "/x"}, 7,
                {"provider": "codex", "directory": "/srv/kept"}]}"#,
        )
        .expect("write");
        assert_eq!(
            load(&path).expect("load"),
            [SourceLocator {
                provider: Provider::Codex,
                directory: PathBuf::from("/srv/kept"),
            }]
        );
        for body in [r#"{"version":1}"#, r#"{"version":1,"sources":{}}"#] {
            std::fs::write(&path, body).expect("write");
            assert!(load(&path).is_err());
        }
    }

    #[test]
    fn an_overlapping_writer_cannot_replace_the_registry() {
        let scratch = shepr_test_support::ScratchDir::new("usage-registry-overlap");
        let path = scratch.join("usage-sources.json");
        let lease = acquire_flock_lock(&path.with_extension("lock"), LockWait::FailIfHeld)
            .expect("old publication");
        let (done, written) = std::sync::mpsc::channel();
        let writer = RegistryWriter::start(path.clone(), move |ok| {
            done.send(ok).ok();
        })
        .expect("writer");
        writer.save(Vec::new());
        let timeout = std::time::Duration::from_secs(30);
        assert!(!written.recv_timeout(timeout).expect("refusal"));
        assert!(!path.try_exists().expect("stat registry"));
        drop(lease);
        writer.save(Vec::new());
        assert!(written.recv_timeout(timeout).expect("successor"));
        assert!(path.try_exists().expect("stat registry"));
    }

    #[test]
    fn the_writer_lands_the_newest_set() {
        let scratch = shepr_test_support::ScratchDir::new("usage-registry-writer");
        let path = scratch.join("usage-sources.json");
        let (done, written) = std::sync::mpsc::channel();
        let writer = RegistryWriter::start(path.clone(), move |ok| {
            done.send(ok).ok();
        })
        .expect("writer");
        let newest = vec![SourceLocator {
            provider: Provider::Codex,
            directory: PathBuf::from("/srv/newest"),
        }];
        writer.save(Vec::new());
        writer.save(newest.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            assert!(
                written
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .expect("a write")
            );
            if load(&path).expect("load") == newest {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "newest set never landed"
            );
        }
    }
}
