// ---------------------------------------------------------------------------
// Foreground job detection
// ---------------------------------------------------------------------------

use super::*;
use std::{cell::RefCell, collections::HashMap};

fn process_id(value: u32) -> Pid {
    Pid::new(value).expect("test process id")
}

fn instance(value: u32) -> ProcessInstance {
    ProcessInstance {
        pid: process_id(value),
        start_ticks: 0,
    }
}

fn process_group_id(value: u32) -> Pgid {
    Pgid::new(value).expect("test process group")
}

#[test]
fn foreground_members_follow_the_pane_tree_and_filter_by_process_group() {
    let tasks = HashMap::from([
        (100, vec![100, 101]),
        (200, vec![200]),
        (201, vec![201]),
        (210, vec![210]),
        (220, vec![220]),
        (221, vec![221]),
        (300, vec![300]),
    ]);
    let children = HashMap::from([
        ((100, 100), vec![200, 201, 300]),
        ((100, 101), vec![210]),
        ((200, 200), vec![220]),
        ((220, 220), vec![221]),
    ]);
    let processes = HashMap::from([
        (100, (100, "shell")),
        (200, (200, "leader")),
        (201, (200, "pipeline")),
        (210, (200, "thread-child")),
        (220, (220, "intermediate")),
        (221, (200, "nested-agent")),
        (300, (300, "background")),
        (9999, (200, "unrelated-host-process")),
    ]);
    let task_reads = RefCell::new(Vec::new());
    let child_reads = RefCell::new(Vec::new());
    let member_reads = RefCell::new(Vec::new());

    let members = foreground_process_group_members_with(
        100,
        200,
        |pid, _budget| {
            task_reads.borrow_mut().push(pid);
            tasks.get(&pid).cloned().unwrap_or_default()
        },
        |pid, tid, _budget| {
            child_reads.borrow_mut().push((pid, tid));
            children.get(&(pid, tid)).cloned().unwrap_or_default()
        },
        |process_group_id, pid| {
            member_reads.borrow_mut().push(pid);
            let (pgrp, comm) = processes.get(&pid)?;
            (*pgrp == process_group_id).then(|| ProcGroupMember {
                instance: instance(pid),
                comm: (*comm).to_string(),
                state: ProcState::Sleeping,
            })
        },
    )
    .expect("test precondition");

    assert_eq!(
        members
            .into_iter()
            .map(|member| (member.instance.pid.get(), member.comm))
            .collect::<Vec<_>>(),
        vec![
            (200, "leader".to_string()),
            (201, "pipeline".to_string()),
            (210, "thread-child".to_string()),
            (221, "nested-agent".to_string()),
        ]
    );
    assert!(child_reads.borrow().contains(&(100, 101)));
    assert!(task_reads.borrow().contains(&220));
    assert!(!task_reads.borrow().contains(&9999));
    assert!(!member_reads.borrow().contains(&9999));
}

#[test]
fn foreground_tree_traversal_is_bounded_by_the_scan_limit() {
    // A pane shell whose descendant tree is far larger than the bound (long-lived
    // agents accumulating children or unreaped zombies) must not make foreground
    // detection read /proc/<pid>/stat for an unbounded number of processes, and
    // the foreground group's own subtree must win the limited scan budget.
    let child_count = FOREGROUND_TREE_SCAN_LIMIT + 200;
    let child_count = u32::try_from(child_count).expect("child count fits in u32");
    let shell_children: Vec<u32> = (10..10 + child_count).collect();
    // The leader's subtree: leader(2) -> agent(9000) -> agent-child(9001). Both
    // descendants sit behind the shell's backlog and must still be reached.
    let agent_pid = 9000u32;
    let agent_child_pid = 9001u32;
    let stat_reads = RefCell::new(Vec::new());

    let members = foreground_process_group_members_with(
        1,
        2,
        // Every pid has its own single task.
        |pid, _budget| vec![pid],
        |pid, _tid, _budget| match pid {
            // The shell exposes the whole huge unrelated child list.
            1 => shell_children.clone(),
            // The leader exposes its agent child, which exposes its own child.
            2 => vec![agent_pid],
            _ if pid == agent_pid => vec![agent_child_pid],
            _ => Vec::new(),
        },
        |process_group_id, pid| {
            // Every visited pid triggers a /proc/<pid>/stat read; count them.
            stat_reads.borrow_mut().push(pid);
            (process_group_id == 2).then(|| ProcGroupMember {
                instance: instance(pid),
                comm: format!("p{pid}"),
                state: ProcState::Sleeping,
            })
        },
    )
    .expect("test precondition");

    // Bounded: foreground detection inspects at most the scan limit processes,
    // regardless of how large the descendant tree has grown.
    assert!(
        stat_reads.borrow().len() <= FOREGROUND_TREE_SCAN_LIMIT,
        "foreground traversal read /proc/stat for {} processes, exceeding the {} bound",
        stat_reads.borrow().len(),
        FOREGROUND_TREE_SCAN_LIMIT
    );
    assert!(members.len() <= FOREGROUND_TREE_SCAN_LIMIT);
    // The foreground-group leader and its descendants are visited before the
    // shell's unrelated backlog, so the detected agent survives truncation.
    assert!(
        members.iter().any(|member| member.instance.pid.get() == 2),
        "group leader must survive truncation"
    );
    assert!(
        members
            .iter()
            .any(|member| member.instance.pid.get() == agent_child_pid),
        "leader descendants must be visited before unrelated shell descendants"
    );
}

#[test]
fn foreground_tree_traversal_shares_the_scan_limit_between_roots() {
    // A foreground-group leader with more descendants than the scan limit must not
    // starve the pane shell's own foreground-group children, such as pipeline
    // members that live under the shell rather than under the leader.
    let leader_children: Vec<u32> =
        (100..100 + u32::try_from(FOREGROUND_TREE_SCAN_LIMIT).expect("limit fits") + 200).collect();
    let pipeline_pid = 9000u32;
    let stat_reads = RefCell::new(Vec::new());

    let members = foreground_process_group_members_with(
        1,
        2,
        |pid, _budget| vec![pid],
        |pid, _tid, _budget| match pid {
            // The shell exposes a foreground-group pipeline child...
            1 => vec![pipeline_pid],
            // ...while the leader's own subtree already exceeds the bound.
            2 => leader_children.clone(),
            _ => Vec::new(),
        },
        |process_group_id, pid| {
            stat_reads.borrow_mut().push(pid);
            (process_group_id == 2).then(|| ProcGroupMember {
                instance: instance(pid),
                comm: format!("p{pid}"),
                state: ProcState::Sleeping,
            })
        },
    )
    .expect("test precondition");

    assert!(stat_reads.borrow().len() <= FOREGROUND_TREE_SCAN_LIMIT);
    assert!(
        members
            .iter()
            .any(|member| member.instance.pid.get() == pipeline_pid),
        "shell-side foreground members must survive an oversized leader subtree"
    );
}

#[test]
fn bounded_child_list_read_keeps_complete_tokens_at_eof() {
    let mut budget = ForegroundScanBudget::for_probe();
    let pids = read_bounded_pid_list(std::io::Cursor::new(b"10 20 30"), &mut budget);
    assert_eq!(pids, vec![process_id(10), process_id(20), process_id(30)]);
    assert!(budget.child_bytes < FOREGROUND_CHILD_BYTE_LIMIT);
}

#[test]
fn bounded_child_list_read_drops_a_token_cut_off_by_the_byte_budget() {
    let mut budget = ForegroundScanBudget::for_probe();
    // The byte budget ends inside the trailing pid, which must not parse as 3.
    budget.child_bytes = 8;
    let pids = read_bounded_pid_list(std::io::Cursor::new(b" 10 20 300"), &mut budget);
    assert_eq!(pids, vec![process_id(10), process_id(20)]);
    assert_eq!(budget.child_bytes, 0);
    assert!(budget.partial);
}

#[test]
fn bounded_child_list_read_stops_at_the_pid_budget() {
    let mut budget = ForegroundScanBudget::for_probe();
    budget.child_pids = 2;
    let pids = read_bounded_pid_list(std::io::Cursor::new(b"10 20 30 40"), &mut budget);
    assert_eq!(pids, vec![process_id(10), process_id(20)]);
    assert_eq!(budget.child_pids, 0);
}

#[test]
fn foreground_tree_traversal_reserves_enumeration_budget_per_root() {
    // The leader expansion spending its whole budget must not stop the shell root
    // from enumerating its own children.
    let leader_consumed = RefCell::new(false);
    let shell_saw_budget = RefCell::new(false);

    let members = foreground_process_group_members_with(
        1,
        2,
        |pid, budget| {
            if pid == 2 {
                *leader_consumed.borrow_mut() = true;
            } else if pid == 1 {
                *shell_saw_budget.borrow_mut() = budget.task_entries > 0;
            }
            budget.task_entries = 0;
            budget.child_bytes = 0;
            budget.child_pids = 0;
            vec![pid]
        },
        |_pid, _tid, _budget| Vec::new(),
        |_process_group_id, _pid| None,
    );

    assert!(*leader_consumed.borrow());
    assert!(
        *shell_saw_budget.borrow(),
        "shell root must keep its own budget after the leader spends its own"
    );
    assert!(members.is_none());
}

#[test]
fn foreground_members_degrade_to_the_direct_group_leader() {
    let members = foreground_process_group_members_with(
        100,
        200,
        |_, _budget| Vec::new(),
        |_, _, _budget| Vec::new(),
        |process_group_id, pid| {
            (pid == process_group_id).then(|| ProcGroupMember {
                instance: instance(pid),
                comm: "leader".to_string(),
                state: ProcState::Sleeping,
            })
        },
    )
    .expect("test precondition");

    assert_eq!(
        members,
        vec![ProcGroupMember {
            instance: instance(200),
            comm: "leader".to_string(),
            state: ProcState::Sleeping,
        }]
    );
}

#[test]
fn foreground_members_observe_new_children_without_a_snapshot_cache() {
    let children = RefCell::new(HashMap::from([((100, 100), vec![200])]));
    let discover = || {
        foreground_process_group_members_with(
            100,
            200,
            |pid, _budget| vec![pid],
            |pid, tid, _budget| {
                children
                    .borrow()
                    .get(&(pid, tid))
                    .cloned()
                    .unwrap_or_default()
            },
            |process_group_id, pid| {
                [200, 201]
                    .contains(&pid)
                    .then(|| ProcGroupMember {
                        instance: instance(pid),
                        comm: format!("member-{pid}"),
                        state: ProcState::Sleeping,
                    })
                    .filter(|_| process_group_id == 200)
            },
        )
        .expect("test precondition")
        .into_iter()
        .map(|member| member.instance.pid.get())
        .collect::<Vec<_>>()
    };

    assert_eq!(discover(), vec![200]);
    children.borrow_mut().insert((100, 100), vec![200, 201]);
    assert_eq!(discover(), vec![200, 201]);
}

#[test]
fn proc_stat_parsing_keeps_group_leader_inputs_live() {
    assert_eq!(
        ProcStat::parse("123 (name with ) paren) S 1 456 789 0 456 0 0 0 0 0 0 0 0 0 0 0 0 0 0")
            .and_then(live_process_fields),
        Some((
            process_group_id(456),
            ProcGroupMember {
                instance: instance(123),
                comm: "name with ) paren".into(),
                state: ProcState::Sleeping,
            }
        ))
    );
}

/// A stat record for `pid` in `state`, process group `pgrp`, session `session`,
/// naming `tpgid` as its terminal's foreground group.
fn stat_record(pid: u32, state: char, pgrp: u32, session: u32, tpgid: u32) -> ProcStat {
    ProcStat::parse(&format!(
        "{pid} (cmd) {state} 1 {pgrp} {session} 34816 {tpgid} 0 0 0 0 0 0 0 0 0 0 0 0 0 99 0"
    ))
    .expect("stat record")
}

#[test]
fn input_checks_only_the_live_leader_of_the_same_foreground_job() {
    let child = stat_record(100, 'S', 100, 100, 200);
    let mut leader = stat_record(200, 'S', 200, 100, 200);
    leader.comm = "node".into();
    let probe = |after_child, after_leader| {
        let mut reads = [child.clone(), leader.clone(), after_child, after_leader].into_iter();
        foreground_leader_comm_from(child.pid, |pid| {
            let record = reads.next().expect("bounded stat reads");
            assert_eq!(record.pid, pid);
            Some(record)
        })
    };
    assert_eq!(
        probe(child.clone(), leader.clone()).as_deref(),
        Some("node")
    );
    let shell_back = stat_record(100, 'S', 100, 100, 100);
    assert_eq!(probe(shell_back, leader.clone()), None);
    let mut replaced = leader.clone();
    replaced.start_ticks += 1;
    assert_eq!(probe(child.clone(), replaced), None);
    let mut changed = leader.clone();
    changed.comm = "codex".into();
    assert_eq!(probe(child.clone(), changed), None);
    let exited = stat_record(200, 'Z', 200, 100, 200);
    assert_eq!(probe(child.clone(), exited), None);
}

#[test]
fn finished_leader_and_members_leave_only_live_group_members() {
    let members = [(30, 'Z'), (31, 'S'), (32, 'X')]
        .into_iter()
        .filter_map(|(pid, state)| {
            live_process_fields(stat_record(pid, state, 30, 10, 30))?;
            Some(pid)
        })
        .collect::<Vec<_>>();
    assert_eq!(members, vec![31]);
}

#[test]
fn foreground_job_does_not_read_remote_memory_for_uninterruptible_members() {
    let before = stat_record(200, 'D', 200, 100, 200);
    let (group, member) = live_process_fields(before.clone()).expect("live");
    let process = member
        .facts_from(group, |_| panic!("must not read argv"), |_| Some(before))
        .expect("unchanged member");
    assert_eq!(process.argv, Err(ArgvError::Unavailable));
}

#[test]
fn flat_process_facts_reject_reuse_or_changed_comm_during_argv_read() {
    let before = stat_record(201, 'S', 200, 100, 200);
    let (group, member) = live_process_fields(before.clone()).expect("live");
    let read = |after| {
        member
            .clone()
            .facts_from(group, |_| Ok(vec!["codex".into()]), |_| Some(after))
    };
    assert_eq!(
        read(before.clone()).expect("stable").instance,
        member.instance
    );
    let mut reused = before.clone();
    reused.start_ticks += 1;
    assert_eq!(read(reused), None);
    let mut changed = before;
    changed.comm = "other".into();
    assert_eq!(read(changed), None);
}

#[test]
fn remote_memory_reads_reject_dead_and_uninterruptible_states() {
    for state in ['D', 'Z', 'X', 'x'] {
        assert!(
            !ProcState::from_code(state)
                .expect("known state")
                .allows_remote_memory_read()
        );
    }
    for state in ['R', 'S', 'I', 'T', 't'] {
        assert!(
            ProcState::from_code(state)
                .expect("known state")
                .allows_remote_memory_read()
        );
    }
}

#[test]
fn process_argv_refuses_empty_and_oversized_input() {
    assert_eq!(
        parse_process_argv(b"\0claude\0"),
        Ok(vec![String::new(), "claude".to_owned()])
    );
    for bytes in [b"sh\0-c\0\0codex\0".as_slice(), b"sh\0-c\0\0codex"] {
        assert_eq!(
            parse_process_argv(bytes),
            Ok(vec![
                "sh".into(),
                "-c".into(),
                String::new(),
                "codex".into()
            ])
        );
    }
    assert_eq!(
        parse_process_argv(b"node\0\0"),
        Ok(vec!["node".to_owned(), String::new()])
    );
    assert_eq!(parse_process_argv(&[]), Err(ArgvError::Unavailable));
    assert_eq!(parse_process_argv(&[0, 0]), Err(ArgvError::Unavailable));
    let oversized = vec![b'a'; PROCESS_CMDLINE_BYTE_LIMIT + 1];
    assert_eq!(
        parse_process_argv(&oversized),
        Err(ArgvError::Oversized(vec![]))
    );
    assert_eq!(
        parse_process_argv(&oversized[..PROCESS_CMDLINE_BYTE_LIMIT]),
        Ok(vec!["a".repeat(PROCESS_CMDLINE_BYTE_LIMIT)])
    );
}

#[test]
fn proc_stat_parsing_handles_spaces_in_comm() {
    // Verify our /proc/pid/stat parser correctly extracts fields
    // even when (comm) could contain spaces.
    let pid = std::process::id();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("test precondition");

    // Our parsing: find last ')' then split the rest
    let close_paren = stat.rfind(')').expect("should have closing paren");
    let rest = &stat[close_paren + 2..];
    let fields: Vec<&str> = rest.split_whitespace().collect();

    // We should have enough fields (at least 6 for tpgid)
    assert!(
        fields.len() >= 6,
        "not enough fields in stat: {}",
        fields.len()
    );

    // Field 0 should be a valid state char (S, R, D, etc.)
    let state = fields[0];
    assert!(
        ["S", "R", "D", "Z", "T", "t", "W", "X", "I"].contains(&state),
        "unexpected state: {state}"
    );

    // Field 5 (tpgid) should parse as i32 (can be -1 if no controlling terminal)
    let tpgid: i32 = fields[5].parse().expect("tpgid should be a number");
    // In CI/test environments without a terminal, tpgid is typically -1
    let _ = tpgid;
}

#[test]
fn process_argv_parses_nul_separated_arguments() {
    assert_eq!(
        parse_process_argv(b"codex\0--resume\0session\0"),
        Ok(vec!["codex".into(), "--resume".into(), "session".into()])
    );
}

#[test]
fn inaccessible_children_preserve_known_roots_and_mark_the_walk_partial() {
    struct Denied;
    impl std::io::Read for Denied {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::PermissionDenied.into())
        }
    }

    let root = process_id(100);
    let mut partial = false;
    let pids = process_tree_pids(
        [root],
        |pid, _| vec![pid],
        |_, _, budget| read_bounded_pid_list((&b"200 "[..]).chain(Denied), budget),
        &mut partial,
    );
    assert!(partial);
    assert_eq!(pids, [root, process_id(200)]);
}

#[test]
fn a_literal_deleted_suffix_needs_the_same_directory_identity() {
    use std::os::unix::ffi::OsStringExt;

    let scratch = shepr_test_support::ScratchDir::new("cwd-literal");
    let mut name = b"live".to_vec();
    name.extend_from_slice(PROC_DELETED_SUFFIX);
    let literal = scratch.path().join(std::ffi::OsString::from_vec(name));
    std::fs::create_dir(&literal).expect("literal cwd");
    let link = scratch.path().join("cwd");
    std::os::unix::fs::symlink(&literal, &link).expect("cwd link");
    assert_eq!(cwd_from_link(&link), Some(literal.clone()));

    let base = scratch.path().join("live");
    std::fs::create_dir(&base).expect("original cwd");
    let pinned = std::fs::File::open(&base).expect("pin cwd");
    std::fs::remove_dir(&base).expect("unlink cwd");
    use std::os::fd::AsRawFd;
    let fd = format!("/proc/self/fd/{}", pinned.as_raw_fd());
    assert_eq!(cwd_from_link(Path::new(&fd)), None);
}

#[test]
fn oversized_argv_keeps_only_whole_arguments() {
    let mut bytes = b"python3\0-I\0-c\0payload".to_vec();
    bytes.resize(PROCESS_CMDLINE_BYTE_LIMIT + 1, b'x');
    assert_eq!(
        parse_process_argv(&bytes),
        Err(ArgvError::Oversized(vec![
            "python3".into(),
            "-I".into(),
            "-c".into()
        ]))
    );
    assert_eq!(
        parse_process_argv(b"node\0bin/\xff\0"),
        Err(ArgvError::NonUtf8(vec!["node".into()]))
    );
}
