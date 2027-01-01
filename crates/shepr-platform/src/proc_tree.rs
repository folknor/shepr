//! Bounded `/proc` traversal of a pane's foreground process group and the
//! per-process facts (comm, state, argv, cwd) agent recognition reads.

pub mod lines;

use crate::{Pgid, Pid, ProcStat, ProcState, ProcessInstance};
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
    pub instance: ProcessInstance,
    pub name: String,
    pub argv: Result<Vec<String>, ArgvError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgvError {
    Unavailable,
    /// The arguments before the first one that is not UTF-8. They are exact,
    /// so they can still name a script or an ordinary program.
    NonUtf8(Vec<String>),
    /// Only NUL-terminated arguments entirely inside the read budget.
    Oversized(Vec<String>),
}

/// The current facts of one process (comm, state-gated argv and start time),
/// read fresh: for re-recognizing a process selected earlier. `None` when it
/// is gone or unreadable.
pub fn process_facts(pid: Pid) -> Option<ForegroundProcess> {
    let (group, member) = live_process_fields(ProcStat::read(pid).ok()?)?;
    member.facts(group)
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
    instance: ProcessInstance,
    comm: String,
    state: ProcState,
}

impl ProcGroupMember {
    // Unlike process_lines, flat snapshots have no later validation pass.
    // Reject the whole member if argv might have come from another occupant.
    fn facts(self, group: Pgid) -> Option<ForegroundProcess> {
        self.facts_from(group, process_argv, |pid| ProcStat::read(pid).ok())
    }

    fn facts_from(
        self,
        group: Pgid,
        read_argv: impl FnOnce(Pid) -> Result<Vec<String>, ArgvError>,
        reread: impl FnOnce(Pid) -> Option<ProcStat>,
    ) -> Option<ForegroundProcess> {
        let pid = self.instance.pid;
        // cmdline can block in access_remote_vm for an uninterruptible task.
        let argv = if self.state.allows_remote_memory_read() {
            read_argv(pid)
        } else {
            Err(ArgvError::Unavailable)
        };
        let after = reread(pid)?;
        if after.state.is_finished()
            || after.start_ticks != self.instance.start_ticks
            || after.process_group != group
            || after.comm != self.comm
        {
            return None;
        }
        Some(ForegroundProcess {
            instance: self.instance,
            name: self.comm,
            argv,
        })
    }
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
        foreground_job_from_members(group, members, &mut partial)
    });
    ForegroundScan { job, partial }
}

fn foreground_job_from_members(
    process_group_id: Pgid,
    members: Vec<ProcGroupMember>,
    partial: &mut bool,
) -> Option<ForegroundJob> {
    let processes = members
        .into_iter()
        .filter_map(|member| {
            let facts = member.facts(process_group_id);
            *partial |= facts.is_none();
            facts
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
    members.sort_unstable_by_key(|member| member.instance.pid);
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
    let (group, member) = live_process_fields(ProcStat::read(pid).ok()?)?;
    (group == process_group_id).then_some(member)
}

/// Input actions run on the server loop. Read only bounded kernel stat
/// records. Even a state check before cmdline cannot prevent a wait on
/// remote memory. Never substitute a sibling for a missing leader.
pub fn foreground_leader_comm(child: Pid) -> Option<String> {
    foreground_leader_comm_from(child, |pid| ProcStat::read(pid).ok())
}

fn foreground_leader_comm_from(
    child: Pid,
    mut stat: impl FnMut(Pid) -> Option<ProcStat>,
) -> Option<String> {
    let before = stat(child)?;
    let group = before.foreground_group?;
    let (actual, leader) = live_process_fields(stat(group.leader_pid())?)?;
    if actual != group {
        return None;
    }
    let after = stat(child)?;
    if after.state.is_finished()
        || after.start_ticks != before.start_ticks
        || after.foreground_group != Some(group)
    {
        return None;
    }
    // Keep the same incarnation, group and comm checks as a full probe.
    let facts = leader.facts_from(group, |_| Err(ArgvError::Unavailable), stat)?;
    Some(facts.name)
}

pub fn foreground_process_group_id(child_pid: Pid) -> Option<Pgid> {
    ProcStat::read(child_pid).ok()?.foreground_group
}

// Filter observations after traversal so a dead leader's children stay reachable.
fn live_process_fields(stat: ProcStat) -> Option<(Pgid, ProcGroupMember)> {
    if stat.state.is_finished() {
        return None;
    }
    let member = ProcGroupMember {
        instance: ProcessInstance {
            pid: stat.pid,
            start_ticks: stat.start_ticks,
        },
        comm: stat.comm,
        state: stat.state,
    };
    Some((stat.process_group, member))
}

/// One byte past the cap distinguishes an exact fit from a prefix.
fn process_argv(pid: Pid) -> Result<Vec<String>, ArgvError> {
    parse_process_argv(&cmdline_bytes(pid).ok_or(ArgvError::Unavailable)?)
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

fn parse_process_argv(bytes: &[u8]) -> Result<Vec<String>, ArgvError> {
    let oversized = bytes.len() > PROCESS_CMDLINE_BYTE_LIMIT;
    let record = if oversized {
        let prefix = &bytes[..PROCESS_CMDLINE_BYTE_LIMIT];
        let end = prefix.iter().rposition(|&b| b == 0);
        end.map_or(&prefix[..0], |i| &prefix[..=i])
    } else {
        if bytes.iter().all(|&byte| byte == 0) {
            return Err(ArgvError::Unavailable);
        }
        bytes
    };

    // Lossy conversion could send realpath to a different file. Keep every
    // empty argument in place and never use a token after invalid bytes.
    let mut parts = Vec::new();
    if !record.is_empty() {
        for part in record
            .strip_suffix(&[0])
            .unwrap_or(record)
            .split(|&b| b == 0)
        {
            match std::str::from_utf8(part) {
                Ok(text) => parts.push(text.to_owned()),
                Err(_) if oversized => break,
                Err(_) => return Err(ArgvError::NonUtf8(parts)),
            }
        }
    }
    if oversized {
        Err(ArgvError::Oversized(parts))
    } else {
        Ok(parts)
    }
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
