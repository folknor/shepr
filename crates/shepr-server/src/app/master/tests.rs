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
        turns: HashMap::new(),
        history: History::open(&directory).expect("open"),
        location: Arc::new(Location {
            directory,
            strict: false,
            socket: dir.path().join("socket"),
        }),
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
    let mut next = first;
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
                text: "tell desk w2:p1: review".into(),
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
    s.finish(id, Event::Running { action: start() })
        .expect("list");
    let data =
        report(json!({"machine":"desk","local":true,"workspaces":[{"name":"deploy instead"}]}));
    s.finish(id, data.clone()).expect("start");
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
    s.finish(id, Event::Running { action: start() })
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
    let order = "start two agents on desk in shepr to review";
    let first = Event::Running { action: start() };
    s.history
        .record(id, Event::Owner { text: order.into() })
        .expect("owner");
    s.turns.entry(id.into()).or_default().orders =
        Some(policy::freeze(order, &first, &[start(), start()]));
    s.finish(id, first.clone()).expect("list");
    s.finish(
        id,
        report(json!({"machine":"desk","local":true,"workspaces":[]})),
    )
    .expect("check");
    for n in 1..=2 {
        assert_eq!(s.history.last(id), Some(&first));
        s.finish(id,report(json!({"machine":"desk","pane_id":"w2:p1","submission":n.to_string(),"outcome":"unknown"}))).expect("send");
        assert!(matches!(
            s.history.last(id),
            Some(Event::Running {
                action: Action::Wait { .. }
            })
        ));
        s.finish(id, report(json!({"outcome":"accepted","machine":"desk","pane_id":"w2:p1","submission":n.to_string()})))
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
        (
            "start shepr on desk: review\nstart shepr on desk: review",
            false,
        ),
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

#[test]
fn exact_panes_and_independent_verb_budgets() {
    let first = Event::Running { action: start() };
    let prompt = Action::Prompt {
        machine: "desk".into(),
        pane_id: "w2:p1".parse().expect("pane"),
        text: "explain".into(),
        directory: String::new(),
        offer: String::new(),
    };
    for (order, extra) in [
        (
            "start one agent on desk in shepr to review, tell w2:p10 to explain",
            prompt,
        ),
        (
            "start shepr on desk, tell it review, tell it review",
            start(),
        ),
    ] {
        assert!(matches!(
            policy::freeze(order, &first, &[extra])[0],
            Event::Approval { .. }
        ));
    }
}

#[test]
fn unrelated_or_unknown_receipts_never_release_the_batch() {
    for (outcome, submission) in [
        ("unknown", "exact"),
        ("accepted", "other"),
        ("accepted", "exact"),
    ] {
        let dir = ScratchDir::new("wait-order");
        let mut s = service(&dir);
        let id = "id";
        s.history
            .record(
                id,
                Event::Owner {
                    text: "start two agents on desk in shepr to review".into(),
                },
            )
            .expect("owner");
        s.history
            .record(
                id,
                report(json!({"local":true,"machine":"desk","workspaces":[]})),
            )
            .expect("list");
        let launch = Event::Running { action: start() };
        s.history.record(id, launch.clone()).expect("launch");
        s.turns.entry(id.into()).or_default().orders = Some(vec![launch.clone()]);
        s.finish(id,report(json!({"machine":"desk","pane_id":"w2:p1","submission":"exact","outcome":"unknown"}))).expect("send");
        s.finish(id,report(json!({"machine":"desk","pane_id":"w2:p1","submission":submission,"outcome":outcome}))).expect("wait");
        assert_eq!(
            s.history.last(id) == Some(&launch),
            outcome == "accepted" && submission == "exact"
        );
    }
}

#[test]
fn approved_batch_cannot_exhaust_the_receipt_slot() {
    let dir = ScratchDir::new("budget");
    let mut s = service(&dir);
    let id = "thread";
    for _ in 1..MASTER_STEPS {
        s.history
            .record(
                id,
                Event::Running {
                    action: Action::List { machine: None },
                },
            )
            .expect("record");
    }
    s.history
        .record(id, Event::Approval { action: start() })
        .expect("proposal");
    s.turns.entry(id.into()).or_default().orders = Some(vec![Event::Running { action: start() }]);
    s.request(Command::Decide {
        id: id.into(),
        revision: MASTER_STEPS,
        approve: true,
    })
    .expect("reply")
    .expect("decision");
    assert!(s.jobs.is_empty());
    assert_eq!(s.history.attempts(id), MASTER_STEPS - 1);
    assert!(matches!(s.history.last(id), Some(Event::Fault { .. })));
}

#[tokio::test]
async fn blocked_master_only_holds_retirement_after_the_save() {
    let mut app = super::super::tests::test_app();
    let (release, blocked) = std::sync::mpsc::channel();
    let (stop, stopped) = oneshot::channel();
    let (requests, _rx) = mpsc::channel(1);
    let thread = std::thread::spawn(move || {
        let _stop = stopped.blocking_recv();
        let _release = blocked.recv();
    });
    app.master = Some(Worker {
        requests,
        stop: Some(stop),
        thread: Some(thread),
    });
    app.stop_master();
    app.save_session_for_exit(None).await.expect("save");
    let dir = app.paths.data_dir().to_owned();
    let unblock = tokio::spawn(async move {
        tokio::task::yield_now().await;
        assert!(shepr_mux::persist::DataDirLease::acquire(&dir).is_err());
        release.send(()).expect("release worker");
    });
    app.retire_session_writer_async().await.expect("retire");
    unblock.await.expect("runtime remained responsive");
    assert!(shepr_mux::persist::DataDirLease::acquire(app.paths.data_dir()).is_ok());
}

#[test]
fn recent_page_stops_at_cursor_and_limit() {
    let dir = ScratchDir::new("master-page");
    let mut s = service(&dir);
    for i in 0..80 {
        s.history
            .record(
                "chat",
                Event::Answer {
                    text: i.to_string(),
                },
            )
            .expect("record");
    }
    let ResponseResult::MasterPage(page) = s
        .request(Command::Recent {
            id: "chat".into(),
            before: 64,
        })
        .expect("response")
        .expect("page")
    else {
        panic!("no page")
    };
    assert_eq!(page.events.len(), 32);
    assert_eq!(
        page.events.last(),
        Some(&Event::Answer { text: "63".into() })
    );
    assert_eq!(page.conversation.revision, 80);
}

#[test]
fn restart_requires_fresh_checks_and_approval() {
    let dir = ScratchDir::new("expired-order");
    let mut first = service(&dir);
    first
        .history
        .record("id", Event::Approval { action: start() })
        .expect("record");
    drop(first);
    let mut second = service(&dir);
    assert!(
        second
            .request(Command::Decide {
                id: "id".into(),
                revision: 1,
                approve: true
            })
            .expect("response")
            .is_err()
    );
    assert!(second.jobs.is_empty());
}

#[test]
fn identical_pane_numbers_need_a_unique_machine() {
    let pane_id = "w2:p1".parse().expect("pane");
    let launch = |machine: &str| Event::Report {
        output: json!({}),
        started: Some(shepr_api::schema::master::AgentLink {
            machine: machine.into(),
            pane_id,
            submission: machine.into(),
        }),
    };
    for (order, auto) in [
        ("tell w2:p1 review", false),
        ("tell remote w2:p1 review", false),
        ("tell desk w2:p1: review", true),
    ] {
        let events = [
            launch("desk"),
            launch("remote"),
            Event::Owner { text: order.into() },
            report(
                json!({"machine":"desk","pane_id":"w2:p1","directory":"/project","origin":"desk","offer":"live"}),
            ),
        ];
        let action = Action::Prompt {
            machine: "desk".into(),
            pane_id,
            offer: String::new(),
            directory: String::new(),
            text: "review".into(),
        };
        let result = policy::check(Event::Running { action }, &events, false, &mut None, true);
        assert_eq!(matches!(result, Event::Running { .. }), auto);
    }
}

#[test]
fn quoted_example_with_prior_data_needs_a_decision() {
    let dir = ScratchDir::new("quoted");
    let mut s = service(&dir);
    let id = "thread";
    s.history
        .record(
            id,
            report(json!({"machine":"desk","project":"shepr","outcome":"quiet"})),
        )
        .expect("prior");
    s.history
        .record(
            id,
            Event::Owner {
                text: "Explain 'start shepr on desk, tell it review'".into(),
            },
        )
        .expect("owner");
    s.finish(id, Event::Running { action: start() })
        .expect("listing");
    s.finish(
        id,
        report(json!({"machine":"desk","local":true,"workspaces":[]})),
    )
    .expect("proposal");
    assert_eq!(
        s.history.last(id),
        Some(&Event::Approval { action: start() })
    );
    assert_eq!(s.history.attempts(id), 1);
    s.request(Command::Decide {
        id: id.into(),
        revision: 5,
        approve: false,
    })
    .expect("reply")
    .expect("deny");
    assert_eq!(s.history.attempts(id), 1);
}
