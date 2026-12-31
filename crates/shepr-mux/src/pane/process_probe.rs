//! Working directories and foreground classification for theme restoration.

use crate::UsableCwd;
use shepr_platform::Pid;

/// Event-loop reads never stat: a hung mount must not stall other panes.
pub(super) fn readlink_process_cwd(pid: Pid) -> Option<std::path::PathBuf> {
    shepr_platform::process_cwd(pid).filter(|path| path.is_absolute())
}

/// Only background save work checks directory usability.
pub(super) fn usable_process_cwd(pid: Pid) -> Option<UsableCwd> {
    readlink_process_cwd(pid).and_then(UsableCwd::new)
}

/// Classify an existing process snapshot without reading /proc again.
/// Unknown is kept distinct from a job: lack of evidence is not shell absence.
#[derive(Clone, Copy)]
pub(super) enum Foreground<'a> {
    Shell,
    Job(&'a shepr_platform::ForegroundJob),
    Unknown,
}

impl<'a> Foreground<'a> {
    pub(super) fn from_job(job: Option<&'a shepr_platform::ForegroundJob>, shell_pid: Pid) -> Self {
        match job {
            Some(job)
                if job
                    .processes
                    .iter()
                    .any(|process| process.instance.pid == shell_pid) =>
            {
                Self::Shell
            }
            Some(job) => Self::Job(job),
            None => Self::Unknown,
        }
    }

    pub(super) fn is_shell(self) -> bool {
        matches!(self, Self::Shell)
    }
}

pub(super) fn foreground_member_cwd_different_from_shell(
    shell_pid: Pid,
    shell_cwd: Option<&std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let job = shepr_platform::foreground_job(shell_pid)?;
    // This is a fallback when the group leader cwd is unreadable. Even a
    // shell group can contain a nested shell with a different cwd; skipping
    // the pane shell here is candidate selection, not job classification.
    for process in job.processes {
        if process.instance.pid == shell_pid {
            continue;
        }
        let Some(cwd) = readlink_process_cwd(process.instance.pid) else {
            continue;
        };
        if shell_cwd != Some(&cwd) {
            return Some(cwd);
        }
    }
    None
}
