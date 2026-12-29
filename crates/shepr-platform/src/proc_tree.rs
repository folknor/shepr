//! Bounded `/proc` traversal of a pane's foreground process group and the
//! per-process facts (comm, state, argv, cwd) agent recognition reads.

pub mod lines;

use crate::{Pgid, Pid, ProcStat, ProcState};
use std::{
    collections::{HashSet, VecDeque},
    io::Read,
    path::{Path, PathBuf},
};

// proc-deleted-suffix-ok: keep Linux's `/proc` spelling in one shared helper.
pub(super) const PROC_DELETED_SUFFIX: &[u8] = b" (deleted)";

/// Remove the suffix Linux adds to a `/proc` symlink target when its inode
/// has been unlinked. Callers must use this only on values read from `/proc`;
/// the same spelling is valid in an ordinary filesystem path.
pub(super) fn strip_proc_deleted_suffix(path: &Path) -> Option<PathBuf> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    let bytes = path
        .as_os_str()
        .as_bytes()
        .strip_suffix(PROC_DELETED_SUFFIX)?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec())))
}

use crate::limits::{
    FOREGROUND_CHILD_BYTE_LIMIT, FOREGROUND_CHILD_PID_LIMIT, FOREGROUND_TASK_ENTRY_LIMIT,
    FOREGROUND_TREE_SCAN_LIMIT, PROC_CHILDREN_READ_BUFFER_BYTES, PROCESS_CMDLINE_BYTE_LIMIT,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundProcess {
    pub pid: Pid,
    pub name: String,
    pub argv: Option<Vec<String>>,
    /// The process start time from the same stat read as `name`, which makes
    /// `(pid, start_ticks)` the incarnation these facts describe.
    pub start_ticks: u64,
}

impl ForegroundProcess {
    /// The process incarnation these facts were read from.
    pub fn instance(&self) -> crate::ProcessInstance {
        crate::ProcessInstance {
            pid: self.pid,
            start_ticks: self.start_ticks,
        }
    }
}

/// The current facts of one process (comm, state-gated argv and start time),
/// read fresh: for re-recognizing a process selected earlier. `None` when it
/// is gone or unreadable.
pub fn process_facts(pid: Pid) -> Option<ForegroundProcess> {
    let (_, name, state, start_ticks) = process_pgrp_comm_and_state(pid)?;
    let argv = state
        .allows_remote_memory_read()
        .then(|| process_argv(pid))
        .flatten();
    Some(ForegroundProcess {
        pid,
        name,
        argv,
        start_ticks,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForegroundJob {
    pub process_group_id: Pgid,
    pub processes: Vec<ForegroundProcess>,
}

/// Per-root work budget for foreground process discovery. The foreground-group
/// leader and the pane shell each get their own budget, so one side's expansion
/// cannot exhaust the other's allowance. Every task entry, child byte, and parsed
/// child pid is charged against the owning root's budget, keeping total `/proc` work
/// bounded independently of the process-tree size and of uptime. Discovery is best
/// effort once a budget is exhausted.
#[derive(Debug)]
struct ForegroundScanBudget {
    partial: bool,
    task_entries: usize,
    child_bytes: usize,
    child_pids: usize,
}

impl ForegroundScanBudget {
    fn unavailable(&mut self, error: &std::io::Error) {
        self.partial = true;
        // Tasks routinely disappear during enumeration.
        warn_proc_once(error);
    }

    fn for_probe() -> Self {
        Self {
            partial: false,
            task_entries: FOREGROUND_TASK_ENTRY_LIMIT,
            child_bytes: FOREGROUND_CHILD_BYTE_LIMIT,
            child_pids: FOREGROUND_CHILD_PID_LIMIT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcGroupMember {
    pid: Pid,
    comm: String,
    state: ProcState,
    start_ticks: u64,
}

pub fn foreground_job(child_pid: Pid) -> Option<ForegroundJob> {
    scan_foreground_job(child_pid).job
}

/// A partial tree walk can miss a wrapper child even when the leader is visible.
/// A complete walk still races process exit and does not guarantee readable argv.
#[derive(Debug)]
pub struct ForegroundScan {
    pub job: Option<ForegroundJob>,
    pub partial: bool,
}

pub fn scan_foreground_job(child_pid: Pid) -> ForegroundScan {
    let Ok(shell) = ProcStat::read(child_pid).inspect_err(warn_proc_once) else {
        return ForegroundScan {
            job: None,
            partial: true,
        };
    };
    let mut partial = false;
    let job = shell.foreground_group.and_then(|group| {
        let members = foreground_process_group_members_from(
            child_pid,
            group,
            process_task_ids,
            process_task_children,
            live_process_group_member,
            &mut partial,
        )?;
        foreground_job_from_members(group, members, process_argv)
    });
    ForegroundScan { job, partial }
}

/// Find live descendants of the pane shell that are in its session but in
/// neither the shell's own process group nor the terminal's foreground group:
/// jobs stopped by Ctrl-Z (a stop under a tracer reads `t` instead of `T`, and
/// both are live here) and jobs running in the background. The terminal went
/// to the shell or to another job, but these stay in the shell's process tree.
///
/// `want` is asked about each such process by its incarnation (pid and start
/// time) before its argv is read, so a caller looking for one process does not
/// pay a `/proc/<pid>/cmdline` read for every other background job.
pub fn background_processes(
    child_pid: Pid,
    mut want: impl FnMut(crate::ProcessInstance) -> bool,
) -> Vec<ForegroundProcess> {
    let Ok(shell) = ProcStat::read(child_pid) else {
        return Vec::new();
    };
    let pids = process_tree_pids(
        [child_pid],
        process_task_ids,
        process_task_children,
        &mut false,
    );
    pids.into_iter()
        .filter_map(|pid| {
            if pid == child_pid {
                return None;
            }
            let stat = ProcStat::read(pid).ok()?;
            if !is_background_of(&shell, &stat) {
                return None;
            }
            let instance = crate::ProcessInstance {
                pid,
                start_ticks: stat.start_ticks,
            };
            if !want(instance) {
                return None;
            }
            let argv = stat
                .state
                .allows_remote_memory_read()
                .then(|| process_argv(pid))
                .flatten();
            Some(ForegroundProcess {
                pid,
                name: stat.comm,
                argv,
                start_ticks: stat.start_ticks,
            })
        })
        .collect()
}

/// Whether `process` is a live job of the pane shell's session that neither
/// the shell nor the terminal's foreground group holds. The foreground group
/// is the one the shell's terminal names, read in the same stat as the shell.
fn is_background_of(shell: &ProcStat, process: &ProcStat) -> bool {
    !process.state.is_finished()
        && process.session == shell.session
        && process.process_group != shell.process_group
        && shell.foreground_group != Some(process.process_group)
}

fn foreground_job_from_members(
    process_group_id: Pgid,
    members: Vec<ProcGroupMember>,
    mut read_argv: impl FnMut(Pid) -> Option<Vec<String>>,
) -> Option<ForegroundJob> {
    let processes = members
        .into_iter()
        .map(|member| {
            // Reading procfs cmdline enters access_remote_vm, which can block on a
            // process that is exiting or in uninterruptible sleep.
            let argv = member
                .state
                .allows_remote_memory_read()
                .then(|| read_argv(member.pid))
                .flatten();
            ForegroundProcess {
                pid: member.pid,
                name: member.comm,
                argv,
                start_ticks: member.start_ticks,
            }
        })
        .collect::<Vec<_>>();

    if processes.is_empty() {
        return None;
    }

    Some(ForegroundJob {
        process_group_id,
        processes,
    })
}

fn foreground_process_group_members_from(
    child_pid: Pid,
    process_group_id: Pgid,
    task_ids: impl FnMut(Pid, &mut ForegroundScanBudget) -> Vec<Pid>,
    task_children: impl FnMut(Pid, Pid, &mut ForegroundScanBudget) -> Vec<Pid>,
    mut live_member: impl FnMut(Pgid, Pid) -> Option<ProcGroupMember>,
    partial: &mut bool,
) -> Option<Vec<ProcGroupMember>> {
    // The leader is passed first; `process_tree_pids` advances both roots round-robin
    // so a truncated scan cannot let the pane shell's unrelated descendants starve
    // the foreground group, or vice versa.
    let mut members = process_tree_pids(
        [process_group_id.leader_pid(), child_pid],
        task_ids,
        task_children,
        partial,
    )
    .into_iter()
    .filter_map(|pid| live_member(process_group_id, pid))
    .collect::<Vec<_>>();
    members.sort_unstable_by_key(|member| member.pid);
    (!members.is_empty()).then_some(members)
}

fn process_tree_pids(
    roots: impl IntoIterator<Item = Pid>,
    mut task_ids: impl FnMut(Pid, &mut ForegroundScanBudget) -> Vec<Pid>,
    mut task_children: impl FnMut(Pid, Pid, &mut ForegroundScanBudget) -> Vec<Pid>,
    partial: &mut bool,
) -> Vec<Pid> {
    // Keep one breadth-first frontier with its own work budget per root, so a large
    // expansion on one side cannot consume the other side's allowance. Frontier turns
    // advance round-robin, sharing the candidate ceiling between the foreground-group
    // leader's subtree and the pane shell's descendants.
    struct Frontier {
        pending: VecDeque<Pid>,
        budget: ForegroundScanBudget,
    }

    let mut visited = HashSet::new();
    let mut pids = Vec::new();
    let mut frontiers: Vec<Frontier> = Vec::new();
    for root in roots {
        if visited.insert(root) {
            frontiers.push(Frontier {
                pending: VecDeque::from([root]),
                budget: ForegroundScanBudget::for_probe(),
            });
        }
    }

    loop {
        let mut progressed = false;
        for frontier in &mut frontiers {
            let Some(pid) = frontier.pending.pop_front() else {
                continue;
            };
            if pids.len() >= FOREGROUND_TREE_SCAN_LIMIT {
                *partial = true;
                return pids;
            }
            progressed = true;
            pids.push(pid);
            for tid in task_ids(pid, &mut frontier.budget) {
                for child_pid in task_children(pid, tid, &mut frontier.budget) {
                    if visited.insert(child_pid) {
                        frontier.pending.push_back(child_pid);
                    }
                }
            }
        }
        if !progressed {
            *partial = frontiers.iter().any(|frontier| frontier.budget.partial);
            return pids;
        }
    }
}

fn warn_proc_once(error: &std::io::Error) {
    // Both say that the process ended between two reads.
    if error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) {
        return;
    }
    static WARNING: std::sync::Once = std::sync::Once::new();
    WARNING.call_once(|| {
        crate::structured_log!(
            WARN, event = process.scan, outcome = Error, error = %error,
            "procfs task enumeration incomplete"
        );
    });
}

fn process_task_ids(pid: Pid, budget: &mut ForegroundScanBudget) -> Vec<Pid> {
    let mut ids = Vec::new();
    let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/task"))
        .inspect_err(|error| budget.unavailable(error))
    else {
        return ids;
    };
    for entry in entries {
        if budget.task_entries == 0 {
            budget.partial = true;
            break;
        }
        budget.task_entries -= 1;
        let Ok(entry) = entry.inspect_err(|error| budget.unavailable(error)) else {
            continue;
        };
        if let Some(tid) = crate::process::numeric_file_name(&entry) {
            ids.push(tid);
        }
    }
    ids
}

fn process_task_children(pid: Pid, tid: Pid, budget: &mut ForegroundScanBudget) -> Vec<Pid> {
    if budget.child_bytes == 0 || budget.child_pids == 0 {
        budget.partial = true;
        return Vec::new();
    }
    let Ok(file) = std::fs::File::open(format!("/proc/{pid}/task/{tid}/children"))
        .inspect_err(|error| budget.unavailable(error))
    else {
        return Vec::new();
    };
    read_bounded_pid_list(file, budget)
}

/// Read a whitespace-separated pid list, charging the shared budget for every byte
/// read and every parsed pid. A token cut off by the byte budget is discarded so a
/// partial value is never parsed as a different pid; the final token is only kept
/// when the reader reaches end-of-file.
fn read_bounded_pid_list(mut reader: impl Read, budget: &mut ForegroundScanBudget) -> Vec<Pid> {
    let mut pids = Vec::new();
    let mut token = Vec::new();
    let mut buffer = [0_u8; PROC_CHILDREN_READ_BUFFER_BYTES];

    while budget.child_bytes > 0 && budget.child_pids > 0 {
        let read_len = budget.child_bytes.min(buffer.len());
        let bytes_read = match reader.read(&mut buffer[..read_len]) {
            Ok(0) => {
                push_pid_token(&mut pids, &mut token, budget);
                return pids;
            }
            Ok(bytes_read) => bytes_read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                budget.unavailable(&error);
                return pids;
            }
        };
        budget.child_bytes -= bytes_read;
        for &byte in &buffer[..bytes_read] {
            if byte.is_ascii_digit() {
                token.push(byte);
                continue;
            }
            push_pid_token(&mut pids, &mut token, budget);
            if budget.child_pids == 0 {
                budget.partial = true;
                return pids;
            }
        }
    }

    budget.partial = true;
    // The byte budget ran out mid-stream: drop the trailing token in case the read
    // truncated it.
    pids
}

fn push_pid_token(pids: &mut Vec<Pid>, token: &mut Vec<u8>, budget: &mut ForegroundScanBudget) {
    if token.is_empty() || budget.child_pids == 0 {
        token.clear();
        return;
    }
    if let Some(pid) = std::str::from_utf8(token)
        .ok()
        .and_then(|text| text.parse::<u32>().ok())
        .and_then(Pid::new)
    {
        budget.child_pids -= 1;
        pids.push(pid);
    }
    token.clear();
}

fn live_process_group_member(process_group_id: Pgid, pid: Pid) -> Option<ProcGroupMember> {
    let (pgrp, comm, state, start_ticks) = process_pgrp_comm_and_state(pid)?;
    (pgrp == process_group_id).then_some(ProcGroupMember {
        pid,
        comm,
        state,
        start_ticks,
    })
}

pub fn foreground_group_leader_job(process_group_id: Pgid) -> Option<ForegroundJob> {
    let leader_pid = process_group_id.leader_pid();
    let (pgrp, name, state, start_ticks) = process_pgrp_comm_and_state(leader_pid)?;
    if pgrp != process_group_id {
        return None;
    }

    let argv = state
        .allows_remote_memory_read()
        .then(|| process_argv(leader_pid))
        .flatten();
    Some(ForegroundJob {
        process_group_id,
        processes: vec![ForegroundProcess {
            pid: leader_pid,
            name,
            argv,
            start_ticks,
        }],
    })
}

pub fn foreground_process_group_id(child_pid: Pid) -> Option<Pgid> {
    ProcStat::read(child_pid).ok()?.foreground_group
}

fn process_pgrp_comm_and_state(pid: Pid) -> Option<(Pgid, String, ProcState, u64)> {
    live_process_fields(ProcStat::read(pid).ok()?)
}

// Filter observations after traversal so a dead leader's children stay reachable.
fn live_process_fields(stat: ProcStat) -> Option<(Pgid, String, ProcState, u64)> {
    if stat.state.is_finished() {
        return None;
    }
    Some((stat.process_group, stat.comm, stat.state, stat.start_ticks))
}

/// The argv of `pid`, or `None` when it is empty, unreadable or longer than
/// `PROCESS_CMDLINE_BYTE_LIMIT`. One byte past the limit is read so an
/// oversized argv is refused instead of identified from a truncated prefix.
/// The read grows a heap buffer only as far as the argv actually goes: this
/// runs per foreground process per detector probe, and a typical argv is far
/// below the limit.
fn process_argv(pid: Pid) -> Option<Vec<String>> {
    parse_process_argv(&cmdline_bytes(pid)?)
}

fn cmdline_bytes(pid: Pid) -> Option<Vec<u8>> {
    let file = std::fs::File::open(format!("/proc/{pid}/cmdline")).ok()?;
    let read_limit = u64::try_from(PROCESS_CMDLINE_BYTE_LIMIT)
        .ok()?
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(read_limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn parse_process_argv(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() > PROCESS_CMDLINE_BYTE_LIMIT || bytes.iter().all(|&byte| byte == 0) {
        return None;
    }
    // Only the last NUL terminates the record. Empty arguments occupy slots.
    let parts = bytes
        .strip_suffix(&[0])
        .unwrap_or(bytes)
        .split(|&b| b == 0)
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect();
    Some(parts)
}

/// Get the current working directory of a process.
/// Uses the `/proc/<pid>/cwd` symlink. An unlinked cwd is unavailable.
pub fn process_cwd(pid: Pid) -> Option<PathBuf> {
    let link = format!("/proc/{pid}/cwd");
    cwd_from_link(Path::new(&link))
}

fn cwd_from_link(link: &Path) -> Option<PathBuf> {
    let path = std::fs::read_link(link).ok()?;
    if strip_proc_deleted_suffix(&path).is_some() {
        // A literal suffix is legal. A namesake of an unlinked cwd cannot
        // identify it, so compare both directory identities before accepting.
        use std::os::unix::fs::MetadataExt;
        let cwd = std::fs::metadata(link).ok()?;
        let named = std::fs::metadata(&path).ok()?;
        if (cwd.dev(), cwd.ino()) != (named.dev(), named.ino()) {
            return None;
        }
    }
    Some(path)
}

#[cfg(test)]
fn process_pgrp_comm_and_state_from_stat(stat: &str) -> Option<(Pgid, String, ProcState, u64)> {
    live_process_fields(ProcStat::parse(stat)?)
}

/// The production traversal driven by numeric test fixtures.
#[cfg(test)]
fn foreground_process_group_members_with(
    child_pid: u32,
    process_group_id: u32,
    mut task_ids: impl FnMut(u32, &mut ForegroundScanBudget) -> Vec<u32>,
    mut task_children: impl FnMut(u32, u32, &mut ForegroundScanBudget) -> Vec<u32>,
    mut live_member: impl FnMut(u32, u32) -> Option<ProcGroupMember>,
) -> Option<Vec<ProcGroupMember>> {
    foreground_process_group_members_from(
        Pid::new(child_pid)?,
        Pgid::new(process_group_id)?,
        |pid, budget| {
            task_ids(pid.get(), budget)
                .into_iter()
                .filter_map(Pid::new)
                .collect()
        },
        |pid, tid, budget| {
            task_children(pid.get(), tid.get(), budget)
                .into_iter()
                .filter_map(Pid::new)
                .collect()
        },
        |group, pid| live_member(group.get(), pid.get()),
        &mut false,
    )
}

#[cfg(test)]
#[path = "proc_tree_tests.rs"]
mod tests;
