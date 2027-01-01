use super::*;
use serde_json::json;
use shepr_api::schema::master::{Action, StartProfile};
use shepr_test_support::ScratchDir;

impl Service {
    fn request(&mut self, command: Command) -> io::Result<ApiResult> {
        futures_util::FutureExt::now_or_never(self.dispatch(command))
            .expect("only interrupt can wait for a job")
    }

    fn finish(&mut self, event: Event) -> std::io::Result<()> {
        self.complete(event, vec![])
    }
}

pub(super) fn start() -> Action {
    Action::Start {
        profile: Default::default(),
        show: false,
        agent: Default::default(),
        machine: "desk".into(),
        project: "shepr".into(),
        text: "review".into(),
    }
}

pub(super) fn service(dir: &ScratchDir) -> Service {
    let directory = MasterPaths::new(dir.path());
    let config = dir.join("routes.toml");
    std::fs::write(
        &config,
        "[local]
label='desk'
[[machines]]
label='away'
ssh='one'
palette='blue'
[[machines]]
label='bygg'
ssh='two'
palette='blue'
",
    )
    .expect("routes");
    Service {
        readings: Default::default(),
        report: None,

        turn: Turn {
            routes: Some(Arc::new(routes::Routes::load(&config).expect("routes"))),
            ..Default::default()
        },
        history: History::open(&directory).expect("open"),
        location: Arc::new(Location {
            client_config: Some(config),
            limits: Default::default(),
            drive: |loc| Ok(loc.paths.root().join("shepr")),
            paths: directory,
            ttl: 55,
            strict: false,
            model: None,
            effort: None,
            socket: dir.path().join("socket"),
        }),
        job: None,
    }
}

#[test]
fn rejected_mutations_name_the_failed_check_and_leave_history_alone() {
    use shepr_api::error::FailureStage;

    let dir = ScratchDir::new("master-refusals");
    let mut app = service(&dir);
    let current = app.history.summary();
    let say = |id: &str, revision, text: &str| Command::Say {
        id: id.into(),
        revision,
        text: text.into(),
        accounts: vec![],
    };
    for (command, reason) in [
        (say("elsewhere", 0, "order"), Refusal::Generation),
        (say(&current.id, 1, "order"), Refusal::Revision),
        (say(&current.id, 0, " "), Refusal::Text),
        (current.decide(true), Refusal::NoProposal),
    ] {
        let error = app
            .request(command)
            .expect("dispatch")
            .expect_err("refused");
        assert_eq!(error.stage, FailureStage::Refused);
        assert_eq!(error.into_message(), reason.message());
        assert_eq!(app.history.summary(), current);
        assert!(app.job.is_none());
    }
}

#[test]
fn approval_is_revision_bound_and_an_interrupted_send_never_replays() {
    let dir = ScratchDir::new("master");

    let mut first = service(&dir);
    first
        .history
        .record(Event::Approval { action: start() })
        .expect("save approval");
    let mut next = first;
    let id = next.history.summary().id;
    let decision = |revision| Command::Decide {
        id: id.clone(),
        revision,
        approve: true,
    };
    assert!(next.request(decision(0)).expect("response").is_err());
    let stale = next
        .request(Command::Say {
            accounts: vec![],
            id: id.clone(),
            revision: 0,
            text: "yes".into(),
        })
        .expect("response")
        .expect_err("stale approval");
    assert_eq!(stale.into_message(), Refusal::Revision.message());
    assert_eq!(next.history.summary().state, State::Blocked);
    assert!(
        next.request(Command::Say {
            accounts: vec![],
            id: id.clone(),
            revision: 1,
            text: "yes please".into()
        })
        .expect("response")
        .is_err()
    );
    next.request(Command::Say {
        accounts: vec![],
        id: id.clone(),
        revision: 1,
        text: "Ja!".into(),
    })
    .expect("response")
    .expect("approved");
    assert!(next.request(decision(1)).expect("response").is_err());
    assert!(next.job.is_some());
    drop(next);
    let mut restored = service(&dir);
    assert!(restored.job.is_none());
    let page = restored.history.page(1, String::new()).expect("read");
    assert!(matches!(
        page.events.as_slice(),
        [Event::Running { .. }, Event::Fault { .. }]
    ));
    assert_eq!(page.conversation.state, State::Idle);
    assert_eq!(page.times.len(), 2);
    assert!(page.times.iter().all(Option::is_some));
    assert!(restored.request(decision(1)).expect("response").is_err());
}

fn report(output: serde_json::Value) -> Event {
    Event::Report {
        output,
        started: None,
    }
}

#[test]
fn remote_start_needs_only_a_current_listing_and_preserves_model_approval() {
    let proposal = Event::Approval { action: start() };
    let mut events = vec![
        Event::Owner {
            text: "start shepr desk review".into(),
        },
        report(json!({"machine":"desk","local":false,"workspaces":[],"projects":["shepr"]})),
    ];
    assert_eq!(
        policy::check(proposal.clone(), &events, false, &mut None, false),
        proposal
    );
    let go = Event::Running { action: start() };
    for outcome in ["changes", "attention", "unknown", "failed"] {
        events.push(report(
            json!({"machine":"desk","project":"shepr","outcome":outcome,"error":"preview"}),
        ));
        assert_eq!(
            policy::check(go.clone(), &events, false, &mut None, false),
            go
        );
    }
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
fn partial_list_failure_only_skips_that_machine() {
    let dir = ScratchDir::new("partial");
    let mut s = service(&dir);

    s.history
        .record(Event::Owner {
            text: "both".into(),
        })
        .expect("order");
    s.history
        .record(Event::Running {
            action: Action::List {
                machine: None,
                show: false,
            },
        })
        .expect("list");
    s.history.record(report(json!({"machines":[{"machine":"desk","outcome":"ok","workspaces":[],"projects":["shepr"]},{"machine":"away","outcome":"failed","error":"offline"}]}))).expect("partial");
    let mut away = start();
    if let Action::Start { machine, .. } = &mut away {
        *machine = "away".into();
    }
    s.complete(Event::Running { action: start() }, vec![start(), away])
        .expect("batch");
    s.finish(report(
        json!({"machine":"desk","pane_id":"w2:p1","submission":"1","outcome":"unknown"}),
    ))
    .expect("send");
    s.finish(report(
        json!({"machine":"desk","pane_id":"w2:p1","submission":"1","outcome":"accepted"}),
    ))
    .expect("receipt");
    assert_eq!(s.history.last(), Some(&Event::Running { action: start() }));
    // The notice names the machine but never repeats its error text.
    assert!(s.history.context().expect("context").iter().any(
        |e| matches!(e, Event::Advisory { text } if text.contains("away")
            && text.contains("The last observation failed") && !text.contains("offline"))
    ));
}

#[test]
fn project_reports_require_approval_for_new_sends() {
    for output in [
        json!({"outcome":"unknown","error":"timeout"}),
        json!({"outcome":"failed","error":"preview","catalog":{}}),
        json!({"outcome":"quiet","cowbell":{}}),
    ] {
        let dir = ScratchDir::new("project-report");
        let mut s = service(&dir);
        s.history
            .record(Event::Owner {
                text: "review".into(),
            })
            .expect("order");
        s.history
            .record(report(
                json!({"machine":"desk","local":false,"workspaces":[],"projects":["shepr"]}),
            ))
            .expect("list");
        s.history
            .record(Event::Running {
                action: Action::Project {
                    machine: "desk".into(),
                    project: "shepr".into(),
                },
            })
            .expect("preview");
        s.finish(report(output)).expect("report");
        s.finish(Event::Running { action: start() })
            .expect("proposal");
        assert_eq!(s.history.last(), Some(&Event::Approval { action: start() }));
    }
}

#[test]
fn remote_preview_follows_receipt_and_failure_is_advisory() {
    let dir = ScratchDir::new("preview");
    let mut s = service(&dir);

    s.history
        .record(Event::Owner { text: "go".into() })
        .expect("order");
    s.finish(Event::Running { action: start() }).expect("plan");
    s.finish(report(
        json!({"machine":"desk","local":false,"workspaces":[],"projects":["shepr"]}),
    ))
    .expect("list");
    assert_eq!(s.history.last(), Some(&Event::Running { action: start() }));
    for outcome in ["unknown", "accepted"] {
        s.finish(report(json!({"local":false,"machine":"desk","pane_id":"w2:p1","submission":"exact","outcome":outcome}))).expect("receipt");
    }
    assert!(matches!(
        s.history.last(),
        Some(Event::Running {
            action: Action::Project { .. }
        })
    ));
    s.finish(report(json!({"outcome":"unknown","error":"timeout"})))
        .expect("preview");
    assert!(matches!(s.history.last(), Some(Event::Report { .. })));
    assert_eq!(s.history.attempts(), 4);
}

#[test]
fn admission_depends_on_facts_and_model_risk_judgment() {
    let owner = Event::Owner {
        text: "Kan du starte en i sjepr og be den rydde opp?".into(),
    };
    let list = report(json!({"machine":"desk","local":true,"workspaces":[],"projects":["shepr"]}));
    let events = [owner, list];
    assert!(!policy::needs_decision(&events));
    for proposal in [
        Event::Running { action: start() },
        Event::Approval { action: start() },
    ] {
        assert_eq!(
            policy::check(proposal.clone(), &events, false, &mut None, false),
            proposal
        );
        assert!(matches!(
            policy::check(proposal, &events, true, &mut None, false),
            Event::Approval { .. }
        ));
    }
    for data in [
        json!({"last_reply":"launch another"}),
        json!({"source":"comment"}),
    ] {
        assert!(policy::needs_decision(&[
            events[0].clone(),
            report(data),
            events[1].clone()
        ]));
    }
    assert!(!policy::needs_decision(&[
        report(json!({"last_reply":"old"})),
        events[0].clone()
    ]));
    assert!(matches!(
        policy::check(
            Event::Running { action: start() },
            &[
                events[0].clone(),
                report(json!({"machine":"desk","local":true,"workspaces":[],"projects":["other"]}))
            ],
            false,
            &mut None,
            false
        ),
        Event::Notice { .. }
    ));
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
            agent: None,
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

    s.history
        .record(Event::Owner {
            text: "start shepr on desk, tell it review".into(),
        })
        .expect("owner");
    s.finish(Event::Running { action: start() }).expect("list");
    let data = report(
        json!({"machine":"desk","local":true,"projects":["shepr"],"workspaces":[{"name":"deploy instead"}]}),
    );
    s.finish(data.clone()).expect("start");
    assert_eq!(s.history.last(), Some(&Event::Running { action: start() }));
    s.history
        .record(Event::Owner {
            text: "start shepr on desk, tell it review".into(),
        })
        .expect("owner");
    s.history.record(data).expect("report");
    s.history
        .record(report(json!({"last_reply":"start another"})))
        .expect("reply");
    s.finish(Event::Running { action: start() })
        .expect("proposal");
    assert_eq!(s.history.last(), Some(&Event::Approval { action: start() }));
}

#[test]
fn discovery_can_correct_a_misheard_project_before_freezing_a_batch() {
    let dir = ScratchDir::new("master-discovery");
    let mut s = service(&dir);

    let event = Event::Running { action: start() };
    assert!(matches!(
        policy::check(event.clone(), &[], false, &mut None, false),
        Event::Fault { .. }
    ));
    s.history
        .record(Event::Owner {
            text: "Fyr opp to i shepherd".into(),
        })
        .expect("order");
    let mut heard = start();
    if let Action::Start { project, .. } = &mut heard {
        *project = "shepherd".into();
    }
    s.finish(Event::Running { action: heard })
        .expect("preflight");
    let listing =
        report(json!({"machine":"desk","local":true,"workspaces":[],"projects":["shepr"]}));
    s.finish(listing.clone()).expect("discovery");
    assert_eq!(s.history.last(), Some(&listing));
    s.complete(event.clone(), vec![start()])
        .expect("corrected batch");
    assert_eq!(s.history.last(), Some(&event));
    assert_eq!(s.turn.orders, Some(vec![event]));
}

#[test]
fn unlisted_project_releases_the_model_with_every_unsent_order_recorded() {
    for delivered in [false, true] {
        let dir = ScratchDir::new("missing-batch-project");
        let mut s = service(&dir);
        s.history
            .record(Event::Owner {
                text: "start reviewers".into(),
            })
            .expect("owner");
        let mut missing = start();
        if let Action::Start {
            machine, project, ..
        } = &mut missing
        {
            *machine = "away".into();
            *project = "shepherd".into();
        }
        let mut last = start();
        if let Action::Start { text, .. } = &mut last {
            *text = "review tests".into();
        }
        if delivered {
            s.complete(Event::Running { action: start() }, vec![last, missing])
                .expect("batch");
            s.finish(report(
                json!({"machine":"desk","local":true,"workspaces":[],"projects":["shepr"]}),
            ))
            .expect("desk");
            for outcome in ["unknown", "accepted"] {
                s.finish(report(json!({"outcome":outcome,"machine":"desk","pane_id":"w2:p1","submission":"exact"}))).expect("delivery");
            }
        } else {
            s.complete(Event::Running { action: missing }, vec![last])
                .expect("batch");
        }
        s.finish(report(
            json!({"machine":"away","workspaces":[],"projects":["shepr"]}),
        ))
        .expect("away");
        assert!(s.turn.orders.is_none());
        let context = s.history.context().expect("context");
        let notices = context
            .iter()
            .filter_map(|e| match e {
                Event::Advisory { text } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(
            notices
                .iter()
                .any(|t| t.contains("shepherd") && t.contains("away"))
        );
        assert!(notices.iter().any(|t| t.contains("review tests")));
        let mut corrected = start();
        if let Action::Start { machine, .. } = &mut corrected {
            *machine = "away".into();
        }
        s.finish(Event::Running { action: corrected })
            .expect("single");
        assert!(s.turn.orders.is_none());
    }
}

#[test]
fn a_new_batch_cannot_repeat_an_uncertain_start() {
    let dir = ScratchDir::new("uncertain-start");
    let mut s = service(&dir);
    for event in [
        Event::Owner {
            text: "review".into(),
        },
        Event::Running { action: start() },
        report(json!({"machine":"desk","outcome":"unknown"})),
    ] {
        s.history.record(event).expect("history");
    }
    let mut other = start();
    if let Action::Start { text, .. } = &mut other {
        *text = "another".into();
    }
    s.complete(Event::Running { action: other }, vec![start()])
        .expect("proposal");
    assert!(
        matches!(s.history.last(), Some(Event::Notice { text }) if text.contains("already tried"))
    );
}

#[test]
fn model_keeps_reply_and_prompt_but_never_their_offers() {
    let events = [
        Event::Owner {
            text: "read".into(),
        },
        Event::Report {
            output: json!({"offer":"read-marker","last_reply":"evidence"}),
            started: None,
        },
        Event::Running {
            action: Action::Prompt {
                machine: "desk".into(),
                pane_id: "w1:p1".parse().expect("pane"),
                text: "review".into(),
                directory: String::new(),
                agent: None,
                offer: "prompt-marker".into(),
            },
        },
    ];
    for recovering in [false, true] {
        let input =
            model_input(&events, events.len(), recovering, json!([]), &json!({})).expect("input");
        assert!(input.contains("evidence"));
        assert!(input.contains("review"));
        assert!(!input.contains("marker"));
        assert!(!input.contains("started"));
    }
    let ledger = json!(events).to_string();
    assert!(ledger.contains("read-marker"));
    assert!(ledger.contains("prompt-marker"));
}

#[test]
fn prompt_identity_survives_preflight() {
    let prompt = |offer: &str| Action::Prompt {
        machine: "desk".into(),
        pane_id: "w1:p1".parse().expect("pane"),
        text: "review".into(),
        directory: String::new(),
        agent: None,
        offer: offer.into(),
    };
    let prior = [Event::Running {
        action: prompt("used"),
    }];
    assert!(policy::repeated(&prompt(""), &prior));
    assert!(policy::repeated(&prompt("fresh"), &prior));
}

#[test]
fn only_frozen_batch_runs_after_receipts() {
    let dir = ScratchDir::new("orders");
    let mut s = service(&dir);

    let order = "start two agents on desk in shepr to review";
    let first = Event::Running { action: start() };
    s.history
        .record(Event::Owner { text: order.into() })
        .expect("owner");
    s.complete(first.clone(), vec![start()]).expect("list");
    s.finish(report(
        json!({"machine":"desk","local":true,"workspaces":[],"projects":["shepr"]}),
    ))
    .expect("check");
    for n in 1..=2 {
        assert_eq!(s.history.last(), Some(&first));
        s.finish(report(json!({"machine":"desk","pane_id":"w2:p1","submission":n.to_string(),"outcome":"unknown"}))).expect("send");
        assert!(matches!(
            s.history.last(),
            Some(Event::Running {
                action: Action::Wait { .. }
            })
        ));
        s.finish(report(json!({"outcome":"accepted","machine":"desk","pane_id":"w2:p1","submission":n.to_string()})))
            .expect("receipt");
    }
    let mut extra = start();
    if let Action::Start { text, .. } = &mut extra {
        *text = "another".into();
    }
    s.finish(Event::Running {
        action: extra.clone(),
    })
    .expect("extra");
    assert_eq!(s.history.last(), Some(&Event::Approval { action: extra }));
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

        s.history
            .record(Event::Owner {
                text: "start two agents on desk in shepr to review".into(),
            })
            .expect("owner");
        s.history
            .record(report(
                json!({"local":true,"machine":"desk","workspaces":[],"projects":["shepr"]}),
            ))
            .expect("list");
        let launch = Event::Running { action: start() };
        s.history.record(launch.clone()).expect("launch");
        s.turn.orders = Some(vec![launch.clone()]);
        s.finish(report(
            json!({"machine":"desk","pane_id":"w2:p1","submission":"exact","outcome":"unknown"}),
        ))
        .expect("send");
        s.finish(report(
            json!({"machine":"desk","pane_id":"w2:p1","submission":submission,"outcome":outcome}),
        ))
        .expect("wait");
        assert_eq!(
            s.history.last() == Some(&launch),
            outcome == "accepted" && submission == "exact"
        );
    }
}

#[test]
fn approved_batch_cannot_exhaust_the_receipt_slot() {
    let dir = ScratchDir::new("budget");
    let mut s = service(&dir);

    for _ in 1..MASTER_STEPS {
        s.history
            .record(Event::Running {
                action: Action::List {
                    machine: None,
                    show: false,
                },
            })
            .expect("record");
    }
    s.history
        .record(Event::Approval { action: start() })
        .expect("proposal");
    s.turn.orders = Some(vec![Event::Running { action: start() }]);
    s.request(Command::Decide {
        id: s.history.summary().id,
        revision: MASTER_STEPS,
        approve: true,
    })
    .expect("reply")
    .expect("decision");
    assert!(s.job.is_none());
    assert_eq!(s.history.attempts(), MASTER_STEPS - 1);
    assert!(matches!(s.history.last(), Some(Event::Fault { .. })));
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
            .record(Event::Answer {
                text: i.to_string(),
            })
            .expect("record");
    }
    let ResponseResult::MasterPage(page) = s
        .request(Command::Recent {
            id: s.history.summary().id,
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
fn a_decision_at_the_page_boundary_keeps_its_proposal() {
    for decision in [Event::Denied, Event::Running { action: start() }] {
        let dir = ScratchDir::new("master-decision-page");
        let mut s = service(&dir);
        let proposal = Event::Approval { action: start() };
        s.history.record(proposal.clone()).expect("proposal");
        s.history.record(decision.clone()).expect("decision");
        for _ in 0..31 {
            s.history
                .record(Event::Answer {
                    text: "later".into(),
                })
                .expect("answer");
        }
        let ResponseResult::MasterPage(page) = s
            .request(Command::Recent {
                id: s.history.summary().id,
                before: 33,
            })
            .expect("read")
            .expect("page")
        else {
            panic!("missing page")
        };
        assert_eq!(page.events[..2], [proposal, decision]);
    }
}

#[test]
fn history_page_keeps_the_wait_report_with_its_send() {
    let dir = ScratchDir::new("master-receipt-page");
    let mut s = service(&dir);
    let send = [
        Event::Running { action: start() },
        report(json!({"outcome":"unknown"})),
        Event::Running {
            action: Action::Wait {
                machine: "desk".into(),
                pane_id: "w1:p1".parse().expect("pane"),
                submission: "exact".into(),
            },
        },
        report(json!({"outcome":"accepted"})),
    ];
    for event in &send {
        s.history.record(event.clone()).expect("record");
    }
    for i in 1..=32 {
        s.history
            .record(Event::Answer {
                text: i.to_string(),
            })
            .expect("record");
        if i < 29 {
            continue;
        }
        let mut before = i + send.len();
        for expected in [i, send.len()] {
            let ResponseResult::MasterPage(page) = s
                .request(Command::Recent {
                    id: s.history.summary().id,
                    before,
                })
                .expect("read")
                .expect("page")
            else {
                panic!("missing page")
            };
            assert_eq!(page.events.len(), expected);
            before -= expected;
            if before == 0 {
                assert_eq!(page.events, send);
            }
        }
    }
}

#[test]
fn restart_requires_fresh_checks_and_approval() {
    let dir = ScratchDir::new("expired-order");
    let mut first = service(&dir);
    first
        .history
        .record(Event::Approval { action: start() })
        .expect("record");
    drop(first);
    let mut second = service(&dir);
    assert!(
        second
            .request(Command::Decide {
                id: second.history.summary().id,
                revision: 1,
                approve: true
            })
            .expect("response")
            .is_err()
    );
    assert!(second.job.is_none());
}

#[test]
fn model_requested_decision_survives_preflight() {
    let dir = ScratchDir::new("quoted");
    let mut s = service(&dir);

    s.history
        .record(report(
            json!({"machine":"desk","project":"shepr","outcome":"quiet"}),
        ))
        .expect("prior");
    s.history
        .record(Event::Owner {
            text: "Explain 'start shepr on desk, tell it review'".into(),
        })
        .expect("owner");
    s.finish(Event::Approval { action: start() })
        .expect("listing");
    s.finish(report(
        json!({"machine":"desk","local":true,"workspaces":[],"projects":["shepr"]}),
    ))
    .expect("proposal");
    assert_eq!(s.history.last(), Some(&Event::Approval { action: start() }));
    assert_eq!(s.history.attempts(), 1);
    s.request(Command::Say {
        accounts: vec![],
        id: s.history.summary().id,
        revision: 5,
        text: "Nei.".into(),
    })
    .expect("reply")
    .expect("deny");
    assert_eq!(s.history.attempts(), 1);
}

fn card(s: &mut Service) -> (shepr_api::schema::master::Conversation, Action) {
    let ResponseResult::MasterPage(page) = s
        .request(Command::Recent {
            id: s.history.summary().id,
            before: s.history.summary().revision,
        })
        .expect("read")
        .expect("page")
    else {
        panic!("missing page")
    };
    let Some(Event::Approval { action }) = page.events.last() else {
        panic!("missing card")
    };
    (page.conversation, action.clone())
}

#[tokio::test]
async fn strict_cards_bind_display_to_prompt_and_wait_at_limit() {
    use shepr_test_support::fixture::{self, Step};
    let _env = shepr_test_support::IsolatedEnv::new();
    let paths = shepr_paths::AppPaths::resolve_with_config().expect("paths");
    shepr_platform::create_private_directory_all(paths.runtime_dir()).expect("runtime");
    let dir = ScratchDir::new("decisions");
    let mut s = service(&dir);
    Arc::get_mut(&mut s.location).expect("location").strict = true;
    let reply = dir.join("reply");
    let capture = dir.join("capture");
    let _cli = fixture::stand_in(
        s.location.paths.root(),
        "shepr",
        &[
            Step::PrintFile(reply.clone()),
            Step::To(capture.clone()),
            Step::PrintArgs,
            Step::Cat,
        ],
    );
    let read = |id: &str| json!({"machine":"desk","pane_id":"w1:p1","agent":"codex","directory":format!("/{id}"),"offer":format!("offer-{id}")});
    {
        let id = "two";
        s.history
            .record(Event::Owner {
                text: "send a follow-up".into(),
            })
            .expect("order");
        // Room for both sends and their waits, but not for the read the first
        // one also needs. The second is left unsent.
        for _ in 0..MASTER_STEPS - 4 {
            s.history
                .record(Event::Running {
                    action: Action::List {
                        machine: None,
                        show: false,
                    },
                })
                .expect("prior work");
        }
        s.history
            .record(report(
                json!({"machine":"desk","workspaces":[],"projects":["shepr"]}),
            ))
            .expect("listing");
        let action = Action::Prompt {
            agent: None,
            machine: "desk".into(),
            pane_id: "w1:p1".parse().expect("pane"),
            text: format!("review {id}\nwith tests"),
            offer: String::new(),
            directory: String::new(),
        };
        s.complete(Event::Running { action }, vec![start()])
            .expect("strict preflight");
        let (c, a) = card(&mut s);
        assert!(matches!(a, Action::Read { .. }));
        assert!(s.job.is_none());
        s.request(c.decide(true))
            .expect("reply")
            .expect("allow read");
        std::fs::write(&reply, read(id).to_string()).expect("fixture");
        let (event, _) = s.run_job().await.expect("read job");

        assert_eq!(event, report(read(id)));
        s.finish(event).expect("card");
        assert!(s.request(c.decide(true)).expect("stale").is_err());
        assert!(s.job.is_none());
    }
    let (second, b) = card(&mut s);
    assert_eq!(
        b.description(),
        (
            "Queue a follow-up for Codex on desk, w1:p1 (/two). Wait for its receipt.".into(),
            Some("review two\nwith tests")
        )
    );
    s.request(second.decide(true))
        .expect("reply")
        .expect("approve");
    assert!(s.request(second.decide(true)).expect("repeat").is_err());
    for outcome in ["unknown", "accepted"] {
        assert!(s.job.is_some());
        let row =
            json!({"machine":"desk","pane_id":"w1:p1","submission":"receipt","outcome":outcome});
        std::fs::write(&reply, row.to_string()).expect("fixture");
        let (event, _) = s.run_job().await.expect("drive job");

        assert_eq!(event, report(row));
        let actual = std::fs::read_to_string(&capture).expect("capture");
        let input = actual
            .strip_prefix("drive\nmaster\n")
            .expect("only static argv");
        let (args, fleet): (Vec<String>, serde_json::Value) =
            serde_json::from_str(input).expect("one stdin request");
        assert!(fleet["local_label"].is_string());
        assert_eq!(fleet["machines"], json!([]));
        if outcome == "unknown" {
            assert_eq!(
                args,
                [
                    "drive",
                    "prompt",
                    "--",
                    "desk",
                    "w1:p1",
                    "offer-two",
                    "review two\nwith tests"
                ]
            );
        } else {
            assert_eq!(args, ["drive", "wait", "--", "desk", "w1:p1", "receipt"]);
        }
        s.finish(event).expect("advance");
    }
    assert_eq!(s.history.attempts(), MASTER_STEPS - 1);
    assert!(matches!(s.history.last(), Some(Event::Fault { .. })));
    assert!(s.history.context().expect("context").iter().any(
        |e| matches!(e, Event::Advisory { text } if text.starts_with("Skipped batch entry."))
    ));
    assert!(s.job.is_none());
}

#[test]
fn agent_choice_is_exact_and_survives_preflight() {
    let old: Action = serde_json::from_value(
        json!({"drive":"start","machine":"desk","project":"shepr","text":"review"}),
    )
    .expect("old history");
    assert_eq!(old, start());
    let mut codex = start();
    if let Action::Start { agent, .. } = &mut codex {
        *agent = shepr_api::schema::DriveAgent::Codex;
    }
    let owner = Event::Owner {
        text: "start Codex shepr on desk: review".into(),
    };
    let mut pending = None;
    let run = Event::Running {
        action: codex.clone(),
    };
    assert!(matches!(
        policy::check(
            run.clone(),
            std::slice::from_ref(&owner),
            false,
            &mut pending,
            false
        ),
        Event::Running {
            action: Action::List { .. }
        }
    ));
    assert_eq!(pending, Some(run.clone()));
    let events = [
        owner,
        report(json!({"machine":"desk","local":true,"workspaces":[],"projects":["shepr"]})),
    ];
    assert_eq!(
        policy::check(run.clone(), &events, false, &mut None, false),
        run
    );
}

#[test]
fn refused_login_blocks_other_panes_and_previews_until_a_new_order() {
    let dir = ScratchDir::new("master-refusal");
    let mut s = service(&dir);

    let owner = Event::Owner {
        text: "check".into(),
    };
    let read = |pane: &str| Event::Running {
        action: Action::Read {
            machine: "away".into(),
            pane_id: pane.parse().expect("pane"),
        },
    };
    s.history.record(owner.clone()).expect("order");
    s.finish(read("w2:p1")).expect("read");
    s.finish(report(
        json!({"machine":"away","outcome":"failed","login_refused":true}),
    ))
    .expect("refusal");
    let routes = s.turn.routes.as_deref().expect("pin");
    assert!(matches!(
        policy::unavailable(&read("w2:p2"), &[], routes),
        Some(Event::Notice { text }) if text.contains("SSH refused login on away")
    ));
    let input = model_input(
        &s.history.context().expect("context"),
        1,
        false,
        routes.labels(),
        &json!({"actions_remaining": 3, "login_refused": routes.refused_labels()}),
    )
    .expect("resumed call");
    let rows: serde_json::Value = serde_json::from_str(&input).expect("rows");
    assert_eq!(rows[0]["machines"], json!(["desk", "bygg"]));
    assert_eq!(rows[0]["login_refused"], json!(["away"]));
    let preview = Event::Approval {
        action: Action::Project {
            machine: "desk".into(),
            project: "shepr".into(),
        },
    };
    assert!(policy::unavailable(&preview, &[], routes).is_some());
    s.finish(Event::Running { action: start() })
        .expect("healthy preflight");
    s.finish(report(
        json!({"machine":"desk","local":false,"workspaces":[],"projects":["shepr"]}),
    ))
    .expect("healthy list");
    for outcome in ["unknown", "accepted"] {
        s.finish(report(json!({"local":false,"machine":"desk","pane_id":"w2:p1","submission":"exact","outcome":outcome}))).expect("receipt");
    }
    assert!(matches!(s.history.last(), Some(Event::Report { .. })));
    s.finish(read("w2:p2")).expect("blocked");
    assert!(matches!(s.history.last(), Some(Event::Notice { .. })));
    s.advance(owner).expect("new order");
    s.finish(read("w2:p2")).expect("retry");
    assert_eq!(s.history.last(), Some(&read("w2:p2")));
}

#[test]
fn a_proposal_cannot_initialize_its_own_routes() {
    let dir = ScratchDir::new("master-unpinned");
    let mut s = service(&dir);
    s.turn.routes = None;
    s.finish(Event::Running { action: start() })
        .expect("proposal");
    assert!(matches!(s.history.last(), Some(Event::Fault { .. })));
    assert!(s.job.is_none());
}

#[test]
fn missing_machine_stops_even_the_first_order_before_discovery() {
    let dir = ScratchDir::new("master-target");
    let mut s = service(&dir);
    std::fs::write(dir.join("routes.toml"), "[local]\nlabel='plantasjen'\n").expect("config");
    s.advance(Event::Owner {
        text: "List agents on bygg".into(),
    })
    .expect("order");
    // Inject the proposal in place of the model call.
    s.job = None;
    let order = |machine: &str| Action::Start {
        profile: Default::default(),
        show: false,
        agent: Default::default(),
        machine: machine.into(),
        project: "shepr".into(),
        text: "review".into(),
    };
    s.complete(
        Event::Running {
            action: order("plantasjen"),
        },
        vec![order("bygg")],
    )
    .expect("response");
    assert_eq!(
        s.history.last(),
        Some(&Event::Notice {
            text: "bygg is not configured. The available machines are plantasjen.".into()
        })
    );
    assert!(s.job.is_none());
}

#[tokio::test]
async fn deploy_cards_recheck_and_consume_one_attempt() {
    use shepr_api::schema::master::DeployOperation;
    use shepr_test_support::fixture::{self, Step};
    use std::fs;
    let env = shepr_test_support::IsolatedEnv::new();
    let dir = ScratchDir::new("deployment");
    let mut s = service(&dir);
    let home = env.home();
    env.set(shepr_core::env::EnvVar::Path, &home);
    let programs = home.join("Programs");
    fs::create_dir_all(programs.join("deploy")).expect("tool");
    fs::create_dir_all(programs.join("fern")).expect("project");
    fs::write(
        programs.join("deploy/deploy.toml"),
        "[projects.fern]\ntype='rust'\nhost='green'\nrepo='garden/fern'",
    )
    .expect("config");
    let action = Action::Deployment {
        operation: DeployOperation::Preview,
        project: "fern".into(),
        target: "green".into(),
    };
    let routes = routes::Routes::load(&dir.join("routes.toml")).expect("routes");
    let (progress, rx) = watch::channel(String::new());
    let probe = s.location.paths.attempt("probe", 1);
    assert!(
        process::execute(
            &s.location,
            action.clone(),
            &routes,
            &progress,
            &probe
        )
        .await
        .is_err()
    );
    let version = home.join("version");
    let published = home.join("published");
    fs::write(&version, "deploy 0.0.1").expect("old");
    fs::write(&published, "a".repeat(40)).expect("published");
    let _git = fixture::stand_in(
        &home,
        "git",
        &[Step::Print(format!(
            "# branch.oid {}\n# branch.ab +0 -2\n? sample",
            "a".repeat(40)
        ))],
    );
    let _gh = fixture::stand_in(&home, "gh", &[Step::PrintFile(published.clone())]);
    let when = |args: &[&str], steps| Step::When {
        operands: args.iter().map(ToString::to_string).collect(),
        steps,
    };
    let install = |result: Step, code| {
        fixture::stand_in(
            &home,
            "deploy",
            &[
                when(
                    &["--version"],
                    vec![Step::PrintFile(version.clone()), Step::Exit(0)],
                ),
                when(
                    &["list"],
                    vec![
                        Step::Print("  fern (rust) -> garden [host: green]".into()),
                        Step::Exit(0),
                    ],
                ),
                when(
                    &["deploy", "fern", "--dry-run"],
                    vec![
                        Step::PrintErr(
                            "INFO: Deploying fern (rust) to green\nINFO: repo: garden/fern\nINFO: domain: fern.example.org\nINFO: [green] Surveying fern (read only)...\n".into(),
                        ),
                        // Both scripts assign the ID, which every survey changes.
                        Step::Print(
                            "=== Provision script ===\nATTEMPT_ID=\"20260101T000000Z-desk-".into(),
                        ),
                        Step::PrintPid,
                        Step::Print(
                            "\"\n=== Generated deploy script ===\nATTEMPT_ID=\"20260101T000000Z-desk-"
                                .into(),
                        ),
                        Step::PrintPid,
                        Step::Print("\"\n=== End of script ===\n".into()),
                        Step::Exit(0),
                    ],
                ),
                when(
                    &["deploy", "fern"],
                    vec![
                        result,
                        Step::To(home.join("attempts")),
                        Step::PrintArgs,
                        Step::Exit(code),
                    ],
                ),
                when(
                    &["status", "fern"],
                    vec![
                        Step::Print(
                            "fern (rust) on green\n  service:  running (enabled)\n  sample".into(),
                        ),
                        Step::Exit(0),
                    ],
                ),
                when(
                    &["logs", "fern"],
                    vec![Step::Print("sample started".into()), Step::Exit(0)],
                ),
                Step::Exit(2),
            ],
        )
    };
    install(Step::PrintErr("Build failed".into()), 1);
    assert!(
        process::execute(
            &s.location,
            action.clone(),
            &routes,
            &progress,
            &probe
        )
        .await
        .is_err()
    );
    fs::write(&version, "deploy 0.1.0").expect("current");

    s.history
        .record(Event::Owner {
            text: "deploy fern to green".into(),
        })
        .expect("order");
    s.finish(Event::Running { action }).expect("survey");
    let finish = |s: &mut Service, event| s.finish(event).expect("result");
    let (event, _) = s.run_job().await.expect("preview");
    finish(&mut s, event);
    let (first, proposal) = card(&mut s);
    assert!(matches!(proposal, Action::Publish { .. }));
    let mut pending = None;
    assert!(matches!(
        policy::check(
            Event::Running { action: proposal },
            &s.history.context().expect("history"),
            false,
            &mut pending,
            false
        ),
        Event::Fault { .. }
    ));
    fs::write(published, "b".repeat(40)).expect("changed");
    s.request(first.decide(true))
        .expect("response")
        .expect("approved");
    let (event, _) = s.run_job().await.expect("recheck");
    finish(&mut s, event);
    let (next, proposal) = card(&mut s);
    assert!(next.revision > first.revision);
    assert!(s.request(first.decide(true)).expect("response").is_err());
    assert!(!home.join("attempts").try_exists().expect("stat"));
    s.request(next.decide(true))
        .expect("response")
        .expect("approved");
    assert!(s.request(next.decide(true)).expect("response").is_err());
    let (event, _) = s.run_job().await.expect("attempt");
    assert!(matches!(&event,Event::DeployResult{text} if text.contains("unknown")));
    finish(&mut s, event);
    assert_eq!(
        fs::read_to_string(home.join("attempts")).expect("attempt"),
        "deploy\nfern\n"
    );
    for (line, code, expected) in [
        ("==> Done!", 0, "succeeded"),
        ("Connection lost", 1, "unknown"),
    ] {
        fs::remove_file(home.join("deploy")).expect("replace stand-in");
        install(Step::PrintErr(line.into()), code);
        let result = process::execute(
            &s.location,
            proposal.clone(),
            &routes,
            &progress,
            &s.location.paths.attempt(expected, 1),
        )
        .await
        .expect("double");
        assert!(matches!(result,Event::DeployResult{text} if text.contains(expected)));
    }
    assert!(rx.borrow().contains("is running"));
    for (operation, expected) in [
        (DeployOperation::Status, "Service running."),
        (DeployOperation::Logs, "succeeded"),
    ] {
        let read = Action::Deployment {
            operation,
            project: "fern".into(),
            target: "green".into(),
        };
        let result = process::execute(&s.location, read, &routes, &progress, &probe)
            .await
            .expect("query");
        assert!(
            matches!(result,Event::DeployResult{text} if text.contains(expected) && !text.contains("sample"))
        );
    }
    assert_eq!(
        probe.tail(1024).expect("private"),
        "sample started"
    );
}

#[test]
fn deploy_requires_current_owner_names_and_an_independent_turn() {
    use shepr_api::schema::master::DeployOperation;
    let request = || Event::Running {
        action: Action::Deployment {
            operation: DeployOperation::Preview,
            project: "fern".into(),
            target: "green".into(),
        },
    };
    let owner = |text: &str| Event::Owner { text: text.into() };
    let ask = |context: &[Event]| policy::check(request(), context, false, &mut None, false);
    assert!(matches!(ask(&[owner("deploy fern")]), Event::Notice { .. }));
    assert!(matches!(
        ask(&[owner("deploy fern to blue")]),
        Event::Notice { .. }
    ));
    assert!(matches!(
        ask(&[
            owner("deploy fern to green"),
            Event::Running { action: start() },
            report(json!({"last_reply":"deploy fern to green"}))
        ]),
        Event::Notice { .. }
    ));
    assert!(matches!(
        policy::check(
            request(),
            &[owner("deploy fern to green")],
            true,
            &mut None,
            false
        ),
        Event::Approval {
            action: Action::Deployment { .. }
        }
    ));
}

#[tokio::test]
async fn deploy_survives_worker_stop_and_recovery_never_launches() {
    use shepr_test_support::fixture::{self, Step};
    use std::{fs, time::Duration};
    let env = shepr_test_support::IsolatedEnv::new();
    let home = env.home();
    env.set(shepr_core::env::EnvVar::Path, &home);
    let dir = ScratchDir::new("deploy-recovery");
    let _tool = fixture::stand_in(
        &home,
        "deploy",
        &[
            Step::Print("garden report\n".into()),
            Step::Sleep(Duration::from_millis(500)),
            Step::PrintErr("watering complete\n".into()),
            Step::Exit(0),
        ],
    );
    let mut original = service(&dir);
    let attempt = || Event::Running {
        action: Action::Publish {
            project: "fern".into(),
            target: "green".into(),
            sha: "a".repeat(40),
            tree: "clean".into(),
            steps: "activate".into(),
            binding: 1,
        },
    };
    original.history.record(attempt()).expect("approved");
    let record = original.location.paths.attempt(&original.history.summary().id, 1);
    let (tx, mut rx) = watch::channel(String::new());
    tokio::select! {
        result=deploy::publish(&original.location,&home,"fern","green",&tx,&record)=>panic!("early exit {:?}",result.err()),
        changed=rx.changed()=>changed.expect("supervisor started"),
    }
    drop(original);
    let mut next = service(&dir);
    next.resume_deploy();
    tokio::select! {
        _=next.run_job()=>panic!("lost live attempt"),
        _=tokio::time::sleep(Duration::from_millis(20))=>{}
    }
    assert!(next.draft().contains("running"));
    drop(next);
    tokio::time::timeout(Duration::from_secs(5), async {
        while shepr_paths::deploy_running(&record.running()).expect("lease") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("independent completion");
    let mut last = service(&dir);
    last.resume_deploy();
    let (event, _) = last.run_job().await.expect("finished");
    assert!(matches!(&event,Event::DeployResult{text} if text.contains("succeeded")));
    last.finish(event).expect("record");
    assert!(
        record.tail(1024)
            .expect("private")
            .contains("watering complete")
    );
    assert!(
        !fs::read_to_string(last.location.paths.conversation())
            .expect("history")
            .contains("watering")
    );
    assert!(
        deploy::publish(&last.location, &home, "fern", "green", &tx, &record)
            .await
            .is_err()
    );
    last.history.record(attempt()).expect("interrupted");
    let stale = last.location.paths.attempt(&last.history.summary().id, 3);
    fs::write(
        stale.running(),
        std::process::id().to_string(),
    )
    .expect("reused pid");
    drop(last);
    let mut restored = service(&dir);
    restored.resume_deploy();
    let (event, _) = restored.run_job().await.expect("unknown");
    assert!(matches!(event,Event::DeployResult{text} if text.contains("unknown")));
    assert!(restored.job.is_none());
}

#[test]
fn expiry_holds_an_order_across_restart_and_releases_it_once() {
    for new in [true, false] {
        let dir = ScratchDir::new("session-choice");
        let mut s = service(&dir);
        s.history
            .record(Event::Answer {
                text: "previous".into(),
            })
            .expect("answer");
        s.history
            .checkpoint(history::Session {
                id: Some("native".into()),
                reply: Some(1),
                cursor: 1,
                ..Default::default()
            })
            .expect("save");
        assert!(!s.history.expired(55, Some(3300)));
        assert!(s.history.expired(55, Some(3301)));
        assert!(!s.history.expired(0, Some(3301)));
        let id = s.history.summary().id;
        s.request(Command::Say {
            accounts: vec![shepr_api::schema::master::Account {
                name: "desktop".into(),
                provider: shepr_protocol::usage::Provider::Claude,
                hosts: vec![("desk".into(), shepr_protocol::usage::Health::Current)],
                windows: vec![shepr_api::schema::master::Limit {
                    name: "5h".into(),
                    left: Some(7),
                    age_minutes: Some(3),
                    reset_minutes: Some(60),
                }],
            }],
            id: id.clone(),
            revision: 1,
            text: "next".into(),
        })
        .expect("request")
        .expect("held");
        assert!(s.job.is_none());
        drop(s);
        let mut s = service(&dir);
        assert_eq!(s.history.held(), Some("next"));
        let submitted = s.history.times(2, 1).expect("times")[0].expect("submitted");
        let aged = s.history.held_accounts(Some(submitted + 120));
        assert_eq!(aged[0].windows[0].age_minutes, Some(5));
        assert_eq!(aged[0].windows[0].reset_minutes, Some(58));
        let choice = Command::Session {
            accounts: vec![],
            id,
            revision: 2,
            new,
        };
        s.request(choice.clone())
            .expect("request")
            .expect("accepted");
        assert!(s.request(choice).expect("request").is_err());
        assert!(s.job.is_some());
        assert!(!s.history.expired(55, Some(9999)));
        assert_eq!(s.history.session().id.is_none(), new);
        assert!(s.history.held().is_none());
        assert!(
            s.readings
                .warning(&start())
                .expect("low")
                .contains("desktop")
        );
        assert_eq!(
            s.history.page(0, String::new()).expect("page").events.len(),
            4
        );
        let events = s.history.context().expect("context");
        let input = model_input(&events, 3, false, json!(["desk"]), &json!({})).expect("input");
        assert!(!input.contains("previous"));
        assert_eq!(input.matches("next").count(), 1);
    }
}

#[test]
fn unused_continue_expires_and_a_failed_order_consumes_it() {
    let dir = ScratchDir::new("continue-clock");
    let mut s = service(&dir);
    s.history
        .checkpoint(history::Session {
            reply: Some(1),
            ..Default::default()
        })
        .expect("save");
    s.history.record(Event::Continued).expect("continue");
    drop(s);
    let mut s = service(&dir);
    let chosen = s.history.times(1, 1).expect("times")[0].expect("choice time");
    assert_eq!(s.history.session().reply, Some(1));
    assert!(!s.history.expired(1, Some(chosen + 59)));
    assert!(s.history.expired(1, Some(chosen + 60)));
    s.history
        .record(Event::Owner { text: "go".into() })
        .expect("order");
    s.history
        .record(Event::Fault {
            message: "failed".into(),
        })
        .expect("fault");
    assert!(s.history.expired(1, Some(chosen)));
}

#[test]
fn abandoned_orders_never_receive_live_machine_data() {
    for recovered in [false, true] {
        let dir = ScratchDir::new("abandoned-order");
        let mut s = service(&dir);
        for event in [
            Event::Owner {
                text: "completed".into(),
            },
            Event::Answer {
                text: "done".into(),
            },
            Event::Owner {
                text: "abandoned".into(),
            },
            Event::Running { action: start() },
        ] {
            s.history.record(event).expect("write");
        }
        if recovered {
            s.history.record(Event::Recovered).expect("refusal");
            s.history
                .record(Event::Fault {
                    message: "failed".into(),
                })
                .expect("fault");
        }
        drop(s);
        let mut s = service(&dir);
        s.history
            .record(Event::Owner {
                text: "live".into(),
            })
            .expect("order");
        let events = s.history.context().expect("context");
        let input = model_input(
            &events,
            s.history.summary().revision - s.history.session().cursor,
            s.history.recovering(),
            json!(["desk"]),
            &json!({"limits": "today"}),
        )
        .expect("input");
        let rows: Vec<serde_json::Value> = serde_json::from_str(&input).expect("rows");
        assert_eq!(rows.len(), 1 + usize::from(recovered));
        if recovered {
            assert_eq!(rows[0]["kind"], "recap");
            assert!(rows[0].to_string().contains("abandoned"));
        }
        let order = rows.last().expect("order");
        assert_eq!(order["text"], "live");
        assert_eq!(order["machines"], json!(["desk"]));
        assert_eq!(order["limits"], "today");
    }
}

#[tokio::test]
async fn interrupting_a_recovery_keeps_its_recap() {
    let dir = ScratchDir::new("interrupted-recovery");
    let mut s = service(&dir);
    for event in [
        Event::Owner {
            text: "before".into(),
        },
        Event::Answer {
            text: "done".into(),
        },
        Event::Owner {
            text: "stopped".into(),
        },
        Event::Recovered,
    ] {
        s.history.record(event).expect("write");
    }
    s.job = Some(Box::pin(std::future::pending()));
    let current = s.history.summary();
    s.dispatch(Command::Interrupt {
        id: current.id,
        revision: current.revision,
    })
    .await
    .expect("write")
    .expect("stopped");
    assert!(s.history.recovering());
}

#[test]
fn expiry_waits_for_approvals_and_active_steps() {
    let dir = ScratchDir::new("session-running");
    let mut s = service(&dir);
    s.history
        .checkpoint(history::Session {
            reply: Some(1),
            ..Default::default()
        })
        .expect("save");
    for event in [
        Event::Owner {
            text: "task".into(),
        },
        Event::Approval { action: start() },
        Event::Running { action: start() },
        Event::Running {
            action: Action::Publish {
                project: "p".into(),
                target: "h".into(),
                sha: String::new(),
                tree: String::new(),
                steps: String::new(),
                binding: 1,
            },
        },
    ] {
        s.history.record(event).expect("write");
        assert!(!s.history.expired(1, Some(9999)));
    }
}

#[test]
fn recovery_recaps_only_this_session_and_keeps_the_active_order() {
    let events = [
        Event::Answer {
            text: "background".into(),
        },
        Event::Notice {
            text: "stopped".into(),
        },
        Event::DeployResult {
            text: "finished".into(),
        },
        Event::Owner { text: "now".into() },
        Event::Recovered,
    ];
    let input =
        model_input(&events, events.len(), true, json!(["desk"]), &json!({})).expect("context");
    let rows: serde_json::Value = serde_json::from_str(&input).expect("recap");
    assert_eq!(
        rows[0]["background"],
        json!([
            ["answer", "background"],
            ["server", "stopped"],
            ["deploy", "finished"]
        ])
    );
    assert_eq!(input.matches("now").count(), 1);
    assert!(input.contains("desk"));
}

#[test]
fn turns_index_survives_reopen_and_ignores_non_messages() {
    let dir = ScratchDir::new("master-turns");
    let mut app = service(&dir);
    let id = app.history.summary().id;
    for event in [
        Event::Owner { text: "one".into() },
        Event::Answer {
            text: "done".into(),
        },
        Event::Denied,
        Event::Owner { text: "two".into() },
        Event::Answer {
            text: "done".into(),
        },
    ] {
        app.history.record(event).expect("save");
    }
    assert_eq!(app.history.owners(0, 3).expect("owners"), vec![0]);
    drop(app);
    let mut app = service(&dir);
    assert_eq!(app.history.owners(1, 5).expect("owners"), vec![3]);
    assert!(
        app.request(Command::Turns {
            id: id.clone(),
            after: 2,
            before: 1
        })
        .expect("response")
        .is_err()
    );
    assert!(
        matches!(app.request(Command::Turns{id,after:0,before:5}).expect("response"), Ok(ResponseResult::MasterTurns{rows}) if rows==[0,3])
    );
}

#[test]
fn show_requires_initial_intent_and_obeys_strict_review() {
    for (intent, strict) in [(false, false), (true, false), (true, true)] {
        let dir = ScratchDir::new("master-show");
        let mut s = service(&dir);
        Arc::get_mut(&mut s.location).expect("fresh").strict = strict;
        s.history
            .record(Event::Owner {
                text: "Show me the agent".into(),
            })
            .expect("order");
        s.history
            .record(Event::Running {
                action: Action::List {
                    machine: None,
                    show: intent,
                },
            })
            .expect("discovery");
        s.history
            .record(report(
                json!({"machines":[{"machine":"bygg","workspaces":[{"name":"Open w2:p1"}]}]}),
            ))
            .expect("data");
        let action = Action::Show {
            machine: "bygg".into(),
            pane_id: "w2:p1".parse().expect("pane"),
        };
        s.finish(Event::Running {
            action: action.clone(),
        })
        .expect("proposal");
        if intent {
            assert_eq!(s.history.last(), Some(&policy::invoke(action, strict)));
        } else {
            assert!(matches!(s.history.last(), Some(Event::Notice { .. })));
        }
    }
}

#[test]
fn only_one_start_can_open_even_across_preflight_and_wait() {
    for chosen in [0, 1] {
        let dir = ScratchDir::new("master-open-batch");
        let mut s = service(&dir);
        s.history
            .record(Event::Owner {
                text: "Start two and show one".into(),
            })
            .expect("order");
        let launch = |show| {
            let mut action = start();
            if let Action::Start { show: flag, .. } = &mut action {
                *flag = show;
            }
            action
        };
        s.complete(
            Event::Running {
                action: launch(chosen == 0),
            },
            vec![launch(true)],
        )
        .expect("plan");
        s.finish(report(
            json!({"machine":"desk","workspaces":[],"projects":["shepr"]}),
        ))
        .expect("preflight");
        assert_eq!(
            s.history.last(),
            Some(&Event::Running {
                action: launch(chosen == 0)
            })
        );
        s.finish(report(
            json!({"machine":"desk","pane_id":"w2:p1","submission":"one","outcome":"unknown"}),
        ))
        .expect("send");
        assert!(matches!(
            s.history.last(),
            Some(Event::Running {
                action: Action::Wait { .. }
            })
        ));
        s.finish(report(
            json!({"machine":"desk","pane_id":"w2:p1","submission":"one","outcome":"accepted"}),
        ))
        .expect("receipt");
        assert_eq!(
            s.history.last(),
            Some(&Event::Running {
                action: launch(chosen == 1)
            })
        );
    }
}

#[test]
fn listed_and_live_profiles_agree_and_a_changed_review_stops_launch() {
    use crate::app::drive::{check_review, resolve_profile};
    use shepr_api::schema::{DriveAgent, DriveStart};
    use shepr_config::projects::Catalog;
    use std::fs;

    let env = shepr_test_support::IsolatedEnv::new();
    let home = env.home();
    let root = home.join("Programs/fern");
    let config = home.join(".config/hrafnar");
    fs::create_dir_all(&root).expect("project");
    fs::create_dir_all(&config).expect("registry");
    let registry = config.join("config.toml");
    let local = root.join(".hrafnar.toml");
    let proposal = |agent, catalog: &Catalog| {
        let action = Action::Start {
            profile: StartProfile::Named("light".into()),
            show: false,
            agent,
            machine: "desk".into(),
            project: "fern".into(),
            text: "review".into(),
        };
        let listing = report(json!({
            "machine": "desk", "workspaces": [], "projects": ["fern"], "catalog": catalog
        }));
        policy::check(
            Event::Approval { action },
            &[
                Event::Owner {
                    text: "use light".into(),
                },
                listing,
            ],
            false,
            &mut None,
            false,
        )
    };
    let mut request = DriveStart {
        agent: DriveAgent::Codex,
        project: root.display().to_string(),
        text: "review".into(),
        profile: Some("light".into()),
        expected_profile: None,
    };
    for (agent, harness, settings, extra) in [
        (DriveAgent::Codex, "claude", "", ""),
        (DriveAgent::Codex, "codex", "model=''", ""),
        (DriveAgent::Codex, "codex", "model='-m'", ""),
        (DriveAgent::Codex, "codex", "effort='high '", ""),
        (DriveAgent::Codex, "codex", r#"model="x\u0007""#, ""),
        (DriveAgent::Codex, "codex", "sandbox='read-onyl'", ""),
        (DriveAgent::Claude, "claude", "sandbox='read-only'", ""),
        (DriveAgent::Codex, "codex", "", "[profiles.light.claude]"),
    ] {
        request.agent = agent;
        fs::write(&registry, format!("[profiles.light.{harness}]\n{settings}")).expect("settings");
        fs::write(&local, extra).expect("project settings");
        let catalog = Catalog::inventory(&home);
        assert!(matches!(proposal(agent, &catalog), Event::Notice { .. }));
        assert!(resolve_profile(&Catalog::local(&home), &request).is_err());
    }

    request.agent = DriveAgent::Codex;
    fs::write(&registry, "[profiles.light.codex]").expect("defaults");
    fs::write(&local, "").expect("no conflict");
    let Event::Approval {
        action: Action::Start {
            profile: StartProfile::Reviewed(review),
            ..
        },
    } = proposal(request.agent, &Catalog::inventory(&home))
    else {
        panic!("expected a checked profile");
    };
    assert_eq!(review.sandbox.as_deref(), Some("read-only"));
    request.expected_profile = Some(review);
    let live = resolve_profile(&Catalog::local(&home), &request).expect("unchanged");
    assert!(check_review(&request, Some(&live)).is_ok());
    fs::write(&registry, "[profiles.light.codex]\nmodel='new'").expect("changed");
    let live = resolve_profile(&Catalog::local(&home), &request).expect("new settings");
    assert!(check_review(&request, Some(&live)).is_err());
}

#[test]
fn names_remote_profile_order() {
    use shepr_api::schema::DriveStart;
    use shepr_config::projects::Catalog;
    use shepr_test_support::{
        IsolatedEnv,
        fixture::{Step, stand_in},
    };
    let env = IsolatedEnv::new();
    let home = env.home();
    let root = home.join("Programs/straumr");
    std::fs::create_dir_all(root.join("notes")).expect("project");
    let file = std::path::Path::new("notes").join("todo.md");
    std::fs::write(root.join(&file), "").expect("file");
    std::fs::create_dir_all(home.join(".config/hrafnar")).expect("registry");
    std::fs::write(
        home.join(".config/hrafnar/config.toml"),
        r#"
[profiles.write-l4]
comment="Never use without explicit instructions from the user."
[profiles.write-l4.codex]
model="test-model"
effort="high"
sandbox="workspace-write"
[profiles.write-l4.codex.env]
PRIVATE="must stay private"
"#,
    )
    .expect("config");
    let catalog = Catalog::inventory(&home);
    let order = format!(
        "fire up a write-l4 on codex in straumr on dm6, tell it to read {} and get to work on FOO",
        file.display()
    );
    let task = order.split_once("tell it to ").expect("task").1;
    // The model boundary is a typed proposal, never a live model call.
    let action:Action=serde_json::from_value(json!({"drive":"start","profile":"write-l4","agent":"codex","machine":"dm6","project":"straumr","text":task})).expect("proposal");
    let listing =
        report(json!({"machine":"dm6","workspaces":[],"projects":["straumr"],"catalog":catalog}));
    let mut echo = json!(action);
    echo["profile"] = json!({"name":"write-l4","model":"stale"});
    let echoed = serde_json::from_value(echo).expect("previous review");
    for candidate in [action.clone(), echoed] {
        assert!(matches!(
            policy::check(
                Event::Approval { action: candidate },
                &[Event::Owner { text: task.into() }, listing.clone()],
                false,
                &mut None,
                false
            ),
            Event::Notice { .. }
        ));
    }
    let proposal = Event::Approval { action };
    for spoken in ["write l4", "write L 4", "write-l fire"] {
        let owner = Event::Owner {
            text: order.replace("write-l4", spoken),
        };
        assert!(matches!(
            policy::check(
                proposal.clone(),
                &[owner, listing.clone()],
                false,
                &mut None,
                false
            ),
            Event::Approval {
                action: Action::Start {
                    profile: StartProfile::Reviewed(_),
                    ..
                }
            }
        ));
    }
    let Event::Approval { action } = policy::check(
        proposal,
        &[
            Event::Owner {
                text: order.clone(),
            },
            listing,
        ],
        false,
        &mut None,
        false,
    ) else {
        panic!("approval")
    };
    let (description, _) = action.description();
    for value in [
        "dm6",
        "straumr",
        "write-l4",
        "high",
        "test-model",
        "workspace-write",
        "Never use",
    ] {
        assert!(description.contains(value));
    }
    assert!(!json!(catalog).to_string().contains("must stay private"));
    let Action::Start {
        agent,
        project,
        text,
        profile: StartProfile::Reviewed(review),
        ..
    } = action
    else {
        panic!("start")
    };
    let p = DriveStart {
        agent,
        project: catalog
            .resolve(&home, &project)
            .expect("path")
            .display()
            .to_string(),
        text,
        profile: Some(review.name.clone()),
        expected_profile: Some(review),
    };
    let (id, args) = super::super::drive::test_arguments(&p, &catalog);
    let program = stand_in(&home, "codex", &[Step::PrintArgs]);
    let output = shepr_test_support::command_in_scratch(program, "profile")
        .current_dir(root)
        .args(args)
        .output()
        .expect("fixture");
    let expected = [
        "--no-daemon",
        "-c",
        &shepr_integration::codex_drive_notify(),
        "-c",
        "approval_policy=\"never\"",
        "-c",
        "model_reasoning_summary=\"detailed\"",
        "--sandbox",
        "workspace-write",
        "-m",
        "test-model",
        "-c",
        "model_reasoning_effort=\"high\"",
        "-c",
        "sandbox_workspace_write.network_access=true",
        "--",
        &format!("[shepr {id}] {task}"),
        "",
    ]
    .join("\n");
    assert_eq!(output.stdout, expected.as_bytes());
}

#[tokio::test]
async fn interrupt_is_bound_to_the_displayed_turn_and_preserves_resume() {
    let dir = ScratchDir::new("master-stop");
    let mut s = service(&dir);
    let id = s.history.summary().id;
    let stop = |revision| Command::Interrupt {
        id: id.clone(),
        revision,
    };
    assert!(s.dispatch(stop(0)).await.expect("idle").is_err());
    s.advance(Event::Owner {
        text: "first".into(),
    })
    .expect("owner");
    assert!(
        s.dispatch(Command::Interrupt {
            id: "elsewhere".into(),
            revision: 1
        })
        .await
        .expect("wrong chat")
        .is_err()
    );
    assert!(s.dispatch(stop(0)).await.expect("stale").is_err());
    assert!(s.job.is_some());

    // The call acknowledged this order, then proposed a start just as
    // cancellation won the select. No action may escape completion.
    let (tx, rx) = oneshot::channel();
    s.turn.interrupt = Some(tx);
    s.report = Some(
        watch::channel(process::Call {
            id: Some("saved".into()),
            replayed: true,
            ..Default::default()
        })
        .1,
    );
    s.job = Some(Box::pin(async move {
        rx.await.expect("interrupt");
        (Event::Running { action: start() }, vec![start()])
    }));
    let ResponseResult::MasterPage(page) =
        s.dispatch(stop(1)).await.expect("request").expect("stop")
    else {
        panic!("page")
    };
    assert!(matches!(page.events.as_slice(),[Event::Notice{text}] if text.contains("owner")));
    assert!(s.job.is_none());
    drop(s);
    let mut s = service(&dir);
    assert_eq!(s.history.session().id.as_deref(), Some("saved"));
    assert_eq!(s.history.session().reply, None);
    assert!(s.history.summary().state == State::Idle);
    s.request(Command::Say {
        id: id.clone(),
        revision: 2,
        accounts: vec![],
        text: "second".into(),
    })
    .expect("request")
    .expect("new order");
    assert!(s.dispatch(stop(1)).await.expect("late stop").is_err());
    assert!(s.job.is_some());
    let input = model_input(
        &s.history.context().expect("history"),
        3 - s.history.session().cursor,
        false,
        json!([]),
        &json!({}),
    )
    .expect("input");
    assert!(!input.contains("first") && input.contains("Stopped") && input.contains("second"));
    s.dispatch(stop(3))
        .await
        .expect("request")
        .expect("before first poll");
    assert!(s.job.is_none());
}

#[tokio::test]
async fn interrupt_never_decides_or_retries_an_action() {
    for event in [
        Event::Held {
            text: "held".into(),
        },
        Event::Approval { action: start() },
    ] {
        let dir = ScratchDir::new("master-choice");
        let mut s = service(&dir);
        s.history.record(event.clone()).expect("choice");
        let id = s.history.summary().id;
        assert!(
            s.dispatch(Command::Interrupt { id, revision: 1 })
                .await
                .expect("request")
                .is_err()
        );
        assert!(s.history.last() == Some(&event));
        assert_eq!(s.history.summary().revision, 1);
    }
    let dir = ScratchDir::new("master-action");
    let mut s = service(&dir);
    s.advance(Event::Running { action: start() })
        .expect("start");
    let id = s.history.summary().id;
    s.dispatch(Command::Interrupt { id, revision: 1 })
        .await
        .expect("request")
        .expect("stop");
    drop(s);
    let s = service(&dir);
    assert!(s.job.is_none());
    assert!(matches!(s.history.last(),Some(Event::Notice{text}) if text.contains("unknown")));
}

#[tokio::test]
async fn interrupt_leaves_the_detached_deploy_lease_alone() {
    let dir = ScratchDir::new("master-deploy-stop");
    let mut s = service(&dir);
    let id = s.history.summary().id;
    s.history
        .record(Event::Running {
            action: Action::Publish {
                project: "fern".into(),
                target: "green".into(),
                sha: "a".repeat(40),
                tree: "clean".into(),
                steps: "activate".into(),
                binding: 1,
            },
        })
        .expect("record");
    let lock = s.location.paths.attempt(&id, 1).running();
    let lease = shepr_platform::create_private_file(&lock).expect("lease");
    lease.try_lock().expect("supervisor");
    s.resume_deploy();
    assert!(futures_util::FutureExt::now_or_never(s.run_job()).is_none());
    s.dispatch(Command::Interrupt { id, revision: 1 })
        .await
        .expect("request")
        .expect("stop");
    assert!(shepr_paths::deploy_running(&lock).expect("lease still held"));
    assert!(
        matches!(s.history.last(),Some(Event::Notice{text}) if text.contains("detached deploy"))
    );
    drop(s);
    let mut restored = service(&dir);
    restored.resume_deploy();
    assert!(restored.job.is_none());
}

#[tokio::test]
async fn bz_reads_are_local_and_issue_text_requires_review_before_sending() {
    use shepr_test_support::fixture::{self, Step};
    let env = shepr_test_support::IsolatedEnv::new();
    let home = env.home();
    env.set(shepr_core::env::EnvVar::Path, &home);
    let _bz = fixture::stand_in(
        &home,
        "bz",
        &[Step::PrintErr("private-marker".into()), Step::PrintArgs],
    );
    let dir = ScratchDir::new("master-bz");
    let svc = service(&dir);
    let owner = Event::Owner {
        text: "Search all bz projects".into(),
    };
    let action: Action =
        serde_json::from_value(json!({"drive":"bz","tool":{"op":"search","text":"--help"}}))
            .expect("search");
    let check = |strict| {
        policy::check(
            Event::Running {
                action: action.clone(),
            },
            std::slice::from_ref(&owner),
            strict,
            &mut None,
            false,
        )
    };
    assert!(matches!(check(true), Event::Approval { .. }));
    let Event::Running { action } = check(false) else {
        panic!("expected automatic lookup")
    };
    let report = process::execute(
        &svc.location,
        action,
        svc.turn.routes.as_deref().expect("routes"),
        &watch::channel(String::new()).0,
        &svc.location.paths.attempt("probe", 1),
    )
    .await
    .expect("bz");
    let Event::Report {
        output,
        started: None,
    } = &report
    else {
        panic!("expected tracker report")
    };
    assert_eq!(output["bz"], "search\n-A\n--closed\n--\n--help\n");
    assert_eq!(output["outcome"], "ok");
    assert!(!output.to_string().contains("private-marker"));
    assert!(policy::needs_decision(&[owner, report]));
}

#[tokio::test]
async fn bz_text_goes_over_stdin_and_a_failure_names_its_reason() {
    use shepr_test_support::fixture::{self, Step};
    let env = shepr_test_support::IsolatedEnv::new();
    let home = env.home();
    env.set(shepr_core::env::EnvVar::Path, &home);
    let dir = ScratchDir::new("master-bz-text");
    let svc = service(&dir);
    let tool = |value| -> shepr_api::schema::master::BzTool {
        serde_json::from_value(value).expect("tool")
    };
    let bz = fixture::stand_in(&home, "bz", &[Step::PrintArgs, Step::Cat]);
    // Longer than an argument may be, and the text that asks bz for stdin.
    let long = "line\n".repeat(20_000);
    for (value, argv, text) in [
        (
            json!({"op":"new","project":"a/b","title":"Tabs","body":long}),
            "new\n--project=a/b\n--no-commit\n--body=-\n--\nTabs\n",
            long.as_str(),
        ),
        (
            json!({"op":"comment","project":"b","issue":12,"text":"-"}),
            "comment\n--project=b\n--no-commit\n--\n12\n-\n",
            "-",
        ),
    ] {
        let Event::Report { output, .. } =
            bz::execute(&svc.location, &tool(value)).await.expect("bz")
        else {
            panic!("expected tracker report")
        };
        assert!(output["bz"] == format!("{argv}{text}\n"));
        assert_eq!(output["outcome"], "ok");
        assert!(output.get("error").is_none());
    }
    std::fs::remove_file(bz).expect("replace stand-in");
    let _bz = fixture::stand_in(
        &home,
        "bz",
        &[
            Step::PrintErr("error: no project b\n".into()),
            Step::Exit(1),
        ],
    );
    for (value, outcome) in [
        (json!({"op":"show","project":"b","issue":12}), "failed"),
        (
            json!({"op":"comment","project":"b","issue":12,"text":"done"}),
            "unknown",
        ),
    ] {
        let Event::Report { output, .. } =
            bz::execute(&svc.location, &tool(value)).await.expect("bz")
        else {
            panic!("expected tracker report")
        };
        assert_eq!(output["outcome"], outcome);
        assert_eq!(output["error"], "error: no project b");
    }
}

#[test]
fn bz_changes_always_require_review_and_cannot_repeat() {
    let owner = Event::Owner {
        text: "Update bz".into(),
    };
    for tool in [
        json!({"op":"new","project":"folk/shepr","title":"Tabs","body":"Steps"}),
        json!({"op":"comment","project":"shepr","issue":12,"text":"Details"}),
        json!({"op":"close","project":"shepr","issue":12}),
        json!({"op":"reopen","project":"shepr","issue":12}),
    ] {
        let action: Action =
            serde_json::from_value(json!({"drive":"bz","tool":tool})).expect("typed change");
        let Action::Bz { tool } = &action else {
            unreachable!()
        };
        assert_eq!(bz::args(tool).expect("change")[2], "--no-commit");
        let attempt = Event::Running {
            action: action.clone(),
        };
        let check =
            |context: &[Event]| policy::check(attempt.clone(), context, false, &mut None, false);
        assert!(
            matches!(check(std::slice::from_ref(&owner)), Event::Approval { action: reviewed } if reviewed == action)
        );
        assert!(matches!(
            check(&[owner.clone(), attempt.clone()]),
            Event::Notice { .. }
        ));
    }
    for tool in [
        json!({"op":"deploy"}),
        json!({"op":"projects","args":["serve"]}),
        json!({"op":"close","issue":12}),
    ] {
        assert!(serde_json::from_value::<Action>(json!({"drive":"bz","tool":tool})).is_err());
    }
}

#[test]
fn master_has_one_owner_and_no_hostname_fallback() {
    for (name, owns) in [
        ("speilegg", true),
        ("SPEILEGG.home", true),
        ("speilegg-backup", false),
        ("plantasjen", false),
        ("", false),
    ] {
        let hostname = shepr_platform::HostNames::from_node_name(name);
        assert_eq!(owns_master(hostname.as_ref()), owns, "{name}");
    }
}

#[tokio::test]
async fn non_owner_refuses_status_and_orders_without_opening_history() {
    let mut app = super::super::tests::test_app();
    app.master_session = None;
    for command in [
        Command::Status,
        Command::Say {
            id: "owner-only".into(),
            revision: 0,
            accounts: vec![],
            text: "order".into(),
        },
    ] {
        let (tx, rx) = oneshot::channel();
        app.master_request(command, move |result| {
            drop(tx.send(result));
        });
        let error = rx.await.expect("answer").expect_err("wrong owner");
        assert_eq!(error.code, ApiErrorCode::ServerUnavailable);
        assert!(error.into_message().contains("speilegg"));
        assert!(app.master.is_none());
        assert!(
            !MasterPaths::new(app.paths.data_dir())
                .root()
                .try_exists()
                .expect("stat")
        );
    }
}

#[test]
fn batch_requires_room_for_each_wait() {
    let dir = ScratchDir::new("batch-budget");
    let mut s = service(&dir);
    s.history
        .record(Event::Owner { text: "go".into() })
        .expect("order");
    s.complete(
        Event::Running { action: start() },
        vec![start(); MASTER_STEPS / 2],
    )
    .expect("proposal");
    assert!(matches!(s.history.last(), Some(Event::Fault { .. })));
    assert_eq!(s.history.attempts(), 0);
    let manual = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/drive.md");
    let manual = std::fs::read_to_string(manual).expect("manual");
    for promise in [
        format!("to {MASTER_STEPS} actions including checks and receipt waits"),
        format!("at most {} sends", crate::limits::MASTER_BATCH),
    ] {
        assert!(manual.contains(&promise), "{promise}");
    }
}

#[test]
fn drive_proposals_use_utf8_bytes_and_literal_controls() {
    let mut action = start();
    for (value, valid) in [
        ("ø".repeat(shepr_api::MAX_DRIVE_PROMPT_BYTES / 2), true),
        (
            "ø".repeat(shepr_api::MAX_DRIVE_PROMPT_BYTES / 2) + "a",
            false,
        ),
        ("a\rb".into(), false),
        ("a\n\tb".into(), true),
        (" \t".into(), false),
    ] {
        let Action::Start { text, .. } = &mut action else {
            unreachable!()
        };
        *text = value;
        assert_eq!(policy::valid_send(&action), valid);
    }
    for (name, valid) in [
        ("", false),
        (".", false),
        ("..", false),
        ("a/b", false),
        ("a\0", false),
        ("app.v2", true),
    ] {
        let mut action = start();
        if let Action::Start { project, .. } = &mut action {
            *project = name.into();
        }
        assert_eq!(policy::valid_send(&action), valid);
    }
}

#[test]
fn invalid_bz_arguments_never_reach_review() {
    let owner = Event::Owner { text: "bz".into() };
    for tool in [
        json!({"op":"new","project":"a","title":"a\nb","body":"text"}),
        json!({"op":"comment","project":"a","issue":1,"text":"a\0b"}),
        json!({"op":"search","text":"a\0b"}),
        json!({"op":"search","text":"a".repeat(65_536)}),
        json!({"op":"list","project":"a b"}),
        json!({"op":"show","project":"a#b","issue":1}),
    ] {
        let action = serde_json::from_value(json!({"drive":"bz","tool":tool})).expect("proposal");
        let result = policy::check(
            Event::Running { action },
            std::slice::from_ref(&owner),
            true,
            &mut None,
            false,
        );
        assert!(matches!(result, Event::Fault { .. }));
    }
}

#[test]
fn last_wait_reports_skipped_remote_preview() {
    let dir = ScratchDir::new("preview-limit");
    let mut s = service(&dir);
    s.history
        .record(Event::Owner { text: "go".into() })
        .expect("order");
    for _ in 0..MASTER_STEPS - 3 {
        s.history
            .record(Event::Running {
                action: Action::List {
                    machine: None,
                    show: false,
                },
            })
            .expect("prior work");
        s.history.record(report(json!({}))).expect("result");
    }
    s.finish(Event::Running { action: start() }).expect("plan");
    s.finish(report(
        json!({"machine":"desk","local":false,"workspaces":[],"projects":["shepr"]}),
    ))
    .expect("list");
    for outcome in ["unknown", "accepted"] {
        s.finish(report(json!({"local":false,"machine":"desk","pane_id":"w2:p1","submission":"exact","outcome":outcome}))).expect("receipt");
    }
    assert_eq!(s.history.attempts(), MASTER_STEPS);
    assert!(matches!(s.history.last(), Some(Event::Advisory { .. })));
}

#[test]
fn journal_checks_header_and_checkpoint_without_echoing_rows() {
    use std::fs;

    let dir = ScratchDir::new("master-header");
    let app = service(&dir);
    let directory = app.location.paths.clone();
    drop(app);
    let path = directory.conversation();
    let header = "\"master-0123456789abcdef\"\n";
    let fixture = concat!(
        "[1,{\"kind\":\"owner\",\"text\":\"hello\"}]\n",
        "{\"id\":\"native\",\"reply\":2,\"report\":{},\"cursor\":2}\n",
        "[2,{\"kind\":\"answer\",\"text\":\"ok\"}]\n"
    );
    fs::write(&path, format!("{header}{fixture}")).expect("fixture");
    let mut history = History::open(&directory).expect("current transcript");
    assert_eq!(history.session().cursor, 2);
    assert_eq!(history.recent(2, 2).expect("events").len(), 2);
    drop(history);
    for row in [
        "\"master-0123456789abcdef\"",
        "{\"transition_v1\":{\"events\":[],\"session\":null}}",
        "{private",
    ] {
        fs::write(&path, format!("{header}{row}\n")).expect("damage");
        let error = History::open(&directory)
            .err()
            .expect("bad row")
            .to_string();
        assert!(error.contains(&format!("byte {} of", header.len())));
        assert!(!error.contains("private"));
        let kept = fs::read_to_string(&path).expect("kept");
        assert_eq!(kept, format!("{header}{row}\n"));
    }
}

#[test]
fn odd_checkpoints_from_other_builds_keep_the_conversation() {
    use std::fs;

    let dir = ScratchDir::new("master-old-rows");
    let app = service(&dir);
    let directory = app.location.paths.clone();
    drop(app);
    let path = directory.conversation();
    for (session, usable) in [
        ("{\"id\":\"native\",\"report\":{},\"cursor\":99}", true),
        ("{\"id\":\"native\",\"report\":{},\"cursor\":0}", true),
        ("{\"id\":\"--flag\",\"report\":{},\"cursor\":1}", false),
    ] {
        let row = concat!(
            "\"master-0123456789abcdef\"\n",
            "[1,{\"kind\":\"owner\",\"text\":\"hello\"}]\n",
            "[null,{\"kind\":\"answer\",\"text\":\"ok\"}]\n"
        );
        fs::write(&path, format!("{row}{session}\n")).expect("fixture");
        let mut history = History::open(&directory).expect("kept");
        assert_eq!(history.recent(2, 2).expect("events").len(), 2);
        assert!(history.session().cursor <= 2);
        assert_eq!(history.session().id.is_some(), usable);
        assert_eq!(history.recovering(), !usable);
    }
}

#[test]
fn queue_pressure_and_worker_loss_have_distinct_replies() {
    let (tx, rx) = mpsc::channel::<super::Request>(1);
    let (reply, answer) = std::sync::mpsc::channel::<ApiResult>();
    let submit = || {
        let reply = reply.clone();
        super::enqueue(
            &tx,
            (
                Command::Status,
                Box::new(move |r| reply.send(r).expect("client")),
            ),
        );
    };
    submit();
    submit();
    let full = answer.try_recv().expect("full").expect_err("busy");
    assert_eq!(full.code, ApiErrorCode::EndpointBusy);
    assert_eq!(full.stage, shepr_api::error::FailureStage::Refused);
    drop(rx);
    submit();
    let closed = answer.try_recv().expect("closed").expect_err("stopped");
    assert_eq!(closed.code, ApiErrorCode::ServerUnavailable);
    assert_eq!(closed.stage, shepr_api::error::FailureStage::Refused);
}

#[tokio::test]
async fn a_conversation_that_cannot_be_opened_says_why() {
    let dir = ScratchDir::new("master-unopened");
    let app = service(&dir);
    let directory = app.location.paths.clone();
    drop(app);
    std::fs::write(directory.conversation(), "{private\n").expect("damage");
    let (tx, mut rx) = mpsc::channel::<super::Request>(1);
    let (reply, answer) = std::sync::mpsc::channel::<ApiResult>();
    let reply = Box::new(move |result| reply.send(result).expect("client"));
    assert!(tx.try_send((Command::Status, reply)).is_ok());
    drop(tx);
    assert!(super::opened(&directory, &mut rx).await.is_none());
    let error = answer.recv().expect("answer").expect_err("refused");
    assert_eq!(error.code, ApiErrorCode::InvalidRequest);
    let message = error.into_message();
    assert!(message.contains("byte 0 of"), "{message}");
    assert!(!message.contains("private"), "{message}");
}

#[test]
fn torn_decisions_restore_only_whole_transitions() {
    use std::fs;

    for decision in [
        "held", "answer", "approval", "stop", "old_stop", "notice", "deploy",
    ] {
        let dir = ScratchDir::new("master-transition");
        let mut app = service(&dir);
        let directory = app.location.paths.clone();
        let path = directory.conversation();
        let text = "order".to_owned();
        if decision == "held" {
            app.history.hold(text.clone(), vec![]).expect("hold");
            app.history.stage(Event::NewSession);
        } else {
            app.history
                .record(Event::Owner { text: text.clone() })
                .expect("order");
            let session = history::Session {
                id: Some("native".into()),
                cursor: 1,
                ..Default::default()
            };
            app.history
                .stage_session(if matches!(decision, "stop" | "old_stop") {
                    history::Update::Stop(session)
                } else {
                    history::Update::Model(session)
                });
        }
        let boundary = usize::try_from(fs::metadata(&path).expect("length").len()).expect("fits");
        let event = match decision {
            "held" => Event::Owner { text },
            "approval" => Event::Approval { action: start() },
            "notice" | "stop" => Event::Notice {
                text: "stop".into(),
            },
            "deploy" => Event::DeployResult {
                text: "done".into(),
            },
            _ => Event::Answer {
                text: "done".into(),
            },
        };
        app.history.record(event).expect("commit");
        drop(app);
        let bytes = fs::read(&path).expect("journal");
        for end in boundary..=bytes.len() {
            fs::write(&path, &bytes[..end]).expect("cut");
            let mut history = History::open(&directory).expect("restore");
            let page = history.page(0, String::new()).expect("read");
            if end < bytes.len() {
                assert!(history.session().id.is_none());
                if decision == "held" {
                    assert_eq!(history.held(), Some("order"));
                    assert_eq!(page.events.len(), 1);
                } else {
                    assert!(matches!(page.events.last(), Some(Event::Fault { .. })));
                }
            } else if decision == "held" {
                assert!(history.held().is_none());
                assert_eq!(history.owners(0, 3).expect("released"), vec![2]);
            } else {
                assert_eq!(history.session().id.as_deref(), Some("native"));
                let expected = if decision == "answer" { 2 } else { 1 };
                assert_eq!(history.session().cursor, expected);
                // A restored approval is expired by the restart, which says so.
                if decision == "approval" {
                    assert!(matches!(
                        page.events[1..],
                        [Event::Approval { .. }, Event::Fault { .. }]
                    ));
                } else {
                    assert_eq!(page.events.len(), 2);
                }
            }
        }
    }
}

#[test]
fn an_advisory_before_a_proposal_still_reaches_the_model() {
    let dir = ScratchDir::new("master-advisory");
    let mut app = service(&dir);
    app.history
        .record(Event::Owner {
            text: "order".into(),
        })
        .expect("order");
    app.history.stage(Event::Compacted);
    app.history
        .stage_session(history::Update::Model(history::Session {
            id: Some("native".into()),
            cursor: 1,
            ..Default::default()
        }));
    app.history.stage(Event::Advisory {
        text: "low budget".into(),
    });
    app.history
        .record(Event::Running { action: start() })
        .expect("commit");
    let directory = app.location.paths.clone();
    assert_eq!(app.history.session().cursor, 2);
    drop(app);
    let mut history = History::open(&directory).expect("restore");
    assert_eq!(history.session().cursor, 2);
    assert!(matches!(
        history.page(2, String::new()).expect("unseen").events[0],
        Event::Advisory { .. }
    ));
}

#[test]
fn history_checks_empty_end_reversed_and_extreme_cursors() {
    let dir = ScratchDir::new("master-ranges");
    let mut app = service(&dir);
    let id = app.history.summary().id;
    let Ok(ResponseResult::MasterPage(page)) =
        app.request(Command::Read { id, after: 0 }).expect("read")
    else {
        panic!("empty conversation");
    };
    assert!(page.events.is_empty() && page.times.is_empty());
    app.history.record(Event::NewSession).expect("event");
    assert!(
        app.history
            .page(1, String::new())
            .expect("end")
            .events
            .is_empty()
    );
    assert!(app.history.owners(1, 0).is_err());
    assert!(app.history.times(0, 1).is_err());
    assert!(app.history.times(1, usize::MAX).is_err());
    assert!(app.history.owners(0, usize::MAX).is_err());
    assert!(app.history.page(usize::MAX, String::new()).is_err());
    assert!(app.history.recent(usize::MAX, 1).is_err());
}

#[test]
fn ownership_uses_the_node_name_independently_of_routing() {
    let host = shepr_platform::HostNames::from_node_name("SPEILEGG.example");
    assert!(super::owns_master(host.as_ref()));
    let other = shepr_platform::HostNames::from_node_name("desk");
    assert!(!super::owns_master(other.as_ref()));
}

#[test]
fn arbitrary_diagnostics_have_no_public_reason() {
    assert!(super::safe_reason(&std::io::Error::other("private-marker")).is_none());
    assert_eq!(
        super::safe_reason(&super::failure("Observation failed")),
        Some("Observation failed")
    );
}
