use super::*;
use crate::limits::{
    NAME_CACHE_KEYS, NAME_INDEX_AGE, NAME_LOOKUP_LANES, NAME_LOOKUP_TIMEOUT, NAME_MATCH_AGE,
    NAME_VOCABULARY_BYTES,
};
use shepr_api::error::{ApiError, ApiErrorCode};
use shepr_config::projects::Catalog;
use std::path::Path;

type Cache = HashMap<Key, (Instant, Arc<Index>)>;

#[derive(Default)]
pub(super) struct Service {
    cache: Arc<std::sync::Mutex<Cache>>,
    refresh: Lanes,
    matches: Lanes,
    starts: Lanes,
}

#[derive(Default)]
struct Lanes {
    lanes: std::sync::Mutex<HashMap<Key, std::sync::Weak<tokio::sync::Mutex<()>>>>,
}

impl HeadlessServer {
    pub(super) fn profile_start(&mut self, msg: shepr_api::ApiRequestMessage) {
        let shepr_api::schema::AppMethod::DriveStart(p) = msg.request.method else {
            return;
        };
        let Some(slot) =
            self.admit_completion(BackgroundWork::Start, PendingReply::Api(msg.respond_to))
        else {
            return;
        };
        let home = self.app.home_dir().map(|h| h.as_path().to_owned());
        let tx = self.completions.0.clone();
        let lane = self
            .names
            .starts
            .lane(Key::Launch(PathBuf::from(&p.project)));
        tokio::spawn(async move {
            let result = lookup(lane, crate::limits::PROFILE_LOOKUP_TIMEOUT, move || {
                let result = home
                    .ok_or_else(|| "Missing home".to_owned())
                    .and_then(|h| crate::app::resolve_profile(&Catalog::local(&h), &p));
                (p, result)
            })
            .await;
            let done = Completion::new(slot, move |server, reply| {
                let PendingReply::Api(reply) = reply else {
                    return;
                };
                let result = match result {
                    // Clients come and go during the lookup, so the size is
                    // chosen now.
                    Ok((p, Ok(profile))) => {
                        let geometry = server.drive_start_geometry();
                        server.app.drive_start(p, Some(profile), geometry)
                    }
                    Ok((_, Err(reason))) => {
                        Err(ApiError::new(ApiErrorCode::InvalidProfile, reason).refused())
                    }
                    Err(reason) => {
                        // Only the completion above can launch. A lookup
                        // worker surviving its deadline cannot start a pane.
                        let code = match reason {
                            Failure::Timeout => ApiErrorCode::Timeout,
                            Failure::Full => ApiErrorCode::EndpointBusy,
                            _ => ApiErrorCode::ProfileLookupFailed,
                        };
                        Err(ApiError::new(
                            code,
                            format!("Profile lookup refused before launch: {reason:?}"),
                        )
                        .refused())
                    }
                };
                if result.is_ok() {
                    server.mark_view_changed();
                }
                let _sent = reply.send(result);
            });
            let _sent = tx.send(done).await;
        });
    }
}

mod common;
mod matching;
mod profile;
pub(crate) use profile::named_profile;
use shepr_config::projects::Profiles;
use shepr_protocol::names::*;
#[derive(Hash, PartialEq, Eq, Clone)]
enum Key {
    Host,
    Pane(PathBuf),
    Launch(PathBuf),
}

type Lane = Arc<tokio::sync::Mutex<()>>;
#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Poisoned,
    Full,
    Spawn,
    WorkerLost,
    Timeout,
    MissingContext,
    IndexLimit,
}

impl Lanes {
    fn lane(&self, key: Key) -> Result<Lane, Failure> {
        let mut lanes = self.lanes.lock().map_err(|_| Failure::Poisoned)?;
        if let Some(lane) = lanes.get(&key).and_then(std::sync::Weak::upgrade) {
            return Ok(lane);
        }
        lanes.retain(|_, v| v.strong_count() > 0);
        if lanes.len() >= NAME_LOOKUP_LANES {
            return Err(Failure::Full);
        }
        let lane = Arc::new(tokio::sync::Mutex::new(()));
        lanes.insert(key, Arc::downgrade(&lane));
        Ok(lane)
    }
}

// Queue before spawning. A stuck filesystem read keeps its own lane even
// after timeout. Waiting requests spend the same deadline and never launch
// stale work. Each start rechecks its own profile, index readers share cache.
async fn lookup<T: Send + 'static>(
    lane: Result<Lane, Failure>,
    timeout: std::time::Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::time::timeout(timeout, async move {
        let guard = lane?.lock_owned().await;
        let (send, recv) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let result = work();
                drop(guard);
                let _sent = send.send(result);
            })
            .map_err(|_| Failure::Spawn)?;
        recv.await.map_err(|_| Failure::WorkerLost)
    })
    .await
    .map_err(|_| Failure::Timeout)?
}

#[derive(Clone)]
struct Entry {
    name: String,
    project: Option<String>,
    kind: Kind,
    changed: bool,
}

#[derive(Default)]
struct Entries {
    items: Vec<Entry>,
    bytes: usize,
}

impl Entries {
    fn push(&mut self, name: &str, project: Option<&str>, kind: Kind, changed: bool) -> Option<()> {
        self.bytes += name.len() + project.map_or(0, str::len);
        if self.bytes > crate::limits::NAME_INDEX_BYTES
            || self.items.len() >= crate::limits::NAME_ENTRIES
        {
            return None;
        }
        self.items.push(Entry {
            name: name.into(),
            project: project.map(str::to_owned),
            kind,
            changed,
        });
        Some(())
    }

    /// Whether every path fitted. Those that did stay, after the names that
    /// were pushed before them.
    fn paths(
        &mut self,
        paths: impl IntoIterator<Item = (String, bool)>,
        project: Option<&str>,
    ) -> bool {
        let mut folders = std::collections::BTreeSet::<String>::new();
        let mut complete = true;
        for (name, changed) in paths {
            if name.matches('/').count() > crate::limits::NAME_DEPTH {
                complete = false;
                continue;
            }
            for (i, _) in name.match_indices('/') {
                let folder = &name[..i];
                if !folders.contains(folder) {
                    if self.push(folder, project, Kind::Folder, false).is_none() {
                        return false;
                    }
                    folders.insert(folder.to_owned());
                }
            }
            if !name.ends_with('/') && self.push(&name, project, Kind::File, changed).is_none() {
                return false;
            }
        }
        complete
    }

    fn profiles(&mut self, items: &Profiles, project: Option<&str>) -> Option<()> {
        for name in items.keys() {
            self.push(name, project, Kind::Profile, false)?;
        }
        Some(())
    }
}

struct Index {
    aliases: matching::Aliases,
    project: Option<String>,
    entries: Vec<Entry>,
    root: Option<PathBuf>,
    /// The project has files or folders that `entries` or `aliases` lacks.
    paths_incomplete: bool,
}

impl Index {
    /// `None` when the names themselves pass a limit. A name missing there
    /// could tie with the one found. Paths past a limit only mark the index
    /// incomplete: projects, machines, programs and profiles stay usable.
    fn load(home: &Path, key: &Key) -> Option<Self> {
        let mut c = Catalog::inventory(home);
        let project = match key {
            Key::Host | Key::Launch(_) => None,
            Key::Pane(cwd) => c
                .entries
                .iter()
                .filter_map(|(n, p)| {
                    let path = p.path.as_ref()?;
                    cwd.starts_with(path)
                        .then_some((path.components().count(), n))
                })
                .max()
                .map(|(_, n)| n.clone()),
        };
        let root = project
            .as_ref()
            .and_then(|n| c.entries.get(n))
            .filter(|p| p.present == Some(true))
            .and_then(|p| p.path.clone());
        let mut entries = Entries::default();
        for name in c.fleet.keys() {
            if !c.entries.contains_key(name) {
                entries.push(name, Some(name), Kind::Project, false)?;
            }
        }
        if let Some(host) = &c.host {
            c.machines.push(host.clone());
        }
        c.machines.sort();
        c.machines.dedup();
        for name in c.machines {
            entries.push(&name, None, Kind::Machine, false)?;
        }
        let mut global = !c.unknown.iter().any(|s| s == "hrafnar");
        for (n, p) in c.entries {
            entries.push(&n, Some(&n), Kind::Project, false)?;
            if let Some(programs) = p.programs {
                for name in programs.keys() {
                    entries.push(name, Some(&n), Kind::Program, false)?;
                }
            }
            if Some(&n) == project.as_ref() {
                if let Some(items) = p.profiles {
                    if global {
                        entries.profiles(&items, Some(&n))?;
                    }
                } else {
                    global = false;
                }
            }
        }
        if global {
            entries.profiles(&c.profiles, None)?;
        }
        let (mut paths_incomplete, mut limited) = (false, false);
        if let Some(dir) = &root
            && let Some(list) = shepr_git::names::listing(dir)
        {
            paths_incomplete = list.paths_incomplete;
            limited = !entries.paths(list.paths, project.as_deref());
        }
        let entries = entries.items;
        // Paths are last, and the names before them fit the alias limits.
        let (aliases, fitted) = matching::aliases(&entries);
        limited |= !fitted;
        if limited {
            shepr_platform::structured_log!(
                WARN,
                event = server.name_lookup,
                outcome = Partial,
                project = ?project,
                entries = entries.len(),
                "project paths pass the name index limits, no path is corrected"
            );
        }
        Some(Self {
            aliases,
            entries,
            project,
            root,
            paths_incomplete: paths_incomplete || limited,
        })
    }

    fn answer(&self, q: Query) -> Answer {
        let result = match q.operation {
            Operation::Vocabulary { vocabulary_bytes } => ResultData::Vocabulary {
                vocabulary: matching::vocabulary(
                    &self.entries,
                    self.project.as_deref(),
                    vocabulary_bytes.min(NAME_VOCABULARY_BYTES) as usize,
                ),
            },
            Operation::Match { text, triggers } => matching::resolve(
                self,
                text,
                &triggers,
                // A file missing from the list could fit the words as well as
                // the one found, so no path is a sure match.
                |e| {
                    !matches!(e.kind, Kind::File | Kind::Folder)
                        || !self.paths_incomplete
                            && self
                                .root
                                .as_ref()
                                .is_some_and(|r| r.join(&e.name).try_exists().unwrap_or(false))
                },
            ),
        };
        Answer { id: q.id, result }
    }
}
fn known(
    cache: &std::sync::Mutex<Cache>,
    key: &Key,
    now: Instant,
    age: std::time::Duration,
) -> Option<Arc<Index>> {
    let cache = cache.lock().ok()?;
    let (read, index) = cache.get(key)?;
    (now.saturating_duration_since(*read) < age).then(|| Arc::clone(index))
}
impl HeadlessServer {
    pub(super) fn name_query(
        &mut self,
        client: ClientId,
        boot: shepr_protocol::BootId,
        request: shepr_protocol::RequestId,
        q: Query,
    ) {
        let Some(slot) = self.admit_completion(
            BackgroundWork::Names,
            PendingReply::Endpoint(client, boot.clone(), request.clone()),
        ) else {
            return;
        };
        let key = match &q.context {
            Context::Host => Some(Key::Host),
            Context::Pane(p) => self
                .app
                .state()
                .resolve_pane(p)
                .map(|p| Key::Pane(p.terminal().cwd().as_path().to_owned())),
        };

        let id = q.id;
        let now = self.app.clock().now;
        let cache = Arc::clone(&self.names.cache);
        // A final waits only briefly for its match, so it takes an older
        // index at once, without queueing behind the refresh that the press
        // asked for. Replacing a path still checks that it exists.
        let ready = key
            .as_ref()
            .filter(|_| matches!(q.operation, Operation::Match { .. }))
            .and_then(|k| known(&cache, k, now, NAME_MATCH_AGE));
        // Even a warm index can block checking a path. Serialize those
        // probes per key independently of any refresh on the same mount.
        let lanes = if ready.is_some() {
            &self.names.matches
        } else {
            &self.names.refresh
        };
        let lane = key
            .clone()
            .ok_or(Failure::MissingContext)
            .and_then(|k| lanes.lane(k));
        let home = self.app.home_dir().map(|h| h.as_path().to_owned());
        let tx = self.completions.0.clone();
        tokio::spawn(async move {
            let answer = lookup(lane, NAME_LOOKUP_TIMEOUT, move || {
                let key = key.ok_or(Failure::MissingContext)?;
                let home = home.ok_or(Failure::MissingContext)?;
                let cached = ready.or_else(|| known(&cache, &key, now, NAME_INDEX_AGE));
                let index = if let Some(index) = cached {
                    index
                } else {
                    let index = Arc::new(Index::load(&home, &key).ok_or(Failure::IndexLimit)?);
                    if let Ok(mut m) = cache.lock() {
                        if m.len() >= NAME_CACHE_KEYS {
                            m.clear();
                        }
                        m.insert(key.clone(), (now, Arc::clone(&index)));
                    }
                    index
                };
                Ok(index.answer(q))
            })
            .await
            .and_then(|answer| answer)
            .unwrap_or_else(|reason| {
                shepr_platform::structured_log!(
                    WARN,
                    event = server.name_lookup,
                    outcome = Error,
                    error = ?reason,
                    "name lookup unavailable"
                );
                Answer {
                    id,
                    result: ResultData::Unavailable,
                }
            });
            let _sent = tx
                .send(Completion::new(slot, move |server, _| {
                    let message = crate::server::client_commands::response_message(
                        boot,
                        request,
                        Ok(shepr_protocol::command::EndpointReply::Names(Box::new(
                            answer,
                        ))),
                    );
                    server.queue_endpoint_reply(client, &message);
                }))
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn names_same_key_waits_for_first_reader() {
        let service = Service::default();
        for key in [Key::Host, Key::Launch(PathBuf::from("fern"))] {
            let guard = service
                .refresh
                .lane(key.clone())
                .expect("lane")
                .lock_owned()
                .await;
            let second = service.refresh.lane(key).expect("queued");
            assert!(second.try_lock().is_err());
            let pending = tokio::spawn(lookup(Ok(second), NAME_LOOKUP_TIMEOUT, || 42));
            tokio::task::yield_now().await;
            assert!(!pending.is_finished());
            drop(guard);
            assert_eq!(pending.await.expect("join"), Ok(42));
        }
    }
    #[tokio::test]
    async fn dropped_worker_is_a_refusal() {
        let lane = Lanes::default().lane(Key::Host);
        let result = lookup::<()>(lane, NAME_LOOKUP_TIMEOUT, || panic!("worker lost")).await;
        assert_eq!(result, Err(Failure::WorkerLost));
    }

    #[tokio::test]
    async fn timed_out_probe_keeps_its_lane_and_starts_have_their_own_budget() {
        let service = Service::default();
        let key = Key::Host;
        let refresh = service.refresh.lane(key.clone()).expect("refresh");
        let _guard = refresh.lock_owned().await;
        let (started, entered) = tokio::sync::oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let lane = service.matches.lane(key.clone()).expect("probe");
        let probe = tokio::spawn(lookup(Ok(lane), NAME_LOOKUP_TIMEOUT, move || {
            let _sent = started.send(());
            gate.recv().expect("release");
        }));
        entered.await.expect("worker entered");
        assert_eq!(probe.await.expect("join"), Err(Failure::Timeout));
        let next = service.matches.lane(key).expect("same key");
        assert!(next.try_lock().is_err());
        let mut held = Vec::new();
        for i in 1..NAME_LOOKUP_LANES {
            let dir = Key::Pane(i.to_string().into());
            held.push(service.refresh.lane(dir.clone()).expect("refresh"));
            held.push(service.matches.lane(dir).expect("probe"));
        }
        let extra = Key::Pane("extra".into());
        assert!(matches!(
            service.matches.lane(extra.clone()),
            Err(Failure::Full)
        ));
        assert!(matches!(service.refresh.lane(extra), Err(Failure::Full)));
        let start = service.starts.lane(Key::Launch("fern".into()));
        assert_eq!(lookup(start, NAME_LOOKUP_TIMEOUT, || 42).await, Ok(42));
        release.send(()).expect("release");
        let _finished = next.lock_owned().await;
    }

    #[test]
    fn a_path_past_a_limit_leaves_the_rest_of_the_index() {
        let deep = "a/".repeat(crate::limits::NAME_DEPTH + 1) + "main.rs";
        let mut entries = Entries::default();
        assert!(entries.push("fern", None, Kind::Project, false).is_some());
        assert!(!entries.paths([(deep, false), ("b/todo.md".into(), false)], None));
        let names: Vec<_> = entries.items.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["fern", "b", "b/todo.md"]);
        entries.bytes = crate::limits::NAME_INDEX_BYTES;
        assert!(!entries.paths([("c".into(), false)], None));
        assert_eq!(entries.items.len(), 3);
    }

    #[test]
    fn names_pane_project_and_missing_path() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let programs = home.join("Programs");
        for n in ["fern", "elm"] {
            std::fs::create_dir_all(programs.join(n).join("paper")).expect("fixture");
        }
        let path = programs.join("fern/paper/todo.md");
        std::fs::write(&path, "").expect("file");
        let query = || Query {
            id: 7,
            context: Context::Pane("w1:p1".parse().expect("pane")),
            operation: Operation::Match {
                text: "fil paper todo markdown".into(),
                triggers: triggers(),
            },
        };
        let index = Index::load(&home, &Key::Pane(programs.join("fern/paper"))).expect("index");
        let ResultData::Match { text, .. } = index.answer(query()).result else {
            panic!("match")
        };
        assert_eq!(text, "paper/todo.md");
        use std::os::unix::ffi::OsStrExt;
        let unlisted = programs.join(std::ffi::OsStr::from_bytes(b"fern/todo\xff.md"));
        std::fs::write(&unlisted, "").expect("raw name");
        let partial = Index::load(&home, &Key::Pane(programs.join("fern/paper")))
            .expect("index")
            .answer(query());
        let ResultData::Match {
            text,
            original,
            spans,
        } = partial.result
        else {
            panic!("match")
        };
        assert_eq!(text, original);
        assert!(spans[0].replacement.is_none());
        std::fs::remove_file(path).expect("delete");
        let ResultData::Match { text, original, .. } = index.answer(query()).result else {
            panic!("match")
        };
        assert_eq!(text, original);
    }
}
