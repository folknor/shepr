use super::*;
use crate::app::EndpointContext;
use crate::server::ClientId;
use crate::server::pane_input::InterruptRefusal;
use shepr_protocol::command::{
    EndpointAppCommand, EndpointCommand, EndpointError, EndpointLoopCommand, EndpointReply,
};

use shepr_protocol::{ClientPaneInputEvent as Input, DictationIntent, DictationLine};

/// Speak(Paste) is a release veto on speech. Input(Paste) is the
/// observer's ordinary clipboard operation and keeps its whitespace.
enum CheckedInput<'a> {
    Speech(DictationLine, DictationIntent),
    Ordinary(&'a Input),
}

impl<'a> CheckedInput<'a> {
    fn speech(event: &Input) -> Result<Self, &'static str> {
        let (text, intent) = match event {
            Input::Dictation(text) => (text, DictationIntent::CheckForEnter),
            Input::Paste(text) => (text, DictationIntent::PasteOnly),
            _ => return Err("Expected speech"),
        };
        Ok(Self::Speech(DictationLine::checked(text)?, intent))
    }

    fn observer(event: &'a Input) -> Result<Self, &'static str> {
        match event {
            Input::Dictation(_) => Self::speech(event),
            Input::Paste(text)
                if !text.is_empty() && text.len() <= shepr_protocol::MAX_INPUT_PAYLOAD =>
            {
                Ok(Self::Ordinary(event))
            }
            Input::Key {
                kind: shepr_protocol::ClientKeyKind::Press,
                generated_text: None,
                ..
            } => Ok(Self::Ordinary(event)),
            _ => Err("Invalid or oversized pane input"),
        }
    }
}

impl HeadlessServer {
    /// Runs one endpoint command from a client shell. Each answer enters that
    /// client's ordered outbox; ready replies leave after any render the
    /// command needs (`release_endpoint_replies`).
    pub(super) fn handle_client_shell_endpoint_request(
        &mut self,
        client_id: ClientId,
        boot_id: shepr_protocol::BootId,
        request_id: shepr_protocol::RequestId,
        command: EndpointCommand,
    ) {
        let Some(client) = self.clients.get(&client_id) else {
            return;
        };
        let surface_active = client.shell_state().is_surface_active();
        if boot_id != self.client_shell_boot_id {
            let message = crate::server::client_commands::error_message(
                boot_id,
                request_id,
                EndpointError::StaleBoot,
            );
            self.queue_endpoint_reply(client_id, &message);
            return;
        }
        let command = match command.into_app_command() {
            Ok(command) => command,
            Err(EndpointLoopCommand::Interrupt(q, responder)) => {
                let result = if surface_active {
                    self.interrupt_agent(client_id, &q)
                } else {
                    Err(InterruptRefusal::Inactive)
                };
                let answer = shepr_protocol::command::InterruptReply::new(q.id, result);
                self.queue_endpoint_reply(
                    client_id,
                    &crate::server::client_commands::response_message(
                        boot_id,
                        request_id,
                        Ok(responder.respond(answer)),
                    ),
                );
                return;
            }
            Err(EndpointLoopCommand::Observe(q, responder)) => {
                use shepr_protocol::command::ObserverAction;
                let id = q.id;
                let pane_id = q.pane_id;
                let result = match q.expectation() {
                    Err(reason) => Err(reason.into()),
                    Ok(_) => match q.action {
                        ObserverAction::Speak(event) if surface_active => {
                            self.speak(client_id, &pane_id, &event)
                        }
                        ObserverAction::Speak(_) => Err("Inactive surface".into()),
                        _ => self.observe_pane(q),
                    },
                };
                let reply = shepr_protocol::command::ObserverReply { id, result };
                self.queue_endpoint_reply(
                    client_id,
                    &crate::server::client_commands::response_message(
                        boot_id,
                        request_id,
                        Ok(responder.respond(reply)),
                    ),
                );
                return;
            }
            Err(EndpointLoopCommand::Master(q, responder)) => {
                self.master_query(client_id, boot_id, request_id, &q, responder);
                return;
            }
            Err(EndpointLoopCommand::Names(q, responder)) => {
                self.name_query(client_id, boot_id, request_id, q, responder);
                return;
            }
            Err(EndpointLoopCommand::ClientShellSurfaceSet(params, responder)) => {
                let Some(surface_interest::SurfaceActivation {
                    changed,
                    projection_revision,
                }) = self.set_client_shell_surface_active(client_id, params.active)
                else {
                    return;
                };
                self.queue_endpoint_reply(
                    client_id,
                    &crate::server::client_commands::response_message(
                        boot_id,
                        request_id,
                        Ok(responder.respond(shepr_protocol::command::SurfaceSetReply {
                            active: params.active,
                            projection_revision,
                        })),
                    ),
                );
                if changed && params.active {
                    self.mark_view_changed();
                }
                return;
            }
        };
        if !surface_active {
            let message = crate::server::client_commands::error_message(
                boot_id,
                request_id,
                EndpointError::SurfaceInactive,
            );
            self.queue_endpoint_reply(client_id, &message);
            return;
        }

        self.promote_client_to_foreground(client_id);
        let result = self.handle_client_shell_app_command(client_id, command);
        self.queue_endpoint_reply(
            client_id,
            &crate::server::client_commands::response_message(boot_id, request_id, result),
        );
    }

    fn observe_pane(
        &mut self,
        q: shepr_protocol::command::ObserverRequest,
    ) -> Result<shepr_protocol::command::Observation, String> {
        use shepr_protocol::command::{Observation, ObserverAction};
        let pane = self
            .app
            .state()
            .resolve_pane(&q.pane_id)
            .ok_or("Pane closed")?;
        if pane.terminal().agent_resume().is_pending() {
            return Err("Awaiting resume on desktop".into());
        }
        let id = pane.id();
        let runtime = self.app.pane_runtime(id).ok_or("Pane offline")?;
        let generation = runtime.generation().get();
        if q.runtime.is_some_and(|observed| observed != generation) {
            return Err("Pane changed. Open it again.".into());
        }
        let read = |since| {
            Ok(match runtime.read().observe_text(since) {
                Some((revision, text)) => Observation::Text {
                    runtime: generation,
                    revision,
                    text,
                },
                // Poison is permanent for this runtime. A later idle
                // state cannot distinguish a failed snapshot from a held
                // update that just finished. The web client retries both.
                None if matches!(
                    runtime.read().synchronized_output_state(),
                    shepr_mux::pane::SyncState::Poisoned
                ) =>
                {
                    return Err("Pane unavailable".into());
                }
                None => Observation::Unchanged,
            })
        };
        let event = match q.action {
            ObserverAction::Follow { origin, agent } => {
                use shepr_api::schema::{DriveLaunch, ResponseResult};
                // Use the exact live launch evidence checked by drive read.
                // Authorize the first frame and pin this runtime in one turn.
                let Ok(ResponseResult::Drive(status)) = self.app.drive_read(&q.pane_id.to_string())
                else {
                    return Err("Agent unavailable".into());
                };
                if status.launch == DriveLaunch::Failed
                    || status.origin != origin
                    || agent.is_some() && agent != status.agent
                {
                    return Err("Agent changed".into());
                }
                return read(None);
            }
            ObserverAction::Read(since) => return read(since),
            ObserverAction::Input(event) => event,
            ObserverAction::Speak(_) => return Err("Pane not shown".into()),
        };
        self.deliver_checked(id, CheckedInput::observer(&event)?)
    }

    /// One finished dictation from the client that shows the pane. Everything
    /// is decided in this turn, so a refusal means that nothing was written
    /// and the client keeps the words. Like other input, speech makes its
    /// client the most recently active one.
    pub(super) fn speak(
        &mut self,
        client: ClientId,
        pane_id: &shepr_protocol::PublicPaneId,
        event: &shepr_protocol::ClientPaneInputEvent,
    ) -> Result<shepr_protocol::command::Observation, String> {
        let input = CheckedInput::speech(event)?;
        if self.drain_all_internal_events_with_forwarding() {
            self.mark_view_changed();
        }
        let pane = self
            .app
            .state()
            .resolve_pane(pane_id)
            .ok_or("Pane closed")?;
        let id = pane.id();
        if pane.terminal().agent_resume().is_pending() {
            return Err("Pane awaits a restore choice".into());
        }
        if !self.shell_client_views_pane(client, &pane.workspace().id(), id)
            || self
                .shell_focus_target(client)
                .is_none_or(|focus| focus.pane_id != id)
        {
            return Err("Pane lost focus".into());
        }
        self.promote_client_to_foreground(client);
        self.claim_client_geometry(
            client,
            super::client_views::GeometryClaimReason::Interaction,
        );
        self.deliver_checked(id, input)
    }

    /// Writes one input whose target the caller has checked. `dictate` alone
    /// decides whether Enter follows the words.
    fn deliver_checked(
        &mut self,
        id: shepr_core::layout::PaneId,
        input: CheckedInput<'_>,
    ) -> Result<shepr_protocol::command::Observation, String> {
        use shepr_protocol::command::Observation;
        let pane = self.app.state().pane(id).ok_or("Pane closed")?;
        let runtime = self.app.pane_runtime(id).ok_or("Pane offline")?;
        let result = match input {
            CheckedInput::Speech(line, intent) => {
                let owner = pane.terminal().ownership();
                crate::server::pane_input::dictate(
                    crate::server::pane_input::foreground_agent,
                    runtime,
                    line,
                    intent,
                    owner.effective_agent(),
                    owner.state(),
                )
            }
            CheckedInput::Ordinary(event) => {
                apply_client_pane_input_events(runtime, std::slice::from_ref(event))
            }
        };
        if match &result {
            Ok(change) => change.is_changed(),
            Err(failures) => failures.surface_change().is_changed(),
        } {
            self.invalidate_pane_viewers(id);
        }
        result
            .map(|_| Observation::Queued)
            .map_err(|e| e.to_string())
    }

    fn interrupt_agent(
        &mut self,
        client: ClientId,
        q: &shepr_protocol::command::InterruptParams,
    ) -> Result<(), InterruptRefusal> {
        if self.drain_all_internal_events_with_forwarding() {
            self.mark_view_changed();
        }
        let pane = self
            .app
            .state()
            .resolve_pane(&q.pane_id)
            .ok_or(InterruptRefusal::Closed)?;
        let id = pane.id();
        if !self.shell_client_views_pane(client, &pane.workspace().id(), id)
            || self
                .shell_focus_target(client)
                .is_none_or(|focus| focus.pane_id != id)
        {
            return Err(InterruptRefusal::LostFocus);
        }
        let terminal = pane.terminal();
        if terminal.agent_resume().is_pending() {
            return Err(InterruptRefusal::AwaitingResume);
        }
        let owner = terminal.ownership();
        crate::server::pane_input::check_interrupt(
            q,
            owner.effective_agent(),
            owner.state(),
            owner.last_agent_state_change_seq(),
            self.interrupted.get(&id).copied(),
        )?;
        let runtime = self
            .app
            .pane_runtime(id)
            .ok_or(InterruptRefusal::Unavailable)?;
        let mut changed = false;
        let result = crate::server::pane_input::interrupt(
            crate::server::pane_input::foreground_agent,
            runtime,
            q.agent,
            &mut changed,
        );
        if changed {
            self.invalidate_pane_viewers(id);
        }
        result?;
        // Shared by all clients. A second Escape can open rewind.
        self.interrupted
            .retain(|pane, _| self.app.state().pane(*pane).is_some());
        self.interrupted.insert(id, q.state_change_seq);
        self.promote_client_to_foreground(client);
        Ok(())
    }

    /// Runs one client-shell command for `client_id`, in this order:
    ///
    /// 1. drain the internal events queued so far;
    /// 2. resolve the command's targets, its creation source and the recorded
    ///    geometry against that drained state, and execute it (the app);
    /// 3. apply the command's navigation effect to the requesting client;
    /// 4. reconcile every client's location, and the workspace geometry;
    /// 5. settle geometry preferences on the workspace the requester views
    ///    now, never on the workspace the command acted on.
    ///
    /// Pane focus is shared per workspace; only which workspace a client views
    /// is its own. Shared changes advance the view epoch; navigation is
    /// derived from each client's location generation. Returns the command's answer.
    fn handle_client_shell_app_command(
        &mut self,
        client_id: ClientId,
        command: EndpointAppCommand,
    ) -> Result<EndpointReply, EndpointError> {
        let traits = command.traits();
        let gesture_step = matches!(
            command,
            EndpointAppCommand::LayoutSetSplitRatio(_) | EndpointAppCommand::PaneResize(_)
        );

        let mut changed = self.drain_all_internal_events_with_forwarding();
        changed |= self.sync_pending_terminal_titles();

        // Command handlers read each workspace's recorded geometry for
        // directional focus, resize steps and spawn sizes; the geometry paths
        // and workspace creation keep it current, so there is nothing to
        // project first. The requester's own geometry only sizes a workspace
        // with none recorded.
        let ctx = EndpointContext {
            requester_geometry: self.client_geometry(client_id),
        };
        let outcome = self
            .app
            .handle_endpoint_app_command_with_render(command, &ctx);
        match outcome.invalidation {
            crate::app::Invalidation::None => {}
            crate::app::Invalidation::Shared => changed = true,
            crate::app::Invalidation::PaneViewers(pane) => self.invalidate_pane_viewers(pane),
        }
        let mut immediate_sources_changed = outcome.effects.changes_immediate_pty_sources();

        let mut navigated = false;
        if let Some(workspace_id) = &outcome.navigate {
            navigated = self.navigate_shell_client(client_id, workspace_id);
        }
        // A command can empty the session (the last pane closing), and a
        // session some client looks at is never left without a workspace.
        // Both move what some client views, so both change the sources.
        let created = self.create_automatic_workspace(Some(client_id));
        self.reconcile_client_shell_locations();
        changed |= created;
        immediate_sources_changed |= created;
        if immediate_sources_changed {
            self.immediate_pty_sources_dirty = true;
        }
        changed |= self.claim_client_geometry(
            client_id,
            super::client_views::GeometryClaimReason::Command {
                claims: traits.claims_shell_geometry,
                topology: traits.changes_topology,
                navigated,
                gesture_step,
            },
        );
        self.sync_pane_focus();
        if changed {
            self.mark_view_changed();
        }
        outcome.result
    }

    /// Answers an endpoint command that reached the loop after the stop began
    /// with the shutdown refusal, so its client is told at once rather than
    /// waiting out its command timeout. Held replies go out first, so the
    /// refusal still follows any reply an earlier command was given, and the
    /// shutdown flush waits for it like it waits for the shutdown notice.
    pub(super) fn reject_endpoint_request_for_shutdown(
        &mut self,
        client_id: ClientId,
        boot_id: shepr_protocol::BootId,
        request_id: shepr_protocol::RequestId,
    ) {
        self.queue_endpoint_reply(
            client_id,
            &crate::server::client_commands::error_message(
                boot_id,
                request_id,
                EndpointError::ShuttingDown,
            ),
        );
        self.release_endpoint_replies(ReleaseMode::Shutdown);
    }

    /// Test adapter for the wire command: runs an app command through
    /// `handle_client_shell_app_command` and refuses a loop-owned one.
    #[cfg(test)]
    pub(super) fn handle_client_shell_command(
        &mut self,
        client_id: ClientId,
        command: EndpointCommand,
    ) -> Result<EndpointReply, EndpointError> {
        match command.into_app_command() {
            Ok(command) => self.handle_client_shell_app_command(client_id, command),
            Err(command) => Err(EndpointError::Internal(format!(
                "{} is handled by the server loop",
                command.name()
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_charges_bytes_before_normalizing_on_both_routes() {
        let mut text = "x".repeat(shepr_protocol::MAX_INPUT_PAYLOAD);
        let event = Input::Dictation(text.clone());
        assert!(CheckedInput::observer(&event).is_ok());
        assert!(CheckedInput::speech(&event).is_ok());
        text.push('\n');
        let event = Input::Dictation(text);
        assert!(CheckedInput::observer(&event).is_err());
        assert!(CheckedInput::speech(&event).is_err());

        let paste = Input::Paste("one\ntwo".into());
        let Ok(CheckedInput::Speech(line, DictationIntent::PasteOnly)) =
            CheckedInput::speech(&paste)
        else {
            panic!("release veto lost");
        };
        assert_eq!(line.into_string(), "one two");
        assert!(matches!(
            CheckedInput::observer(&paste),
            Ok(CheckedInput::Ordinary(_))
        ));
    }
}
