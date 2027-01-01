//! Working directories and foreground classification for theme restoration.

use crate::UsableCwd;
use shepr_core::absolute_path::AbsolutePath;
use shepr_platform::Pid;

/// Admit only absolute link targets. The platform currently checks inode
/// identity with metadata for an ambiguous deleted suffix, even on this
/// event-loop path. A readlink-only platform probe would need to return
/// no observation for that case until a worker can disambiguate it.
/// Never apply the kernel suffix rule to OSC reports or saved paths.
pub(super) fn readlink_process_cwd(pid: Pid) -> Option<AbsolutePath> {
    AbsolutePath::new(shepr_platform::process_cwd(pid)?).ok()
}

/// Only background save work checks directory usability.
pub(super) fn usable_process_cwd(pid: Pid) -> Option<UsableCwd> {
    readlink_process_cwd(pid).and_then(UsableCwd::check_directory)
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
    shell_cwd: Option<&AbsolutePath>,
) -> Option<AbsolutePath> {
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
