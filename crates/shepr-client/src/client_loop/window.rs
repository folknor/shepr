//! Window adapter. No terminal setup, preference files, ANSI, stdin threads,
//! signal handlers, global panic hook or GPUI objects on the session worker.
use super::{ClientLoop, ClientLoopAction, LoopSignals};
use crate::attach::Prepared;
use crate::events::{ClientLoopEvent, ParsedHostInput};
use crate::host::{Host, HostEffect};
use crate::shell::{ClientShellConfig, ClientShellInput};
use crate::shell_runtime::finish_client_shell_input;
use crate::state::{ClientState, PresentationDirty};
use crate::{ClientRunError, EndpointView, LoopExit, WindowAction, WindowView};
use shepr_config::ValidatedClientConfig;
use shepr_core::geometry::HostGeometry;
use shepr_protocol::ClientSurfaceSize;
use std::time::Instant;

#[derive(Default)]
pub struct WindowUpdate {
    /// Accepted requests whose reply failed, expired or was lost with the connection.
    /// Delivery is unknown. Never replay a mutation on this evidence.
    pub lost_replies: Vec<(shepr_protocol::command::CommandKind, u64)>,
    pub interrupts: Vec<shepr_protocol::command::InterruptReply>,
    pub observed: Vec<shepr_protocol::command::ObserverReply>,
    pub master: Vec<shepr_protocol::command::MasterMessage>,
    pub names: Vec<shepr_protocol::names::Answer>,
    pub redraw: bool,
    pub clipboard: Option<Vec<u8>>,
}

struct Window {
    bindings: std::sync::Arc<shepr_config::WindowBindings>,
    detached: bool,
    mouse_capture: bool,
    capture_active: bool,
    pending: WindowUpdate,
}

fn size(grid: HostGeometry) -> ClientSurfaceSize {
    ClientShellConfig::surface_size(ratatui::layout::Rect::new(0, 0, grid.cols(), grid.rows()))
}

// Every hello carries a valid grid, including inactive background connections.
// The observer never promotes one to a surface. See the hub's observer
// reconnect test and the server's observer_preserves_desktop_geometry_and_pins_the_runtime.
fn observer_placeholder() -> HostGeometry {
    use shepr_core::geometry::{GridSize, HostCell};
    HostGeometry::new(GridSize::clamped(80, 24), HostCell::Unknown)
}

impl Host for ClientState<Window> {
    fn surface_size(_: &crate::shell::ClientShellState, grid: HostGeometry) -> ClientSurfaceSize {
        size(grid)
    }
    fn mouse_capture(&self) -> bool {
        self.host.mouse_capture
    }
    fn effect(&mut self, effect: HostEffect) -> Result<(), LoopExit> {
        match effect {
            HostEffect::Clipboard(bytes) | HostEffect::Copy(bytes) => {
                self.host.pending.clipboard = Some(bytes);
            }
            HostEffect::Mouse(mode) => {
                self.host.capture_active = mode != shepr_term::mouse::HostMouseCapture::Off;
            }
            HostEffect::Clear => self.host.capture_active = self.host.mouse_capture,
            // These ask an outer terminal to change its input encoding.
            HostEffect::Keyboard(_) | HostEffect::Resize => {}
        }
        Ok(())
    }
    fn present(&mut self) {
        self.host
            .pending
            .interrupts
            .append(&mut self.shell.interrupts);
        self.host.pending.observed.append(&mut self.shell.observed);
        self.host.pending.master.append(&mut self.shell.master);
        self.host.pending.names.append(&mut self.shell.names);
        self.host.pending.redraw |= self.take_presentation_dirty() != PresentationDirty::Clean;
    }
    fn update_pending(&self) -> bool {
        !self.host.pending.interrupts.is_empty()
            || !self.host.pending.observed.is_empty()
            || !self.host.pending.master.is_empty()
            || !self.host.pending.names.is_empty()
            || self.host.pending.redraw
            || self.host.pending.clipboard.is_some()
    }
    fn stdin(&mut self, _: Vec<ParsedHostInput>, _: Instant) -> ClientShellInput {
        unreachable!("only the terminal host starts a stdin reader")
    }
}

/// A single owner drives this on a Tokio worker. Grid dimensions always mean
/// the pane area, with the window's chrome already subtracted.
pub struct WindowSession(ClientLoop<Window>);

impl WindowSession {
    /// Use the connectors admitted from this config. They decide which
    /// machines the window has. The GUI supplies bound (command, shortcut)
    /// pairs from its Commands list for the same validated configuration.
    pub fn fleet(
        config: &ValidatedClientConfig,
        grid: HostGeometry,
        connectors: Vec<shepr_remote::MachineSshConnector>,
        help_rows: Vec<(String, String)>,
    ) -> Result<Self, ClientRunError> {
        Self::connect(
            config,
            grid,
            connectors,
            help_rows,
            crate::attach::Presentation::Surface {
                mouse_capture: config.ui().mouse_capture,
            },
        )
    }

    /// Subscribe to fleet snapshots without ever acquiring a surface,
    /// resizing a pane, or focusing one on any endpoint.
    pub fn observer(config: &ValidatedClientConfig) -> Result<Self, ClientRunError> {
        let connectors = crate::admitted_connectors(config)?;
        Self::connect(
            config,
            observer_placeholder(),
            connectors,
            Vec::new(),
            crate::attach::Presentation::Observer,
        )
    }

    fn connect(
        config: &ValidatedClientConfig,
        grid: HostGeometry,
        connectors: Vec<shepr_remote::MachineSshConnector>,
        help_rows: Vec<(String, String)>,
        presentation: crate::attach::Presentation,
    ) -> Result<Self, ClientRunError> {
        let observing = matches!(presentation, crate::attach::Presentation::Observer);
        let grid = crate::terminal_geometry::bounded_cell_geometry(grid);
        let mouse_capture = config.ui().mouse_capture;
        let (mut prepared, ()) =
            Prepared::connect(config.paths(), connectors, presentation, || {
                Ok(((), grid, size(grid)))
            })?;
        let mut shell_config = ClientShellConfig::from_validated_config(config);
        shell_config.set_window_bindings(config.window_keys.shell(), help_rows);
        prepared.supervisors.window_login = true;
        let mut state = prepared.state(
            shell_config,
            Window {
                bindings: std::sync::Arc::clone(&config.window_keys),
                detached: false,
                mouse_capture,
                capture_active: mouse_capture,
                pending: WindowUpdate::default(),
            },
        );
        let (mut hub, events) = prepared.activate(&mut state);
        hub.lost_replies = Some(Vec::new());
        hub.observing = observing;
        Ok(Self(ClientLoop::new(
            state,
            hub,
            LoopSignals {
                should_quit: Default::default(),
                fatal: Default::default(),
            },
            events,
        )))
    }

    /// Share the validated launch bindings with the window shortcut handler.
    pub fn bindings(&self) -> std::sync::Arc<shepr_config::WindowBindings> {
        std::sync::Arc::clone(&self.0.state.host.bindings)
    }

    /// Accounts and the public reset from the same connected machines.
    pub fn usage(
        &self,
    ) -> (
        Vec<crate::usage::Account>,
        Option<shepr_protocol::usage::CodexReset>,
    ) {
        crate::usage::fleet_usage(self.0.state.shell.live_hosts())
    }

    pub fn endpoints(&self) -> impl Iterator<Item = EndpointView<'_>> {
        self.0.state.shell.window_endpoints()
    }
    pub fn agents(&self) -> impl Iterator<Item = crate::AgentView<'_>> {
        self.0.state.shell.window_agents()
    }
    /// Compose pane cells, selection, copy cursor and transient shell UI together.
    /// Return the receipt once GPUI has painted this frame.
    pub fn frame(&self) -> Option<crate::WindowFrame> {
        let size = size(self.0.state.reported_geometry);
        self.0.state.shell.window_frame(size.cols, size.rows)
    }
    /// Belongs to the window, so it is current while no frame is composed.
    pub fn sidebar_collapsed(&self) -> bool {
        self.0.state.shell.sidebar_collapsed()
    }
    /// The same divider a press would grab, or the one already being dragged.
    pub fn split_cursor(&self) -> Option<shepr_protocol::PaneSurfaceSplitDirection> {
        let state = &self.0.state;
        if !state.host.capture_active {
            return None;
        }
        state.shell.split_cursor()
    }

    pub fn view(&self) -> WindowView<'_> {
        self.0.state.shell.window_view()
    }
    /// Cancel safe in select with window actions. Reconciliation can itself
    /// publish an update, even if the server never sends another byte.
    pub async fn next_update(&mut self) -> Result<Option<WindowUpdate>, LoopExit> {
        loop {
            if self.0.state.host.detached || self.0.step().await? != ClientLoopAction::NextEvent {
                return Ok(None);
            }
            if let Some(lost) = &mut self.0.hub.lost_replies {
                self.0.state.host.pending.lost_replies.append(lost);
            }
            if self.0.state.update_pending() || !self.0.state.host.pending.lost_replies.is_empty() {
                return Ok(Some(std::mem::take(&mut self.0.state.host.pending)));
            }
        }
    }

    /// False for a stale target. Success means dispatched, not acknowledged.
    pub fn dispatch(&mut self, action: WindowAction, now: Instant) -> Result<bool, LoopExit> {
        let state = &mut self.0.state;
        // GPUI always delivers pointer events. Mirror the outer terminal's
        // capture mode, including a focused application's temporary request.
        if !state.host.capture_active
            && matches!(
                action,
                WindowAction::Host(_, crate::WindowInput::Mouse { .. })
            )
        {
            return Ok(false);
        }
        state.shell.now = now;
        let Some(outcome) = state.shell.window_action(action) else {
            return Ok(false);
        };
        state.host.detached = finish_client_shell_input(state, outcome, &mut self.0.hub, now)?
            == crate::shell_runtime::ShellInputDisposition::Detach;
        state.present();
        Ok(true)
    }

    /// Release a cancelled waiter. The server may already have acted on the request.
    pub fn forget_reply(&mut self, kind: shepr_protocol::command::CommandKind, id: u64) {
        self.0.hub.forget_reply(kind, id);
    }

    /// Recheck the live destination, then send one finished dictation. False
    /// means nothing was sent. The server checks that this client still shows
    /// the pane and answers on `WindowUpdate.observed`.
    pub fn speech(
        &mut self,
        destination: &crate::WindowDestination,
        id: u64,
        event: shepr_protocol::ClientPaneInputEvent,
    ) -> bool {
        use shepr_protocol::command::{ObserverAction, ObserverRequest};
        let Some((target, pane_id)) = self.0.state.shell.speech_target(destination) else {
            return false;
        };
        let request = ObserverRequest {
            id,
            pane_id,
            runtime: None,
            action: ObserverAction::Speak(event),
        };
        self.0.hub.observe(target, request)
    }

    /// A surface may check a Master report on a connected machine, even
    /// while parked. Keep general observer requests behind observer mode.
    pub fn verify_follow(
        &mut self,
        target: &crate::WindowTarget,
        link: &crate::MasterPane,
        id: u64,
    ) -> bool {
        let Some(request) = link.probe(target.boot_id(), id) else {
            return false;
        };
        self.endpoints().any(|e| {
            e.target.as_ref() == Some(target) && e.label.eq_ignore_ascii_case(&link.machine)
        }) && self.0.hub.observe(target, request)
    }

    /// Request a text snapshot or deliver one input to the inspected pane.
    pub fn observe(
        &mut self,
        target: &crate::WindowTarget,
        q: shepr_protocol::command::ObserverRequest,
    ) -> bool {
        self.0.hub.observing
            && self.endpoints().any(|e| e.target.as_ref() == Some(target))
            && self.0.hub.observe(target, q)
    }

    /// A pinned background request. Results arrive on WindowUpdate.master.
    pub fn master(
        &mut self,
        target: &crate::WindowTarget,
        q: shepr_protocol::command::MasterMessage,
    ) -> bool {
        if !self.endpoints().any(|e| e.target.as_ref() == Some(target)) {
            return false;
        }
        self.0.hub.master(target, q)
    }

    /// Works on a connected background machine without moving the view.
    pub fn names(&mut self, target: &crate::WindowTarget, q: shepr_protocol::names::Query) -> bool {
        if !self.endpoints().any(|e| e.target.as_ref() == Some(target)) {
            return false;
        }
        self.0.hub.names(target, q)
    }
    /// One owner key for the displayed work. A true result means only
    /// dispatch. Await the matching id in WindowUpdate.interrupts.
    pub fn interrupt(
        &mut self,
        target: &crate::WindowTarget,
        agent: &shepr_protocol::ClientShellAgent,
        id: u64,
    ) -> bool {
        if agent.agent_status != shepr_protocol::AgentStatus::Working
            || !self.endpoints().any(|e| {
                e.target.as_ref() == Some(target)
                    && Some(e.id) == self.view().live
                    && e.snapshot.is_some_and(|s| {
                        s.focused_pane_id == Some(agent.pane_id)
                            && s.agents.iter().any(|a| {
                                a.pane_id == agent.pane_id
                                    && a.agent == agent.agent
                                    && a.agent_status == agent.agent_status
                                    && a.state_change_seq == agent.state_change_seq
                            })
                    })
            })
        {
            return false;
        }
        self.0.hub.interrupt(
            target,
            shepr_protocol::command::InterruptParams {
                id,
                pane_id: agent.pane_id,
                agent: agent.agent,
                state_change_seq: agent.state_change_seq,
            },
        )
    }
    pub fn resize(&mut self, grid: HostGeometry, now: Instant) -> Result<(), LoopExit> {
        self.0.handle_event(ClientLoopEvent::Resize(grid), now)?;
        Ok(())
    }
    pub fn detach(mut self) {
        self.0.hub.detach(&self.0.state.shell);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::endpoints::{snapshot, surface};
    use crate::{ClientEndpointId, ClientEndpointStatus};
    use shepr_core::geometry::{GridSize, HostCell};
    use shepr_protocol::{
        ClientMessage, ServerMessage,
        command::{EndpointAppCommand, EndpointCommand, PaneTarget},
        read_message, write_message,
    };
    use shepr_test_fixtures::{AppPathsFixture as _, ValidatedClientConfigFixture as _};
    use std::io::Write as _;
    use std::time::Duration;

    #[tokio::test]
    async fn window_rejects_painted_input_after_same_boot_reconnect() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set(shepr_core::env::EnvVar::Path, env.home());
        let scratch = shepr_test_support::ScratchDir::new("window");
        use std::os::fd::AsRawFd as _;
        // Keep the expanded OpenSSH control path below the Unix socket limit.
        let dir = std::fs::File::open(scratch.path()).expect("scratch");
        let root = std::path::PathBuf::from(format!("/proc/self/fd/{}/r", dir.as_raw_fd()));
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(root.join("runtime"))
            .expect("runtime");
        let paths = shepr_paths::AppPaths::test_at(&root);
        let socket = paths.server_address().socket();
        std::fs::create_dir_all(socket.parent().expect("runtime")).expect("create runtime");
        let listener = shepr_platform::ipc::bind_local_listener(socket).expect("bind");
        let config = ValidatedClientConfig::test_from_config_with_paths(
            shepr_config::ClientConfig {
                machines: vec![shepr_config::MachineConfig {
                    label: shepr_config::MachineLabel::parse("other").expect("machine"),
                    ssh: shepr_config::SshTarget::parse("other").expect("target"),
                    palette: shepr_config::DEFAULT_LOCAL_HUE,
                }],
                ..Default::default()
            },
            None,
            paths,
        );
        let grid = HostGeometry::new(GridSize::clamped(82, 26), HostCell::Unknown);
        let local = ClientEndpointId::Local;
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .expect("timeout");
            shepr_protocol::preamble::read_preamble(&mut stream).expect("build");
            let ClientMessage::EndpointHello(hello) = read_message(&mut stream).expect("hello")
            else {
                panic!("expected hello")
            };
            assert_eq!(hello.geometry.grid(), grid.grid());
            assert!(hello.surface_active);
            stream
                .write_all(&shepr_protocol::preamble::local_preamble())
                .expect("preamble");
            let mut first = snapshot(&local, 1);
            first.agents.push(shepr_protocol::ClientShellAgent {
                pane_id: first.focused_pane_id.expect("focused"),
                agent: shepr_config::ConfigAgent::Codex,
                terminal_title: None,
                terminal_title_stripped: None,
                agent_status: shepr_protocol::AgentStatus::Working,
                state_change_seq: shepr_test_fixtures::counter_at(5),
            });
            for message in [
                ServerMessage::EndpointWelcome(
                    shepr_protocol::endpoint::EndpointServerWelcome::Accepted,
                ),
                ServerMessage::PaneSurface(surface(&local, 1, size(grid), "OK")),
                ServerMessage::EndpointSnapshot(first),
            ] {
                write_message(&mut stream, &message).expect("server message");
            }
            assert!(matches!(
                read_message(&mut stream),
                Ok(ClientMessage::ClientShellFocus { focused: true })
            ));
            use shepr_term::mouse::HostMouseCapture;
            for mode in [HostMouseCapture::Off, HostMouseCapture::Cells] {
                write_message(&mut stream, &ServerMessage::MouseCapture { mode }).expect("capture");
                write_message(&mut stream, &ServerMessage::Clipboard { data: vec![1] })
                    .expect("barrier");
            }
            for expected in [
                shepr_protocol::ClientPaneInputEvent::TextCommit("ime".into()),
                shepr_protocol::ClientPaneInputEvent::Paste("paste".into()),
            ] {
                let ClientMessage::ClientShellPaneInput { pane_id, events } =
                    read_message(&mut stream).expect("input")
                else {
                    panic!("expected pane input")
                };
                assert_eq!(Some(pane_id), snapshot(&local, 1).focused_pane_id);
                assert_eq!(events, [expected]);
            }
            let ClientMessage::ClientShellEndpointRequest {
                boot_id,
                request_id,
                command: EndpointCommand::Interrupt(params),
            } = read_message(&mut stream).expect("interrupt")
            else {
                panic!("typed interrupt")
            };
            assert_eq!(params.id, 8);
            assert_eq!(params.state_change_seq, shepr_test_fixtures::counter_at(5));
            write_message(
                &mut stream,
                &ServerMessage::ClientShellEndpointResponse {
                    boot_id,
                    request_id,
                    result: Ok(shepr_protocol::command::EndpointReply::Interrupt(
                        shepr_protocol::command::InterruptReply::new(params.id, Err("changed")),
                    )),
                },
            )
            .expect("interrupt reply");
            let ClientMessage::ClientShellEndpointRequest {
                boot_id,
                request_id,
                command: EndpointCommand::PaneClear(_),
            } = read_message(&mut stream).expect("command")
            else {
                panic!("expected pane clear")
            };
            write_message(
                &mut stream,
                &ServerMessage::ClientShellEndpointResponse {
                    boot_id,
                    request_id,
                    result: Ok(shepr_protocol::command::EndpointReply::Done),
                },
            )
            .expect("reply");
            write_message(
                &mut stream,
                &ServerMessage::Clipboard {
                    data: b"copy".to_vec(),
                },
            )
            .expect("clipboard");
            drop(stream);
            let (mut stream, _) = listener.accept().expect("reattach");
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .expect("timeout");
            shepr_protocol::preamble::read_preamble(&mut stream).expect("build");
            assert!(
                matches!(read_message(&mut stream), Ok(ClientMessage::EndpointHello(hello)) if !hello.surface_active)
            );
            stream
                .write_all(&shepr_protocol::preamble::local_preamble())
                .expect("preamble");
            write_message(
                &mut stream,
                &ServerMessage::EndpointWelcome(
                    shepr_protocol::endpoint::EndpointServerWelcome::Accepted,
                ),
            )
            .expect("welcome");
            write_message(
                &mut stream,
                &ServerMessage::EndpointSnapshot(snapshot(&local, 1)),
            )
            .expect("snapshot");
            let ClientMessage::ClientShellEndpointRequest {
                boot_id,
                request_id,
                command: EndpointCommand::ClientShellSurfaceSet(params),
            } = (loop {
                match read_message(&mut stream).expect("activate") {
                    ClientMessage::ClientShellResize { .. }
                    | ClientMessage::ClientShellFocus { focused: false } => {}
                    msg => break msg,
                }
            })
            else {
                panic!("activate")
            };
            assert!(params.active);
            for message in [
                ServerMessage::ClientShellEndpointResponse {
                    boot_id,
                    request_id,
                    result: Ok(
                        shepr_protocol::command::EndpointReply::ClientShellSurfaceSet {
                            active: true,
                            projection_revision: snapshot(&local, 2).revision,
                        },
                    ),
                },
                ServerMessage::EndpointSnapshot(snapshot(&local, 2)),
                ServerMessage::PaneSurface(surface(&local, 2, size(grid), "NEW")),
            ] {
                write_message(&mut stream, &message).expect("new frame");
            }
            let mut key_seen = false;
            loop {
                match read_message(&mut stream).expect("new input") {
                    ClientMessage::ClientShellFocus { .. } | ClientMessage::ReplayHostEffects => {}
                    ClientMessage::ClientShellPaneInput { events, .. } if !key_seen => {
                        assert!(matches!(
                            events.as_slice(),
                            [shepr_protocol::ClientPaneInputEvent::Key {
                                code: shepr_protocol::ClientKeyCode::Char('a'),
                                ..
                            }]
                        ));
                        key_seen = true;
                    }
                    ClientMessage::ClientShellPaneInput { events, .. } => {
                        assert_eq!(
                            events,
                            [shepr_protocol::ClientPaneInputEvent::Paste("fresh".into())]
                        );
                        break;
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
            write_message(
                &mut stream,
                &ServerMessage::Clipboard {
                    data: b"done".to_vec(),
                },
            )
            .expect("done");
        });
        let mut session = WindowSession::fleet(
            &config,
            grid,
            crate::admitted_connectors(&config).expect("admit"),
            Vec::new(),
        )
        .expect("attach");
        assert_eq!(session.endpoints().count(), 2);
        {
            use crate::host::{Host, HostEffect};
            let state = &mut session.0.state;
            let preference = state.host.mouse_capture;
            state.host.mouse_capture = false;
            state
                .effect(HostEffect::Mouse(
                    shepr_term::mouse::HostMouseCapture::Cells,
                ))
                .expect("application capture");
            assert!(state.host.capture_active);
            state.effect(HostEffect::Clear).expect("retire endpoint");
            assert!(!state.host.capture_active);
            state.host.mouse_capture = preference;
            state.effect(HostEffect::Clear).expect("restore preference");
        }
        tokio::time::timeout(Duration::from_secs(4), async {
            while session.view().paired.is_none() {
                session.next_update().await.expect("update").expect("open");
            }
            let (snapshot, frame) = session.view().paired.expect("paired");
            assert_eq!(frame.projection_revision, snapshot.revision);
            let pane_id = snapshot.focused_pane_id.expect("pane");
            let agent = snapshot.agents[0].clone();
            let painted = session.frame().expect("composed");
            assert_eq!(painted.frame.width(), grid.cols());
            assert!(
                session
                    .dispatch(WindowAction::Drawn(painted.receipt), Instant::now())
                    .expect("draw")
            );
            use shepr_term::mouse::HostMouseCapture;
            for mode in [HostMouseCapture::Off, HostMouseCapture::Cells] {
                loop {
                    let update = session.next_update().await.expect("capture").expect("open");
                    if update.clipboard.is_some() {
                        break;
                    }
                }
                let motion = crate::WindowInput::Mouse {
                    kind: shepr_protocol::ClientMouseKind::Moved,
                    modifiers: shepr_protocol::WireModifiers::NONE,
                    grid: HostGeometry::new(grid.grid(), HostCell::from_host(9, 20, true)),
                    x: 1,
                    y: 1,
                    primary: None,
                };
                assert_eq!(
                    session
                        .dispatch(
                            WindowAction::Host(painted.destination.clone(), motion),
                            Instant::now()
                        )
                        .expect("motion"),
                    mode != HostMouseCapture::Off
                );
            }
            for input in [
                crate::WindowInput::Commit("ime".into()),
                crate::WindowInput::Paste("paste".into()),
            ] {
                assert!(
                    session
                        .dispatch(
                            WindowAction::Host(painted.destination.clone(), input),
                            Instant::now()
                        )
                        .expect("input")
                );
            }
            let entry = session.endpoints().next().expect("local");
            assert_eq!(entry.status, ClientEndpointStatus::Online);
            let old = entry.target.expect("live");
            assert!(session.interrupt(&old, &agent, 8));
            loop {
                let update = session.next_update().await.expect("reply").expect("open");
                if let Some(reply) = update.interrupts.first() {
                    assert_eq!(reply.id, 8);
                    assert_eq!(
                        reply.clone().into_outcome(),
                        Some(shepr_protocol::command::InterruptOutcome::Refused(
                            "changed".into()
                        ))
                    );
                    break;
                }
            }
            assert!(
                session
                    .dispatch(
                        WindowAction::Command(
                            old.clone(),
                            EndpointAppCommand::PaneClear(PaneTarget { pane_id })
                        ),
                        Instant::now()
                    )
                    .expect("dispatch")
            );
            loop {
                if let Some(data) = session
                    .next_update()
                    .await
                    .expect("event")
                    .expect("open")
                    .clipboard
                {
                    assert_eq!(data, b"copy");
                    break;
                }
            }
            let fresh = loop {
                session
                    .next_update()
                    .await
                    .expect("reconnect")
                    .expect("open");
                if let Some(frame) = session.frame()
                    && frame.destination != painted.destination
                {
                    break frame;
                }
            };
            assert!(
                session
                    .dispatch(WindowAction::Drawn(fresh.receipt), Instant::now())
                    .expect("draw")
            );
            while let Some(frame) = session.frame() {
                if frame.destination.notice.is_none() {
                    break;
                }
                assert!(
                    session
                        .dispatch(frame.destination.dismiss(), Instant::now())
                        .expect("dismiss previous notice")
                );
            }
            assert!(!session.interrupt(&old, &agent, 9));
            let key = || {
                crate::WindowInput::Key(shepr_term::key::TerminalKey::new(
                    crossterm::event::KeyCode::Char('a'),
                    crossterm::event::KeyModifiers::NONE,
                ))
            };
            for input in [
                key(),
                crate::WindowInput::Commit("old".into()),
                crate::WindowInput::Paste("old".into()),
            ] {
                assert!(
                    !session
                        .dispatch(
                            WindowAction::Host(painted.destination.clone(), input),
                            Instant::now()
                        )
                        .expect("stale")
                );
            }
            assert!(
                session
                    .dispatch(
                        WindowAction::Host(
                            fresh.destination.clone(),
                            crate::WindowInput::Commit(
                                "x".repeat(shepr_protocol::MAX_INPUT_PAYLOAD + 1)
                            )
                        ),
                        Instant::now()
                    )
                    .expect("oversized")
            );
            assert!(
                session
                    .view()
                    .notice
                    .is_some_and(|(_, body)| body.contains("limit is")),
                "{:?}",
                session.view().notice
            );
            assert!(
                session
                    .dispatch(
                        WindowAction::Host(fresh.destination.clone(), key()),
                        Instant::now()
                    )
                    .expect("key")
            );
            assert!(
                session
                    .dispatch(
                        WindowAction::Host(
                            fresh.destination,
                            crate::WindowInput::Paste("fresh".into())
                        ),
                        Instant::now()
                    )
                    .expect("fresh")
            );
            while session
                .next_update()
                .await
                .expect("event")
                .expect("open")
                .clipboard
                .is_none()
            {}
        })
        .await
        .expect("session progressed");
        peer.join().expect("peer");
    }
}
