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
        history: History::open(&directory).expect("open"),
        location: Arc::new(Location {
            directory,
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
    let mut events = vec![report(
        json!({"machine":"desk","local":false,"workspaces":[]}),
    )];
    assert!(matches!(
        policy::check(proposal.clone(), &events),
        Event::Running {
            action: Action::Project { .. }
        }
    ));
    events.push(report(
        json!({"machine":"desk","project":"shepr","outcome":"quiet"}),
    ));
    assert_eq!(policy::check(proposal.clone(), &events), proposal);
    events.push(Event::Owner {
        text: "new order".into(),
    });
    assert!(matches!(
        policy::check(proposal, &events),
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
        policy::check(repeat, &events),
        Event::Fault { .. }
    ));
}
