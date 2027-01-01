use super::*;
use crate::test_support::*;

#[test]
fn drive_list_includes_shells_and_uses_the_sidebar_state() {
    let mut app = App::new(&shepr_config::ServerConfig::default());
    let first = shepr_mux::workspace::Workspace::test_new("first");
    let pane = first.tree().root();
    app.state.test_set_workspaces(vec![
        first,
        shepr_mux::workspace::Workspace::test_new("first"),
    ]);
    app.state
        .terminal_mut(pane)
        .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Working);
    let ResponseResult::DriveList { workspaces } = app.drive_list() else {
        panic!("expected listing")
    };
    assert_eq!(workspaces.len(), 2);
    assert_eq!(workspaces[0].name, workspaces[1].name);
    assert_ne!(workspaces[0].workspace_id, workspaces[1].workspace_id);
    let agent = &workspaces[0].panes[0];
    assert_eq!(agent.agent, Some(Agent::Codex));
    assert_eq!(agent.state, Some(shepr_protocol::AgentStatus::Working));
    assert_eq!(agent.pane_id.workspace_id(), &workspaces[0].workspace_id);
    assert_eq!(workspaces[1].panes[0].agent, None);
    assert_eq!(workspaces[1].panes[0].state, None);
}

/// The Python fixture owns the sockets and provider events. Relay successful
/// exchanges through the real API decoder and encoder, including both agents'
/// independent receipt checks and Claude's reverse delivery.
#[test]
fn drive_hooks_validate_observation_replies_and_tagged_submissions() {
    use shepr_api::schema::{Method, Request, SuccessResponse};
    use shepr_integration::{DRIVE_ADDRESS, claude_drive_hook, codex_drive_notify, tagged_prompt};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    let _env = IsolatedEnv::new();
    let id = uuid(u64::MAX, u64::MAX);
    let task = Prompt::allocate("one\n\ttwo", || Ok(id.clone())).expect("task");
    let full = "\u{f8}".repeat(shepr_api::MAX_DRIVE_PROMPT_BYTES / 2);
    let mut cases = Vec::new();
    for text in [
        "",
        " \t",
        "one\n\ttwo",
        "a\r",
        "a\0",
        "a\u{1b}",
        "a\u{7f}",
        "a\u{80}",
        "a\u{9f}",
        &full,
        &format!("{full}a"),
    ] {
        let valid = Prompt::allocate(text, || Ok(id.clone())).is_ok();
        cases.push((tagged_prompt(&id, text), valid));
    }
    for invalid in [
        id.to_uppercase(),
        id.replace('-', ""),
        id.replace("-bfff-", "-ffff-"),
        FIRST.into(),
        "draft".into(),
    ] {
        cases.push((tagged_prompt(&invalid, "test"), false));
    }
    let hook = claude_drive_hook(BuildProfile::Release);
    let notify = codex_drive_notify();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../shepr-integration/src/drive_test.py");
    // host-program-ok: run the embedded Python hooks against a local socket.
    let mut child = shepr_test_support::command_in_scratch("python3", "drive-hooks")
        .arg("-I")
        .arg(script)
        .arg(hook[0]["hooks"][0]["command"].as_str().expect("command"))
        .arg(notify.strip_prefix("notify=").expect("notify command"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("run drive hooks");
    let mut input = child.stdin.take().expect("fixture input");
    let fixture = serde_json::json!({
        "task": task.message(), "cases": cases, "address": DRIVE_ADDRESS,
        "request_bytes": shepr_protocol::MAX_INITIAL_REQUEST_BYTES,
    });
    writeln!(input, "{fixture}").expect("send corpus");
    for line in BufReader::new(child.stdout.take().expect("requests")).lines() {
        let request: Request = serde_json::from_str(&line.expect("line")).expect("hook request");
        let Method::DriveObserve(report) = request.method else {
            panic!("expected observation")
        };
        let expected = match request.id.as_str() {
            "claude-stop" => Agent::Claude,
            "codex-turn" => Agent::Codex,
            _ => panic!("unknown hook"),
        };
        assert_eq!(report.reporter(), Some(expected));
        let response = SuccessResponse {
            id: request.id,
            result: ResponseResult::Ok {},
        };
        let body = shepr_api::serialize_response_or_error(&response.id, &response);
        writeln!(input, "{body}").expect("acknowledge");
    }
    assert!(child.wait().expect("fixture exit").success());
}

#[tokio::test]
async fn embedded_notify_binds_the_attributed_launch() {
    let _env = IsolatedEnv::new();
    let (mut record, evidence, view) = launch(Agent::Codex);
    let public = "w1:p1";
    let start = &record.latest.as_ref().expect("start").prompt;
    let event = serde_json::json!({
        "client": "codex-tui", "type": "agent-turn-complete",
        "thread-id": "01a2b2f9-731d-7382-af7c-6d9f0c9193c5",
        "turn-id": "01a2b2f9-731d-7382-af7c-6d9f0c9193c6",
        "input-messages": [start.message()], "last-assistant-message": "done"
    });
    let notify = shepr_integration::codex_drive_notify();
    let argv: Vec<String> =
        serde_json::from_str(notify.strip_prefix("notify=").expect("notify")).expect("argv");
    // host-program-ok: capture the embedded notifier's actual request before transport.
    let output = shepr_test_support::command_in_scratch("python3", "drive-notify")
        .args(["-I", "-c"])
        .arg(
            r#"import socket, sys
class Capture:
    def __enter__(self): return self
    def __exit__(self, *args): pass
    def settimeout(self, seconds): pass
    def connect(self, path): pass
    def sendall(self, data):
        sys.stdout.buffer.write(data)
        raise SystemExit(0)
socket.socket = lambda family: Capture()
exec(sys.argv.pop(1))
"#,
        )
        .arg(argv.last().expect("code"))
        .arg(event.to_string())
        .env("SHEPR_ENV", "1")
        .env("SHEPR_PANE_ID", public)
        .env("SHEPR_SOCKET_PATH", "unused")
        .output()
        .expect("notify");
    let request: shepr_api::schema::Request =
        serde_json::from_slice(&output.stdout).expect("hook request");
    let shepr_api::schema::Method::DriveObserve(report) = request.method else {
        panic!("expected observation")
    };
    record.observe(report, &evidence, &view).expect("notify");
    let live = record.current(&view).expect("bound");
    assert_eq!(
        Some(live.conversation.as_str()),
        event["thread-id"].as_str()
    );
    assert_eq!(
        live.available(&view).map(String::as_str),
        Some("01a2b2f9731d7382af7c6d9f0c9193c6")
    );
}

const FIRST: &str = "01a2b2f9-731d-7382-af7c-6d9f0c9193c5";
const OTHER: &str = "01a2b2f9-731d-7382-af7c-6d9f0c9193c6";

fn process(agent: Agent, pid: u32) -> AgentProcess {
    AgentProcess {
        agent,
        process: shepr_platform::ProcessInstance {
            pid: shepr_platform::Pid::new(pid).expect("pid"),
            start_ticks: 1,
        },
    }
}

fn proof(runtime: RuntimeGeneration, peer: AgentProcess, tenure: u64) -> ReportEvidence {
    ReportEvidence {
        observation: OwnerObservation {
            runtime,
            owner: Some(peer),
            tenure,
            revision: tenure,
            observed_at: std::time::Instant::now(),
        },
        peer: Peer::Sole(peer),
    }
}

fn fixture_prompt(text: &str, sequence: u64) -> Prompt {
    Prompt::allocate(text, || Ok(uuid(0, sequence))).expect("prompt")
}

fn launch(agent: Agent) -> (Record, ReportEvidence, View) {
    let runtime = RuntimeGeneration::alloc();
    let peer = process(agent, 42);
    let evidence = proof(runtime, peer, 1);
    let view = View {
        owner: Some(evidence.observation),
        session: None,
        release: false,
    };
    let record = Record::started(
        runtime,
        Some(peer.process.pid),
        agent,
        (agent == Agent::Claude).then(|| FIRST.into()),
        None,
        fixture_prompt("first", 1),
    );
    (record, evidence, view)
}

fn turn(agent: Agent, seq: u64, receipt: Option<String>) -> DriveObservation {
    DriveObservation {
        pane_id: "w1:p1".into(),
        source: agent.integration_source().expect("source").into(),
        session: FIRST.into(),
        offer: format!("01a2b2f9731d7382af7c{seq:012x}"),
        seq,
        reply: Some(format!("reply {seq}")),
        reply_omitted: false,
        receipt,
    }
}

fn pending(record: &Record) -> Option<String> {
    let Some(submission) = &record.latest else {
        panic!("missing submission")
    };
    submission.prompt.expected.clone()
}

fn channel(record: &mut Record) -> oneshot::Receiver<String> {
    let (tx, rx) = oneshot::channel();
    let offer = record
        .live
        .as_mut()
        .expect("live")
        .offer
        .as_mut()
        .expect("offer");
    offer.tx = tx;
    offer.transport = Arc::new(OnceLock::new());
    offer.ready = Arc::new(AtomicBool::new(true));
    rx
}

#[tokio::test]
async fn codex_binds_only_on_exact_launch_from_original_process_and_thread() {
    let (mut r, e, mut view) = launch(Agent::Codex);
    let first = turn(Agent::Codex, 1, pending(&r));
    for bad in [
        DriveObservation {
            receipt: Some(format!("title {}", pending(&r).expect("first"))),
            ..first.clone()
        },
        DriveObservation {
            session: FIRST.to_uppercase(),
            ..first.clone()
        },
        DriveObservation {
            offer: first.offer.replace("7382", "4382"),
            ..first.clone()
        },
        DriveObservation {
            source: "shepr:claude".into(),
            ..first.clone()
        },
    ] {
        assert!(r.observe(bad, &e, &view).is_err());
        assert!(pending(&r).is_some());
    }
    let sibling = proof(r.runtime, process(Agent::Codex, 43), 2);
    view.owner = Some(sibling.observation);
    assert!(r.observe(first.clone(), &sibling, &view).is_err());
    assert!(pending(&r).is_some());
    view.owner = Some(e.observation);
    r.observe(first.clone(), &e, &view).expect("bind");
    assert!(pending(&r).is_none());
    assert!(r.observe(first.clone(), &e, &view).is_err());
    let live = r.current(&view).expect("latest");
    assert_eq!(live.available(&view), Some(&first.offer));
    view.release = true;
    assert!(live.available(&view).is_none());
    view.session = Some((Agent::Codex, FIRST.into()));
    assert_eq!(
        r.current(&view).and_then(|l| l.available(&view)),
        Some(&first.offer)
    );
    view.session = Some((Agent::Codex, OTHER.into()));
    assert!(r.current(&view).is_none());
    assert!(!r.launch.as_ref().expect("launch").visible(&view));
    view.session = None;
    view.release = false;
    let mut other = turn(Agent::Codex, 2, None);
    other.session = OTHER.into();
    assert!(r.observe(other.clone(), &e, &view).is_err());
    assert!(r.current(&view).is_none());
    assert!(!r.launch.as_ref().expect("launch").visible(&view));
    r.observe(turn(Agent::Codex, 3, None), &e, &view)
        .expect("returned");
    assert!(r.observe(other, &e, &view).is_err());
    assert!(r.launch.as_ref().expect("launch").visible(&view));

    let mut rx = channel(&mut r);
    r.send(fixture_prompt("next", 2), || view.owner)
        .expect("followup");
    assert_eq!(rx.try_recv().ok(), pending(&r));
    r.latest
        .as_ref()
        .expect("submission")
        .prompt
        .transport
        .as_ref()
        .expect("queue")
        .set(DriveTransport::QueueSucceeded)
        .expect("first result");
    assert!(pending(&r).is_some());
    r.observe(turn(Agent::Codex, 4, None), &e, &view)
        .expect("owner turn");
    assert!(r.current(&view).expect("reply").offer.is_none());
    let mut wrong = turn(Agent::Codex, 5, pending(&r));
    wrong.session = OTHER.into();
    assert!(r.observe(wrong, &e, &view).is_err());
    assert!(pending(&r).is_some());
    let mut receipt = turn(Agent::Codex, 6, pending(&r));
    receipt.reply = None;
    receipt.reply_omitted = true;
    r.observe(receipt, &e, &view).expect("receipt");
    assert!(pending(&r).is_none());
    let live = r.current(&view).expect("current");
    assert!(live.offer.is_some() && live.reply.is_none() && live.reply_omitted);
}

#[tokio::test]
async fn another_dev_thread_retires_the_offer_but_wait_keeps_the_exact_receipt() {
    let _env = IsolatedEnv::new();
    let mut app = App::new(&shepr_config::ServerConfig::default());
    let workspace = shepr_mux::workspace::Workspace::test_new("drive");
    let pane = workspace.tree().root();
    app.state.test_set_workspaces(vec![workspace]);
    let public = app.state.pane(pane).expect("pane").public_id().to_string();
    let runtime = shepr_mux::pane::PaneRuntime::test_with_screen_bytes(80, 24, b"");
    let (mut record, mut evidence, mut view) = launch(Agent::Codex);
    record.runtime = runtime.generation();
    evidence.observation.runtime = record.runtime;
    view.owner = Some(evidence.observation);
    app.insert_test_runtime(pane, runtime);
    let id = record.launch.as_ref().expect("launch").origin.clone();
    record
        .observe(turn(Agent::Codex, 1, pending(&record)), &evidence, &view)
        .expect("bind");
    assert!(
        record
            .current(&view)
            .and_then(|c| c.available(&view))
            .is_some()
    );
    let mut other = turn(Agent::Codex, 2, None);
    other.session = OTHER.into();
    assert!(record.observe(other, &evidence, &view).is_err());
    assert!(record.current(&view).is_none());
    app.drive.0.insert(pane, record);
    let ResponseResult::Drive(status) = app.drive_read(&public).expect("read") else {
        panic!("drive")
    };
    assert!(status.origin.is_none() && status.offer.is_none());
    assert_eq!(status.submission, Some(id));
    assert_eq!(status.acceptance, Acceptance::Accepted);
}

#[tokio::test]
async fn a_return_does_not_revive_an_offer_or_admit_a_delayed_older_turn() {
    let (mut r, e, mut view) = launch(Agent::Claude);
    let first = turn(Agent::Claude, 10, None);
    r.observe(first.clone(), &e, &view).expect("dev launch");
    let old = Arc::clone(
        &r.live
            .as_ref()
            .expect("live")
            .offer
            .as_ref()
            .expect("offer")
            .ready,
    );
    let mut rx = channel(&mut r);
    let live = r.current(&view).expect("current");
    let ready = &live.offer.as_ref().expect("channel").ready;
    ready.store(false, Ordering::Release);
    old.store(true, Ordering::Release);
    assert!(live.available(&view).is_none());
    ready.store(true, Ordering::Release);
    assert!(live.available(&view).is_some());
    let back = proof(r.runtime, process(Agent::Claude, 42), 3);
    view.owner = Some(back.observation);
    assert!(r.current(&view).is_none());
    assert!(r.send(fixture_prompt("stale", 2), || view.owner).is_err());
    r.reconcile(back.observation);
    assert!(matches!(
        rx.try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    ));
    assert!(
        r.observe(turn(Agent::Claude, 11, pending(&r)), &e, &view)
            .is_err()
    );
    assert!(pending(&r).is_none() && r.live.is_none());
    assert!(
        r.observe(turn(Agent::Claude, 9, None), &back, &view)
            .is_err()
    );
    r.observe(turn(Agent::Claude, 11, None), &back, &view)
        .expect("new");
    let mut tie = turn(Agent::Claude, 12, None);
    tie.seq = 11;
    assert!(r.observe(tie, &back, &view).is_err());
    assert!(r.live.is_none());
}

#[tokio::test]
async fn a_background_receipt_cannot_replace_the_manual_owners_reply_or_offer() {
    let (mut r, a, mut view) = launch(Agent::Claude);
    view.release = true;
    r.observe(turn(Agent::Claude, 1, None), &a, &view)
        .expect("Stop without SessionStart");
    let mut rx = channel(&mut r);
    let prompt = || fixture_prompt("two\nlines", 2);
    r.send(prompt(), || view.owner).expect("followup");
    assert_eq!(rx.try_recv().ok(), pending(&r));
    assert!(r.send(prompt(), || view.owner).is_err());
    let b = proof(r.runtime, process(Agent::Claude, 43), 2);
    view.owner = Some(b.observation);
    r.reconcile(b.observation);
    view.session = Some((Agent::Claude, OTHER.into()));
    assert!(
        r.observe(turn(Agent::Claude, 2, pending(&r)), &b, &view)
            .is_err()
    );
    assert!(pending(&r).is_some());
    view.session = Some((Agent::Claude, FIRST.into()));
    r.observe(turn(Agent::Claude, 3, pending(&r)), &b, &view)
        .expect("manual resume");
    assert!(!r.launch.as_ref().expect("launch").visible(&view));
    let _hold = channel(&mut r);
    let background = ReportEvidence {
        observation: b.observation,
        peer: a.peer,
    };
    let mut wrong = turn(Agent::Claude, 4, pending(&r));
    wrong.session = OTHER.into();
    assert!(r.observe(wrong, &background, &view).is_err());
    assert!(pending(&r).is_some());
    assert!(
        r.observe(turn(Agent::Claude, 5, pending(&r)), &background, &view)
            .is_err()
    );
    assert!(pending(&r).is_none());
    let current = r.current(&view).expect("manual owner");
    assert_eq!(current.reply.as_deref(), Some("reply 3"));
    assert!(current.available(&view).is_some());
}

#[tokio::test]
async fn drive_observe_needs_attribution_even_for_an_exact_launch_receipt() {
    let _env = IsolatedEnv::new();
    let mut app = App::new(&shepr_config::ServerConfig::default());
    let workspace = shepr_mux::workspace::Workspace::test_new("drive");
    let pane = workspace.tree().root();
    app.state.test_set_workspaces(vec![workspace]);
    let public = app.state.pane(pane).expect("pane").public_id().to_string();
    let runtime = shepr_mux::pane::PaneRuntime::test_with_screen_bytes(80, 24, b"");
    let generation = runtime.generation();
    app.insert_test_runtime(pane, runtime);
    let (mut r, mut evidence, _) = launch(Agent::Claude);
    r.runtime = generation;
    r.reconcile(OwnerObservation {
        runtime: generation,
        ..evidence.observation
    });
    let mut stop = turn(Agent::Claude, 1, pending(&r));
    stop.pane_id = public.clone();
    app.drive.0.insert(pane, r);
    assert!(app.drive_observe(stop.clone(), None).is_err());
    assert!(app.drive_observe(stop.clone(), Some(&evidence)).is_err());
    evidence.observation.runtime = generation;
    let mut reused = process(Agent::Claude, 42);
    reused.process.start_ticks += 1;
    for peer in [
        Peer::Nested,
        Peer::Undecided,
        Peer::Gone,
        Peer::NoAgent,
        Peer::Outside,
        Peer::Sole(reused),
    ] {
        evidence.peer = peer;
        assert!(app.drive_observe(stop.clone(), Some(&evidence)).is_err());
        assert!(pending(&app.drive.0[&pane]).is_some());
    }
    app.state
        .terminal_mut(pane)
        .set_detected_state(Some(Agent::Codex), shepr_agent::AgentState::Idle);
    evidence.peer = Peer::Sole(process(Agent::Claude, 42));
    assert!(app.drive_observe(stop, Some(&evidence)).is_err());
    let ResponseResult::Drive(status) = app.drive_read(&public).expect("read") else {
        panic!("drive")
    };
    assert_eq!(status.agent, Some(Agent::Codex));
    assert_eq!(status.submission_agent, Some(Agent::Claude));
    assert_eq!(status.acceptance, Acceptance::Accepted);
    assert!(status.offer.is_none() && status.last_reply.is_none() && status.origin.is_none());
}

#[test]
fn failed_launch_keeps_the_submission_for_wait() {
    use shepr_mux::pane::{LaunchKind, LaunchOutcome, LaunchSettlement};
    let cause = std::io::Error::from(std::io::ErrorKind::NotFound);
    for (outcome, transport, refused) in [
        (
            LaunchOutcome::Unconfirmed(std::io::Error::other("missing handshake")),
            DriveTransport::LaunchUnconfirmed,
            false,
        ),
        (
            LaunchOutcome::Failed(PaneStartFailure::shell_start_failed(&cause)),
            DriveTransport::LaunchExec { errno: None },
            true,
        ),
        (
            LaunchOutcome::Failed(PaneStartFailure::directory_unreadable("/".into(), &cause)),
            DriveTransport::LaunchDirectory { errno: None },
            true,
        ),
    ] {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("drive");
        let pane = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let public = app.state.pane(pane).expect("pane").public_id().to_string();
        app.insert_idle_test_runtime(pane);
        let (mut record, _, _) = launch(Agent::Claude);
        record.runtime = app.test_runtime(pane).generation();
        app.drive.0.insert(pane, record);
        assert!(app.handle_pane_launch_settled(
            pane,
            LaunchSettlement {
                kind: LaunchKind::Agent,
                outcome,
            },
        ));
        let ResponseResult::Drive(status) = app.drive_read(&public).expect("read") else {
            panic!("drive")
        };
        assert_eq!(status.launch, DriveLaunch::Failed);
        assert!(status.submission.is_some() && status.submission == status.origin);
        assert_eq!(status.transport, Some(transport));
        assert_eq!(status.launch_refused, refused);
        assert_eq!(status.acceptance, Acceptance::Unknown);
    }
    assert!(Prompt::new(" ").is_err());
    assert!(Prompt::new("nul\0").is_err());
}

#[tokio::test]
async fn a_stale_owner_event_does_not_close_the_current_hook() {
    let _env = IsolatedEnv::new();
    let mut app = App::new(&shepr_config::ServerConfig::default());
    let workspace = shepr_mux::workspace::Workspace::test_new("drive");
    let pane = workspace.tree().root();
    app.state.test_set_workspaces(vec![workspace]);
    app.insert_idle_test_runtime(pane);
    let now = app.clock.now;
    let current = app.test_owner_event(pane, Some(Agent::Claude), 3, now);
    app.handle_internal_event(current);
    let observation = app
        .state
        .terminal(pane)
        .expect("pane")
        .owner_observation()
        .expect("owner");
    let evidence = ReportEvidence {
        observation,
        peer: Peer::Sole(observation.owner.expect("Claude")),
    };
    let view = View {
        owner: Some(observation),
        session: None,
        release: true,
    };
    let mut record = Record::empty(observation.runtime);
    record
        .observe(turn(Agent::Claude, 1, None), &evidence, &view)
        .expect("manual");
    let mut rx = channel(&mut record);
    app.drive.0.insert(pane, record);
    for tenure in [2, 4] {
        let event = app.test_owner_event(pane, Some(Agent::Codex), tenure, now);
        app.handle_internal_event(event);
        assert_eq!(
            rx.try_recv(),
            Err(if tenure == 2 {
                oneshot::error::TryRecvError::Empty
            } else {
                oneshot::error::TryRecvError::Closed
            })
        );
    }
}

#[tokio::test]
async fn an_older_completion_can_prove_exact_delivery_without_replacing_a_newer_one() {
    let (mut record, evidence, view) = launch(Agent::Claude);
    let first = pending(&record).expect("pending");
    let other = fixture_prompt("first", 2).message();
    record
        .observe(turn(Agent::Claude, 10, Some(other)), &evidence, &view)
        .expect("latest");
    let _hold = channel(&mut record);
    for wrong in [None, Some("first"), Some(first.trim_end_matches("first"))] {
        assert!(
            record
                .observe(
                    turn(Agent::Claude, 9, wrong.map(str::to_owned)),
                    &evidence,
                    &view
                )
                .is_err()
        );
        assert!(pending(&record).is_some());
    }
    assert!(
        record
            .observe(turn(Agent::Claude, 9, Some(first)), &evidence, &view)
            .is_err()
    );
    assert!(pending(&record).is_none());
    let current = record.current(&view).expect("current");
    assert_eq!(current.reply.as_deref(), Some("reply 10"));
    assert!(current.available(&view).is_some());
}

#[tokio::test]
async fn a_dev_stop_needs_both_the_launched_process_and_its_original_session() {
    let (mut record, evidence, mut view) = launch(Agent::Claude);
    let original = |seq| turn(Agent::Claude, seq, None);
    record
        .observe(original(1), &evidence, &view)
        .expect("original");
    let mut rx = channel(&mut record);
    let mut stop = turn(Agent::Claude, 3, pending(&record));
    stop.session = OTHER.into();
    assert!(record.observe(stop, &evidence, &view).is_err());
    assert_eq!(rx.try_recv(), Err(oneshot::error::TryRecvError::Closed));
    assert!(record.observe(original(2), &evidence, &view).is_err());
    assert!(record.live.is_none());
    assert!(!record.launch.as_ref().expect("launch").visible(&view));
    record
        .observe(original(4), &evidence, &view)
        .expect("return");
    assert!(record.launch.as_ref().expect("launch").visible(&view));
    let sibling = proof(record.runtime, process(Agent::Claude, 43), 2);
    view.owner = Some(sibling.observation);
    let stop = turn(Agent::Claude, 5, pending(&record));
    assert!(record.observe(stop, &sibling, &view).is_err());
    assert!(pending(&record).is_some() && record.current(&view).is_none());
    assert_eq!(
        record.live.as_ref().expect("unchanged").reply.as_deref(),
        Some("reply 4")
    );
}

#[tokio::test]
async fn a_confirmed_return_restores_the_origin_but_not_the_other_reply() {
    let (mut record, evidence, mut view) = launch(Agent::Claude);
    view.release = true;
    view.session = Some((Agent::Claude, OTHER.into()));
    let mut stop = turn(Agent::Claude, 1, None);
    stop.session = OTHER.into();
    record.observe(stop, &evidence, &view).expect("clear");
    let launch = record.launch.as_ref().expect("launch");
    assert!(!launch.visible(&view));
    assert!(record.current(&view).is_some());
    view.session = Some((Agent::Claude, FIRST.into()));
    assert!(launch.visible(&view));
    assert!(record.current(&view).is_none());
}

#[tokio::test]
async fn late_write_cannot_settle_a_new_stop_submission() {
    let (mut record, evidence, view) = launch(Agent::Claude);
    let send = |record: &mut Record, seq| {
        record
            .observe(turn(Agent::Claude, seq, None), &evidence, &view)
            .expect("new Stop without receipt");
        let mut rx = channel(record);
        record
            .send(fixture_prompt("next", seq + 1), || view.owner)
            .expect("handoff");
        assert_eq!(rx.try_recv().ok(), pending(record));
        record
            .latest
            .as_ref()
            .expect("latest")
            .prompt
            .transport
            .clone()
            .expect("slot")
    };
    let first = send(&mut record, 1);
    let second = send(&mut record, 2);
    let latest = &record.latest.as_ref().expect("latest").prompt;
    first.set(DriveTransport::Written).expect("late result");
    assert_eq!(latest.transport(), Some(DriveTransport::Pending));
    second.set(DriveTransport::WriteTimeout).expect("result");
    assert_eq!(latest.transport(), Some(DriveTransport::WriteTimeout));
    assert!(pending(&record).is_some());
}
