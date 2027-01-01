//! The attachment shared by both hosts. Validate supervisors before probing
//! geometry, then handshake before the terminal host enters raw mode.
use crate::client_loop::EventQueue;
use crate::endpoint::connection_io::{AttachFailure, EndpointConnectionIo, Opening};
use crate::errors::{ClientRunError, endpoint_setup_launch_error};
use crate::events::ClientLoopEvent;
use crate::host::Host;
use crate::limits::CLIENT_EVENT_QUEUE_CAPACITY;
use crate::shell_runtime::view_geometry;
use crate::state::ClientState;
use crate::{endpoint, shell};
use shepr_protocol::ClientMessage;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(crate) enum Presentation {
    Surface { mouse_capture: bool },
    Observer,
}

pub(crate) struct Prepared {
    launch_now: Instant,
    initial: LocalAtLaunch,
    pub(crate) supervisors: endpoint::EndpointSupervisors,
    machines: Vec<shepr_config::MachineConfig>,
    local_failure_policy: endpoint::LocalFailurePolicy,
    /// `initial_host_geometry`'s geometry, bounded once
    /// (`terminal_geometry::bounded_cell_geometry`) for the first attach and the client state.
    pub(crate) initial_geometry: shepr_core::geometry::HostGeometry,
    pub(crate) event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    event_rx: tokio::sync::mpsc::Receiver<ClientLoopEvent>,
    address: shepr_paths::ServerAddress,
}
impl Prepared {
    /// The connectors are the fleet of this launch. The machines the shell
    /// lists come from them, so no entry can name another target than the one
    /// its supervisor connects to.
    pub(crate) fn connect<T>(
        paths: &shepr_paths::AppPaths,
        connectors: Vec<shepr_remote::MachineSshConnector>,
        presentation: Presentation,
        geometry: impl FnOnce() -> std::io::Result<(
            T,
            shepr_core::geometry::HostGeometry,
            shepr_protocol::ClientSurfaceSize,
        )>,
    ) -> Result<(Self, T), ClientRunError> {
        let address = paths.server_address();
        crate::logging::startup();
        shepr_platform::structured_log!(
            INFO,
            event = endpoint.connection,
            outcome = Started,
            endpoint = "local",
            "connecting to server"
        );

        let machines: Vec<_> = connectors
            .iter()
            .map(|connector| connector.machine().clone())
            .collect();
        let local_failure_policy = match presentation {
            Presentation::Surface { .. } => endpoint::LocalFailurePolicy::for_machines(&machines),
            Presentation::Observer => endpoint::LocalFailurePolicy::Reconnect,
        };
        // A machine whose connector cannot be built fails the launch here, before the Local
        // handshake and before the terminal is taken.
        // client-clock-sample-ok: supervisor creation time, before terminal ownership.
        let launch_now = Instant::now();
        let supervisors = endpoint::EndpointSupervisors::new(connectors, launch_now)
            .map_err(|error| endpoint_setup_launch_error(&error))?;
        let (event_tx, event_rx) =
            tokio::sync::mpsc::channel::<ClientLoopEvent>(CLIENT_EVENT_QUEUE_CAPACITY);

        let (host, initial_geometry, shell_surface_size) = geometry()?;
        // Healthy Local attaches directly; only an actual failure enters background recovery.
        let local_generation = endpoint::EndpointSupervisors::initial_local_generation();
        // A fleet observer starts every endpoint through the background
        // supervisor. Its hello never activates a surface, even briefly.
        let initial = if let Presentation::Surface { mouse_capture } = presentation {
            let initial_attach = Opening::Foreground(address).attach(
                endpoint::EndpointConnectOptions {
                    geometry: view_geometry(initial_geometry, shell_surface_size),
                    mouse_capture,
                },
                &event_tx,
                local_generation,
            );
            let reconnect_local = local_failure_policy.reconnects_local();
            match initial_attach {
                Ok(endpoint) => LocalAtLaunch::Attached {
                    endpoint,
                    generation: local_generation,
                },
                Err(failure) if reconnect_local => {
                    match &failure {
                        AttachFailure::Connection(error) => {
                            shepr_platform::structured_log!(WARN, event = client.local_probe, outcome = Unavailable, error_kind = ?error.kind(), "the local server is unavailable; keeping configured machines available");
                        }
                        AttachFailure::Handshake(error) => {
                            shepr_platform::structured_log!(WARN, event = client.local_handshake, outcome = Error, error_kind = ?error.kind(), "the local server handshake failed; keeping configured machines available");
                        }
                        AttachFailure::Setup(error) => {
                            shepr_platform::structured_log!(WARN, event = client.local_transport, outcome = Error, error_kind = ?error.kind(), "the local server transport setup failed; keeping configured machines available");
                        }
                    }
                    // The Local endpoint's first status comes from this real
                    // attach, not from the launch's `LaunchError`: the binary
                    // prints a launch failure taken with machines configured as a
                    // notice before the terminal is taken, and the attach here
                    // yields its own typed `AttachFailure`, so the status is
                    // not seeded from `LaunchError`.
                    LocalAtLaunch::Failed {
                        failure: failure.initial_failure(),
                        generation: local_generation,
                    }
                }
                Err(failure) => return Err(failure.into_launch_error()),
            }
        } else {
            LocalAtLaunch::Failed {
                failure: None,
                generation: local_generation,
            }
        };

        Ok((
            Self {
                launch_now,
                initial,
                supervisors,
                machines,
                local_failure_policy,
                initial_geometry,
                event_tx,
                event_rx,
                address: address.clone(),
            },
            host,
        ))
    }

    pub(crate) fn state<H>(&self, config: shell::ClientShellConfig, host: H) -> ClientState<H> {
        ClientState {
            host,
            host_theme_updates: Vec::new(),
            reported_geometry: self.initial_geometry,
            shell: Box::new(shell::ClientShellState::new_at(config, self.launch_now)),
            repaint_pending: false,
            presentation_dirty: crate::state::PresentationDirty::Clean,
            pending_surface_patch: None,
        }
    }

    pub(crate) fn activate<H>(
        self,
        state: &mut ClientState<H>,
    ) -> (endpoint::EndpointHub, EventQueue)
    where
        ClientState<H>: Host,
    {
        // Geometry, the handshake and host setup can outlast a heartbeat.
        // Start health and Local supervision when the reader can run.
        // client-clock-sample-ok: activation of the first endpoint.
        self.activate_at(state, Instant::now())
    }

    fn activate_at<H>(
        self,
        state: &mut ClientState<H>,
        now: Instant,
    ) -> (endpoint::EndpointHub, EventQueue)
    where
        ClientState<H>: Host,
    {
        let Self {
            launch_now: _,
            initial,
            mut supervisors,
            machines,
            local_failure_policy,
            initial_geometry,
            event_tx,
            event_rx,
            address,
        } = self;
        let (initial, local_generation, local_launch_state) = match initial {
            LocalAtLaunch::Attached {
                endpoint,
                generation,
            } => (Some(endpoint), generation, LocalLaunchState::Attached),
            LocalAtLaunch::Failed {
                failure,
                generation,
            } => (
                None,
                generation,
                failure.map_or(LocalLaunchState::Unreached, LocalLaunchState::Failed),
            ),
        };
        if !matches!(&local_launch_state, LocalLaunchState::Attached) {
            endpoint::mark_local_unavailable(&mut state.shell);
        }
        state.shell.set_host_cell(initial_geometry.cell());
        state.shell.set_machines(&machines);
        if let LocalLaunchState::Failed(failure) = &local_launch_state {
            let status = endpoint::EndpointFailureStatus::after_failure(failure);
            state
                .shell
                .set_endpoint_status(&endpoint::ClientEndpointId::Local, status);
        }
        let write_stream = if let Some(attached) = initial {
            state
                .shell
                .endpoint_connected(&endpoint::ClientEndpointId::Local, local_generation);
            let mut registry =
                endpoint::EndpointRegistry::new_at(attached.activate(), local_generation, now);
            registry.send_to(
                &endpoint::ClientEndpointId::Local,
                &ClientMessage::ClientShellFocus {
                    focused: state.shell.host_focus_baseline(),
                },
            );
            registry
        } else {
            endpoint::EndpointRegistry::empty()
        };
        if local_failure_policy.reconnects_local() {
            // A connection or a failed handshake or setup occupies the first generation, and
            // a failure is recorded as its outcome so the retry follows the normal backoff. An
            // unreached socket used no generation, so the supervisor attempts at once.
            let outcome = match &local_launch_state {
                LocalLaunchState::Attached => Some(Ok(local_generation)),
                LocalLaunchState::Failed(failure) => Some(Err(failure)),
                LocalLaunchState::Unreached => None,
            };
            supervisors.add_local(address, outcome, now);
        }
        match &local_launch_state {
            LocalLaunchState::Failed(failure) => {
                if failure.disposition().needs_attention() {
                    shepr_platform::structured_log!(WARN, event = endpoint.attempt, outcome = NeedsAttention, endpoint = "local", generation = %local_generation, error = ?failure.cause(), "endpoint needs attention");
                }
                state.present_notice(&shell::EndpointNotice::new(
                    endpoint::ClientEndpointId::Local,
                    shell::EndpointNoticeKind::StatusFailure(failure.to_string()),
                ));
            }
            LocalLaunchState::Unreached => state.mark_chrome_dirty(),
            LocalLaunchState::Attached => {}
        }
        state.present();
        let hub = endpoint::EndpointHub::new(write_stream, supervisors, local_failure_policy);

        (
            hub,
            EventQueue {
                tx: event_tx,
                rx: event_rx,
            },
        )
    }
}

// A refused or deferred local attach leaves no failure to report. The
// supervisor tries it at once. A failed handshake or setup carries one.
enum LocalAtLaunch {
    Attached {
        endpoint: EndpointConnectionIo,
        generation: shepr_protocol::ConnectionGeneration,
    },
    Failed {
        failure: Option<shepr_launch::EndpointFailure>,
        generation: shepr_protocol::ConnectionGeneration,
    },
}

enum LocalLaunchState {
    Attached,
    /// The socket could not be reached; no attempt outcome is recorded, so the supervisor
    /// starts its first attempt at once.
    Unreached,
    Failed(shepr_launch::EndpointFailure),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::{HEARTBEAT_INTERVAL, HEARTBEAT_TIMEOUT};
    use shepr_protocol::ServerMessage;
    use shepr_protocol::endpoint::EndpointServerWelcome;
    use shepr_test_fixtures::AppPathsFixture as _;
    use std::io::Write as _;

    #[test]
    fn slow_host_setup_leaves_the_whole_initial_snapshot_window() {
        let env = shepr_test_support::IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::test_at(env.socket_root());
        std::fs::create_dir_all(paths.runtime_dir()).expect("runtime directory");
        let socket = paths.server_address().socket();
        let listener = shepr_platform::ipc::bind_local_listener(socket).expect("local listener");
        let peer = std::thread::spawn(move || {
            let mut stream = listener.accept().expect("accept Local").0;
            shepr_protocol::preamble::read_preamble(&mut stream).expect("client preamble");
            let ClientMessage::EndpointHello(hello) =
                shepr_protocol::read_message(&mut stream).expect("hello")
            else {
                panic!("expected endpoint hello");
            };
            assert!(hello.surface_active);
            stream
                .write_all(&shepr_protocol::preamble::local_preamble())
                .expect("server preamble");
            shepr_protocol::write_message(
                &mut stream,
                &ServerMessage::EndpointWelcome(EndpointServerWelcome::accepted()),
            )
            .expect("welcome");
            stream
        });
        let mut state = ClientState::test_new();
        let (prepared, ()) = Prepared::connect(
            &paths,
            Vec::new(),
            Presentation::Surface {
                mouse_capture: false,
            },
            || {
                Ok((
                    (),
                    state.reported_geometry,
                    shepr_protocol::ClientSurfaceSize { cols: 80, rows: 24 },
                ))
            },
        )
        .expect("prepare Local");
        let _silent_peer = peer.join().expect("accepted Local");
        let activated = prepared.launch_now + HEARTBEAT_TIMEOUT + HEARTBEAT_INTERVAL;
        let (mut hub, _events) = prepared.activate_at(&mut state, activated);
        let registry = hub.registry_mut();
        assert_eq!(
            registry.next_service_deadline(activated),
            Some(activated + HEARTBEAT_INTERVAL)
        );
        registry.tick_health(activated + HEARTBEAT_INTERVAL);
        assert!(registry.take_failures().is_empty());
        assert_eq!(
            registry.next_service_deadline(activated + HEARTBEAT_INTERVAL),
            Some(activated + HEARTBEAT_TIMEOUT)
        );
        registry.tick_health(activated + HEARTBEAT_TIMEOUT);
        assert_eq!(registry.take_failures().len(), 1);
    }
}
