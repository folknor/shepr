//! Borrowed projections for a renderer with its own layout and hit testing.
//! Never turn a terminal composition back into a pane or a machine list.

use super::{
    ClientShellInput, ClientShellRequest, ClientShellState, Location, LocationTarget,
    MachineAction, MachineState,
};
use crate::endpoint::{ClientEndpointId, ClientEndpointStatus};
use shepr_protocol::{
    BootId, ClientHostThemeUpdate, ClientPaneInputEvent, ClientShellSnapshot, ConnectionGeneration,
    PaneSurfaceFrame, PublicPaneId, command::EndpointAppCommand,
};

/// An action queued on another thread must still name the server and
/// connection that owned the ids when the user saw them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowTarget {
    endpoint: ClientEndpointId,
    boot: BootId,
    generation: ConnectionGeneration,
}

pub enum WindowAction {
    SelectMachine(ClientEndpointId),
    Navigate(WindowTarget, LocationTarget),
    /// The operator chose this entry. Restart requires explicit confirmation.
    Machine(ClientEndpointId, MachineAction),
    Command(WindowTarget, EndpointAppCommand),
    Input(WindowTarget, PublicPaneId, Vec<ClientPaneInputEvent>),
    Focus(bool),
    Theme(ClientHostThemeUpdate),
}

pub struct EndpointView<'a> {
    pub id: &'a ClientEndpointId,
    pub label: &'a str,
    pub status: ClientEndpointStatus,
    pub machine: Option<MachineState>,
    pub diagnostic: Option<&'a str>,
    pub snapshot: Option<&'a ClientShellSnapshot>,
    /// Only online endpoints issue targets, even when stale rows remain visible.
    pub target: Option<WindowTarget>,
}

/// In the same filtered, sorted order as the terminal sidebar.
pub struct AgentView<'a> {
    pub endpoint: &'a ClientEndpointId,
    pub pane: PublicPaneId,
    pub status: shepr_protocol::AgentStatus,
    pub focused: bool,
    pub stale: bool,
}

pub struct WindowView<'a> {
    pub presented: &'a ClientEndpointId,
    /// None while the old display is retained across a connection loss.
    pub live: Option<&'a ClientEndpointId>,
    /// Only the exact pair may replace the window's last pane image.
    pub paired: Option<(&'a ClientShellSnapshot, &'a PaneSurfaceFrame)>,
    pub notice: Option<(&'a str, &'a str)>,
    pub error: Option<&'a str>,
}

impl ClientShellState {
    pub(crate) fn window_endpoints(&self) -> impl Iterator<Item = EndpointView<'_>> {
        self.endpoints.iter().map(|entry| {
            let id = &entry.endpoint_id;
            let snapshot = entry.listed_snapshot();
            EndpointView {
                id,
                label: id.display_label(&self.config.local_label),
                status: entry.state.status(),
                machine: entry.machine_state(),
                diagnostic: self.machine_diagnostics.message(id),
                snapshot,
                target: snapshot
                    .zip(entry.snapshot_generation())
                    .filter(|_| entry.state.usable())
                    .map(|(snapshot, generation)| WindowTarget {
                        endpoint: id.clone(),
                        boot: snapshot.boot_id.clone(),
                        generation,
                    }),
            }
        })
    }

    pub(crate) fn window_agents(&self) -> impl Iterator<Item = AgentView<'_>> {
        self.endpoints
            .agent_panel_model
            .rows
            .iter()
            .map(|row| AgentView {
                endpoint: &row.endpoint_id,
                pane: row.agent.pane_id,
                status: row.agent.status,
                focused: row.agent.focused,
                stale: row.stale,
            })
    }

    pub(crate) fn window_view(&self) -> WindowView<'_> {
        WindowView {
            presented: self.endpoints.presented(),
            live: self.endpoints.choice().live(),
            paired: self
                .endpoints
                .active
                .snapshot()
                .zip(self.presentation.surfaces.paired()),
            notice: self
                .notices
                .visible()
                .map(|card| (card.title.as_str(), card.body.as_str())),
            error: self.endpoint_error.message(),
        }
    }

    pub(crate) fn window_drawn(&mut self, now: std::time::Instant) {
        self.notices.drawn(now);
    }

    pub(crate) fn window_action(&mut self, action: WindowAction) -> Option<ClientShellInput> {
        let current = |target: &WindowTarget| {
            self.endpoint_usable(&target.endpoint)
                && self
                    .endpoint_snapshot_identity(&target.endpoint, target.generation)
                    .is_some_and(|(boot, _)| boot == &target.boot)
        };
        let shown = |target: &WindowTarget| {
            current(target) && self.endpoints.choice().live() == Some(&target.endpoint)
        };
        let mut outcome = ClientShellInput::default();
        match action {
            WindowAction::SelectMachine(id) => {
                self.activate_endpoint(id, &mut outcome);
            }
            WindowAction::Navigate(target, destination) if current(&target) => {
                self.focus_or_activate(
                    Location {
                        endpoint: target.endpoint,
                        target: destination,
                    },
                    &mut outcome,
                );
            }
            WindowAction::Machine(id, action) if self.machine_entry_action(&id) == Some(action) => {
                if action == MachineAction::Restart {
                    self.confirm_machine_restart(id, &mut outcome);
                } else {
                    self.activate_machine_entry(&id, &mut outcome);
                }
            }
            WindowAction::Command(target, command) if shown(&target) => {
                self.push_endpoint_command(command.into(), &mut outcome);
            }
            WindowAction::Input(target, pane_id, events) if shown(&target) => {
                let mut accounting = super::input::events::PaneInputBatchAccounting::default();
                for event in events {
                    if let ClientPaneInputEvent::Paste(text) = event {
                        self.push_paste_to(pane_id, text, &mut outcome, &mut accounting);
                    } else if shepr_protocol::InputBatchCharge::of(&event).fits() {
                        super::input::events::push_target_event(
                            pane_id,
                            event,
                            &mut outcome,
                            &mut accounting,
                        );
                    } else {
                        return None;
                    }
                }
            }
            WindowAction::Focus(focused) => self.report_focus(focused, &mut outcome),
            WindowAction::Theme(update) => {
                outcome.requests.push(ClientShellRequest::HostTheme(update));
            }
            _ => return None,
        }
        Some(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{endpoints::snapshot, test_generation};
    use shepr_protocol::command::{EndpointAppCommand, PaneTarget};
    use shepr_test_fixtures::ValidatedClientConfigFixture as _;

    #[test]
    fn an_old_window_action_cannot_cross_a_reconnect_to_the_same_boot() {
        let config = shepr_config::ValidatedClientConfig::test_default();
        let mut shell = ClientShellState::new(
            crate::shell::ClientShellConfig::from_validated_config(&config),
        );
        let id = ClientEndpointId::Local;
        let connect = |shell: &mut ClientShellState, position| {
            shell.endpoint_connected(&id, test_generation(position));
            shell.set_endpoint_snapshot_for_generation(
                &id,
                test_generation(position),
                snapshot(&id, 1),
            );
        };
        connect(&mut shell, 1);
        let target = shell
            .window_endpoints()
            .next()
            .expect("local")
            .target
            .expect("live");
        let pane_id = crate::tests::test_pane_id("w1:p1");
        connect(&mut shell, 2);
        assert!(
            shell
                .window_action(WindowAction::Input(
                    target.clone(),
                    pane_id,
                    vec![ClientPaneInputEvent::Paste("old".into())]
                ))
                .is_none()
        );
        assert!(
            shell
                .window_action(WindowAction::Command(
                    target.clone(),
                    EndpointAppCommand::PaneClear(PaneTarget { pane_id })
                ))
                .is_none()
        );
        assert!(
            shell
                .window_action(WindowAction::Navigate(
                    target,
                    LocationTarget::Pane(pane_id)
                ))
                .is_none()
        );
        assert!(shell.ledger.is_empty());
    }
}
