//! One bounded observation of the foreground and selected process lines.
//! Parent links come from stat, never from the discovery walk (which can
//! start at a group leader and miss ancestors in other groups).

use super::{
    FOREGROUND_TREE_SCAN_LIMIT, ForegroundProcess, PROCESS_CMDLINE_BYTE_LIMIT, cmdline_bytes,
    parse_process_argv, process_task_children, process_task_ids, process_tree_pids,
};
use crate::{Pgid, Pid, ProcStat, ProcessInstance};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    Gone,
    Unknown,
}

#[derive(Debug)]
pub struct Member<T> {
    pub process: ProcessInstance,
    pub parent: Option<Pid>,
    pub group: Pgid,
    pub value: T,
}

#[derive(Debug)]
pub struct ProcessLines<T> {
    pub root: Pid,
    pub foreground: Option<Pgid>,
    pub partial: bool,
    pub members: HashMap<Pid, Result<Member<T>, Missing>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LineError {
    Outside,
    Unknown,
}

impl<T> ProcessLines<T> {
    /// Leaf first, including both endpoints. Never return a useful-looking
    /// prefix of a broken line, even for a cycle in a torn observation.
    pub fn line(&self, mut pid: Pid) -> Result<Vec<&Member<T>>, LineError> {
        let mut line = Vec::new();
        while line.len() < self.members.len() {
            let member = self
                .members
                .get(&pid)
                .and_then(|m| m.as_ref().ok())
                .ok_or(LineError::Unknown)?;
            line.push(member);
            if pid == self.root {
                return Ok(line);
            }
            pid = member.parent.ok_or(LineError::Outside)?;
        }
        Err(LineError::Unknown)
    }
}

fn read(pid: Pid) -> Result<ProcStat, Missing> {
    match ProcStat::read(pid) {
        Ok(stat) if !stat.state.is_finished() => Ok(stat),
        Ok(_) => Err(Missing::Gone),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                || e.raw_os_error() == Some(libc::ESRCH) =>
        {
            Err(Missing::Gone)
        }
        Err(_) => Err(Missing::Unknown),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    Leader,
    Tree,
}

/// Blocking. The classifier sees complete argv or None. For oversized input
/// it also gets the complete leading arguments separately, so it can prove
/// an inline invocation without mistaking a cut token for a script name.
pub fn collect<T>(
    discovery: Discovery,
    root: Pid,
    held: Option<Pid>,
    peer: Option<Pid>,
    mut classify: impl FnMut(ForegroundProcess, &[String]) -> T,
) -> ProcessLines<T> {
    collect_from(
        root,
        held,
        peer,
        read,
        |leader, partial| {
            if discovery == Discovery::Leader {
                *partial = true;
                return leader.into_iter().collect();
            }
            process_tree_pids(
                leader.into_iter().chain([root]),
                process_task_ids,
                process_task_children,
                partial,
            )
        },
        |stat| {
            let bytes = stat
                .state
                .allows_remote_memory_read()
                .then(|| cmdline_bytes(stat.pid))
                .flatten();
            let (argv, prefix) = arguments(bytes.as_deref());
            let process = ForegroundProcess {
                instance: ProcessInstance {
                    pid: stat.pid,
                    start_ticks: stat.start_ticks,
                },
                name: stat.comm.clone(),
                argv,
            };
            classify(process, &prefix)
        },
    )
}

fn collect_from<T>(
    root: Pid,
    held: Option<Pid>,
    peer: Option<Pid>,
    mut read: impl FnMut(Pid) -> Result<ProcStat, Missing>,
    discover: impl FnOnce(Option<Pid>, &mut bool) -> Vec<Pid>,
    mut classify: impl FnMut(&ProcStat) -> T,
) -> ProcessLines<T> {
    let shell = read(root);
    let mut foreground = shell.as_ref().ok().and_then(|s| s.foreground_group);
    let mut stats = HashMap::from([(root, shell)]);
    let mut partial = matches!(stats.get(&root), Some(Err(_)));
    let mut leaves = vec![root];
    leaves.extend(held);
    leaves.extend(peer);
    if let Some(group) = foreground {
        let leader = group.leader_pid();
        // A reaped pipeline leader has no subtree to enumerate. Starting
        // there anyway would mark every scan of the remaining job partial.
        let leader_stat = stats.entry(leader).or_insert_with(|| read(leader));
        let discovered = discover(leader_stat.as_ref().ok().map(|_| leader), &mut partial);
        for pid in discovered {
            match stats.entry(pid).or_insert_with(|| read(pid)) {
                Ok(stat) if stat.process_group == group => leaves.push(pid),
                Err(Missing::Unknown) => partial = true,
                _ => {}
            }
        }
        partial |= matches!(stats.get(&leader), Some(Err(Missing::Unknown)));
    }

    let mut members = HashMap::new();
    for leaf in leaves {
        let mut next = Some(leaf);
        while let Some(pid) = next {
            if members.contains_key(&pid) {
                break;
            }
            // Allow one additional tree's worth of parents beyond discovery.
            if members.len() >= 2 * FOREGROUND_TREE_SCAN_LIMIT {
                partial = true;
                break;
            }
            next = None;
            let member = stats
                .entry(pid)
                .or_insert_with(|| read(pid))
                .as_ref()
                .map_err(|e| *e)
                .map(|stat| {
                    if pid != root {
                        next = stat.parent;
                    }
                    Member {
                        process: ProcessInstance {
                            pid,
                            start_ticks: stat.start_ticks,
                        },
                        parent: stat.parent,
                        group: stat.process_group,
                        value: classify(stat),
                    }
                });
            members.insert(pid, member);
        }
    }

    // Recognition can block on path resolution. Validate all observed links
    // afterwards, and the terminal's foreground last. This still cannot
    // distinguish an exec preserving comm, parent and group.
    for (&pid, member) in &mut members {
        if pid == root || member.is_err() {
            continue;
        }
        if let Some(Ok(before)) = stats.get(&pid)
            && let Err(reason) = recheck(before, read(pid))
        {
            *member = Err(reason);
            partial |= reason == Missing::Unknown;
        }
    }
    if let Some(Ok(before)) = stats.get(&root) {
        match recheck(before, read(root)) {
            Ok(after) if after.foreground_group == foreground => {}
            Ok(_) => {
                foreground = None;
                partial = true;
            }
            Err(reason) => {
                foreground = None;
                members.insert(root, Err(reason));
                partial = true;
            }
        }
    }
    ProcessLines {
        root,
        foreground,
        partial,
        members,
    }
}

fn recheck(before: &ProcStat, after: Result<ProcStat, Missing>) -> Result<ProcStat, Missing> {
    let after = after?;
    if before.start_ticks != after.start_ticks
        || before.parent != after.parent
        || before.comm != after.comm
        || before.process_group != after.process_group
    {
        return Err(Missing::Unknown);
    }
    Ok(after)
}

fn arguments(bytes: Option<&[u8]>) -> (Option<Vec<String>>, Vec<String>) {
    let Some(bytes) = bytes else {
        return (None, Vec::new());
    };
    if bytes.len() <= PROCESS_CMDLINE_BYTE_LIMIT {
        return (parse_process_argv(bytes), Vec::new());
    }
    let prefix = &bytes[..PROCESS_CMDLINE_BYTE_LIMIT];
    let complete = prefix
        .iter()
        .rposition(|&b| b == 0)
        .and_then(|end| parse_process_argv(&prefix[..=end]));
    (None, complete.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_argv_keeps_only_whole_arguments() {
        let mut bytes = b"python3\0-I\0-c\0payload".to_vec();
        bytes.resize(PROCESS_CMDLINE_BYTE_LIMIT + 1, b'x');
        let (argv, prefix) = arguments(Some(&bytes));
        assert!(argv.is_none());
        assert_eq!(prefix, ["python3", "-I", "-c"]);
    }

    #[test]
    fn reaped_leader_leaves_a_complete_pipeline_and_shared_lines() {
        let root = Pid::new(10).expect("root");
        let sibling = Pid::new(12).expect("pipeline member");
        let peer = Pid::new(13).expect("peer in new session");
        let mut classified = Vec::new();
        let lines = collect_from(
            root,
            Some(sibling),
            Some(peer),
            |pid| {
                let record = match pid.get() {
                    10 => "10 (shell) S 1 10 10 34816 11",
                    11 => return Err(Missing::Gone),
                    12 => "12 (agent) S 10 11 10 34816 11",
                    13 => "13 (hook) S 12 13 13 0 -1",
                    _ => panic!("unexpected pid"),
                };
                Ok(
                    ProcStat::parse(&format!("{record} 0 0 0 0 0 0 0 0 0 0 0 0 0 99 0"))
                        .expect("stat"),
                )
            },
            |leader, _| {
                assert_eq!(leader, None);
                vec![root, sibling]
            },
            |stat| classified.push(stat.pid),
        );
        assert!(!lines.partial);
        assert_eq!(classified, [root, sibling, peer]);
        let path = lines.line(peer).expect("complete");
        assert_eq!(
            path.iter().map(|m| m.process.pid).collect::<Vec<_>>(),
            [peer, sibling, root]
        );
    }

    #[test]
    fn terminal_handover_preserves_an_independent_outside_line() {
        let root = Pid::new(10).expect("root");
        let peer = Pid::new(12).expect("peer");
        let mut first = true;
        let lines = collect_from(
            root,
            None,
            Some(peer),
            |pid| {
                let record = match pid.get() {
                    10 if std::mem::take(&mut first) => "10 (shell) S 1 10 10 34816 10",
                    10 => "10 (shell) S 1 10 10 34816 11",
                    12 => "12 (hook) S 1 12 12 0 -1",
                    1 => "1 (init) S 0 1 1 0 -1",
                    _ => panic!("unexpected pid"),
                };
                Ok(
                    ProcStat::parse(&format!("{record} 0 0 0 0 0 0 0 0 0 0 0 0 0 99 0"))
                        .expect("stat"),
                )
            },
            |_, _| vec![root],
            |_| (),
        );
        assert!(lines.partial);
        assert_eq!(lines.foreground, None);
        assert_eq!(lines.line(peer).expect_err("orphan"), LineError::Outside);
    }

    #[test]
    fn broken_links_and_cycles_never_supply_a_prefix() {
        let root = Pid::new(1).expect("root");
        let pid = Pid::new(2).expect("child");
        for (parent, expected) in [
            (Some(root), LineError::Unknown),
            (Some(pid), LineError::Unknown),
            (None, LineError::Outside),
        ] {
            let child = Member {
                process: ProcessInstance {
                    pid,
                    start_ticks: 1,
                },
                group: Pgid::led_by(pid),
                parent,
                value: (),
            };
            let lines = ProcessLines {
                root,
                foreground: None,
                partial: false,
                members: HashMap::from([(pid, Ok(child))]),
            };
            assert_eq!(lines.line(pid).expect_err("incomplete"), expected);
        }
    }

    #[test]
    fn recheck_rejects_reuse_exec_reparenting_and_group_change() {
        let before = ProcStat::parse("2 (cmd) S 1 2 1 34816 2 0 0 0 0 0 0 0 0 0 0 0 0 0 99 0")
            .expect("stat");
        for after in [
            ProcStat {
                start_ticks: 100,
                ..before.clone()
            },
            ProcStat {
                comm: "other".into(),
                ..before.clone()
            },
            ProcStat {
                parent: None,
                ..before.clone()
            },
            ProcStat {
                process_group: Pgid::new(1).expect("group"),
                ..before.clone()
            },
        ] {
            assert_eq!(recheck(&before, Ok(after)), Err(Missing::Unknown));
        }
        assert_eq!(recheck(&before, Err(Missing::Gone)), Err(Missing::Gone));
    }
}
