//! Local client files. The GUI and layout commands share the same bounded
//! reader, evaluator and atomic replacement. No server or SSH connection.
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
    let file = match open_regular_file(path) {
        Ok(file) => file.map_err(|e| e.to_string())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut text = String::new();
    let cap = shepr_layout::limits::SOURCE_BYTES;
    file.take(cap as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}. Use UTF-8", path.display()))?;
    if text.len() > cap {
        return Err(format!(
            "{}: shorten the layout to {cap} bytes",
            path.display()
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

#[derive(Clone)]
struct Files(PathBuf);

fn stage_file(path: &Path, text: &str) -> io::Result<()> {
    create_private_file(path)?.write_all(text.as_bytes())
}

impl Files {
    fn local() -> Result<Self, String> {
        let paths = shepr_paths::AppPaths::resolve().map_err(|e| e.to_string())?;
        Ok(Self(paths.gui_directory()))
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

    // Keep older backups behind previous.lua. Only rotate after a successful
    // publish so a failed edit cannot consume an undo step.
    fn remember(&self, saved: &Path) -> io::Result<()> {
        let older = |n| self.0.join(format!("undo-{n}.lua"));
        for n in (1..7).rev() {
            if let Err(error) = fs::rename(older(n), older(n + 1))
                && error.kind() != io::ErrorKind::NotFound
            {
                return Err(error);
            }
        }
        fs::rename(saved, older(1))
    }

    fn pop_backup(&self) -> io::Result<()> {
        let mut dest = self.0.join("previous.lua");
        for n in 1..=7 {
            let from = self.0.join(format!("undo-{n}.lua"));
            match fs::rename(&from, &dest) {
                Ok(()) => dest = from,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if n == 1 {
                        fs::remove_file(dest)?;
                    }
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn reset(&self, expected: Option<&str>) -> io::Result<()> {
        let _guard = acquire_flock_lock(&self.0.join("edit.lock"), LockWait::FailIfHeld)?;
        if let Some(expected) = expected {
            self.guard_revision(expected)?;
        }
        if fs::symlink_metadata(self.path()).is_ok_and(|m| m.is_dir()) {
            return Err(io::Error::other("layout.lua is a directory. Move it aside"));
        }
        let previous = self.0.join("previous.lua");
        let saved = self
            .0
            .join(format!("retain-{}", shepr_platform::unpredictable_token()?));
        let retained = fs::hard_link(&previous, &saved).is_ok();
        let result = fs::rename(self.path(), previous);
        if retained {
            if result.is_ok() {
                self.remember(&saved)?;
            }
            let _cleanup = fs::remove_file(saved);
        }
        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn change(
        &self,
        source: Option<String>,
        expected: Option<(&str, Option<&str>)>,
    ) -> io::Result<Option<String>> {
        let _guard = acquire_flock_lock(&self.0.join("edit.lock"), LockWait::FailIfHeld)?;
        let previous = self.0.join("previous.lua");
        let undo = source.is_none();
        let next = match source {
            Some(s) => s,
            None => read(&previous)
                .map_err(io::Error::other)?
                .ok_or_else(|| io::Error::other("no previous layout"))?,
        };
        let old = self.read().map_err(io::Error::other)?;
        if let Some((base, backup)) = expected {
            if revision(&Ok(old.clone())) != base {
                return Err(io::Error::other("Layout changed. Inspect again."));
            }
            if let Some(previous) = backup {
                if revision(&Ok(Some(next.clone()))) != previous {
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
        self.check(&next)?;
        if self.read().map_err(io::Error::other)? != old {
            return Err(io::Error::other(
                "layout changed during check, read it again",
            ));
        }
        // Returning to the shipped source must follow future upgrades.
        if undo {
            let restored = if next == DEFAULT {
                if old.is_some() {
                    fs::remove_file(self.path())?;
                }
                None
            } else {
                replace(&self.path(), &next)?;
                Some(next)
            };
            self.pop_backup()?;
            return Ok(restored);
        }
        if old.as_deref() == Some(&next) {
            return Ok(old);
        }
        self.publish_pair(
            old.as_deref().unwrap_or(DEFAULT),
            &next,
            stage_file,
            |from, to| fs::rename(from, to),
        )?;
        Ok(Some(next))
    }

    // Stage both files under the edit lock. Keep the original inode
    // until the active rename succeeds, preserving the prior backup on failure.
    fn publish_pair(
        &self,
        old: &str,
        next: &str,
        stage: impl Fn(&Path, &str) -> io::Result<()>,
        rename: impl Fn(&Path, &Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let previous = self.0.join("previous.lua");
        let directory = self
            .0
            .join(format!("edit-{}", shepr_platform::unpredictable_token()?));
        fs::create_dir(&directory)?;
        let backup = directory.join("backup");
        let active = directory.join("active");
        let saved = directory.join("saved");
        let mut rollback_failed = false;
        let result = (|| {
            stage(&backup, old)?;
            stage(&active, next)?;
            let had_backup = match fs::hard_link(&previous, &saved) {
                Ok(()) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
            rename(&backup, &previous)?;
            if let Err(e) = rename(&active, &self.path()) {
                let restore = if had_backup {
                    fs::rename(&saved, &previous)
                } else {
                    fs::remove_file(&previous)
                };
                if let Err(rollback) = restore {
                    rollback_failed = true;
                    return Err(io::Error::other(format!(
                        "{e}. Restore failed ({rollback}), inspect {}",
                        directory.display()
                    )));
                }
                return Err(e);
            }
            if had_backup {
                self.remember(&saved)?;
            }
            Ok(())
        })();
        if !rollback_failed {
            let _cleanup = fs::remove_dir_all(&directory);
        }
        result
    }

    fn check(&self, source: &str) -> io::Result<()> {
        let mut sizes = vec![opening_size()];
        for (_, status) in self.windows()? {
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
            evaluate(source, viewport).map_err(|e| {
                io::Error::other(format!(
                    "{}x{} {e}",
                    f32::from(viewport.width),
                    f32::from(viewport.height)
                ))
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
    shot: Option<String>,
    saving: bool,
    active: String,
    reset: bool,
}

impl Live {
    pub(super) fn is_default(&self) -> bool {
        self.active == "default"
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
            error,
            active,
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
    reset_error: Option<io::Error>,
}

impl Files {
    // Recheck after both editor writes and the supervised call. A slow
    // rejection must never replace feedback for a newer edit.
    fn poll(
        &self,
        previous: &Source,
        resized: bool,
        viewport: Viewport,
        reset: bool,
    ) -> Option<Update> {
        let reset_error = if reset { self.reset(None).err() } else { None };
        let source = self.read();
        if !reset && &source == previous && !resized {
            return None;
        }
        if !reset && &source != previous {
            std::thread::sleep(limits::LAYOUT_SETTLE);
            if self.read() != source {
                return None;
            }
        }
        let result = if reset {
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
            reset_error,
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

    fn accept(&mut self, update: Update, reset: bool, cx: &mut Context<'_, Self>) -> Source {
        // Recovery is reserved even when a user binding takes the
        // normal chat shortcut. Also reveal chat if Lua hid its button.
        if reset && !self.master.open {
            let plan = layout::Plan::new(
                &self.layout,
                self.live.viewport,
                crate::usage::shown(&self.display.accounts, self.display.codex_reset),
                !self.dismissed_startup && !self.display.startup.is_empty(),
            );
            if !plan.widgets.iter().any(|(widget, bounds)| {
                *widget == shepr_layout::Widget::Master
                    && bounds.size.width >= px(80.)
                    && bounds.size.height >= px(28.)
            }) {
                self.show_master(true, cx);
            }
        }
        match update.result {
            Ok(layout) => {
                self.layout = layout;
                self.settings.apply(&mut self.layout.style);
                self.live.active = if reset {
                    "default".into()
                } else {
                    revision(&update.source)
                };
                self.live.error = update
                    .reset_error
                    .map(|e| format!("Default only in this window. Cannot reset layout.lua: {e}"));
            }
            Err(error) => self.live.error = Some(error),
        }
        cx.notify();
        update.source
    }

    pub(super) fn watch_layout(cx: &Context<'_, Self>, mut previous: Source) {
        tree::listen(cx);
        cx.spawn(async move |this, cx| {
            let mut last = opening_size();
            let Ok(files) = Files::local() else { return };
            let writer = files.clone();
            let mut report = cx
                .background_executor()
                .spawn(async move { writer.report() })
                .await;
            let mut publish = true;
            loop {
                let Ok((viewport, reset, active, error)) = this.update(cx, |this, _| {
                    let live = &mut this.live;
                    (
                        live.viewport,
                        std::mem::take(&mut live.reset),
                        live.active.clone(),
                        live.error.clone(),
                    )
                }) else {
                    break;
                };
                if publish {
                    let source = previous.clone();
                    report = cx
                        .background_executor()
                        .spawn(async move {
                            report.and_then(|r| {
                                r.publish(last, &source, &active, error.as_deref())?;
                                Ok(r)
                            })
                        })
                        .await;
                    if let Err(e) = &report {
                        let _result = this.update(cx, |this, cx| {
                            this.live.error = Some(format!("Cannot report layout status: {e}"));
                            cx.notify();
                        });
                    }
                    publish = false;
                }
                let reader = files.clone();
                let (prior, update) = cx
                    .background_executor()
                    .spawn(async move {
                        let update = reader.poll(&previous, last != viewport, viewport, reset);
                        (previous, update)
                    })
                    .await;
                previous = prior;
                if let Some(update) = update {
                    let Ok(Some(accepted)) = this.update(cx, |this, cx| {
                        if this.live.viewport != viewport || this.live.reset {
                            return None;
                        }
                        Some(this.accept(update, reset, cx))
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
