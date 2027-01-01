//! Read once before GPUI starts. Hand the same directory and any failed
//! rescues to a single writer. Each edit replaces only its own file, so
//! changing language cannot restore another window's old microphone.
use crate::limits::PREFERENCE_BYTES;
use shepr_platform::publish_file::{PublishTarget, publish_private};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use tokio::sync::mpsc as queue;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    Title,
    Body,
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Key {
    Font(Role),
    Size(Role),
    Scale,
    Vector,
    Meters,
    Builds,
    Microphone,
    Language,
    Speech,
    Listening,
    Names,
}

impl Key {
    pub fn name(self) -> &'static str {
        match self {
            Self::Font(Role::Title) => "title-font",
            Self::Font(Role::Body) => "body-font",
            Self::Font(Role::Terminal) => "terminal-font",
            Self::Size(Role::Title) => "title-size",
            Self::Size(Role::Body) => "body-size",
            Self::Size(Role::Terminal) => "terminal-size",
            Self::Scale => "scale",
            Self::Vector => "vector-text",
            Self::Meters => "meters",
            Self::Builds => "builds",
            Self::Microphone => "microphone.json",
            Self::Language => "dictation-language",
            Self::Speech => "speech.json",
            Self::Listening => "listening",
            Self::Names => "names.json",
        }
    }
}

pub(crate) type Problems = Vec<(Key, String)>;

pub(crate) struct Store {
    pub root: PathBuf,
    pub problems: Problems,
    blocked: BTreeSet<Key>,
}

fn bounded(path: &Path) -> io::Result<Vec<u8>> {
    let file = shepr_platform::open_regular_file(path)?.map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    file.take(PREFERENCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    check_size(&bytes)?;
    Ok(bytes)
}

fn check_size(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > PREFERENCE_BYTES {
        return Err(io::Error::other("Preference exceeds 1 MiB"));
    }
    Ok(())
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            problems: Vec::new(),
            blocked: BTreeSet::new(),
        }
    }

    fn preserve(&self, name: &str, data: &[u8]) -> io::Result<String> {
        for number in 1_u64.. {
            let copy = format!("{name}.damaged-{number}");
            let target = self.root.join(&copy);
            match publish_private(&target, &mut &data[..], 0o600, PublishTarget::CreateOnly) {
                Ok(_) => return Ok(copy),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if bounded(&target).is_ok_and(|bytes| bytes == data) {
                        return Ok(copy);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }

    pub fn read<T>(&mut self, key: Key, parse: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
        let name = key.name();
        let error = match bounded(&self.root.join(name)) {
            Ok(data) => {
                if let Some(value) = parse(&data) {
                    return Some(value);
                }
                match self.preserve(name, &data) {
                    Ok(copy) => {
                        self.problems.push((
                            key,
                            format!("Cannot read {name}. Using default. Saved as {copy}."),
                        ));
                        return None;
                    }
                    Err(e) => format!("Cannot back up {name}. {e}"),
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => e.to_string(),
        };
        self.blocked.insert(key);
        self.problems.push((
            key,
            format!("Cannot read {name}. Using default. Saving disabled. {error}"),
        ));
        None
    }

    pub fn write(&self, key: Key, mut data: &[u8]) -> io::Result<()> {
        if self.blocked.contains(&key) {
            return Err(io::Error::other("Unreadable preference has no backup"));
        }
        check_size(data)?;
        fs::create_dir_all(&self.root)?;
        let file = self.root.join(key.name());
        publish_private(&file, &mut data, 0o600, PublishTarget::ReplaceExisting)?;
        Ok(())
    }
}

type Write = Box<dyn FnOnce(&mut Store) -> io::Result<()> + Send>;

struct Edit {
    key: Key,
    listening: Option<bool>,
    write: Write,
}

pub(crate) struct Saved {
    pub key: Key,
    pub listening: Option<bool>,
    pub result: io::Result<()>,
}

impl crate::Desktop {
    pub(super) fn preference_saved(&mut self, saved: Saved, cx: &mut gpui::Context<'_, Self>) {
        let key = saved.key;
        if matches!(
            key,
            Key::Microphone | Key::Language | Key::Listening | Key::Speech | Key::Names
        ) {
            if saved.result.is_ok() {
                self.settings.saved(key, Ok(()));
            }
            self.voice_saved(saved, cx);
        } else {
            self.settings.saved(key, saved.result);
        }
    }
}

#[derive(Clone)]
pub(crate) struct Writer(mpsc::Sender<Option<Edit>>);

pub(crate) type Reports = queue::UnboundedReceiver<Saved>;

impl Writer {
    #[cfg(test)]
    pub fn disconnected() -> Self {
        Self(mpsc::channel().0)
    }

    pub fn start(mut store: Store) -> io::Result<(Self, Reports, thread::JoinHandle<()>)> {
        let (tx, rx) = mpsc::channel();
        let writer = Self(tx);
        let (reports, results) = queue::unbounded_channel();
        let worker = thread::Builder::new().name("preferences".into()).spawn(move || {
            while let Ok(Some(Edit { key, listening, write })) = rx.recv() {
                let result = write(&mut store);
                if let Err(error) = &result {
                    shepr_platform::structured_log!(
                        ERROR, event = client.preference, outcome = Error,
                        file = key.name(), %error, "cannot save preference"
                    );
                }
                store.problems.clear();
                // A closed window still needs its last edits written.
                let _sent = reports.send(Saved { key, listening, result });
            }
        })?;
        Ok((writer, results, worker))
    }

    pub fn submit(
        &self,
        key: Key,
        listening: Option<bool>,
        edit: impl FnOnce(&mut Store) -> io::Result<()> + Send + 'static,
    ) {
        let _sent = self.0.send(Some(Edit {
            key,
            listening,
            write: Box::new(edit),
        }));
    }

    pub fn save(&self, key: Key, value: String) {
        self.submit(key, None, move |store| store.write(key, value.as_bytes()));
    }

    // The event loop may exit without dropping the window's sender.
    pub fn finish(self, worker: thread::JoinHandle<()>) -> Result<(), String> {
        let _sent = self.0.send(None);
        worker.join().map_err(|_| "Preference writer panicked".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_defaults_preserves_each_distinct_damaged_list() -> io::Result<()> {
        let scratch = shepr_test_support::ScratchDir::new("damaged");
        let mut store = Store::new(scratch.path().to_owned());
        for (index, bytes) in [(1, b"{"), (2, b"[")] {
            store.write(Key::Names, bytes)?;
            for _ in 0..2 {
                let value = store.read(Key::Names, |b| {
                    serde_json::from_slice::<serde_json::Value>(b).ok()
                });
                assert!(value.is_none());
                assert_eq!(store.problems.len(), 1);
                store.problems.clear();
            }
            store.write(Key::Names, b"[true,[]]")?;
            assert_eq!(fs::read(store.root.join(format!("names.json.damaged-{index}")))?, bytes);
        }
        assert_eq!(fs::read(store.root.join("names.json.damaged-1"))?, b"{");
        assert!(!store.root.join("names.json.damaged-3").try_exists()?);
        Ok(())
    }

    #[test]
    fn refuse_special_and_oversize_files_without_replacing_them() -> io::Result<()> {
        let scratch = shepr_test_support::ScratchDir::new("blocked");
        let mut store = Store::new(scratch.path().join("gui"));
        assert!(store.read(Key::Scale, |_| Some(())).is_none());
        assert!(!store.root.try_exists()?);
        fs::create_dir(&store.root)?;
        let path = store.root.join("scale");
        let socket = std::os::unix::net::UnixListener::bind(shepr_test_support::socket_route(&path))?;
        let large = store.root.join("names.json");
        fs::write(&large, vec![0; PREFERENCE_BYTES + 1])?;
        for key in [Key::Scale, Key::Names] {
            assert!(store.read(key, |_| Some(())).is_none());
            assert!(store.write(key, b"1").is_err());
        }
        assert_eq!(store.problems.len(), 2);
        store.write(Key::Meters, b"true")?;
        assert_eq!(fs::metadata(large)?.len(), PREFERENCE_BYTES as u64 + 1);
        drop(socket);
        Ok(())
    }

    #[test]
    fn edits_finish_in_order_even_on_close() -> io::Result<()> {
        let scratch = shepr_test_support::ScratchDir::new("edits");
        let store = Store::new(scratch.path().to_owned());
        let (writer, mut reports, worker) = Writer::start(store)?;
        let (release, wait) = mpsc::channel();
        writer.submit(Key::Scale, None, move |store| {
            wait.recv().map_err(io::Error::other)?;
            store.write(Key::Scale, b"110")
        });
        writer.save(Key::Scale, "120".into());
        writer.save(Key::Vector, "true".into());
        release.send(()).map_err(io::Error::other)?;
        writer.finish(worker).map_err(io::Error::other)?;
        for key in [Key::Scale, Key::Scale, Key::Vector] {
            let saved = reports.blocking_recv().ok_or_else(|| io::Error::other("missing report"))?;
            assert_eq!(saved.key, key);
            saved.result?;
        }
        assert_eq!(fs::read(scratch.path().join("scale"))?, b"120");
        Ok(())
    }
}
