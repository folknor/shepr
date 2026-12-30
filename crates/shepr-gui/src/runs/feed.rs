//! Reads one `hrafnar ... --json --watch` on a thread of its own. These only
//! look: losing one never touches the run it follows.
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use shepr_core::env::{EnvVar, read_os};
use tokio::sync::mpsc;

use crate::limits::{RUN_ERROR_BYTES, RUN_LINE_BYTES, RUN_QUEUE};

#[derive(Debug, PartialEq)]
pub(super) enum Update<T> {
    Line(T),
    /// hrafnar is not installed here.
    Missing,
    /// The command ended by itself, with what it said last.
    Ended(String),
}

/// Dropping it ends the command.
pub(super) struct Feed(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    stopped: bool,
    child: Option<Child>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Feed {
    fn drop(&mut self) {
        let mut state = lock(&self.0);
        state.stopped = true;
        if let Some(child) = &mut state.child {
            // The thread reaps it once the pipe closes.
            let _gone = child.kill();
        }
    }
}

pub(super) fn start<T: Send + 'static>(
    args: Vec<String>,
    parse: fn(&[u8]) -> Option<T>,
) -> (Feed, mpsc::Receiver<Update<T>>) {
    let (tx, rx) = mpsc::channel(RUN_QUEUE);
    let state = Arc::new(Mutex::new(State::default()));
    let worker = Arc::clone(&state);
    let failed = tx.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("hrafnar-watch".into())
        .spawn(move || {
            let last = follow(&worker, &args, parse, &tx);
            let _closed = tx.blocking_send(last);
        })
    {
        let _full = failed.try_send(Update::Ended(error.to_string()));
    }
    (Feed(state), rx)
}

fn follow<T>(
    state: &Mutex<State>,
    args: &[String],
    parse: fn(&[u8]) -> Option<T>,
    tx: &mpsc::Sender<Update<T>>,
) -> Update<T> {
    let Some(program) = find() else {
        return Update::Missing;
    };
    // host-program-ok: hrafnar owns its records and is their only reader. The
    // root directory keeps a project's own config out of it.
    let mut command = shepr_platform::child_command(program, Path::new("/"));
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Update::Ended(error.to_string()),
    };
    let (output, errors) = (child.stdout.take(), child.stderr.take());
    {
        let mut state = lock(state);
        if state.stopped {
            let _gone = child.kill();
        }
        state.child = Some(child);
    }
    let mut problem = output.and_then(|output| {
        read(BufReader::new(output), parse, |line| {
            tx.blocking_send(Update::Line(line)).is_ok()
        })
    });
    let child = lock(state).child.take();
    if let Some(mut child) = child {
        let _gone = child.kill();
        let _status = child.wait();
    }
    if problem.is_none()
        && let Some(errors) = errors
    {
        let mut text = Vec::new();
        let _partial = errors.take(RUN_ERROR_BYTES).read_to_end(&mut text);
        problem = String::from_utf8_lossy(&text)
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned);
    }
    Update::Ended(problem.unwrap_or_else(|| "hrafnar stopped.".into()))
}

/// Reads until the end, or until `publish` has no reader left. Returns what
/// was wrong with a line it could not use.
fn read<T>(
    mut output: impl BufRead,
    parse: fn(&[u8]) -> Option<T>,
    mut publish: impl FnMut(T) -> bool,
) -> Option<String> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = output
            .by_ref()
            .take(RUN_LINE_BYTES)
            .read_until(b'\n', &mut line);
        if !matches!(read, Ok(1..)) {
            return None;
        }
        if line.last() != Some(&b'\n') && line.len() as u64 == RUN_LINE_BYTES {
            return Some("The conversation is too long to show.".into());
        }
        let Some(value) = parse(&line) else {
            return Some("hrafnar answered in a form this build does not know.".into());
        };
        if !publish(value) {
            return None;
        }
    }
}

/// A desktop launch can lack the shell's PATH, so also look beside this
/// window, where the same install directory holds both.
fn find() -> Option<PathBuf> {
    let path = read_os(EnvVar::Path).ok().flatten().unwrap_or_default();
    let beside = shepr_platform::launch_executable()
        .ok()
        .and_then(|program| program.parent().map(Path::to_owned));
    std::env::split_paths(&path)
        .chain(beside)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join("hrafnar"))
        .find(|program| {
            shepr_platform::classify_executable(program)
                == shepr_platform::ExecutableStatus::Executable
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(line: &[u8]) -> Option<u64> {
        serde_json::from_slice(line).ok()
    }

    #[test]
    fn lines_are_published_until_one_cannot_be_read_or_nobody_listens() {
        let mut seen = Vec::new();
        let problem = read(&b"1\n2\nx\n3\n"[..], number, |n| {
            seen.push(n);
            true
        });
        assert_eq!(seen, [1, 2]);
        assert!(problem.is_some());
        let mut count = 0;
        let problem = read(&b"1\n2\n"[..], number, |_| {
            count += 1;
            false
        });
        assert_eq!((count, problem), (1, None));
    }
}
