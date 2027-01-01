use super::*;

/// OSC reports and save observations belong to one cwd arbitration state.
/// A /proc read holds no lock. Take reported before remembered when
/// both are needed. The pending queue is always locked independently.
#[derive(Default)]
pub(super) struct PaneCwdState {
    pub(super) reported: Mutex<Option<ReportedCwd>>,
    pending: Mutex<CwdValidation>,
    retry_notification: AtomicBool,
    pub(super) remembered: Mutex<Option<PersistedCwd>>,
}

impl PaneCwdState {
    pub(super) fn reported_cwd(&self) -> Option<AbsolutePath> {
        shepr_core::locks::lock_auxiliary(&self.reported)
            .as_ref()
            .map(|reported| reported.logical.clone())
    }

    pub(super) fn remembered_cwd(&self) -> Option<AbsolutePath> {
        let reported = shepr_core::locks::lock_auxiliary(&self.reported);
        let remembered = shepr_core::locks::lock_auxiliary(&self.remembered);
        remembered_cwd_for_save(reported.clone(), remembered.clone())
    }

    pub(super) fn resolve(&self, shell_cwd: Option<AbsolutePath>) -> Option<AbsolutePath> {
        ReportedCwd::resolve(
            shepr_core::locks::lock_auxiliary(&self.reported).as_ref(),
            shell_cwd,
        )
    }
}

/// Reads a pane shell's live working directory from any thread, so a save can
/// take the probe on the event loop and do the /proc read where the save runs.
pub struct PaneCwdProbe {
    child_liveness: Arc<ChildLiveness>,
    cwd: Arc<PaneCwdState>,
}

impl PaneCwdProbe {
    /// The best cwd known for this save. A usable /proc read is arbitrated
    /// against OSC 7 exactly as it is for a live pane, then remembered. If the
    /// child is gone or its cwd cannot be used, retain the saved observation
    /// rather than replacing it with an unavailable process path.
    pub fn read(&self) -> Option<AbsolutePath> {
        let Some(shell_cwd) = self
            .child_liveness
            .observe(super::process_probe::usable_process_cwd)
            .flatten()
        else {
            return self.remembered_cwd();
        };
        let reported = shepr_core::locks::lock_auxiliary(&self.cwd.reported).clone();
        let shell_cwd = shell_cwd.into_absolute();
        *shepr_core::locks::lock_auxiliary(&self.cwd.remembered) = Some(PersistedCwd {
            shell_cwd: shell_cwd.clone(),
            report_generation: reported.as_ref().map(|reported| reported.generation),
        });
        ReportedCwd::resolve(reported.as_ref(), Some(shell_cwd))
    }

    pub(super) fn remembered_cwd(&self) -> Option<AbsolutePath> {
        self.cwd.remembered_cwd()
    }
}

/// The last accepted OSC 7 report, with the pane shell's /proc cwd sampled
/// when it arrived.
///
/// OSC 7 carries what /proc cannot: a logical path through symlinks, or the
/// directory of a program the pane shell's /proc entry does not describe (a
/// nested shell, a root shell under `sudo`). It goes stale when the shell
/// changes directory without emitting a new report. The sample tells the two
/// apart: while the shell's /proc cwd still equals it, nothing the shell did
/// is newer than the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReportedCwd {
    pub(super) logical: AbsolutePath,
    pub(super) shell_cwd_at_report: Option<AbsolutePath>,
    pub(super) generation: u64,
}

/// Keep the shell sample here even if a logical path won. Fallback compares
/// this sample with the one at report time, just like a live probe.
/// A save records the generation of the OSC 7 report current when it read
/// /proc. The generation lets a report that arrived later replace this older
/// fallback even when the next /proc read is unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PersistedCwd {
    pub(super) shell_cwd: AbsolutePath,
    pub(super) report_generation: Option<u64>,
}

impl ReportedCwd {
    /// The pane cwd given the shell's current /proc cwd: the report while the
    /// shell has not moved since it arrived, otherwise the shell's own cwd.
    pub(super) fn resolve(
        reported: Option<&Self>,
        shell_cwd: Option<AbsolutePath>,
    ) -> Option<AbsolutePath> {
        match (shell_cwd, reported) {
            (Some(shell_cwd), Some(reported))
                if reported.shell_cwd_at_report.as_ref() == Some(&shell_cwd) =>
            {
                Some(reported.logical.clone())
            }
            (Some(shell_cwd), _) => Some(shell_cwd),
            (None, reported) => reported.map(|reported| reported.logical.clone()),
        }
    }
}

pub(super) fn remembered_cwd_for_save(
    reported: Option<ReportedCwd>,
    persisted: Option<PersistedCwd>,
) -> Option<AbsolutePath> {
    match (reported, persisted) {
        (Some(reported), Some(persisted)) => {
            let report_is_newer = persisted
                .report_generation
                .is_none_or(|generation| reported.generation > generation);
            if report_is_newer {
                Some(reported.logical)
            } else {
                ReportedCwd::resolve(Some(&reported), Some(persisted.shell_cwd))
            }
        }
        (Some(reported), None) => Some(reported.logical),
        (None, Some(persisted)) => Some(persisted.shell_cwd),
        (None, None) => None,
    }
}

pub(super) fn follow_cwd_from_groups(
    shell_group: Option<shepr_platform::Pgid>,
    foreground_pgid: Option<shepr_platform::Pgid>,
    pane_cwd: impl FnOnce() -> Option<AbsolutePath>,
    foreground_group_cwd: impl FnOnce(shepr_platform::Pgid) -> Option<AbsolutePath>,
) -> Option<AbsolutePath> {
    match (shell_group, foreground_pgid) {
        (Some(shell_group), Some(foreground_pgid)) if shell_group != foreground_pgid => {
            foreground_group_cwd(foreground_pgid).or_else(pane_cwd)
        }
        _ => pane_cwd(),
    }
}

struct CwdObservation {
    path: std::path::PathBuf,
    shell: Option<AbsolutePath>,
}

/// One validation in flight and one replaceable successor. Ticket order
/// determines the newest pending observation. Intermediate paths (even
/// usable ones followed by an invalid report) may be lost under load.
#[derive(Default)]
struct CwdValidation {
    running: bool,
    pending: Option<CwdObservation>,
}

impl CwdValidation {
    fn submit(&mut self, observation: CwdObservation) -> Option<CwdObservation> {
        if self.running {
            self.pending = Some(observation);
            return None;
        }
        self.running = true;
        Some(observation)
    }

    fn advance(&mut self) -> Option<CwdObservation> {
        let next = self.pending.take();
        self.running = next.is_some();
        next
    }
}

impl PaneReadEffects {
    pub(super) fn queue_cwd(&self, path: std::path::PathBuf) {
        self.queue_with_validator(path, UsableCwd::new);
    }

    pub(super) fn queue_with_validator(
        &self,
        path: std::path::PathBuf,
        mut validate: impl FnMut(std::path::PathBuf) -> Option<UsableCwd> + Send + 'static,
    ) {
        let observation = CwdObservation {
            path,
            shell: self.child_liveness.observe(readlink_process_cwd).flatten(),
        };
        let Some(mut current) =
            shepr_core::locks::lock_auxiliary(&self.cwd.pending).submit(observation)
        else {
            return;
        };
        let state = Arc::downgrade(&self.cwd);
        let events = self.events.clone();
        let pane_id = self.pane_id;
        self.rt.spawn_blocking(move || {
            loop {
                let usable = validate(current.path);
                let Some(state) = state.upgrade() else {
                    return;
                };
                if let Some(cwd) = usable {
                    state.publish(pane_id, cwd, current.shell, &events);
                }
                let Some(next) = shepr_core::locks::lock_auxiliary(&state.pending).advance() else {
                    return;
                };
                current = next;
            }
        });
    }
}

impl PaneCwdState {
    pub(super) fn publish(
        &self,
        pane_id: PaneId,
        cwd: UsableCwd,
        shell_cwd_at_report: Option<AbsolutePath>,
        events: &crate::events::EventSender,
    ) {
        let mut reported = shepr_core::locks::lock_auxiliary(&self.reported);
        let repeated = reported
            .as_ref()
            .is_some_and(|last| &last.logical == cwd.as_absolute());
        let generation = reported
            .as_ref()
            .map_or(0, |last| last.generation.saturating_add(1));
        *reported = Some(ReportedCwd {
            logical: cwd.as_absolute().clone(),
            shell_cwd_at_report,
            generation,
        });
        // A full queue loses only the notification. Retry on the next
        // valid observation, including an identical path.
        if repeated && !self.retry_notification.load(Ordering::Relaxed) {
            return;
        }
        let result = events.try_send(crate::events::RuntimeEvent::TerminalCwdReported { cwd });
        self.retry_notification
            .store(result.is_err(), Ordering::Relaxed);
        drop(reported);
        if let Err(err) = result {
            shepr_platform::structured_log!(
                WARN, event = terminal.cwd_notify, outcome = Error,
                pane = %pane_id,
                error = %err,
                "failed to send terminal cwd report"
            );
        }
    }
}

impl PaneRuntime {
    /// Get the current working directory of the child shell process.
    ///
    /// The latest OSC 7 report wins while the shell's /proc cwd is unchanged
    /// since that report arrived; once the shell has moved without reporting,
    /// its /proc cwd wins. See `readlink_process_cwd` for the platform
    /// exception when the kernel's deleted suffix is ambiguous.
    pub fn cwd(&self) -> Option<AbsolutePath> {
        let shell_cwd = self.child_liveness.observe(readlink_process_cwd).flatten();
        self.cwd.resolve(shell_cwd)
    }

    /// The cwd a save can use without a /proc read, using the same OSC 7
    /// arbitration as [`Self::cwd`]. A save's capture takes this on the event
    /// loop and lets [`PaneCwdProbe::read`] refresh it where the save runs.
    pub fn remembered_cwd(&self) -> Option<AbsolutePath> {
        self.cwd.remembered_cwd()
    }

    /// The last accepted OSC 7 cwd, excluding cwd observations made by saves.
    /// Launch settlement uses this to preserve shell reports without letting
    /// a save that raced the child's initial chdir block the launch cwd seed.
    pub fn reported_cwd(&self) -> Option<AbsolutePath> {
        self.cwd.reported_cwd()
    }

    /// What another thread needs to resolve this pane's best saved cwd (see
    /// [`PaneCwdProbe`]); taking it reads nothing.
    pub fn cwd_probe(&self) -> PaneCwdProbe {
        PaneCwdProbe {
            child_liveness: Arc::clone(&self.child_liveness),
            cwd: Arc::clone(&self.cwd),
        }
    }

    /// The cwd to inherit when a split or new workspace follows this pane.
    /// The shell's OSC 7 arbitration applies while its own process group is in
    /// the foreground; a foreground job's group leader takes precedence while
    /// a different group owns the terminal.
    ///
    /// Known race, accepted: the foreground group's leader pid is read from
    /// /proc without a pidfd of its own (the pane child's pidfd pins only the
    /// shell). If that leader has exited while its group lives on (`a | b`
    /// with `a` gone) and the pid was reused within the same instant, the
    /// cwd of an unrelated process is inherited. Pinning the leader would not
    /// prove it still leads the group, so the window is left open.
    pub fn follow_cwd(&self) -> Option<AbsolutePath> {
        if self.child_liveness.live_process_id().is_none() {
            return self.cwd.resolve(None);
        }
        // The shell need not remain its group's leader. ProcStat already
        // supplies its current group, so no membership scan is needed here.
        self.child_liveness
            .observe(|pid| {
                let groups = shepr_platform::ProcStat::read(pid).ok();
                let shell_group = groups.as_ref().map(|stat| stat.process_group);
                let foreground_group = groups.and_then(|stat| stat.foreground_group);
                follow_cwd_from_groups(
                    shell_group,
                    foreground_group,
                    || self.cwd(),
                    |group| readlink_process_cwd(group.leader_pid()),
                )
            })
            .flatten()
    }

    /// Get the current working directory of the process group controlling the pane PTY.
    pub fn foreground_cwd(&self) -> Option<AbsolutePath> {
        self.child_liveness
            .observe(|pid| {
                let foreground_pgid = shepr_platform::foreground_process_group_id(pid);
                let leader_cwd =
                    foreground_pgid.and_then(|group| readlink_process_cwd(group.leader_pid()));

                // Prefer the leader; a helper's private chdir is not the job cwd.
                leader_cwd.or_else(|| {
                    let shell_cwd = readlink_process_cwd(pid);
                    foreground_member_cwd_different_from_shell(pid, shell_cwd.as_ref())
                })
            })
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stalled_validation_keeps_only_the_latest_successor() {
        let mut queue = CwdValidation::default();
        let report = |index| CwdObservation {
            path: format!("/report/{index}").into(),
            shell: Some(AbsolutePath::new(format!("/shell/{index}")).expect("absolute")),
        };
        let blocked = queue.submit(report(0)).expect("first worker");
        for index in 1..=100 {
            assert!(queue.submit(report(index)).is_none());
        }
        assert_eq!(blocked.path, report(0).path);
        let next = queue.advance().expect("one pending report");
        assert_eq!(next.path, report(100).path);
        assert_eq!(next.shell, report(100).shell);
        assert!(queue.advance().is_none());
        assert!(queue.submit(report(101)).is_some());
    }
}
