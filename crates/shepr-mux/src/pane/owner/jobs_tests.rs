//! Real job control without a detector racing the observations under test.
use super::*;
use shepr_test_support::{IsolatedEnv, fixture};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONTROL: &str = "SHEPR_TEST_JOB_CONTROL";
const WAIT: Duration = Duration::from_secs(10);

#[test]
#[ignore = "PTY session leader for the handover test"]
fn shell() {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;

    let env = IsolatedEnv::new();
    let Some(path) = env.get(CONTROL) else { return };
    // The shell must remain controllable while either sibling owns the PTY.
    let mut control = std::os::unix::net::UnixStream::connect(path).expect("control");
    control.set_read_timeout(Some(WAIT)).expect("timeout");
    // SAFETY: this isolated shell needs to set the foreground from the background.
    unsafe {
        libc::signal(libc::SIGTTOU, libc::SIG_IGN);
    }
    let mut jobs = ["claude", "codex"].map(|name| {
        let child = fixture::command(&[fixture::Step::Sleep(WAIT)])
            .arg0(name)
            .process_group(0)
            .spawn()
            .expect("agent");
        control.write_all(&child.id().to_le_bytes()).expect("pid");
        child
    });
    let mut index = [0];
    while control.read_exact(&mut index).is_ok() {
        let Some(job) = jobs.get(usize::from(index[0])) else {
            break;
        };
        let group = Pid::new(job.id()).expect("pid").as_pid_t();
        // SAFETY: stdin is this session's controlling terminal.
        assert_eq!(unsafe { libc::tcsetpgrp(0, group) }, 0);
        control.write_all(&index).expect("switched");
    }
    for job in &mut jobs {
        job.kill().expect("stop");
        job.wait().expect("reap");
    }
}

async fn foreground(control: &mut tokio::net::UnixStream, index: u8) {
    control.write_u8(index).await.expect("select");
    assert_eq!(control.read_u8().await.expect("switch"), index);
}

#[tokio::test]
async fn session_probe_follows_handover_and_lost_middle_observation_ends_tenure() {
    use shepr_core::{absolute_path::AbsolutePath, env::EnvVar, geometry::PaneGeometry};
    let env = IsolatedEnv::new();
    let path = env.socket_root().join("jobs");
    let listener = tokio::net::UnixListener::bind(&path).expect("listen");
    let exe = shepr_platform::launch_executable().expect("test executable");
    let mut cmd = shepr_pty::PtyCommand::interactive_shell(&fixture::resolved_shell(&exe), false)
        .with_inherited_env([(CONTROL.into(), path.into_os_string())].into());
    cmd.env(EnvVar::Path, env.path());
    cmd.cwd(&AbsolutePath::new(env.path()).expect("cwd"));
    cmd.agent(
        exe.to_str().expect("path"),
        vec![
            "--ignored".into(),
            "--exact".into(),
            "pane::owner::jobs_tests::shell".into(),
        ],
    );
    let (_launch, deliver) = shepr_test_support::launch_status();
    let mut spawned =
        shepr_pty::backend::spawn_pty(PaneGeometry::cells_only(80, 24), &cmd, deliver)
            .expect("pty");
    let target = ReportTarget {
        root: spawned.child.process_id(),
        child: Arc::new(ChildLiveness::running_with_handle(spawned.child.handle())),
        watch: Arc::new(OwnerWatch::new(RuntimeGeneration::alloc())),
        ending: Arc::default(),
    };
    tokio::time::timeout(WAIT, async {
        let (mut control, _) = listener.accept().await.expect("shell");
        let a = Pid::new(control.read_u32_le().await.expect("A")).expect("pid");
        let b = Pid::new(control.read_u32_le().await.expect("B")).expect("pid");
        let pin = |pid| Some(ProcessHandle::open(pid).expect("pin"));
        let deadline = Instant::now() + WAIT;
        foreground(&mut control, 0).await;
        let first = target
            .probe(pin(b), false, deadline)
            .await
            .expect("state probe");
        assert_eq!(first.observation.owner.expect("foreground").process.pid, a);
        let mut terminal = crate::terminal::TerminalState::new(AbsolutePath::root());
        let seed = shepr_agent::resume::PersistedAgentSession::new(
            shepr_agent::AgentSource::parse("shepr:claude").expect("source"),
            shepr_agent::resume::AgentSessionRef::id("original").expect("id"),
        )
        .expect("session");
        terminal.ownership_mut().seed_restore(seed.clone());
        terminal.observe_owner(first.observation);
        assert_eq!(terminal.ownership().persisted_agent_session(), Some(&seed));
        let Peer::Sole(sibling) = first.peer else {
            panic!("background sibling")
        };
        assert_eq!(sibling.process.pid, b);
        let session = target.probe(pin(b), true, deadline);
        tokio::pin!(session);
        // Only this probe can advance the revision. Its first attempt must
        // see B in the background and leave the session request pending.
        tokio::select! {
            result = &mut session => panic!("early result {result:?}"),
            () = async {
                while target.current() == Some(first.observation) {
                    tokio::task::yield_now().await;
                }
            } => {}
        }
        assert_eq!(
            target.current().expect("retry").owner,
            first.observation.owner
        );
        foreground(&mut control, 1).await;
        let middle = session.await.expect("handover");
        assert_eq!(middle.observation.owner, Some(sibling));
        assert_eq!(middle.peer, Peer::Sole(sibling));
        // No consumer sees B. A's process is identical but its authority is new.
        foreground(&mut control, 0).await;
        let last = target.probe(pin(a), false, deadline).await.expect("return");
        assert_eq!(first.observation.owner, last.observation.owner);
        assert_eq!(last.observation.tenure, first.observation.tenure + 2);
        assert!(!last.observation.same_tenure(first.observation));
        assert!(terminal.observe_owner(last.observation).is_some());
        assert!(terminal.ownership().persisted_agent_session().is_none());
        assert!(terminal.observe_owner(middle.observation).is_none());
    })
    .await
    .expect("job control deadline");
    assert!(spawned.child.wait().expect("shell").success());
}
