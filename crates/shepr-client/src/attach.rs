//! The attachment shared by both hosts. Validate supervisors before probing
//! geometry, then handshake before the terminal host enters raw mode.
use crate::client_loop::EventQueue;
use crate::endpoint::connection_io::{
    EndpointConnectionIo, LocalAttachFailure, attach_local_endpoint,
};
use crate::errors::{ClientRunError, endpoint_setup_launch_error};
use crate::events::ClientLoopEvent;
use crate::host::Host;
use crate::limits::CLIENT_EVENT_QUEUE_CAPACITY;
use crate::shell_runtime::view_geometry;
use crate::state::ClientState;
use crate::{endpoint, shell};
use shepr_protocol::ClientMessage;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) enum Presentation {
    Surface { mouse_capture: bool },
    Observer,
}

pub(crate) struct Prepared {
    launch_now: std::time::Instant,
    initial: LocalAtLaunch,
    pub(crate) supervisors: endpoint::EndpointSupervisors,
    machines: Vec<shepr_config::MachineConfig>,
    local_failure_policy: endpoint::LocalFailurePolicy,
    /// `initial_host_geometry`'s geometry, bounded once
    /// (`terminal_geometry::bounded_cell_geometry`) for the first attach and the client state.
    pub(crate) initial_geometry: shepr_core::geometry::HostGeometry,
    pub(crate) event_tx: tokio::sync::mpsc::Sender<ClientLoopEvent>,
    event_rx: tokio::sync::mpsc::Receiver<ClientLoopEvent>,
    paths: shepr_paths::AppPaths,
    local_mismatch_guidance: Arc<str>,
}
impl Prepared {
    pub(crate) fn connect<T>(
        paths: &shepr_paths::AppPaths,
        machines: &[shepr_config::MachineConfig],
        connectors: Vec<shepr_remote::MachineSshConnector>,
        presentation: Presentation,
        geometry: impl FnOnce() -> std::io::Result<(
            T,
            shepr_core::geometry::HostGeometry,
            shepr_protocol::ClientSurfaceSize,
        )>,
    ) -> Result<(Self, T), ClientRunError> {
        let socket_path = paths.server_address().socket().to_path_buf();
        let mismatch_guidance: Arc<str> =
            shepr_launch::guidance::build_mismatch_guidance(paths.server_address()).into();

        crate::logging::startup();
        shepr_platform::structured_log!(INFO, event = endpoint.connection, outcome = Started, path = %socket_path.display(), "connecting to server");

        // Both hosts also supply their shell configuration. Reject a stale
        // fleet even when its labels still match the current configuration.
        let admitted: Vec<_> = connectors
            .iter()
            .map(|connector| connector.machine().clone())
            .collect();
        if admitted.as_slice() != machines {
            return Err(endpoint_setup_launch_error(&std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "preflight connectors do not match configured machines",
            )));
        }
        let machines = admitted;
        let local_failure_policy = match presentation {
            Presentation::Surface { .. } => endpoint::LocalFailurePolicy::for_machines(&machines),
            Presentation::Observer => endpoint::LocalFailurePolicy::Reconnect,
        };
        // A machine whose connector cannot be built fails the launch here, before the Local
        // handshake and before the terminal is taken.
        // client-clock-sample-ok: supervisor creation time, before terminal ownership.
        let launch_now = std::time::Instant::now();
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
            let initial_attach = attach_local_endpoint(
                &socket_path,
                shepr_protocol::endpoint::EndpointClientHello {
                    geometry: view_geometry(initial_geometry, shell_surface_size),
                    mouse_capture,
                    // Local is the first shown endpoint; it can render as soon as the handshake completes.
                    surface_active: true,
                },
                &mismatch_guidance,
            )
            .and_then(|accepted| {
                EndpointConnectionIo::start(
                    accepted,
                    &event_tx,
                    endpoint::ClientEndpointId::Local,
                    local_generation,
                )
                .map_err(LocalAttachFailure::Setup)
            });
            let reconnect_local = local_failure_policy.reconnects_local();
            match initial_attach {
                Ok(endpoint) => LocalAtLaunch::Attached {
                    endpoint,
                    generation: local_generation,
                },
                Err(failure) if reconnect_local => {
                    match &failure {
                        LocalAttachFailure::Connection(error) => {
                            shepr_platform::structured_log!(WARN, event = client.local_probe, outcome = Unavailable, %error, "the local server is unavailable; keeping configured machines available");
                        }
                        LocalAttachFailure::Handshake(error) => {
                            shepr_platform::structured_log!(WARN, event = client.local_handshake, outcome = Error, %error, "the local server handshake failed; keeping configured machines available");
                        }
                        LocalAttachFailure::Setup(error) => {
                            shepr_platform::structured_log!(WARN, event = client.local_transport, outcome = Error, %error, "the local server transport setup failed; keeping configured machines available");
                        }
                    }
                    // The Local endpoint's first status comes from this real
                    // attach, not from the launch's `LaunchError`: the binary
                    // prints a launch failure taken with machines configured as a
                    // notice before the terminal is taken, and the attach here
                    // yields its own typed `LocalAttachFailure`, so the status is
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
                paths: paths.clone(),
                local_mismatch_guidance: mismatch_guidance,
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
        let Self {
            launch_now,
            initial,
            mut supervisors,
            machines,
            local_failure_policy,
            initial_geometry,
            event_tx,
            event_rx,
            paths,
            local_mismatch_guidance,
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
            let mut registry = endpoint::EndpointRegistry::new_at(
                attached.activate(),
                local_generation,
                launch_now,
            );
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
            supervisors.add_local(
                paths.server_address().socket().to_path_buf(),
                Arc::clone(&local_mismatch_guidance),
                outcome,
                launch_now,
            );
        }
        match &local_launch_state {
            LocalLaunchState::Failed(failure) => {
                if failure.disposition().needs_attention() {
                    shepr_platform::structured_log!(WARN, event = endpoint.attempt, outcome = NeedsAttention, endpoint = "local", error = %failure, "endpoint needs attention");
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

    #[test]
    fn unchanged_labels_do_not_admit_swapped_targets() {
        let scratch = shepr_test_support::ScratchDir::new("attach-targets");
        // Missing runtime setup stays retryable, so only the mismatch can refuse launch.
        let root = scratch.socket_root().join("missing");
        let paths = shepr_paths::AppPaths::rooted_at(&root, None, None).expect("scratch paths");
        let machine = |label: &str, target: &str| shepr_config::MachineConfig {
            label: shepr_config::MachineLabel::parse(label).expect("label"),
            ssh: shepr_config::SshTarget::parse(target).expect("target"),
            palette: shepr_config::DEFAULT_LOCAL_HUE,
        };
        let connectors = endpoint::EndpointSupervisors::fresh_connectors(
            &paths,
            &[machine("a", "first"), machine("b", "second")],
        );
        let result = Prepared::connect::<()>(
            &paths,
            &[machine("a", "second"), machine("b", "first")],
            connectors,
            Presentation::Observer,
            || panic!("mismatch must fail before geometry"),
        );
        let Err(error) = result else {
            panic!("swapped targets were accepted");
        };
        assert!(error.to_string().contains("do not match configured machines"));
    }
}
