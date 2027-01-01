//! Local client files. The GUI and layout commands share the same bounded
//! reader, evaluator and atomic replacement. No server or SSH connection.
//! A layout that fails keeps the last good one, and the shortcut that restores
//! the default is handled outside Lua, so no layout can lock the owner out.
use super::layout::{DEFAULT, Viewport, evaluate, opening_size};
use super::{Desktop, layout, limits};
use gpui::Context;
use gpui::{px, size};
use shepr_layout::Layout;
use shepr_platform::{
    create_private_file,
    ipc::{FlockLock, LockWait, acquire_flock_lock},
    open_regular_file,
};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

mod command;
pub(super) mod shot;
mod tree;
pub(super) use command::cli;

pub(super) type Source = Result<Option<String>, String>;

fn revision(source: &Source) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    match source {
        Ok(None) => "default".into(),
        Err(_) => "unreadable".into(),
        Ok(Some(s)) => {
            let mut h = DefaultHasher::new();
            s.hash(&mut h);
            format!("{:016x}", h.finish())
        }
    }
}

fn read(path: &Path) -> Source {
    read_source(path).map_err(|e| e.to_string())
}

fn read_source(path: &Path) -> io::Result<Option<String>> {
    let file = match open_regular_file(path) {
        Ok(file) => file.map_err(io::Error::other)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => return Ok(None),
        // The platform already names the file on reopen (including EACCES).
        Err(e) if e.kind() == io::ErrorKind::Other => return Err(e),
        Err(e) => return Err(io::Error::other(format!("{}: {e}", path.display()))),
    };
    let mut text = String::new();
    let cap = shepr_layout::limits::SOURCE_BYTES;
    file.take(cap as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}. Use UTF-8", path.display())))?;
    if text.len() > cap {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: shorten the layout to {cap} bytes", path.display()),
        ));
    }
    Ok(Some(text))
}

fn replace(path: &Path, source: &str) -> io::Result<()> {
    let temp = path.with_extension(format!("new-{}", std::process::id()));
    let mut out = create_private_file(&temp)?;
    let result = out
        .write_all(source.as_bytes())
        .and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _cleanup = fs::remove_file(temp);
    }
    result
}

const PREVIOUS: &str = "previous.lua";

#[derive(Clone)]
struct Files(PathBuf);

// A complete slot is one file so rotation and rollback move its origin too.
// The leading NUL cannot start a valid Lua chunk. Reset can save arbitrary
// broken files, so keep a literal copy of this marker outside the stack.
const BUILTIN: &str = "\0shepr:built-in";

#[derive(Debug)]
enum Backup {
    BuiltIn,
    Custom(String),
}

impl Backup {
    fn decode(text: String) -> Self {
        if text == BUILTIN {
            Self::BuiltIn
        } else {
            Self::Custom(text)
        }
    }

    fn script(&self) -> &str {
        match self {
            Self::BuiltIn => DEFAULT,
            Self::Custom(text) => text,
        }
    }

    fn installed(self) -> Option<String> {
        match self {
            Self::BuiltIn => None,
            Self::Custom(text) => Some(text),
        }
    }
}

enum Change<'a> {
    Apply {
        source: String,
        base: Option<&'a str>,
    },
    Undo {
        evidence: Option<(&'a str, &'a str)>,
    },
}

fn stage_file(path: &Path, text: &str) -> io::Result<()> {
    create_private_file(path)?.write_all(text.as_bytes())
}

impl Files {
    fn local() -> Result<Self, String> {
        let paths = shepr_paths::AppPaths::resolve().map_err(|e| e.to_string())?;
        Ok(Self(paths.gui_directory()))
    }

    fn edit_lock(&self) -> PathBuf {
        self.0.join("edit.lock")
    }

    fn previous(&self) -> PathBuf {
        self.0.join(PREVIOUS)
    }

    // Newest first, including the immediate predecessor.
    fn slots() -> impl DoubleEndedIterator<Item = String> + ExactSizeIterator {
        (0..limits::LAYOUT_HISTORY).map(|n| match n {
            0 => PREVIOUS.to_owned(),
            _ => format!("undo-{n}.lua"),
        })
    }

    fn path(&self) -> PathBuf {
        self.0.join("layout.lua")
    }

    fn read(&self) -> Source {
        read(&self.path())
    }

    fn guard_revision(&self, expected: &str) -> io::Result<()> {
        if revision(&self.read()) != expected {
            return Err(io::Error::other("Layout changed. Inspect again."));
        }
        Ok(())
    }

    // Keep older backups behind previous.lua. Rotate under the edit lock
    // while the transaction still holds every original slot.
    fn remember(&self, directory: &Path, saved: Option<&Path>) -> io::Result<()> {
        let Some(saved) = saved else { return Ok(()) };
        let rotating = directory.join("rotate");
        fs::hard_link(saved, &rotating)?;
        let mut older = Self::slots().skip(1).rev().map(|slot| self.0.join(slot));
        let Some(mut dest) = older.next() else {
            return Ok(());
        };
        for from in older {
            if let Err(error) = fs::rename(&from, &dest)
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(error);
            }
            dest = from;
        }
        fs::rename(rotating, dest)
    }

    // Inspect and undo must agree on the revision offered to Master. Only
    // consume skipped slots when the selected script is actually installed.
    fn undo_target(&self) -> io::Result<(Option<Backup>, Vec<String>)> {
        self.find_backup(|source| self.check(source))
    }

    fn find_backup(
        &self,
        check: impl Fn(&str) -> io::Result<()>,
    ) -> io::Result<(Option<Backup>, Vec<String>)> {
        let mut skipped = Vec::new();
        for slot in Self::slots() {
            // An incomplete check cannot justify consuming a newer step.
            let path = self.0.join(&slot);
            let blocked = |error: io::Error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Undo blocked by {error}. Retry or repair the file. To discard it, \
                         move it aside and shift all older backups up one slot."
                    ),
                )
            };
            match read_source(&path) {
                Ok(None) => break,
                Ok(Some(source)) => {
                    let target = Backup::decode(source);
                    match check(target.script()) {
                        Ok(()) => return Ok((Some(target), skipped)),
                        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                            let message = error
                                .to_string()
                                .replace("layout.lua:", &format!("{slot}:"));
                            skipped.push(format!("Skipped {slot} ({message})"));
                        }
                        Err(error) => {
                            return Err(blocked(io::Error::new(
                                error.kind(),
                                format!("{}: {error}", path.display()),
                            )));
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                    skipped.push(format!("Skipped {slot} ({error})"));
                }
                Err(error) => return Err(blocked(error)),
            }
        }
        Ok((None, skipped))
    }

    fn pop_backup(&self) -> io::Result<()> {
        let mut dest = self.previous();
        for (index, slot) in Self::slots().skip(1).enumerate() {
            let from = self.0.join(slot);
            match fs::rename(&from, &dest) {
                Ok(()) => dest = from,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if index == 0 {
                        fs::remove_file(dest)?;
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    // Reset is the way out of a broken layout, so a damaged history cannot
    // hold it back. The script then moves aside outside the undo steps, and
    // the notice returned says where. Edits still refuse, since they would
    // replace a working layout without a way back.
    fn reset(&self, expected: Option<&str>) -> io::Result<Option<String>> {
        let _guard = acquire_flock_lock(&self.edit_lock(), LockWait::FailIfHeld)?;
        if let Some(expected) = expected {
            self.guard_revision(expected)?;
        }
        match fs::symlink_metadata(self.path()) {
            Ok(m) if m.is_dir() => {
                return Err(io::Error::other("layout.lua is a directory. Move it aside"));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
        let Err(history) = self.transaction(|directory, saved| {
            if matches!(self.read(), Ok(Some(s)) if s == BUILTIN) {
                return Err(io::Error::other("reserved history marker"));
            }
            self.remember(directory, saved)?;
            fs::rename(self.path(), self.previous())
        }) else {
            return Ok(None);
        };
        let aside = self.0.join(format!(
            "reset-{}.lua",
            shepr_platform::unpredictable_token()?
        ));
        fs::rename(self.path(), &aside)
            .map_err(|e| io::Error::other(format!("{e}. No undo step either ({history})")))?;
        Ok(Some(format!(
            "Layout reset without an undo step ({history}). The old script is {}",
            aside.display()
        )))
    }

    fn change(&self, edit: Change<'_>) -> io::Result<(Option<String>, Option<String>)> {
        let _guard = acquire_flock_lock(&self.edit_lock(), LockWait::FailIfHeld)?;
        let undo = matches!(&edit, Change::Undo { .. });
        let (target, skipped, base, backup) = match edit {
            Change::Apply { source, base } => {
                (Some(Backup::Custom(source)), Vec::new(), base, None)
            }
            Change::Undo { evidence } => {
                let (target, skipped) = self.undo_target()?;
                let (base, backup) = evidence.unzip();
                (target, skipped, base, backup)
            }
        };
        let next = target
            .ok_or_else(|| {
                if skipped.is_empty() {
                    io::Error::other("No previous layout")
                } else {
                    io::Error::other(format!("No usable previous layout. {}", skipped.join("\n")))
                }
            })?
            .installed();
        let old = self.read().map_err(io::Error::other)?;
        if let Some(base) = base {
            if revision(&Ok(old.clone())) != base {
                return Err(io::Error::other("Layout changed. Inspect again."));
            }
            if let Some(previous) = backup {
                if revision(&Ok(next.clone())) != previous {
                    return Err(io::Error::other("Undo target changed. Inspect again."));
                }
                for (_, report) in self.windows()? {
                    if report.split_whitespace().nth(3) != Some(format!("active={base}").as_str()) {
                        return Err(io::Error::other(
                            "Window has a different active layout. Check status.",
                        ));
                    }
                }
            }
        }
        // Apply must leave a usable undo step. Undo itself can rescue a
        // broken override, so only check the target in that case.
        if !undo {
            if let Some(installed) = &old {
                self.check(installed).map_err(|error| {
                    io::Error::other(format!("Fix or reset layout.lua before applying. {error}"))
                })?;
            }
            self.check(next.as_deref().unwrap_or(DEFAULT))?;
        }
        if self.read().map_err(io::Error::other)? != old {
            return Err(io::Error::other(
                "layout changed during check, read it again",
            ));
        }
        // A step saved without an override removes the file, so the window
        // follows the shipped layout of every later build. A saved script is
        // always restored as a file, even one equal to the shipped source.
        // Applying an exported copy pins it, and only the marker tells the
        // two apart.
        if undo {
            self.transaction(|_, _| {
                for _ in 0..=skipped.len() {
                    self.pop_backup()?;
                }
                if let Some(text) = &next {
                    replace(&self.path(), text)?;
                } else if old.is_some() {
                    fs::remove_file(self.path())?;
                }
                Ok(())
            })?;
            let notice = (!skipped.is_empty()).then(|| skipped.join("\n"));
            return Ok((next, notice));
        }
        // Apply always names a script.
        if let Some(text) = &next
            && old != next
        {
            self.publish_pair(
                old.as_deref().unwrap_or(BUILTIN),
                text,
                stage_file,
                |from, to| fs::rename(from, to),
            )?;
        }
        Ok((next, None))
    }

    // Stage both files before rotating history.
    fn publish_pair(
        &self,
        old: &str,
        next: &str,
        stage: impl Fn(&Path, &str) -> io::Result<()>,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.transaction(|directory, saved| {
            let backup = directory.join("backup");
            let active = directory.join("active");
            stage(&backup, old)?;
            stage(&active, next)?;
            self.remember(directory, saved)?;
            rename(&backup, &self.previous())?;
            rename(&active, &self.path())
        })
    }

    // Snapshot every slot before rotating. The active file is the final
    // commit point. This provides atomic active visibility, not crash durability.
    fn transaction(
        &self,
        publish: impl FnOnce(&Path, Option<&Path>) -> io::Result<()>,
    ) -> io::Result<()> {
        let directory = self
            .0
            .join(format!("edit-{}", shepr_platform::unpredictable_token()?));
        fs::create_dir(&directory)?;
        let mut slots = Vec::new();
        let mut preserve = false;
        let result = (|| {
            for slot in Self::slots() {
                let path = self.0.join(&slot);
                let saved = directory.join(slot);
                let snapshot = match fs::hard_link(&path, &saved) {
                    Ok(()) => Some(saved),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => return Err(e),
                };
                slots.push((path, snapshot));
            }
            if let Err(error) = publish(&directory, slots[0].1.as_deref()) {
                for (path, snapshot) in slots {
                    let restore = match snapshot {
                        Some(saved) => fs::rename(saved, path),
                        None => match fs::remove_file(path) {
                            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                            result => result,
                        },
                    };
                    if let Err(rollback) = restore {
                        preserve = true;
                        return Err(io::Error::other(format!(
                            "{error}. History restore failed ({rollback}), inspect {}",
                            directory.display()
                        )));
                    }
                }
                return Err(error);
            }
            Ok(())
        })();
        if !preserve {
            let _cleanup = fs::remove_dir_all(&directory);
        }
        result
    }

    fn check(&self, source: &str) -> io::Result<()> {
        let mut sizes = vec![opening_size()];
        for (_, status) in self.windows().map_err(io::Error::other)? {
            let mut fields = status.split_whitespace();
            let mut number = || {
                fields
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .map(px)
                    .ok_or_else(|| io::Error::other("invalid window status"))
            };
            let viewport = size(number()?, number()?);
            if !sizes.contains(&viewport) {
                sizes.push(viewport);
            }
        }
        for viewport in sizes {
            crate::layout::checked(source, viewport).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!(
                        "{}x{} {e}",
                        f32::from(viewport.width),
                        f32::from(viewport.height)
                    ),
                )
            })?;
        }
        Ok(())
    }

    fn windows(&self) -> io::Result<Vec<(String, String)>> {
        let mut result = Vec::new();
        let items = match self.0.read_dir() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(result),
            items => items?,
        };
        for entry in items {
            let path = entry?.path();
            if path.extension().is_none_or(|s| s != "window") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| s.parse::<u32>().is_ok())
            else {
                continue;
            };
            match acquire_flock_lock(&path.with_extension("lock"), LockWait::FailIfHeld) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if let Some(report) = read(&path).map_err(io::Error::other)? {
                        result.push((id.to_owned(), report));
                    }
                }
                Err(e) => return Err(e),
                Ok(_guard) => {
                    let _cleanup = fs::remove_file(&path);
                    let _lock = fs::remove_file(path.with_extension("lock"));
                }
            }
        }
        Ok(result)
    }

    fn publish(
        &self,
        report: &mut Option<Report>,
        viewport: Viewport,
        source: &Source,
        active: &str,
        error: Option<&str>,
    ) -> io::Result<()> {
        let writer = match report {
            Some(writer) => writer,
            None => report.insert(self.report()?),
        };
        writer.publish(viewport, source, active, error)
    }

    fn report(&self) -> io::Result<Report> {
        let path = self.0.join(format!("{}.window", std::process::id()));
        let guard = acquire_flock_lock(&path.with_extension("lock"), LockWait::FailIfHeld)?;
        Ok(Report {
            path,
            _guard: guard,
        })
    }
}

struct Report {
    path: PathBuf,
    _guard: FlockLock,
}
impl Report {
    fn publish(
        &self,
        viewport: Viewport,
        source: &Source,
        active: &str,
        error: Option<&str>,
    ) -> io::Result<()> {
        let w = f32::from(viewport.width);
        let h = f32::from(viewport.height);
        replace(
            &self.path,
            &format!(
                "{w} {h} requested={} active={active} {}",
                revision(source),
                error.unwrap_or("ok")
            ),
        )
    }
}
impl Drop for Report {
    fn drop(&mut self) {
        let _cleanup = fs::remove_file(&self.path);
        let _lock = fs::remove_file(self.path.with_extension("lock"));
    }
}

pub(super) struct Live {
    pub(super) viewport: Viewport,
    pub(super) error: Option<String>,
    /// `error` says why a layout was rejected, not what a reset did.
    pub(super) rejected: bool,
    pub(super) report_error: Option<String>,
    pub(super) master_visible: bool,
    shot: Option<String>,
    saving: bool,
    active: String,
    reset: bool,
}

impl Live {
    fn rejection(&self) -> Option<&str> {
        self.error.as_deref().filter(|_| self.rejected)
    }

    fn set_report_error(&mut self, error: Option<String>, cx: &mut Context<'_, Desktop>) {
        if self.report_error != error {
            self.report_error = error;
            cx.notify();
        }
    }

    /// The measured sidebar sizing belongs to the shipped script, whether it
    /// runs embedded or from an exported copy. `active` is the revision every
    /// other layout decision compares, so it decides here too.
    pub(super) fn uses_default_rail(&self) -> bool {
        static COPY: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| revision(&Ok(Some(DEFAULT.into()))));
        self.active == "default" || self.active == COPY.as_str()
    }
}

pub(super) fn initial() -> (Layout, Live, Source) {
    let viewport = opening_size();
    let source = Files::local().and_then(|files| files.read());
    let result = run(&source, viewport);
    let (layout, error, active) = match result {
        Ok(layout) => (layout, None, revision(&source)),
        Err(e) => {
            let (layout, worker_error) = layout::initial();
            let active = if worker_error.is_some() {
                "emergency"
            } else {
                "default"
            };
            (layout, Some(e), active.to_owned())
        }
    };
    (
        layout,
        Live {
            viewport,
            rejected: error.is_some(),
            error,
            active,
            report_error: None,
            master_visible: false,
            shot: None,
            saving: false,
            reset: false,
        },
        source,
    )
}

struct Update {
    source: Source,
    result: Result<Layout, String>,
    local_default: bool,
}

// The watcher serializes store operations. Keep the completion until a
// viewport accepts it, then retain local recovery until the file changes.
struct Recovery {
    disk: Source,
    failed: bool,
    notice: Option<String>,
    pending: bool,
}

impl Recovery {
    fn accept_notice(&mut self) -> Option<String> {
        self.pending = false;
        if self.failed {
            self.notice.clone()
        } else {
            self.notice.take()
        }
    }
}

impl Files {
    fn recover(&self) -> Recovery {
        let (disk, failed, notice) = match self.reset(None) {
            Ok(notice) => (Ok(None), false, notice),
            Err(e) => (
                self.read(),
                true,
                Some(format!(
                    "Default only in this window. Cannot reset layout.lua: {e}"
                )),
            ),
        };
        Recovery {
            disk,
            failed,
            notice,
            pending: true,
        }
    }

    // Recheck after both editor writes and the supervised call. A slow
    // rejection must never replace feedback for a newer edit.
    fn poll(
        &self,
        previous: &Source,
        resized: bool,
        viewport: Viewport,
        recovery: Option<&Recovery>,
    ) -> Option<Update> {
        if let Some(reset) = recovery.filter(|r| r.pending) {
            return Some(Update {
                source: reset.disk.clone(),
                result: evaluate(DEFAULT, viewport),
                local_default: true,
            });
        }
        let source = self.read();
        if &source == previous && !resized {
            return None;
        }
        if &source != previous {
            std::thread::sleep(limits::LAYOUT_SETTLE);
            if self.read() != source {
                return None;
            }
        }
        let local_default = recovery.is_some_and(|r| r.disk == source);
        let result = if local_default {
            evaluate(DEFAULT, viewport)
        } else {
            run(&source, viewport)
        };
        if self.read() != source {
            return None;
        }
        Some(Update {
            source,
            result,
            local_default,
        })
    }
}

fn run(source: &Source, viewport: Viewport) -> Result<Layout, String> {
    source
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|s| evaluate(s.as_deref().unwrap_or(DEFAULT), viewport))
}

impl Desktop {
    pub(super) fn reset_layout(&mut self) {
        self.live.reset = true;
    }

    fn accept(
        &mut self,
        update: Update,
        notice: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> Source {
        match update.result {
            Ok(layout) => {
                self.layout = layout;
                self.settings.apply(&mut self.layout.style);
                self.live.active = if update.local_default {
                    "default".into()
                } else {
                    revision(&update.source)
                };
                self.live.error = notice;
                self.live.rejected = false;
            }
            Err(error) => {
                self.live.error = Some(match notice {
                    Some(message) => format!("{message}\n{error}"),
                    None => error,
                });
                self.live.rejected = true;
            }
        }
        cx.notify();
        update.source
    }

    pub(super) fn watch_layout(cx: &Context<'_, Self>, mut previous: Source) {
        tree::listen(cx);
        cx.spawn(async move |this, cx| {
            let mut last = opening_size();
            let files = loop {
                match Files::local() {
                    Ok(files) => break files,
                    Err(error) => {
                        if this
                            .update(cx, |this, cx| this.live.set_report_error(Some(error), cx))
                            .is_err()
                        {
                            return;
                        }
                        cx.background_executor().timer(limits::LAYOUT_POLL).await;
                    }
                }
            };
            let mut report = None;
            let mut recovery = None;
            let mut publish = true;
            loop {
                let Ok((viewport, reset, active, error)) = this.update(cx, |this, _| {
                    let live = &mut this.live;
                    (
                        live.viewport,
                        std::mem::take(&mut live.reset),
                        live.active.clone(),
                        live.rejection().map(str::to_owned),
                    )
                }) else {
                    break;
                };
                if publish {
                    let source = previous.clone();
                    let writer = files.clone();
                    let (guard, failure) = cx
                        .background_executor()
                        .spawn(async move {
                            let result = writer.publish(
                                &mut report,
                                last,
                                &source,
                                &active,
                                error.as_deref(),
                            );
                            (report, result.err().map(|e| e.to_string()))
                        })
                        .await;
                    report = guard;
                    // Retry at the normal poll interval even without another edit.
                    publish = failure.is_some();
                    let _result =
                        this.update(cx, |this, cx| this.live.set_report_error(failure, cx));
                }
                let reader = files.clone();
                let (prior, completed, update) = cx
                    .background_executor()
                    .spawn(async move {
                        if reset {
                            recovery = Some(reader.recover());
                        }
                        let update =
                            reader.poll(&previous, last != viewport, viewport, recovery.as_ref());
                        (previous, recovery, update)
                    })
                    .await;
                previous = prior;
                recovery = completed;
                if let Some(update) = update {
                    let Ok(Some(accepted)) = this.update(cx, |this, cx| {
                        if this.live.viewport != viewport || this.live.reset {
                            return None;
                        }
                        if !update.local_default {
                            recovery = None;
                        }
                        let notice = recovery.as_mut().and_then(|r| {
                            if r.pending && !this.master.open && !this.live.master_visible {
                                this.show_master(true, cx);
                            }
                            // A successful fallback rename reports the saved path once.
                            // Only a failed reset still needs a warning on resize.
                            r.accept_notice()
                        });
                        Some(this.accept(update, notice, cx))
                    }) else {
                        continue;
                    };
                    publish = true;
                    previous = accepted;
                    last = viewport;
                    continue;
                }
                cx.background_executor().timer(limits::LAYOUT_POLL).await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::ScratchDir;

    #[test]
    fn reset_tracks_the_store_result_across_lock_contention_and_publication() {
        let root = ScratchDir::new("layout-recovery");
        let files = Files(root.path().to_owned());
        fs::write(files.path(), "old").expect("override");
        let lock = acquire_flock_lock(&root.join("edit.lock"), LockWait::FailIfHeld).expect("lock");
        let failed = files.recover();
        assert!(failed.notice.is_some());
        assert_eq!(failed.disk, Ok(Some("old".into())));
        let mut failed = failed;
        // Discard a stale evaluation, then accept the retry at a new size.
        let previous = files.read();
        for width in [320., 480.] {
            let update = files
                .poll(&previous, false, size(px(width), px(300.)), Some(&failed))
                .expect("pending recovery");
            assert!(update.local_default);
        }
        assert!(failed.accept_notice().is_some());
        assert!(failed.accept_notice().is_some());
        let resized = files
            .poll(&previous, true, opening_size(), Some(&failed))
            .expect("resize");
        assert!(resized.local_default);
        drop(lock);
        let mut reset = files.recover();
        fs::write(files.path(), "new").expect("competing edit");
        assert_eq!(reset.disk, Ok(None));
        reset.notice = Some("saved aside".into());
        assert_eq!(reset.accept_notice().as_deref(), Some("saved aside"));
        assert_eq!(reset.accept_notice(), None);
        let edit = files
            .poll(&reset.disk, false, opening_size(), Some(&reset))
            .expect("new publication");
        assert!(!edit.local_default);
        assert_eq!(edit.source, files.read());
        assert_eq!(read(&root.join("previous.lua")), failed.disk);
    }

    #[test]
    fn history_resolves_absence_against_the_running_build() {
        let root = ScratchDir::new("layout-origin");
        let files = Files(root.path().to_owned());
        for (slot, saved) in [
            (BUILTIN, None),
            (DEFAULT, Some(DEFAULT)),
            ("old bundle", Some("old bundle")),
        ] {
            fs::write(files.previous(), slot).expect("save");
            let (target, _) = files
                .find_backup(|text| {
                    assert_eq!(text, saved.unwrap_or(DEFAULT));
                    Ok(())
                })
                .expect("inspect");
            assert_eq!(target.expect("slot").installed().as_deref(), saved);
        }
        fs::write(files.path(), BUILTIN).expect("broken override");
        assert!(files.reset(None).expect("reset").is_some());
        assert_eq!(read(&files.previous()), Ok(Some("old bundle".into())));
    }

    #[test]
    fn first_publication_saves_a_step_even_for_an_exported_copy() {
        let root = ScratchDir::new("layout-copy");
        let files = Files(root.path().to_owned());
        files
            .publish_pair(BUILTIN, DEFAULT, stage_file, |a, b| fs::rename(a, b))
            .expect("publish");
        assert_eq!(files.read(), Ok(Some(DEFAULT.into())));
        let (target, _) = files.find_backup(|_| Ok(())).expect("inspect");
        assert!(matches!(target, Some(Backup::BuiltIn)));
    }

    #[test]
    fn reset_notice_is_not_a_rejection() {
        let mut live = Live {
            viewport: opening_size(),
            error: Some("saved aside".into()),
            rejected: false,
            report_error: None,
            master_visible: false,
            shot: None,
            saving: false,
            active: "default".into(),
            reset: false,
        };
        assert_eq!(live.rejection(), None);
        assert!(live.uses_default_rail());
        live.active = revision(&Ok(Some(DEFAULT.into())));
        assert_ne!(live.active, "default");
        assert!(live.uses_default_rail());
        live.active = revision(&Ok(Some(format!("{DEFAULT}\n"))));
        assert!(!live.uses_default_rail());
        live.rejected = true;
        live.error = Some("bad syntax".into());
        assert_eq!(live.rejection(), Some("bad syntax"));
    }

    #[test]
    fn failed_second_publish_preserves_both_scripts() {
        let root = ScratchDir::new("layout-rollback");
        let files = Files(root.path().to_owned());
        let backup = root.join("previous.lua");
        fs::write(files.path(), "current").expect("active");
        fs::write(&backup, "prior").expect("backup");
        assert!(
            files
                .publish_pair(
                    "current",
                    "prior",
                    |path, text| {
                        if text == "prior" {
                            return Err(io::Error::other("second write"));
                        }
                        stage_file(path, text)
                    },
                    |from, to| fs::rename(from, to),
                )
                .is_err()
        );
        assert_eq!(files.read(), Ok(Some("current".into())));
        assert_eq!(read(&backup), Ok(Some("prior".into())));
        assert!(
            files
                .publish_pair("current", "prior", stage_file, |from, to| {
                    if to == files.path() {
                        return Err(io::Error::other("second rename"));
                    }
                    fs::rename(from, to)
                },)
                .is_err()
        );
        assert_eq!(files.read(), Ok(Some("current".into())));
        assert_eq!(read(&backup), Ok(Some("prior".into())));
        files
            .publish_pair("current", "prior", stage_file, |from, to| {
                fs::rename(from, to)
            })
            .expect("retry");
        assert_eq!(files.read(), Ok(Some("prior".into())));
        assert_eq!(read(&backup), Ok(Some("current".into())));
    }

    #[test]
    fn an_incomplete_check_stops_before_the_older_backup() {
        let root = ScratchDir::new("layout-check");
        let files = Files(root.path().to_owned());
        fs::write(root.join("previous.lua"), "newest").expect("newest");
        fs::write(root.join("undo-1.lua"), "older").expect("older");
        let error = files
            .find_backup(|source| {
                assert_eq!(source, "newest");
                Err(io::Error::other("busy"))
            })
            .expect_err("retry later");
        let message = error.to_string();
        assert!(message.contains("busy"));
        assert!(message.contains("previous.lua"));
        assert!(message.contains("Retry"));
        let (target, skipped) = files
            .find_backup(|source| {
                if source == "newest" {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "layout.lua:1:6: bad",
                    ));
                }
                Ok(())
            })
            .expect("completed check");
        assert_eq!(target.and_then(Backup::installed).as_deref(), Some("older"));
        assert!(skipped[0].contains("previous.lua:1:6"));
        assert!(!skipped[0].contains("layout.lua:"));
    }

    #[test]
    fn non_file_blocks_undo_with_recovery_guidance() {
        let root = ScratchDir::new("layout-directory");
        let files = Files(root.path().to_owned());
        fs::create_dir(root.join("previous.lua")).expect("directory");
        fs::write(root.join("undo-1.lua"), "older").expect("older");
        let error = files.find_backup(|_| Ok(())).expect_err("blocked");
        assert_eq!(error.to_string().matches("previous.lua").count(), 1);
        assert!(error.to_string().contains("move it aside"));
    }

    #[test]
    fn exhausted_undo_reports_each_skip_and_preserves_history() {
        let root = ScratchDir::new("layout-skips");
        let files = Files(root.path().to_owned());
        fs::write(root.join("previous.lua"), [0xff]).expect("newest");
        fs::write(root.join("undo-1.lua"), [0xfe]).expect("older");
        let error = files
            .change(Change::Undo { evidence: None })
            .expect_err("no usable step")
            .to_string();
        assert!(error.contains("Skipped previous.lua"));
        assert!(error.contains("Skipped undo-1.lua"));
        assert_eq!(fs::read(root.join("previous.lua")).expect("saved"), [0xff]);
        assert_eq!(fs::read(root.join("undo-1.lua")).expect("saved"), [0xfe]);
    }

    #[test]
    fn repeated_undo_walks_back_through_reset_and_apply() {
        let root = ScratchDir::new("gui-history");
        let files = Files(root.path().to_owned());
        fs::write(files.path(), "first").expect("active");
        for n in 0..10 {
            files
                .publish_pair(&n.to_string(), &(n + 1).to_string(), stage_file, |a, b| {
                    fs::rename(a, b)
                })
                .expect("publish");
        }
        files.reset(None).expect("reset");
        for n in (3..=10).rev() {
            assert_eq!(read(&root.join("previous.lua")), Ok(Some(n.to_string())));
            files.pop_backup().expect("undo");
        }
        assert_eq!(read(&root.join("previous.lua")), Ok(None));
    }

    #[test]
    fn bad_edits_are_bounded_and_reset_keeps_the_original() {
        let root = ScratchDir::new("gui-layout");
        let files = Files(root.path().to_owned());
        assert_eq!(files.read(), Ok(None));
        let huge = "x".repeat(shepr_layout::limits::SOURCE_BYTES + 1);
        fs::write(files.path(), &huge).expect("write");
        assert!(files.read().is_err());
        files.reset(None).expect("reset");
        assert_eq!(files.read(), Ok(None));
        assert_eq!(
            fs::read_to_string(root.join("previous.lua")).expect("saved"),
            huge
        );
        fs::write(files.path(), [0xff]).expect("write");
        assert!(files.read().is_err());
    }

    #[test]
    fn reporting_retries_acquisition_and_keeps_the_last_readable_status() {
        let root = ScratchDir::new("layout-retry");
        let files = Files(root.path().to_owned());
        let held = files.report().expect("held");
        let temp = held
            .path
            .with_extension(format!("new-{}", std::process::id()));
        let mut report = None;
        let mut send = |width| {
            files.publish(
                &mut report,
                size(px(width), px(240.)),
                &Ok(None),
                "default",
                None,
            )
        };
        assert!(send(320.).is_err());
        drop(held);
        send(320.).expect("retry lock");
        fs::create_dir(&temp).expect("block write");
        assert!(send(400.).is_err());
        assert!(files.windows().expect("list")[0].1.starts_with("320 "));
        fs::remove_dir(temp).expect("recover");
        send(400.).expect("retry write");
        assert_eq!(
            files.windows().expect("list")[0].1,
            "400 240 requested=default active=default ok"
        );
    }

    #[test]
    fn failed_rotation_leaves_active_and_history_intact() {
        let root = ScratchDir::new("layout-rotation");
        let files = Files(root.path().to_owned());
        fs::write(files.path(), "active").expect("active");
        fs::write(root.join("previous.lua"), "prior").expect("prior");
        fs::write(root.join("undo-6.lua"), "older").expect("older");
        fs::create_dir(root.join("undo-7.lua")).expect("obstruction");
        let kept = || {
            assert_eq!(read(&root.join("previous.lua")), Ok(Some("prior".into())));
            assert_eq!(read(&root.join("undo-6.lua")), Ok(Some("older".into())));
        };
        assert!(
            files
                .publish_pair("active", "new", stage_file, |a, b| fs::rename(a, b))
                .is_err()
        );
        assert_eq!(files.read(), Ok(Some("active".into())));
        kept();
        // Reset still gets the script out of the way, and says where it went.
        let notice = files.reset(None).expect("reset").expect("no undo step");
        assert_eq!(files.read(), Ok(None));
        let aside = notice.rsplit(' ').next().expect("path");
        assert_eq!(read(Path::new(aside)), Ok(Some("active".into())));
        kept();
    }

    #[test]
    fn status_distinguishes_attempt_from_active_and_retires_on_exit() {
        let root = ScratchDir::new("gui-window");
        let files = Files(root.path().to_owned());
        let report = files.report().expect("window");
        let source = Ok(Some("bad".into()));
        report
            .publish(
                size(px(321.), px(240.)),
                &source,
                "default",
                Some("bad line"),
            )
            .expect("report");
        let windows = files.windows().expect("list");
        assert_eq!(windows.len(), 1);
        assert_eq!(
            windows[0].1,
            format!(
                "321 240 requested={} active=default bad line",
                revision(&source)
            )
        );
        drop(report);
        assert!(files.windows().expect("closed").is_empty());
    }
}
