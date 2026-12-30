//! Follows this host's global brokkr lock while a client is attached. One
//! thread reads `brokkr lock --live`, which only looks: it takes no lock and
//! waits in no queue. The event loop only ever copies the latest view.
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use shepr_core::env::{EnvVar, read_os};
use shepr_protocol::builds::{Build, Builds};
use tokio::sync::Notify;

use super::App;
use crate::limits::{BUILD_LINE_BYTES, BUILD_RETRY, BUILD_ROWS, BUILD_TEXT_CHARS};

pub(super) struct BuildWatch {
    home: PathBuf,
    wake: Arc<Notify>,
    run: Option<Arc<Run>>,
    latest: Builds,
}

/// One activation. A stopped run never publishes again.
#[derive(Default)]
struct Run {
    state: Mutex<State>,
    stop: Condvar,
}

#[derive(Default)]
struct State {
    stopped: bool,
    changed: bool,
    view: Builds,
    child: Option<Child>,
}

impl App {
    /// Called once by the bootstrap, so apps built for tests run no brokkr.
    pub(crate) fn start_build_watch(&mut self, wake: Arc<Notify>) {
        self.builds = self.paths.home_dir().map(|home| BuildWatch {
            home: home.as_path().to_owned(),
            wake,
            run: None,
            latest: Builds::Unknown,
        });
    }

    /// Returns whether a new view needs sending.
    pub(crate) fn service_builds(&mut self, active: bool) -> bool {
        let changed = self
            .builds
            .as_mut()
            .is_some_and(|watch| watch.service(active));
        if changed {
            self.state.mark_shell_projection_dirty();
        }
        changed
    }

    pub(crate) fn build_queue(&self) -> Builds {
        self.builds
            .as_ref()
            .map_or(Builds::Unknown, |watch| watch.latest.clone())
    }
}

impl BuildWatch {
    fn service(&mut self, active: bool) -> bool {
        if !active {
            self.end();
            return false;
        }
        let run = self.run.get_or_insert_with(|| {
            let run = Arc::new(Run::default());
            let (worker, home, wake) =
                (Arc::clone(&run), self.home.clone(), Arc::clone(&self.wake));
            if let Err(error) = std::thread::Builder::new()
                .name("build-watch".into())
                .spawn(move || worker.follow(&home, &wake))
            {
                shepr_platform::structured_log!(
                    WARN,
                    event = builds.watch_start,
                    outcome = Error,
                    error = %error,
                    "could not follow the brokkr lock"
                );
            }
            run
        });
        let mut state = run.lock();
        if !std::mem::take(&mut state.changed) {
            return false;
        }
        self.latest = state.view.clone();
        true
    }

    fn end(&mut self) {
        if let Some(run) = self.run.take() {
            let mut state = run.lock();
            state.stopped = true;
            if let Some(child) = &mut state.child {
                // The thread reaps it once the pipe closes.
                let _gone = child.kill();
            }
            run.stop.notify_all();
            self.latest = Builds::Unknown;
        }
    }
}

impl Drop for BuildWatch {
    fn drop(&mut self) {
        self.end();
    }
}

impl Run {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self, view: Builds, wake: &Notify) {
        let mut state = self.lock();
        if state.stopped || state.view == view {
            return;
        }
        state.view = view;
        state.changed = true;
        drop(state);
        wake.notify_one();
    }

    fn follow(&self, home: &Path, wake: &Notify) {
        loop {
            self.stream(home, wake);
            let (state, _timeout) = self
                .stop
                .wait_timeout_while(self.lock(), BUILD_RETRY, |state| !state.stopped)
                .unwrap_or_else(PoisonError::into_inner);
            if state.stopped {
                return;
            }
        }
    }

    /// One `brokkr lock --live`, from its start to its end.
    fn stream(&self, home: &Path, wake: &Notify) {
        let Some(program) = find() else {
            self.publish(Builds::Missing, wake);
            return;
        };
        // host-program-ok: brokkr owns the lock and is the only reader of it.
        let mut command = shepr_platform::child_command(program, home);
        command
            .args(["lock", "--live"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let Ok(mut child) = command.spawn() else {
            self.publish(Builds::Unknown, wake);
            return;
        };
        let output = child.stdout.take();
        {
            let mut state = self.lock();
            if state.stopped {
                let _gone = child.kill();
            }
            state.child = Some(child);
        }
        let replaced = output
            .is_some_and(|output| read(BufReader::new(output), |view| self.publish(view, wake)));
        if !replaced {
            self.publish(Builds::Unknown, wake);
        }
        let child = self.lock().child.take();
        if let Some(mut child) = child {
            let _gone = child.kill();
            let _status = child.wait();
        }
    }
}

/// A desktop launch can lack the shell's PATH, so also look beside this
/// server, where the same install directory holds both.
fn find() -> Option<PathBuf> {
    let path = read_os(EnvVar::Path).ok().flatten().unwrap_or_default();
    let beside = shepr_platform::launch_executable()
        .ok()
        .and_then(|program| program.parent().map(Path::to_owned));
    std::env::split_paths(&path)
        .chain(beside)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("brokkr"))
        .find(|program| {
            shepr_platform::classify_executable(program)
                == shepr_platform::ExecutableStatus::Executable
        })
}

/// Reads one stream to its end. Returns whether it ended for a newly installed
/// brokkr, whose stream then takes over from the view shown last.
fn read(mut output: impl BufRead, mut publish: impl FnMut(Builds)) -> bool {
    let mut queue = Queue::default();
    let mut line = String::new();
    loop {
        line.clear();
        let read = output.by_ref().take(BUILD_LINE_BYTES).read_line(&mut line);
        if !matches!(read, Ok(1..)) || !line.ends_with('\n') {
            return false;
        }
        match queue.apply(&line) {
            Some(Step::Continue) => {}
            Some(Step::Replaced) => return true,
            None => return false,
        }
        if queue.ready {
            publish(queue.view());
        }
    }
}

#[derive(serde::Deserialize)]
struct Row {
    event: String,
    version: Option<u64>,
    id: Option<String>,
    at_unix_ms: Option<u64>,
    project: Option<String>,
    args: Option<String>,
    root: Option<String>,
}

enum Step {
    Continue,
    Replaced,
}

#[derive(Default)]
struct Queue {
    ready: bool,
    holder: Option<(Option<String>, Build)>,
    waiting: Vec<(Option<String>, Build)>,
}

impl Queue {
    /// None for a line this cannot follow.
    fn apply(&mut self, line: &str) -> Option<Step> {
        let row: Row = serde_json::from_str(line).ok()?;
        let cut = |text: Option<String>| {
            text.unwrap_or_default()
                .chars()
                .take(BUILD_TEXT_CHARS)
                .collect::<String>()
        };
        let id = row.id;
        match row.event.as_str() {
            "version" if row.version != Some(1) => return None,
            "ready" => self.ready = true,
            event @ ("queued" | "acquired") => {
                self.waiting.retain(|(waiting, _)| *waiting != id);
                let build = Build {
                    project: row.project.map(|name| cut(Some(name))),
                    args: cut(row.args),
                    root: cut(row.root),
                    since_unix_ms: row.at_unix_ms,
                };
                if event == "queued" {
                    self.waiting.push((id, build));
                } else {
                    self.holder = Some((id, build));
                }
            }
            "released" => {
                self.waiting.retain(|(waiting, _)| *waiting != id);
                // A holder whose record was unreadable has no ID, and the next
                // release ends it whatever ID that has.
                if self
                    .holder
                    .as_ref()
                    .is_some_and(|(holder, _)| holder.is_none() || *holder == id)
                {
                    self.holder = None;
                }
            }
            "left" => self.waiting.retain(|(waiting, _)| *waiting != id),
            "binary_replaced" => return Some(Step::Replaced),
            // brokkr adds events without a new version.
            _ => {}
        }
        Some(Step::Continue)
    }

    fn view(&self) -> Builds {
        let more = self.waiting.len().saturating_sub(BUILD_ROWS);
        Builds::Queue {
            holder: self.holder.as_ref().map(|(_, build)| build.clone()),
            waiting: self
                .waiting
                .iter()
                .take(BUILD_ROWS)
                .map(|(_, build)| build.clone())
                .collect(),
            more: u32::try_from(more).unwrap_or(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(event: &str, id: Option<&str>, project: &str) -> String {
        serde_json::json!({"event":event,"at_unix_ms":5,"id":id,"project":project,
            "command":"check","args":"check","root":"/work"})
        .to_string()
            + "\n"
    }

    /// The holder and the waiting projects of each published view.
    fn views(lines: &[String]) -> (Vec<(String, Vec<String>)>, bool) {
        let mut seen = Vec::new();
        let replaced = read(lines.concat().as_bytes(), |view| {
            let Builds::Queue {
                holder, waiting, ..
            } = view
            else {
                panic!("a stream publishes queues");
            };
            let name = |build: Build| build.project.unwrap_or_default();
            seen.push((
                holder.map_or_else(String::new, name),
                waiting.into_iter().map(name).collect(),
            ));
        });
        (seen, replaced)
    }

    fn version(number: u8) -> String {
        format!("{{\"event\":\"version\",\"version\":{number}}}\n")
    }

    #[test]
    fn a_stream_shows_nothing_before_ready_and_then_every_change() {
        let ready = "{\"event\":\"ready\"}\n".to_owned();
        let (seen, replaced) = views(&[
            version(1),
            row("acquired", Some("a"), "one"),
            row("queued", Some("b"), "two"),
            ready,
            row("queued", Some("c"), "three"),
            row("left", Some("c"), "three"),
            row("released", Some("a"), "one"),
            row("acquired", Some("b"), "two"),
            // Its holder was already replaced.
            row("released", Some("a"), "one"),
            row("something_new", None, ""),
            row("binary_replaced", None, ""),
            row("released", Some("b"), "two"),
        ]);
        let shown = |holder: &str, waiting: &[&str]| {
            (
                holder.to_owned(),
                waiting.iter().map(|&name| name.to_owned()).collect(),
            )
        };
        assert_eq!(
            seen,
            [
                shown("one", &["two"]),
                shown("one", &["two", "three"]),
                shown("one", &["two"]),
                shown("", &["two"]),
                shown("two", &[]),
                shown("two", &[]),
                shown("two", &[]),
            ]
        );
        assert!(replaced);
    }

    #[test]
    fn an_unreadable_holder_ends_with_the_next_release() {
        let mut queue = Queue::default();
        for line in [
            row("acquired", None, ""),
            row("queued", Some("a"), "one"),
            row("released", Some("a"), "one"),
        ] {
            assert!(queue.apply(&line).is_some());
        }
        assert!(queue.holder.is_none() && queue.waiting.is_empty());
    }

    #[test]
    fn long_queues_are_cut_and_other_formats_refused() {
        let mut queue = Queue::default();
        for n in 0..BUILD_ROWS + 3 {
            assert!(
                queue
                    .apply(&row("queued", Some(&n.to_string()), "one"))
                    .is_some()
            );
        }
        let Builds::Queue { waiting, more, .. } = queue.view() else {
            panic!("queue");
        };
        assert_eq!((waiting.len(), more), (BUILD_ROWS, 3));
        assert_eq!(views(&[version(2)]), (vec![], false));
        assert_eq!(views(&["not json\n".into()]), (vec![], false));
    }

    #[test]
    fn a_stopped_run_publishes_nothing() {
        let run = Run::default();
        run.lock().stopped = true;
        run.publish(Builds::Missing, &Notify::new());
        assert!(!run.lock().changed);
    }
}
