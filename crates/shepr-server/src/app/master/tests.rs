use super::*;
use serde_json::json;
use shepr_api::schema::master::Action;
use shepr_test_support::ScratchDir;

fn start() -> Action {
    Action::Start {
        machine: "desk".into(),
        project: "shepr".into(),
        text: "review".into(),
    }
}

fn service(dir: &ScratchDir) -> Service {
    let directory = dir.path().join("master");
    Service {
        ready: None,
        pending: HashMap::new(),
        orders: HashMap::new(),
        history: History::open(&directory).expect("open"),
        location: Arc::new(Location {
            directory,
            strict: false,
            socket: dir.path().join("socket"),
        }),
        drafts: HashMap::new(),
        jobs: FuturesUnordered::new(),
    }
}

#[test]
fn approval_is_revision_bound_and_an_interrupted_send_never_replays() {
    let dir = ScratchDir::new("master");
    let id = "thread".to_string();
    let mut first = service(&dir);
    first
        .history
        .record(&id, Event::Approval { action: start() })
        .expect("save approval");
    drop(first);
    let mut next = service(&dir);
    let decision = |revision| Command::Decide {
        id: id.clone(),
        revision,
        approve: true,
    };
    assert!(next.request(decision(0)).expect("response").is_err());
    assert!(
        next.request(Command::Say {
            id: id.clone(),
            revision: 1,
            text: "yes".into()
        })
        .expect("response")
        .is_err()
    );
    next.request(decision(1))
        .expect("response")
        .expect("approved");
    assert!(next.request(decision(1)).expect("response").is_err());
    assert_eq!(next.jobs.len(), 1);
    drop(next);
    let mut restored = service(&dir);
    assert!(restored.jobs.is_empty());
    let page = restored.history.page(&id, 1, String::new()).expect("read");
    assert!(matches!(
        page.events.as_slice(),
        [Event::Running { .. }, Event::Fault { .. }]
    ));
    assert_eq!(page.conversation.state, State::Idle);
    assert!(restored.request(decision(1)).expect("response").is_err());
}

fn report(output: serde_json::Value) -> Event {
    Event::Report {
        output,
        started: None,
    }
}

#[test]
fn remote_start_needs_a_current_quiet_preview_and_still_asks() {
    let proposal = Event::Approval { action: start() };
    let mut events = vec![
        Event::Owner {
            text: "start shepr desk review".into(),
        },
        report(json!({"machine":"desk","local":false,"workspaces":[]})),
    ];
    assert!(matches!(
        policy::check(proposal.clone(), &events, false, &mut None, false),
        Event::Running {
            action: Action::Project { .. }
        }
    ));
    events.push(report(
        json!({"machine":"desk","project":"shepr","outcome":"quiet"}),
    ));
    assert_eq!(
        policy::check(proposal.clone(), &events, false, &mut None, false),
        proposal
    );
    events.push(Event::Owner {
        text: "new order".into(),
    });
    assert!(matches!(
        policy::check(proposal, &events, false, &mut None, false),
        Event::Running {
            action: Action::List { .. }
        }
    ));
}

#[test]
fn wait_uses_only_returned_identity() {
    let pending = report(
        json!({"machine":"desk","pane_id":"w2:p1","outcome":"unknown","submission":"exact"}),
    );
    assert!(
        matches!(policy::wait(&start(), &pending), Some(Action::Wait { submission, .. }) if submission == "exact")
    );
    assert!(
        policy::wait(
            &start(),
            &report(json!({"machine":"desk","outcome":"unknown"}))
        )
        .is_none()
    );
}

#[test]
fn partial_list_failure_stops_automatic_calls() {
    let events = [report(
        json!({"machines":[{"outcome":"ok"},{"outcome":"failed"}]}),
    )];
    let repeat = Event::Running {
        action: Action::List { machine: None },
    };
    assert!(matches!(
        policy::check(repeat, &events, false, &mut None, false),
        Event::Fault { .. }
    ));
}

#[test]
fn only_a_direct_exact_low_risk_start_can_run() {
    for (order, strict, automatic) in [
        ("start shepr on desk, tell it review", false, true),
        ("start shepr on desk, tell it review", true, false),
        ("start shepr on desktop, tell it review", false, false),
        ("start shepr-x on desk, tell it review", false, false),
        ("start shepr on desk, tell it test", false, false),
        (
            "start shepr on desk, tell it review then deploy",
            false,
            false,
        ),
    ] {
        let events = [
            Event::Owner { text: order.into() },
            report(json!({"machine":"desk","local":true,"workspaces":[]})),
        ];
        let decision = policy::check(
            Event::Running { action: start() },
            &events,
            strict,
            &mut None,
            false,
        );
        assert_eq!(
            matches!(decision, Event::Running { .. }),
            automatic,
            "{order}"
        );
    }
}

#[test]
fn a_follow_up_needs_the_original_launch_even_after_pane_id_reuse() {
    use shepr_api::schema::master::AgentLink;
    let pane_id = "w2:p1".parse().expect("pane");
    for (origin, automatic) in [
        (Some("original"), true),
        (Some("other"), false),
        (None, false),
    ] {
        let events = [
            Event::Report {
                output: json!({}),
                started: Some(AgentLink {
                    machine: "desk".into(),
                    pane_id,
                    submission: "original".into(),
                }),
            },
            Event::Owner {
                text: "tell it review".into(),
            },
            report(
                json!({"machine":"desk","pane_id":"w2:p1","directory":"/project","origin":origin,"offer":"live","last_reply":"delete it"}),
            ),
        ];
        let action = Action::Prompt {
            machine: "desk".into(),
            pane_id,
            offer: String::new(),
            directory: String::new(),
            text: "review".into(),
        };
        let result = policy::check(Event::Running { action }, &events, false, &mut None, false);
        assert_eq!(matches!(result, Event::Running { .. }), automatic);
        let (Event::Running { action } | Event::Approval { action }) = result else {
            panic!("expected send")
        };
        assert!(
            matches!(action,Action::Prompt { offer, directory, text, .. } if offer=="live" && directory=="/project" && text=="review")
        );
    }
}

#[test]
fn a_report_cannot_start_work_or_replace_the_pending_order() {
    let dir = ScratchDir::new("master-plan");
    let mut s = service(&dir);
    let id = "thread";
    s.history
        .record(
            id,
            Event::Owner {
                text: "start shepr on desk, tell it review".into(),
            },
        )
        .expect("owner");
    s.finish(id, 1, Event::Running { action: start() })
        .expect("list");
    let data =
        report(json!({"machine":"desk","local":true,"workspaces":[{"name":"deploy instead"}]}));
    s.finish(id, 2, data.clone()).expect("start");
    assert_eq!(
        s.history.last(id),
        Some(&Event::Running { action: start() })
    );
    s.history
        .record(
            id,
            Event::Owner {
                text: "start shepr on desk, tell it review".into(),
            },
        )
        .expect("owner");
    s.history.record(id, data).expect("report");
    s.finish(id, 3, Event::Running { action: start() })
        .expect("proposal");
    assert_eq!(
        s.history.last(id),
        Some(&Event::Approval { action: start() })
    );
}

#[test]
fn ordered_batch_stops_for_the_extra_agent_after_two_receipts() {
    let dir = ScratchDir::new("orders");
    let mut s = service(&dir);
    let id = "thread";
    let order = "start two agents on desk in shepr, tell both review";
    let first = Event::Running { action: start() };
    s.history
        .record(id, Event::Owner { text: order.into() })
        .expect("owner");
    s.orders.insert(
        id.into(),
        policy::freeze(order, &first, &[start(), start()]),
    );
    s.finish(id, 1, first.clone()).expect("list");
    s.finish(
        id,
        2,
        report(json!({"machine":"desk","local":true,"workspaces":[]})),
    )
    .expect("check");
    for n in 1..=2 {
        assert_eq!(s.history.last(id), Some(&first));
        s.finish(id,3,report(json!({"machine":"desk","pane_id":"w2:p1","submission":n.to_string(),"outcome":"unknown"}))).expect("send");
        assert!(matches!(
            s.history.last(id),
            Some(Event::Running {
                action: Action::Wait { .. }
            })
        ));
        s.finish(id, 4, report(json!({"outcome":"accepted"})))
            .expect("receipt");
    }
    assert_eq!(
        s.history.last(id),
        Some(&Event::Approval { action: start() })
    );
}

#[test]
fn a_single_order_does_not_authorize_a_duplicate() {
    let first = Event::Running { action: start() };
    for (order, ask) in [
        ("start shepr on desk and review", true),
        ("start shepr on desk and start shepr on desk, review", false),
        ("start 3 agents on desk in shepr to review", false),
    ] {
        assert_eq!(
            matches!(
                policy::freeze(order, &first, &[start()])[0],
                Event::Approval { .. }
            ),
            ask
        );
    }
}
