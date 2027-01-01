use super::*;
use shepr_platform::{Pgid, process_lines::Member};

fn pid(n: u32) -> Pid {
    Pid::new(n).expect("pid")
}

fn instance(n: u32) -> ProcessInstance {
    ProcessInstance {
        pid: pid(n),
        start_ticks: u64::from(n),
    }
}

fn agent(n: u32, agent: Agent) -> AgentProcess {
    AgentProcess {
        process: instance(n),
        agent,
    }
}

// pid, parent, process group, comm. Zero parent is outside the pane.
fn evidence(group: u32, rows: &[(u32, u32, u32, &str)]) -> Evidence {
    let members = rows
        .iter()
        .map(|&(n, parent, group, name)| {
            let process = ForegroundProcess {
                instance: instance(n),
                name: name.into(),
                argv: (name != "?")
                    .then(|| vec![name.into()])
                    .ok_or(ArgvError::Unavailable),
            };
            (
                pid(n),
                Ok(Member {
                    process: instance(n),
                    parent: Pid::new(parent),
                    group: Pgid::led_by(pid(group)),
                    value: recognize(process),
                }),
            )
        })
        .collect();
    Evidence {
        lines: ProcessLines {
            root: pid(1),
            foreground: Pgid::new(group),
            partial: false,
            members,
        },
        held: None,
        peer: None,
    }
}

fn winner(e: &Evidence) -> AgentProcess {
    let Owner::Agent(c) = e.resolve().owner else {
        panic!("expected owner: {:?}", e.resolve())
    };
    c.identity
}

#[test]
fn mixed_nesting_crosses_groups_and_wrappers_without_a_launcher_exception() {
    let mut e = evidence(
        6,
        &[
            (1, 0, 1, "bash"),
            (2, 1, 2, "claude"),
            (3, 2, 3, "codex"),
            (4, 3, 3, "helper"),
            (5, 4, 5, "gemini"),
            (6, 5, 6, "claude"),
            (7, 6, 6, "python3"),
            (8, 2, 2, "python3"),
        ],
    );
    let outer = agent(2, Agent::Claude);
    for peer in [3, 4, 5, 6, 7] {
        e.peer = Some(instance(peer));
        assert_eq!(winner(&e), outer);
        assert_eq!(e.resolve().peer, Some(Peer::Nested));
    }
    e.peer = Some(instance(8));
    assert_eq!(e.resolve().peer, Some(Peer::Sole(outer)));
    e.lines.partial = true;
    assert_eq!(winner(&e), outer);
}

#[test]
fn sibling_peer_is_attributable_independently_of_foreground() {
    let mut e = evidence(
        3,
        &[
            (1, 0, 1, "bash"),
            (2, 1, 2, "claude"),
            (3, 1, 3, "claude"),
            (4, 2, 2, "python3"),
        ],
    );
    e.held = Some(agent(2, Agent::Claude));
    e.peer = Some(instance(4));
    assert_eq!(winner(&e), agent(3, Agent::Claude));
    assert_eq!(e.resolve().peer, Some(Peer::Sole(agent(2, Agent::Claude))));
    e.lines.foreground = Pgid::new(1);
    assert_eq!(winner(&e), agent(2, Agent::Claude));
    e.peer = Some(instance(1));
    assert_eq!(e.resolve().peer, Some(Peer::NoAgent));
}

#[test]
fn held_mapping_precedes_leader_and_partial_scans_require_proof() {
    let mut e = evidence(
        3,
        &[
            (1, 0, 1, "bash"),
            (2, 1, 2, "claude"),
            (3, 1, 3, "codex"),
            (4, 2, 3, "gemini"),
        ],
    );
    assert_eq!(winner(&e), agent(3, Agent::Codex));
    e.held = Some(agent(2, Agent::Claude));
    e.lines.partial = true;
    assert_eq!(winner(&e), agent(2, Agent::Claude));
    assert_eq!(
        e.foreground_candidate().map(|c| c.identity),
        Some(winner(&e))
    );
    e.lines.members.remove(&pid(3));
    e.held = None;
    assert_eq!(e.resolve().owner, Owner::Undecided);
    assert_eq!(e.foreground_candidate(), None);
    e.lines.partial = false;
    assert_eq!(winner(&e), agent(2, Agent::Claude));
}

#[test]
fn ranking_uses_outer_provenance_then_pid() {
    let mut e = evidence(
        9,
        &[(1, 0, 1, "bash"), (2, 1, 9, "claude"), (3, 1, 9, "codex")],
    );
    assert_eq!(winner(&e), agent(2, Agent::Claude));
    let member = e
        .lines
        .members
        .get_mut(&pid(2))
        .expect("member")
        .as_mut()
        .expect("live");
    let Recognition::Agent(c) = &mut member.value else {
        panic!("agent")
    };
    c.priority = ProcessPriority::NormalizedAlias;
    assert_eq!(winner(&e), agent(3, Agent::Codex));
}

#[test]
fn unknown_above_an_agent_blocks_selection_and_below_blocks_only_the_report() {
    for (a, b) in [("?", "claude"), ("claude", "?")] {
        let mut e = evidence(
            4,
            &[
                (1, 0, 1, "bash"),
                (2, 1, 2, a),
                (3, 2, 3, b),
                (4, 3, 4, "codex"),
            ],
        );
        e.peer = Some(instance(3));
        assert_eq!(e.resolve().peer, Some(Peer::Undecided));
        if a == "?" {
            assert_eq!(e.resolve().owner, Owner::Undecided);
        } else {
            assert_eq!(winner(&e), agent(2, Agent::Claude));
        }
    }
}

#[test]
fn exec_reuse_and_reparenting_do_not_confirm_a_held_agent() {
    for (name, parent, expected) in [
        ("bash", 1, Held::Unrecognised),
        ("codex", 1, Held::Superseded),
        ("claude", 0, Held::Outside),
        ("bash", 0, Held::Outside),
        ("claude", 9, Held::Undecided),
    ] {
        let mut e = evidence(1, &[(1, 0, 1, "bash"), (2, parent, 2, name)]);
        e.held = Some(agent(2, Agent::Claude));
        e.peer = Some(instance(2));
        assert_eq!(e.resolve().held, Some(expected));
        if parent == 0 {
            assert_eq!(e.resolve().peer, Some(Peer::Outside));
        }
        assert!(!matches!(e.resolve().owner, Owner::Agent(_)));
    }
    let mut e = evidence(1, &[(1, 0, 1, "bash")]);
    e.held = Some(agent(1, Agent::Claude));
    assert_eq!(e.resolve().held, Some(Held::Unrecognised));
    assert_eq!(e.resolve().owner, Owner::NoAgent);
    let reused = ProcessInstance {
        pid: pid(1),
        start_ticks: 0,
    };
    e.held = Some(AgentProcess {
        process: reused,
        agent: Agent::Claude,
    });
    e.peer = Some(reused);
    assert_eq!(e.resolve().held, Some(Held::Gone));
    assert_eq!(e.resolve().peer, Some(Peer::Gone));
}

#[test]
fn oversized_inline_payloads_need_complete_execution_flags() {
    for (name, prefix) in [
        ("python3", vec!["/usr/bin/python3", "-I", "-c"]),
        ("bash", vec!["sh", "-lc"]),
    ] {
        let process = |args| ForegroundProcess {
            instance: instance(1),
            name: name.into(),
            argv: Err(ArgvError::Oversized(args)),
        };
        let args = prefix.into_iter().map(String::from).collect::<Vec<_>>();
        assert!(matches!(
            recognize(process(args[..1].to_vec())),
            Recognition::Unknown(ArgvError::Oversized(_))
        ));
        assert_eq!(recognize(process(args)), Recognition::Other);
    }
}

#[test]
fn oversized_wrapper_can_prove_a_script_but_not_letta_interactivity() {
    let wrapper = |script: &str| ForegroundProcess {
        instance: instance(1),
        name: "node".into(),
        argv: Err(ArgvError::Oversized(vec!["node".into(), script.into()])),
    };
    let process = wrapper("/bin/claude");
    let Recognition::Agent(candidate) = recognize(process.clone()) else {
        panic!("whole script operand should identify the wrapper");
    };
    assert_eq!(candidate.identity.agent, Agent::Claude);
    assert_eq!(candidate.facts, process);
    assert!(matches!(
        recognize(wrapper("/bin/letta")),
        Recognition::Unknown(ArgvError::Oversized(_))
    ));
}

#[test]
fn an_unreadable_argument_leaves_the_ones_before_it_usable() {
    let process = |name: &str, args: &[&str]| ForegroundProcess {
        instance: instance(1),
        name: name.into(),
        argv: Err(ArgvError::NonUtf8(
            args.iter().map(|arg| (*arg).to_owned()).collect(),
        )),
    };
    for (name, args) in [
        ("vim", &["vim"][..]),
        ("node", &["node", "server.js"]),
        ("python3", &["python3", "-c"]),
    ] {
        assert_eq!(recognize(process(name, args)), Recognition::Other, "{name}");
    }
    let Recognition::Agent(candidate) = recognize(process("node", &["node", "/bin/claude"])) else {
        panic!("the script comes before the unreadable argument");
    };
    assert_eq!(candidate.identity.agent, Agent::Claude);
    for (name, args) in [
        ("node", &["node"][..]),
        ("ordinary", &[]),
        ("bash", &["bash"]),
        ("node", &["node", "/bin/letta"]),
    ] {
        assert!(
            matches!(
                recognize(process(name, args)),
                Recognition::Unknown(ArgvError::NonUtf8(_))
            ),
            "{name} {args:?}"
        );
    }
}

#[test]
fn the_leader_shortcut_requires_a_decisive_outer_agent() {
    let mut e = evidence(
        3,
        &[
            (1, 0, 1, "bash"),
            (2, 1, 2, "claude"),
            (3, 2, 3, "codex"),
            (4, 1, 4, "pi"),
        ],
    );
    e.lines.partial = true;
    assert!(e.leader_decides());
    e.held = Some(agent(2, Agent::Claude));
    assert!(e.leader_decides());
    e.held = Some(agent(4, Agent::Pi));
    assert!(!e.leader_decides());
    e.lines.members.remove(&pid(2));
    assert!(!e.leader_decides());
    e.held = None;
    assert!(!e.leader_decides());
}

#[test]
fn usage_gets_the_outer_agents_exact_facts_only_while_foreground() {
    let mut e = evidence(
        3,
        &[(1, 0, 1, "bash"), (2, 1, 2, "claude"), (3, 2, 3, "claude")],
    );
    let selected = e.foreground_candidate().expect("outer owner");
    assert_eq!(selected.identity, winner(&e));
    assert_eq!(selected.facts.instance, instance(2));
    assert_eq!(selected.facts.argv, Ok(vec!["claude".to_owned()]));

    e.held = Some(selected.identity);
    e.lines.foreground = Pgid::new(1);
    assert_eq!(winner(&e), agent(2, Agent::Claude));
    assert_eq!(e.foreground_candidate(), None);
}
