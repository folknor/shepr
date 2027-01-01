//! The client's side of every endpoint: connections, command lanes, reconnect supervisors
//! and the move between presentations.

use super::commands::{EndpointCommandCancellation, EndpointCommandResult, EndpointCommands};
use super::view::{self, HostBaseline, StartOutcome};
use super::{
    ClientEndpointId, ClientEndpointStatus, ConnectionRole, EndpointChoice, EndpointConnectOptions,
    EndpointFailureStatus, EndpointRegistry, EndpointSupervisorEvent, EndpointSupervisors,
    EndpointTransportFailure, LocalFailurePolicy, Lost, PresentationDecision, PresentationGate,
    Selection,
};
use crate::errors::LoopExit;
use crate::events::ClientLoopEvent;
use crate::shell::{self, ClientShellState};
use shepr_protocol::command::{CommandKind, EndpointError, EndpointReply, ObserverExpectation};
use shepr_protocol::{
    BootId, ClientMessage, ClientShellSnapshot, ConnectionGeneration, RequestId, TerminalGeometry,
};
use shepr_surface::decode::{DecodedClientServerMessage, DecodedWireServerMessage};
use std::collections::VecDeque;
use std::io;
use std::time::Instant;

struct WindowRequest {
    request: RequestId,
    target: crate::WindowTarget,
    kind: CommandKind,
    observation: Option<ObserverExpectation>,
    id: u64,
    deadline: Instant,
}

/// The client's side of every endpoint: connections, command lanes, reconnect supervisors,
/// and the move between presentations. Connections, supervisors and command lanes serve
/// every endpoint, hidden ones included; the shell's endpoint choice decides only what is
/// shown. The hub and its view steps drive runtime transitions; launch sets only the initial
/// local state. The shell reads what is presented and never moves it.
pub(crate) struct EndpointHub {
    pub(crate) observing: bool,
    window_requests: VecDeque<WindowRequest>,
    pub(crate) lost_replies: Option<Vec<(CommandKind, u64)>>,
    registry: EndpointRegistry,
    commands: EndpointCommands,
    supervisors: EndpointSupervisors,
    local_failure_policy: LocalFailurePolicy,
}

/// What a reconcile or a supervisor event asks the loop to do to the host, in order.
pub(crate) enum HubEffect {
    /// Show this endpoint notice and present the chrome.
    Notice(shell::EndpointNotice),
    /// Drop the host modes and report-all a lost or retired endpoint requested.
    ClearHostEffects,
    ChromeDirty,
    /// A move committed: discard the blit baseline and compose the pane.
    Committed,
}

/// How one inbound message relates to the presentation.
pub(crate) enum Admission {
    /// A stale generation, a role the gate drops, or move evidence the hub kept.
    Consumed,
    /// For the loop to apply. A snapshot from the move's target was also kept as evidence.
    Present {
        message: Box<DecodedClientServerMessage>,
        role: ConnectionRole,
    },
}

/// What installing a snapshot changed on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotDirty {
    /// The shown endpoint's projection moved.
    Pane,
    /// Another endpoint's snapshot was cached: only the machine list can differ.
    Chrome,
}

pub(crate) struct Dispatched {
    pub(crate) repaint: shell::Repaint,
    /// Clipboard writes, in action order, for the loop to forward to the host.
    pub(crate) clipboard: Vec<Vec<u8>>,
}

impl EndpointHub {
    pub(crate) fn new(
        registry: EndpointRegistry,
        supervisors: EndpointSupervisors,
        local_failure_policy: LocalFailurePolicy,
    ) -> Self {
        Self {
            registry,
            observing: false,
            commands: EndpointCommands::default(),
            window_requests: VecDeque::new(),
            lost_replies: None,
            supervisors,
            local_failure_policy,
        }
    }

    pub(crate) fn observe(
        &mut self,
        target: &crate::WindowTarget,
        q: shepr_protocol::command::ObserverRequest,
    ) -> bool {
        self.window_request(
            target,
            q.id,
            shepr_protocol::command::EndpointCommand::Observe(q),
        )
    }

    pub(crate) fn master(
        &mut self,
        target: &crate::WindowTarget,
        q: shepr_protocol::command::MasterMessage,
    ) -> bool {
        self.window_request(
            target,
            q.id,
            shepr_protocol::command::EndpointCommand::Master(q),
        )
    }

    pub(crate) fn names(
        &mut self,
        target: &crate::WindowTarget,
        q: shepr_protocol::names::Query,
    ) -> bool {
        self.window_request(
            target,
            q.id,
            shepr_protocol::command::EndpointCommand::Names(q),
        )
    }

    pub(crate) fn interrupt(
        &mut self,
        target: &crate::WindowTarget,
        q: shepr_protocol::command::InterruptParams,
    ) -> bool {
        self.window_request(
            target,
            q.id,
            shepr_protocol::command::EndpointCommand::Interrupt(q),
        )
    }

    fn window_request(
        &mut self,
        target: &crate::WindowTarget,
        id: u64,
        command: shepr_protocol::command::EndpointCommand,
    ) -> bool {
        let kind = command.kind();
        let observation = match &command {
            shepr_protocol::command::EndpointCommand::Observe(q) => {
                let Ok(expected) = q.expectation() else {
                    return false;
                };
                Some(expected)
            }
            _ => None,
        };
        // Counted per machine: one that stopped answering must not refuse
        // work for the others.
        let outstanding = self
            .window_requests
            .iter()
            .filter(|r| r.target.endpoint == target.endpoint)
            .count();
        if !self.registry.accepts(&target.endpoint, target.generation)
            || outstanding >= crate::limits::MAX_WINDOW_REQUESTS
            || self
                .window_requests
                .iter()
                .any(|r| r.kind == kind && r.id == id)
        {
            return false;
        }
        let request_id = RequestId::allocate();
        // Include queue time in the reply budget.
        // clock-io-ok: bounds a real request from its send.
        let deadline = Instant::now() + crate::limits::ENDPOINT_COMMAND_TIMEOUT;
        self.window_requests.push_back(WindowRequest {
            request: request_id.clone(),
            target: target.clone(),
            kind,
            observation,
            id,
            deadline,
        });
        let msg = ClientMessage::ClientShellEndpointRequest {
            request_id,
            boot_id: target.boot.clone(),
            command,
        };
        if self.registry.send_to(&target.endpoint, &msg) == super::EndpointSendOutcome::Rejected {
            self.window_requests.pop_back();
            return false;
        }
        true
    }

    pub(crate) fn forget_reply(&mut self, kind: CommandKind, id: u64) {
        self.window_requests
            .retain(|r| r.kind != kind || r.id != id);
    }

    fn lose_requests(&mut self, lost: impl Fn(&WindowRequest) -> bool) {
        let replies = &mut self.lost_replies;
        self.window_requests.retain(|r| {
            let remove = lost(r);
            if remove && let Some(replies) = replies {
                replies.push((r.kind, r.id));
            }
            !remove
        });
    }

    // Loop timing and connections

    /// The earliest deadline among moves, command lanes, window requests,
    /// connections' health and the supervisors' next attempt.
    pub(crate) fn next_deadline(
        &mut self,
        shell: &ClientShellState,
        now: Instant,
    ) -> Option<Instant> {
        [
            shell.endpoints.choice().deadline(),
            self.commands.next_deadline(),
            self.window_requests.front().map(|r| r.deadline),
            self.registry.next_service_deadline(now),
            self.supervisors.next_retry_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Starts every connection attempt that is due.
    pub(crate) fn spawn_due(
        &mut self,
        now: Instant,
        options: impl Fn() -> EndpointConnectOptions,
        events: &tokio::sync::mpsc::Sender<ClientLoopEvent>,
    ) {
        self.supervisors.spawn_due(now, options, events);
    }

    /// Applies one supervisor outcome: a failed attempt's status, or a new connection.
    pub(crate) fn supervisor_event(
        &mut self,
        shell: &mut ClientShellState,
        event: EndpointSupervisorEvent,
        now: Instant,
    ) -> Vec<HubEffect> {
        let endpoint_id = event.endpoint_id.clone();
        let generation = event.generation;
        match self.supervisors.complete(event, now) {
            None | Some(Ok(super::AttemptEnd::Watched(_))) => Vec::new(),
            Some(Err(failure)) => self.attempt_failed(shell, &endpoint_id, generation, &failure),
            Some(Ok(super::AttemptEnd::Connected(connection))) => {
                shepr_platform::structured_log!(INFO, event = endpoint.connection, outcome = Connected, endpoint = %endpoint_id, %generation, "endpoint connected");
                self.lose_requests(|r| {
                    r.target.endpoint == endpoint_id && r.target.generation != generation
                });
                self.registry.insert_native(
                    endpoint_id.clone(),
                    connection.activate(),
                    generation,
                    false,
                    now,
                );
                shell.endpoint_connected(&endpoint_id, generation);
                // Connecting changes no pane projection (the connection has no surface
                // yet), only the machine list.
                vec![HubEffect::ChromeDirty]
            }
        }
    }

    /// Applies a failed attempt or wait for an endpoint with no live connection: the
    /// supervisor schedules what follows, and the shell shows the status, the
    /// diagnostic and, for a configured machine, the state its entry names. An
    /// automatic outcome landing while an operator's Connect or Restart is pending
    /// leaves the entry as the operator's request set it.
    fn attempt_failed(
        &mut self,
        shell: &mut ClientShellState,
        endpoint_id: &ClientEndpointId,
        generation: ConnectionGeneration,
        failure: &shepr_launch::EndpointFailure,
    ) -> Vec<HubEffect> {
        let status = EndpointFailureStatus::after_failure(failure);
        if status == EndpointFailureStatus::Attention {
            shepr_platform::structured_log!(WARN, event = endpoint.attempt, outcome = NeedsAttention, endpoint = %endpoint_id, %generation, error = ?failure.cause(), "endpoint needs attention");
        } else {
            shepr_platform::structured_log!(INFO, event = endpoint.attempt, outcome = Ended, endpoint = %endpoint_id, %generation, ?status, error = ?failure.cause(), "endpoint attempt ended");
        }
        shell.set_endpoint_status(endpoint_id, status);
        shell.set_machine_diagnostic(endpoint_id, failure);
        if !self.supervisors.request_pending(endpoint_id) {
            shell.set_machine_state(endpoint_id, shell::MachineState::after_failure(failure));
        }
        // Handshake diagnostics carry only the failing phase; the status line
        // supplies the configured endpoint label once.
        let unavailable = (status == EndpointFailureStatus::Attention
            && shell.endpoint_is_active(endpoint_id))
        .then(|| {
            shell::EndpointNotice::new(
                endpoint_id.clone(),
                shell::EndpointNoticeKind::StatusFailure(failure.to_string()),
            )
        });
        vec![unavailable.map_or(HubEffect::ChromeDirty, HubEffect::Notice)]
    }

    /// A reader reported its connection closed. A generation the registry no longer accepts
    /// is a connection already replaced or failed, and changes nothing.
    pub(crate) fn disconnected(
        &mut self,
        endpoint_id: &ClientEndpointId,
        generation: ConnectionGeneration,
        error: &io::Error,
    ) {
        if self.registry.accepts(endpoint_id, generation) {
            self.registry.fail(endpoint_id, error);
        }
    }

    /// Records a failure of the endpoint's connection; `reconcile` handles it as a loss.
    pub(crate) fn fail(&mut self, endpoint_id: &ClientEndpointId, error: &io::Error) {
        self.registry.fail(endpoint_id, error);
    }

    /// Whether losing this endpoint's connection ends the client.
    pub(crate) fn ends_client_for(&self, endpoint_id: &ClientEndpointId) -> bool {
        self.local_failure_policy
            .ends_client_for(endpoint_id.policy())
    }

    pub(crate) fn tick_health(&mut self, now: Instant) {
        self.registry.tick_health(now);
    }

    /// Settles every in-flight endpoint command whose deadline has passed, each exactly
    /// once. `expire` takes the command out of its lane, so whatever is not answered here is
    /// never reported by a later lane disconnect. A command whose connection is gone is
    /// dropped as interrupted: the timer tick that expires it can first record a failed
    /// health check, which removes the connection before the next reconcile disconnects the
    /// lane. Only a command still on its own connection is answered with its timeout.
    pub(crate) fn settle_expired(
        &mut self,
        shell: &mut ClientShellState,
        now: Instant,
    ) -> shell::ClientShellInput {
        let mut outcome = shell::ClientShellInput::default();
        self.lose_requests(|r| r.deadline <= now);
        for expired in self.commands.expire(now) {
            if !self
                .registry
                .accepts(&expired.endpoint_id, expired.generation)
            {
                outcome.repaint |= shell
                    .drop_request(&expired.request_id, shell::DropReason::Interrupted)
                    .is_needed();
                continue;
            }
            outcome.merge(shell.answer_request(
                &expired.boot_id,
                &expired.request_id,
                expired.result,
                now,
            ));
        }
        outcome
    }

    // The move

    /// The one derivation of what is shown and which connections are viewed, run once per
    /// loop iteration before the loop waits: queued connection failures, a failed or expired
    /// move, starting a move, the move's navigation, its commit, and turning off every
    /// viewed connection nobody wants. Failures come first, so a target lost at its deadline
    /// reads as an interrupted switch rather than a timeout. The effects on the host are
    /// returned in order for the loop to apply. A failure the local policy ends the client
    /// for returns `Err` at once.
    pub(crate) fn reconcile<'t>(
        &mut self,
        shell: &mut ClientShellState,
        baseline: impl FnOnce(&ClientShellState) -> HostBaseline<'t>,
        now: Instant,
    ) -> Result<Vec<HubEffect>, LoopExit> {
        let mut effects = Vec::new();
        for failure in self.registry.take_failures() {
            // `record_failure` removed the connection as it queued this failure, and no
            // connection of another generation can have replaced it yet: a connection is only
            // installed by its supervisor's attempt, the supervisor starts no attempt while
            // its generation is connected, and only `endpoint_lost` below re-arms it. So
            // every queued failure ends its endpoint's lane here.
            shepr_platform::structured_log!(
                INFO, event = endpoint.transport, outcome = Error,
                endpoint = %failure.endpoint_id,
                generation = %failure.generation,
                error = ?failure.failure.cause(),
                "endpoint transport failed"
            );
            if self.ends_client_for(&failure.endpoint_id) {
                return Err(LoopExit::ConnectionLost(io::Error::new(
                    failure.kind,
                    failure,
                )));
            }
            self.endpoint_lost(shell, &failure, now, &mut effects);
        }
        if self.observing {
            return Ok(effects);
        }
        if let Some(preparing) = shell.endpoints.choice().preparing() {
            if let Some(rejection) = preparing.rejection() {
                let rejection = rejection.to_string();
                fail_move(
                    shell,
                    shell::EndpointNoticeKind::MoveRejected(rejection),
                    &mut effects,
                );
            } else if now >= preparing.deadline() {
                fail_move(
                    shell,
                    shell::EndpointNoticeKind::MoveSurfaceTimedOut,
                    &mut effects,
                );
            }
        }
        // Focus is sent at commit. Geometry and theme are used only if a move is ready to
        // start; deriving the layout on every ordinary event would repeat shell work.
        let focused = shell.host_focus_baseline();
        if let StartOutcome::Abandoned(to) =
            view::start_move(&mut self.registry, shell, baseline, now)
        {
            effects.push(HubEffect::Notice(shell::EndpointNotice::new(
                to,
                shell::EndpointNoticeKind::NotReady,
            )));
        }
        view::send_focus(crate::endpoint::choice_mut(shell), &mut self.registry);
        match view::commit_move(&mut self.registry, shell, focused) {
            Ok(Some(committed)) => {
                if let Some(previous) = committed.previous {
                    effects.push(HubEffect::ClearHostEffects);
                    let cancelled = self.commands.retire_lane(&previous);
                    if cancel_commands(shell, cancelled).is_needed() {
                        effects.push(HubEffect::ChromeDirty);
                    }
                }
                let cancelled = self
                    .commands
                    .send_next(&committed.shown, &mut self.registry, now);
                if cancel_commands(shell, cancelled).is_needed() {
                    effects.push(HubEffect::ChromeDirty);
                }
                effects.push(HubEffect::Committed);
            }
            Err(reason) => fail_move(
                shell,
                shell::EndpointNoticeKind::MoveRejected(reason.to_string()),
                &mut effects,
            ),
            Ok(None) => {}
        }
        view::release_unwanted(shell.endpoints.choice(), &mut self.registry, shell);
        Ok(effects)
    }

    /// Handles one lost connection: supervisor and diagnostic, the choice, its command lane,
    /// the shell status, then the notice for what the loss meant to the choice.
    fn endpoint_lost(
        &mut self,
        shell: &mut ClientShellState,
        failure: &EndpointTransportFailure,
        now: Instant,
        effects: &mut Vec<HubEffect>,
    ) {
        let id = &failure.endpoint_id;
        let notice = failure.failure.disconnect_notice();
        let status = EndpointFailureStatus::after_failure(&failure.failure);
        // The lane below ends whatever the generation, but the machine's entry follows
        // only a failure the supervisor took as its endpoint's current one.
        if self
            .supervisors
            .record_failure(id, failure.generation, &failure.failure, now)
            .is_some()
        {
            shell.set_machine_diagnostic(id, &failure.failure);
            shell.set_machine_state(id, shell::MachineState::after_failure(&failure.failure));
        }
        let (lost, cancellation_repaint) = self.requests_lost(shell, id, status);
        if cancellation_repaint.is_needed() {
            effects.push(HubEffect::ChromeDirty);
        }
        // The disconnect predicate is fixed UI text; remote diagnostics stay in machine
        // diagnostics, and every raw transport error stays in the log.
        match lost {
            Lost::Shown => {
                effects.push(HubEffect::Notice(shell::EndpointNotice::new(
                    id.clone(),
                    shell::EndpointNoticeKind::ConnectionLost(notice),
                )));
                effects.push(HubEffect::ClearHostEffects);
            }
            Lost::Target => {
                effects.push(HubEffect::Notice(shell::EndpointNotice::new(
                    id.clone(),
                    shell::EndpointNoticeKind::MoveInterrupted(notice),
                )));
            }
            Lost::Unrelated => effects.push(HubEffect::ChromeDirty),
        }
    }

    /// How one inbound message relates to the presentation. The generation check and the
    /// presentation gate precede every message effect, including endpoint requests to
    /// change host modes or write the clipboard. Evidence for the move being prepared is
    /// kept here, and a target's snapshot is both kept and passed on.
    pub(crate) fn admit(
        &mut self,
        shell: &mut ClientShellState,
        endpoint_id: &ClientEndpointId,
        generation: ConnectionGeneration,
        message: Box<DecodedClientServerMessage>,
    ) -> Admission {
        if !self.registry.accepts(endpoint_id, generation) {
            return Admission::Consumed;
        }
        if let DecodedClientServerMessage::Wire(
            DecodedWireServerMessage::ClientShellEndpointResponse {
                boot_id,
                request_id,
                result,
            },
        ) = message.as_ref()
        {
            let reply_id = match result {
                Ok(EndpointReply::Observed(a)) => Some(a.id),
                Ok(EndpointReply::Master(a)) => Some(a.id),
                Ok(EndpointReply::Names(a)) => Some(a.id),
                Ok(EndpointReply::Interrupt(a)) => Some(a.id),
                _ => None,
            };
            let position = self.window_requests.iter().position(|r| {
                &r.request == request_id
                    && r.target.generation == generation
                    && &r.target.endpoint == endpoint_id
                    && &r.target.boot == boot_id
                    && match result {
                        Ok(answer) => r.kind.accepts_reply(answer) && Some(r.id) == reply_id,
                        Err(_) => true,
                    }
            });
            if let Some(pending) = position.and_then(|i| self.window_requests.remove(i)) {
                match result {
                    Ok(EndpointReply::Observed(a))
                        if pending
                            .observation
                            .is_some_and(|expected| expected.accepts(a)) =>
                    {
                        shell.observed.push(a.clone());
                    }
                    Ok(EndpointReply::Observed(_))
                        if matches!(pending.observation, Some(ObserverExpectation::Read(_))) =>
                    {
                        // End the view instead of retrying a mismatched snapshot.
                        shell.observed.push(shepr_protocol::command::ObserverReply {
                            id: pending.id,
                            result: Err("Unexpected pane read reply. Open it again.".into()),
                        });
                    }
                    Ok(EndpointReply::Master(a)) => shell.master.push(a.clone()),
                    Ok(EndpointReply::Names(a)) => shell.names.push((**a).clone()),
                    Ok(EndpointReply::Interrupt(a)) => shell.interrupts.push(a.clone()),
                    // A wrong answer to an input is never proof of refusal.
                    _ => {
                        if let Some(replies) = &mut self.lost_replies {
                            replies.push((pending.kind, pending.id));
                        }
                    }
                }
                return Admission::Consumed;
            }
            // Late or duplicate window answers never enter the presentation lane.
            if reply_id.is_some() {
                return Admission::Consumed;
            }
        }
        let role = shell.endpoints.choice().role(endpoint_id);
        let move_response = match message.as_ref() {
            DecodedClientServerMessage::Wire(
                DecodedWireServerMessage::ClientShellEndpointResponse {
                    boot_id,
                    request_id,
                    ..
                },
            ) => shell
                .endpoints
                .choice()
                .preparing()
                .is_some_and(|preparing| {
                    preparing.accepts_response(endpoint_id, generation, boot_id, request_id)
                }),
            _ => false,
        };
        match PresentationGate::new(role, move_response).decide(message.as_ref()) {
            PresentationDecision::Drop => Admission::Consumed,
            PresentationDecision::Apply => Admission::Present { message, role },
            PresentationDecision::ApplyAndBuffer => {
                if let DecodedClientServerMessage::Wire(DecodedWireServerMessage::EndpointSnapshot(
                    snapshot,
                )) = message.as_ref()
                    && let Some(pending) = crate::endpoint::choice_mut(shell).preparing_mut()
                {
                    pending.receive_snapshot(endpoint_id, generation, snapshot);
                }
                Admission::Present { message, role }
            }
            PresentationDecision::Buffer => {
                if let Some(pending) = crate::endpoint::choice_mut(shell).preparing_mut() {
                    match *message {
                        DecodedClientServerMessage::PaneSurfacePatch(patch) => {
                            pending.receive_patch(endpoint_id, generation, &patch);
                        }
                        DecodedClientServerMessage::Wire(
                            DecodedWireServerMessage::PaneSurface(surface),
                        ) => {
                            pending.receive_surface(endpoint_id, generation, surface);
                        }
                        DecodedClientServerMessage::Wire(
                            DecodedWireServerMessage::ClientShellEndpointResponse {
                                boot_id,
                                request_id,
                                result,
                            },
                        ) => {
                            pending.receive_response(
                                endpoint_id,
                                generation,
                                &boot_id,
                                &request_id,
                                result,
                            );
                        }
                        DecodedClientServerMessage::Wire(_) => {}
                    }
                }
                Admission::Consumed
            }
        }
    }

    /// Completes only the in-flight command a response answers; the lane ignores retired,
    /// expired and unknown requests.
    pub(crate) fn complete_command(
        &mut self,
        endpoint_id: &ClientEndpointId,
        generation: ConnectionGeneration,
        boot_id: &BootId,
        request_id: &RequestId,
        result: Result<EndpointReply, EndpointError>,
    ) -> Option<EndpointCommandResult> {
        self.commands
            .receive_response(endpoint_id, generation, boot_id, request_id, result)
    }

    /// Installs a snapshot of the connection's current generation and marks the connection
    /// ready. Only the shown endpoint's snapshot moves the projection; any other one (a
    /// target being prepared included) is cached for its commit. Snapshot application only
    /// moves Copy and Terminal modes; neither asks the host for report-all keys. `None`:
    /// the connection is gone.
    pub(crate) fn install_snapshot(
        &mut self,
        shell: &mut ClientShellState,
        endpoint_id: &ClientEndpointId,
        snapshot: Box<ClientShellSnapshot>,
        role: ConnectionRole,
    ) -> Option<SnapshotDirty> {
        let generation = self.registry.connection(endpoint_id)?.generation;
        let dirty = if role == ConnectionRole::Shown {
            shell.set_endpoint_snapshot_for_generation(endpoint_id, generation, snapshot);
            SnapshotDirty::Pane
        } else {
            shell.cache_endpoint_snapshot_for_generation(endpoint_id, generation, snapshot);
            SnapshotDirty::Chrome
        };
        self.registry.mark_ready(endpoint_id, generation);
        Some(dirty)
    }

    /// Ends every request of a lost connection. The choice learns of the loss first. The
    /// lane's account comes next: a command still queued behind the in-flight one was never
    /// sent and drops as unsent, the in-flight one as interrupted. Only then is the endpoint
    /// marked failed, whose blanket interruption covers anything the lane did not hold.
    pub(crate) fn requests_lost(
        &mut self,
        shell: &mut ClientShellState,
        endpoint_id: &ClientEndpointId,
        status: EndpointFailureStatus,
    ) -> (Lost, shell::Repaint) {
        self.lose_requests(|r| &r.target.endpoint == endpoint_id);
        let lost = crate::endpoint::choice_mut(shell).connection_lost(endpoint_id);
        let cancelled = self.commands.disconnect(endpoint_id);
        let repaint = cancel_commands(shell, cancelled);
        shell.endpoint_failed(endpoint_id, status);
        (lost, repaint)
    }

    // Shell output

    /// Carries out what the shell asked of the endpoints, in order: endpoint commands
    /// enter the shown endpoint's lane, a pick moves the choice, and clipboard writes are
    /// returned for the loop to forward to the host.
    pub(crate) fn dispatch(
        &mut self,
        shell: &mut ClientShellState,
        actions: Vec<shell::ClientShellAction>,
        now: Instant,
    ) -> Dispatched {
        let mut repaint = shell::Repaint::Unchanged;
        let mut clipboard = Vec::new();
        let mut actions = VecDeque::from(actions);
        while let Some(action) = actions.pop_front() {
            match action {
                shell::ClientShellAction::Endpoint {
                    endpoint_id,
                    boot_id,
                    request,
                } => {
                    if input_endpoint(shell.endpoints.choice(), &self.registry)
                        == Some(&endpoint_id)
                        && let Some(connection) = self.registry.connection(&endpoint_id)
                    {
                        // A superseded split ratio leaves the queue unsent.
                        let superseded = self.commands.enqueue(
                            endpoint_id,
                            connection.generation,
                            boot_id,
                            request,
                        );
                        repaint |= cancel_commands(shell, superseded);
                    } else {
                        // This action has not entered the endpoint send queue, so its outcome
                        // is known locally and must not be presented as an interrupted server
                        // action.
                        repaint |= shell.drop_request(&request.id, shell::DropReason::Unsent);
                    }
                }
                shell::ClientShellAction::ClipboardWrite(text) => {
                    clipboard.push(text.into_bytes());
                }
                shell::ClientShellAction::ConnectMachine(endpoint_id) => {
                    let mode = shepr_remote::ConnectMode::Start;
                    if self.supervisors.request(&endpoint_id, mode, now)
                        && shell.machine_request_accepted(&endpoint_id, mode)
                    {
                        repaint = shell::Repaint::Needed;
                    }
                }
                shell::ClientShellAction::RestartMachine(endpoint_id, boot) => {
                    let mode = shepr_remote::ConnectMode::Restart(boot);
                    if self.supervisors.request(&endpoint_id, mode, now)
                        && shell.machine_request_accepted(&endpoint_id, mode)
                    {
                        repaint = shell::Repaint::Needed;
                    }
                }
                shell::ClientShellAction::RetryMachine(endpoint_id) => {
                    let mode = shepr_remote::ConnectMode::Attach;
                    if self.supervisors.request(&endpoint_id, mode, now)
                        && shell.machine_request_accepted(&endpoint_id, mode)
                    {
                        repaint = shell::Repaint::Needed;
                    }
                }
                shell::ClientShellAction::ActivateEndpoint(destination) => {
                    let endpoint_id = destination.endpoint.clone();
                    match crate::endpoint::choice_mut(shell).select(destination) {
                        Selection::Unchanged => {}
                        Selection::FocusShown(target) => {
                            actions.extend(shell.focus_endpoint_target(target));
                            repaint = shell::Repaint::Needed;
                        }
                        Selection::Moving => {
                            if view::selection_wait_notice_needed(
                                &endpoint_id,
                                shell.endpoints.choice(),
                                &self.registry,
                                shell,
                            ) {
                                let notice = waiting_notice(
                                    endpoint_id.clone(),
                                    shell.endpoint_status(&endpoint_id),
                                );
                                if shell.receive_endpoint_unavailable(&notice) {
                                    repaint = shell::Repaint::Needed;
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(shown) = input_endpoint(shell.endpoints.choice(), &self.registry) {
            let cancelled = self.commands.send_next(shown, &mut self.registry, now);
            repaint |= cancel_commands(shell, cancelled);
        }
        Dispatched { repaint, clipboard }
    }

    /// Sends pane input or host focus to the shown endpoint, while its connection exists
    /// and is viewed. A target learns of host focus at its commit, and a released endpoint
    /// was sent focus-loss with its release.
    pub(crate) fn send_shown(&mut self, shell: &ClientShellState, message: ClientMessage) {
        if let Some(shown) = input_endpoint(shell.endpoints.choice(), &self.registry) {
            if matches!(message, ClientMessage::ClientShellPaneInput { .. }) {
                self.commands.send_input(shown, &mut self.registry, message);
            } else {
                self.registry.send_to(shown, &message);
            }
        }
    }

    /// Sends to every viewed connection: the shown endpoint and a target being prepared.
    pub(crate) fn send_viewed(&mut self, message: &ClientMessage) {
        self.registry.send_viewed(message);
    }

    /// Sends `geometry` to every viewed connection. A changed geometry also drops the
    /// move's recorded surface; an unchanged one keeps it, because the server answers an
    /// unchanged resize with no new surface.
    pub(crate) fn resize_views(
        &mut self,
        shell: &mut ClientShellState,
        geometry: TerminalGeometry,
    ) {
        if let Some(preparing) = crate::endpoint::choice_mut(shell).preparing_mut() {
            preparing.update_geometry(geometry);
        }
        self.registry
            .send_viewed(&ClientMessage::ClientShellResize { geometry });
    }

    /// Tells the shown endpoint this client is leaving. A failed send is recorded against
    /// the endpoint. The registry remembers a sent Detach, so its Drop on the way out only
    /// flushes this connection.
    pub(crate) fn detach(&mut self, shell: &ClientShellState) {
        if let Some(shown) = shell.endpoints.choice().live() {
            self.registry.send_to(shown, &ClientMessage::Detach);
        }
    }
}

/// Where pane input and endpoint commands go: the shown endpoint, while its connection exists
/// and is viewed. During a move that is the source, which stays live until the commit.
fn input_endpoint<'a>(
    choice: &'a EndpointChoice,
    registry: &EndpointRegistry,
) -> Option<&'a ClientEndpointId> {
    choice.live().filter(|id| registry.viewed(id))
}

/// Fails the move being prepared and reports `notice` against its target. The target needs no
/// cleanup: it is no longer wanted, so the release step of the same reconcile turns it off.
fn fail_move(
    shell: &mut ClientShellState,
    notice: shell::EndpointNoticeKind,
    effects: &mut Vec<HubEffect>,
) {
    if let Some(failed) = crate::endpoint::choice_mut(shell).fail_move() {
        effects.push(HubEffect::Notice(shell::EndpointNotice::new(
            failed.to, notice,
        )));
    }
}

fn cancel_commands(
    shell: &mut ClientShellState,
    cancelled: EndpointCommandCancellation,
) -> shell::Repaint {
    let mut repaint = shell::Repaint::Unchanged;
    for request_id in cancelled.unsent {
        repaint |= shell.drop_request(&request_id, shell::DropReason::Unsent);
    }
    for request_id in cancelled.possibly_sent {
        repaint |= shell.drop_request(&request_id, shell::DropReason::Interrupted);
    }
    repaint
}

/// The notice for a pick that has to wait for its endpoint's connection or metadata. It names
/// the current status, so an attention diagnostic does not read like a promise that waiting
/// will repair it.
fn waiting_notice(
    endpoint: ClientEndpointId,
    status: Option<ClientEndpointStatus>,
) -> shell::EndpointNotice {
    shell::EndpointNotice::new(
        endpoint,
        shell::EndpointNoticeKind::WaitingForSelection(status),
    )
}

#[cfg(test)]
impl EndpointHub {
    /// A hub over `registry` alone: no supervisors, and a lost Local connection is
    /// survivable, as with configured machines.
    pub(crate) fn for_registry(registry: EndpointRegistry) -> Self {
        let supervisors = EndpointSupervisors::new(Vec::new(), Instant::now())
            .expect("test precondition: no configured supervisors");
        Self::new(registry, supervisors, LocalFailurePolicy::Reconnect)
    }

    pub(crate) fn registry(&self) -> &EndpointRegistry {
        &self.registry
    }

    pub(crate) fn registry_mut(&mut self) -> &mut EndpointRegistry {
        &mut self.registry
    }

    pub(crate) fn commands_mut(&mut self) -> &mut EndpointCommands {
        &mut self.commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::tests::{pending_request, read_then_command};
    use crate::shell::{ClientShellConfig, Location, LocationTarget};
    use crate::tests::endpoints::RecordingTransport;
    use crate::tests::test_generation;
    use shepr_test_fixtures::ValidatedClientConfigFixture as _;

    /// A hub whose only connection is Local, at generation 1.
    fn local_hub(local: RecordingTransport) -> EndpointHub {
        EndpointHub::for_registry(EndpointRegistry::new(local, test_generation(1)))
    }

    fn shell_with(choice: EndpointChoice) -> ClientShellState {
        let mut shell = ClientShellState::new(ClientShellConfig::from_validated_config(
            &shepr_config::ValidatedClientConfig::test_default(),
        ));
        *crate::endpoint::choice_mut(&mut shell) = choice;
        shell
    }

    #[test]
    fn observer_reconnect_never_activates_a_surface_or_accepts_old_input() {
        use shepr_protocol::command::{ObserverAction, ObserverRequest};
        let endpoint = ClientEndpointId::Local;
        let mut hub = EndpointHub::for_registry(EndpointRegistry::empty());
        hub.observing = true;
        let mut shell = shell_with(EndpointChoice::initial_local_waiting());
        let transport = RecordingTransport::default();
        let target = crate::WindowTarget {
            endpoint: endpoint.clone(),
            generation: test_generation(1),
            boot: crate::tests::endpoints::boot(&endpoint),
        };
        for i in [1, 2] {
            let generation = test_generation(i);
            hub.registry.insert(
                endpoint.clone(),
                transport.clone(),
                generation,
                false,
                Instant::now(),
            );
            shell.endpoint_connected(&endpoint, generation);
            hub.install_snapshot(
                &mut shell,
                &endpoint,
                crate::tests::endpoints::snapshot(&endpoint, i),
                ConnectionRole::Other,
            )
            .expect("current snapshot");
            hub.reconcile(
                &mut shell,
                |_| panic!("an observer needs no presentation"),
                Instant::now(),
            )
            .expect("reconcile");
            assert!(shell.endpoints.choice().live().is_none());
            assert!(transport.take().is_empty());
            let query = ObserverRequest {
                id: 1,
                pane_id: crate::tests::test_pane_id("w1:p1"),
                runtime: Some(7),
                action: ObserverAction::Input(shepr_protocol::ClientPaneInputEvent::Paste(
                    "private".into(),
                )),
            };
            assert!(!format!("{query:?}").contains("private"));
            assert_eq!(hub.observe(&target, query), i == 1);
            assert_eq!(transport.take().len(), usize::from(i == 1));
        }
    }

    #[test]
    fn full_window_table_preserves_the_oldest_request_and_reports_losses_once() {
        use shepr_protocol::command::MasterMessage;

        let transport = RecordingTransport::default();
        let mut hub = local_hub(transport.clone());
        hub.lost_replies = Some(Vec::new());
        let mut shell = shell_with(EndpointChoice::showing(ClientEndpointId::Local));
        let target = crate::WindowTarget {
            endpoint: ClientEndpointId::Local,
            generation: test_generation(1),
            boot: crate::tests::test_boot_id("local-boot"),
        };
        let query = |id| MasterMessage {
            id,
            body: String::new(),
        };
        let capacity = crate::limits::MAX_WINDOW_REQUESTS;
        assert!(hub.master(&target, query(0)));
        for id in 0..capacity - 1 {
            let query = shepr_protocol::names::Query {
                id: id as u64,
                context: shepr_protocol::names::Context::Host,
                operation: shepr_protocol::names::Operation::Vocabulary {
                    vocabulary_bytes: 128,
                },
            };
            assert!(hub.names(&target, query));
        }
        assert!(!hub.master(&target, query(100)));
        assert_eq!(transport.take().len(), capacity);
        let first = hub.window_requests.front().expect("first");
        assert_eq!(first.id, 0);
        let response = DecodedWireServerMessage::ClientShellEndpointResponse {
            boot_id: target.boot.clone(),
            request_id: first.request.clone(),
            result: Err(EndpointError::Busy("busy".into())),
        };
        let _ = hub.admit(
            &mut shell,
            &target.endpoint,
            target.generation,
            Box::new(DecodedClientServerMessage::Wire(response)),
        );
        assert_eq!(
            hub.lost_replies.as_deref(),
            Some(&[(CommandKind::Master, 0)][..])
        );
        assert!(hub.master(&target, query(100)));
        let deadline = hub.window_requests.back().expect("last").deadline;
        let _ = hub.settle_expired(&mut shell, deadline);
        assert!(hub.window_requests.is_empty());
        assert!(hub.master(&target, query(101)));
        hub.forget_reply(CommandKind::Master, 101);
        assert!(hub.window_requests.is_empty());
        assert!(hub.master(&target, query(102)));
        let _ = hub.requests_lost(
            &mut shell,
            &target.endpoint,
            EndpointFailureStatus::Reconnecting,
        );
        assert!(hub.window_requests.is_empty());
        assert_eq!(hub.lost_replies.expect("losses").len(), capacity + 2);
    }

    #[test]
    fn a_silent_machine_leaves_room_for_the_others() {
        let mut hub = local_hub(RecordingTransport::default());
        let target = |endpoint| crate::WindowTarget {
            endpoint,
            generation: test_generation(1),
            boot: crate::tests::test_boot_id("local-boot"),
        };
        let silent =
            ClientEndpointId::Ssh(shepr_config::MachineLabel::parse("build").expect("label"));
        for id in 0..crate::limits::MAX_WINDOW_REQUESTS as u64 {
            hub.window_requests.push_back(WindowRequest {
                request: RequestId::allocate(),
                target: target(silent.clone()),
                kind: CommandKind::Observe,
                observation: Some(ObserverExpectation::Read(None)),
                id,
                deadline: Instant::now(),
            });
        }
        assert!(hub.master(
            &target(ClientEndpointId::Local),
            shepr_protocol::command::MasterMessage {
                id: 0,
                body: String::new(),
            },
        ));
    }

    #[test]
    fn master_replies_are_pinned_even_while_another_machine_is_shown() {
        use shepr_protocol::command::MasterMessage;

        let mut hub = local_hub(RecordingTransport::default());
        let shown =
            ClientEndpointId::Ssh(shepr_config::MachineLabel::parse("build").expect("label"));
        let mut shell = shell_with(EndpointChoice::showing(shown.clone()));
        let target = crate::WindowTarget {
            endpoint: ClientEndpointId::Local,
            generation: test_generation(1),
            boot: crate::tests::test_boot_id("local-boot"),
        };
        let query = MasterMessage {
            id: 19,
            body: "private order".into(),
        };
        assert!(!format!("{query:?}").contains("private order"));
        assert!(hub.master(&target, query));
        let request = hub.window_requests.front().expect("sent").request.clone();
        for (generation, boot, id, count) in [
            (2, "local-boot", 19, 0),
            (1, "old-boot", 19, 0),
            (1, "local-boot", 18, 0),
            (1, "local-boot", 19, 1),
            (1, "local-boot", 19, 1),
        ] {
            let response = DecodedWireServerMessage::ClientShellEndpointResponse {
                boot_id: crate::tests::test_boot_id(boot),
                request_id: request.clone(),
                result: Ok(EndpointReply::Master(MasterMessage {
                    id,
                    body: "reply".into(),
                })),
            };
            let admission = hub.admit(
                &mut shell,
                &target.endpoint,
                test_generation(generation),
                Box::new(DecodedClientServerMessage::Wire(response)),
            );
            assert!(matches!(admission, Admission::Consumed));
            assert_eq!(shell.master.len(), count);
            assert_eq!(shell.endpoints.choice().live(), Some(&shown));
        }
    }

    #[test]
    fn a_pick_is_applied_at_once_without_an_event_round_trip() {
        let mut hub = local_hub(RecordingTransport::default());
        let mut shell = shell_with(EndpointChoice::waiting_for(ClientEndpointId::Local));
        hub.dispatch(
            &mut shell,
            vec![shell::ClientShellAction::ActivateEndpoint(Location {
                endpoint: ClientEndpointId::Local,
                target: LocationTarget::Workspace(shepr_test_fixtures::id("w1")),
            })],
            Instant::now(),
        );
        assert_eq!(
            shell
                .endpoints
                .choice()
                .pending_start()
                .expect("waiting pick")
                .to,
            &ClientEndpointId::Local
        );
        assert!(shell.endpoints.choice().live().is_none());
    }

    #[test]
    fn selecting_the_shown_endpoint_is_a_noop_but_with_nothing_shown_it_reproves() {
        for shown in [false, true] {
            let mut hub = local_hub(RecordingTransport::default());
            let choice = if shown {
                EndpointChoice::showing(ClientEndpointId::Local)
            } else {
                // Nothing shown, and a proof of Local already failed on this generation: only an
                // explicit pick may retry it there.
                let mut choice = EndpointChoice::waiting_for(ClientEndpointId::Local);
                choice.begin_preparing(
                    super::super::ViewLease {
                        endpoint_id: ClientEndpointId::Local,
                        generation: test_generation(1),
                        boot_id: crate::tests::test_boot_id("boot-1"),
                        minimum_revision: shepr_protocol::ProjectionRevision::FIRST,
                    },
                    RequestId::allocate(),
                    TerminalGeometry::from_host(
                        shepr_core::geometry::GridSize::clamped(80, 24),
                        shepr_core::geometry::HostCell::from_host(8, 16, false),
                    ),
                    Instant::now(),
                );
                choice.fail_move();
                assert_eq!(
                    choice
                        .pending_start()
                        .expect("failed proof")
                        .failed_generation,
                    Some(test_generation(1))
                );
                choice
            };
            let mut shell = shell_with(choice);
            hub.dispatch(
                &mut shell,
                vec![shell::ClientShellAction::ActivateEndpoint(
                    Location::machine(ClientEndpointId::Local),
                )],
                Instant::now(),
            );
            if shown {
                assert!(shell.endpoints.choice().pending_start().is_none());
                assert_eq!(
                    shell.endpoints.choice().live(),
                    Some(&ClientEndpointId::Local)
                );
            } else {
                assert_eq!(
                    shell
                        .endpoints
                        .choice()
                        .pending_start()
                        .expect("rearmed proof")
                        .failed_generation,
                    None
                );
            }
        }
    }

    #[test]
    fn dispatcher_cancels_pending_requests_on_an_unviewed_endpoint_or_failed_send() {
        for fail_send in [false, true] {
            let (mut state, actions) = pending_request();
            let local = RecordingTransport::default();
            if fail_send {
                local.fail_next();
            }
            let mut endpoints = EndpointRegistry::new(local, test_generation(1));
            endpoints.set_viewed(&ClientEndpointId::Local, fail_send);
            let mut hub = EndpointHub::for_registry(endpoints);
            let dispatched = hub.dispatch(&mut state, actions, Instant::now());
            assert!(dispatched.repaint.is_needed());
            assert!(!state.has_open_requests());
            assert_eq!(state.visible_notice_title(), None);
            assert_eq!(
                hub.registry_mut().take_failures().len(),
                usize::from(fail_send)
            );
            assert_eq!(
                hub.commands_mut().disconnect(&ClientEndpointId::Local),
                EndpointCommandCancellation::default()
            );
        }
    }

    #[test]
    fn a_stalled_server_keeps_every_admitted_action_and_the_typing_behind_it() {
        use crate::limits::{ENDPOINT_COMMAND_TIMEOUT, MAX_PENDING_COMMANDS};
        use crate::shell::tests::request_id;

        let (mut state, first) = pending_request();
        let first_id = request_id(&first).clone();
        let transport = RecordingTransport::default();
        let mut hub = local_hub(transport.clone());
        let start = Instant::now();
        hub.dispatch(&mut state, first, start);
        let target = LocationTarget::Workspace(crate::tests::test_workspace_id("w1"));
        let mut waiting = Vec::new();
        for _ in 0..MAX_PENDING_COMMANDS * 2 {
            let actions = state.focus_endpoint_target(target);
            if !actions.is_empty() {
                waiting.push(request_id(&actions).clone());
            }
            hub.dispatch(&mut state, actions, start);
        }
        assert_eq!(waiting.len(), MAX_PENDING_COMMANDS - 1);
        assert_eq!(state.visible_notice_title(), Some("Action not sent"));
        let typed = ClientMessage::ClientShellPaneInput {
            pane_id: crate::tests::test_pane_id("w1:p1"),
            events: vec![shepr_protocol::ClientPaneInputEvent::Paste("typed".into())],
        };
        hub.send_shown(&state, typed.clone());

        let recovery = start + ENDPOINT_COMMAND_TIMEOUT / 2;
        let _ = hub.settle_expired(&mut state, recovery);
        assert!(hub.registry_mut().take_failures().is_empty());
        assert!(waiting.iter().all(|id| state.has_request(id)));
        assert_eq!(transport.take().len(), 1);

        let boot = crate::tests::test_boot_id("boot-1");
        for answered in std::iter::once(&first_id).chain(&waiting) {
            assert!(
                hub.complete_command(
                    &ClientEndpointId::Local,
                    test_generation(1),
                    &boot,
                    answered,
                    Ok(EndpointReply::Done),
                )
                .is_some()
            );
            hub.dispatch(&mut state, Vec::new(), recovery);
        }
        let sent = transport.take();
        assert_eq!(sent.len(), waiting.len() + 1);
        assert_eq!(sent.last(), Some(&typed));
    }

    #[test]
    fn an_expired_command_is_settled_even_when_its_connection_was_lost_first() {
        for connection_lost in [false, true] {
            let (mut state, actions) = pending_request();
            let mut hub = local_hub(RecordingTransport::default());
            // The dispatch enqueues the request in the shown endpoint's lane and sends it.
            let sent_at = Instant::now();
            let dispatched = hub.dispatch(&mut state, actions, sent_at);
            assert!(!dispatched.repaint.is_needed());
            assert!(state.has_open_requests());
            if connection_lost {
                // A failed health check on the same timer tick removes the connection before the
                // command expires; the lane disconnect comes only with the next reconcile.
                hub.registry_mut().fail(
                    &ClientEndpointId::Local,
                    &io::Error::new(io::ErrorKind::TimedOut, "health check timed out"),
                );
            }

            let outcome = hub.settle_expired(
                &mut state,
                sent_at + crate::limits::ENDPOINT_COMMAND_TIMEOUT,
            );

            assert!(outcome.repaint);
            assert!(!state.has_open_requests());
            let expected = if connection_lost {
                "Action interrupted"
            } else {
                "Server timed out"
            };
            assert_eq!(state.visible_notice_title(), Some(expected));
            assert_eq!(
                hub.commands_mut().disconnect(&ClientEndpointId::Local),
                EndpointCommandCancellation::default()
            );
        }
    }

    #[test]
    fn a_lost_endpoint_drops_its_queued_commands_as_unsent() {
        // A command queued behind the in-flight one was never sent: losing the endpoint drops it
        // as unsent, so no interrupted-action notice appears.
        let (mut s, actions) = read_then_command();
        let mut hub = local_hub(RecordingTransport::default());
        // The first request is sent and the second waits behind it.
        let dispatched = hub.dispatch(&mut s, actions, Instant::now());
        assert!(!dispatched.repaint.is_needed());
        assert!(s.has_open_requests());

        hub.requests_lost(
            &mut s,
            &ClientEndpointId::Local,
            EndpointFailureStatus::Reconnecting,
        );
        assert!(!s.has_open_requests());
        assert_eq!(s.visible_notice_title(), None);

        // A lone command that was sent may have reached the server: it is interrupted.
        let (mut state, actions) = pending_request();
        let mut hub = local_hub(RecordingTransport::default());
        hub.dispatch(&mut state, actions, Instant::now());
        hub.requests_lost(
            &mut state,
            &ClientEndpointId::Local,
            EndpointFailureStatus::Reconnecting,
        );
        assert!(!state.has_open_requests());
        assert_eq!(state.visible_notice_title(), Some("Action interrupted"));
    }

    /// A full pane surface and a patch from Local, at the connection's own generation.
    fn pane_messages() -> [DecodedClientServerMessage; 2] {
        let surface = shepr_protocol::PaneSurfaceFrame {
            boot_id: crate::tests::test_boot_id("boot-1"),
            projection_revision: shepr_protocol::ProjectionRevision::FIRST,
            surface_revision: shepr_protocol::SurfaceRevision::FIRST,
            frame: shepr_protocol::FrameData::blank(80, 24).expect("test frame size is valid"),
            panes: vec![],
            splits: vec![],
        };
        let patch = shepr_protocol::PaneSurfacePatch {
            boot_id: surface.boot_id.clone(),
            projection_revision: shepr_protocol::ProjectionRevision::FIRST,
            base_surface_revision: shepr_protocol::SurfaceRevision::FIRST,
            surface_revision: shepr_test_fixtures::counter_at(2),
            rows: vec![],
            panes: vec![],
            cursor: None,
        };
        [
            DecodedClientServerMessage::Wire(DecodedWireServerMessage::PaneSurface(surface)),
            DecodedClientServerMessage::PaneSurfacePatch(patch),
        ]
    }

    fn local_lease() -> super::super::ViewLease {
        super::super::ViewLease {
            endpoint_id: ClientEndpointId::Local,
            generation: test_generation(1),
            boot_id: crate::tests::test_boot_id("boot-1"),
            minimum_revision: shepr_protocol::ProjectionRevision::FIRST,
        }
    }

    fn geometry() -> TerminalGeometry {
        TerminalGeometry::from_host(
            shepr_core::geometry::GridSize::clamped(80, 24),
            shepr_core::geometry::HostCell::from_host(8, 16, false),
        )
    }

    /// `present_frame` always writes, which is sound only because the gate never passes a
    /// pane surface or patch to the loop while no endpoint is live: whatever the move's
    /// stage, the cells on screen stay the last coherent ones until a commit installs the
    /// target's pair.
    #[test]
    fn with_no_endpoint_shown_the_gate_passes_no_pane_frame() {
        let remote = ClientEndpointId::Ssh(
            shepr_config::MachineLabel::parse("build").expect("machine label"),
        );
        let nothing_shown = [
            // Launch with Local unreachable: Local is waited for, not shown.
            EndpointChoice::waiting_for(ClientEndpointId::Local),
            // Local is the target being prepared, with nothing shown behind it.
            {
                let mut choice = EndpointChoice::waiting_for(ClientEndpointId::Local);
                choice.begin_preparing(
                    local_lease(),
                    RequestId::allocate(),
                    geometry(),
                    Instant::now(),
                );
                choice
            },
            // Preparing Local failed on this generation.
            {
                let mut choice = EndpointChoice::waiting_for(ClientEndpointId::Local);
                choice.begin_preparing(
                    local_lease(),
                    RequestId::allocate(),
                    geometry(),
                    Instant::now(),
                );
                choice.fail_move();
                choice
            },
            // Local was shown, a move to another machine was preparing, and Local's
            // connection was lost: Local's cells stay drawn as a stale presentation.
            {
                let mut choice = EndpointChoice::showing(ClientEndpointId::Local);
                choice.select(Location::machine(remote.clone()));
                choice.begin_preparing(
                    super::super::ViewLease {
                        endpoint_id: remote.clone(),
                        generation: test_generation(7),
                        boot_id: crate::tests::test_boot_id("remote-boot"),
                        minimum_revision: shepr_protocol::ProjectionRevision::FIRST,
                    },
                    RequestId::allocate(),
                    geometry(),
                    Instant::now(),
                );
                assert_eq!(
                    choice.connection_lost(&ClientEndpointId::Local),
                    Lost::Shown
                );
                assert_eq!(choice.presented(), &ClientEndpointId::Local);
                choice
            },
        ];
        for (case, choice) in nothing_shown.into_iter().enumerate() {
            assert!(choice.live().is_none(), "case {case}: nothing is shown");
            let mut hub = local_hub(RecordingTransport::default());
            let mut shell = shell_with(choice);
            for message in pane_messages() {
                let admission = hub.admit(
                    &mut shell,
                    &ClientEndpointId::Local,
                    test_generation(1),
                    Box::new(message),
                );
                assert!(
                    matches!(admission, Admission::Consumed),
                    "case {case}: a pane frame passed the gate with nothing shown"
                );
            }
        }

        // The same frames from the shown endpoint do pass, so the cases above are
        // refused by the gate and not by the generation check.
        let mut hub = local_hub(RecordingTransport::default());
        let mut shell = shell_with(EndpointChoice::showing(ClientEndpointId::Local));
        for message in pane_messages() {
            let admission = hub.admit(
                &mut shell,
                &ClientEndpointId::Local,
                test_generation(1),
                Box::new(message),
            );
            assert!(matches!(
                admission,
                Admission::Present {
                    role: ConnectionRole::Shown,
                    ..
                }
            ));
        }
    }

    fn build_machine() -> shepr_config::MachineConfig {
        shepr_config::MachineConfig {
            label: shepr_config::MachineLabel::parse("build").expect("machine label"),
            ssh: shepr_config::SshTarget::parse("build.example").expect("ssh target"),
            palette: shepr_config::DEFAULT_LOCAL_HUE,
        }
    }

    /// Connect and Restart reach the machine's supervisor as the attempt modes that
    /// may start a server; nothing else does.
    #[test]
    fn connect_and_restart_request_their_own_attempt_modes() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let machine = build_machine();
        let id = ClientEndpointId::Ssh(machine.label.clone());
        for (action, mode, initial, accepted) in [
            (
                shell::ClientShellAction::ConnectMachine(id.clone()),
                shepr_remote::ConnectMode::Start,
                shell::MachineState::NotRunning,
                shell::MachineState::Starting,
            ),
            (
                shell::ClientShellAction::RestartMachine(
                    id.clone(),
                    shepr_launch::RestartBoot::fixture(),
                ),
                shepr_remote::ConnectMode::Restart(shepr_launch::RestartBoot::fixture()),
                shell::MachineState::DifferentBuild,
                shell::MachineState::Restarting,
            ),
        ] {
            let now = Instant::now();
            let supervisors =
                EndpointSupervisors::unreachable_for_tests(std::slice::from_ref(&machine), now);
            let mut hub = EndpointHub::new(
                EndpointRegistry::new(RecordingTransport::default(), test_generation(1)),
                supervisors,
                LocalFailurePolicy::Reconnect,
            );
            let mut shell = shell_with(EndpointChoice::showing(ClientEndpointId::Local));
            shell.set_machines(std::slice::from_ref(&machine));
            shell.set_machine_state(&id, initial);
            assert_eq!(hub.supervisors.pending_request(&id), None);
            hub.dispatch(&mut shell, vec![action], now);
            assert_eq!(hub.supervisors.pending_request(&id), Some(mode));
            assert_eq!(shell.machine_state(&id), Some(accepted));
        }
    }

    #[test]
    fn a_refused_operator_request_leaves_the_machine_entry_actionable() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let machine = build_machine();
        let id = ClientEndpointId::Ssh(machine.label.clone());
        for (action, initial) in [
            (
                shell::ClientShellAction::ConnectMachine(id.clone()),
                shell::MachineState::NotRunning,
            ),
            (
                shell::ClientShellAction::RestartMachine(
                    id.clone(),
                    shepr_launch::RestartBoot::fixture(),
                ),
                shell::MachineState::DifferentBuild,
            ),
        ] {
            let now = Instant::now();
            let mut hub = EndpointHub::new(
                EndpointRegistry::new(RecordingTransport::default(), test_generation(1)),
                EndpointSupervisors::new(Vec::new(), now).expect("empty supervisors"),
                LocalFailurePolicy::Reconnect,
            );
            let mut shell = shell_with(EndpointChoice::showing(ClientEndpointId::Local));
            shell.set_machines(std::slice::from_ref(&machine));
            shell.set_machine_state(&id, initial);

            hub.dispatch(&mut shell, vec![action], now);

            assert_eq!(hub.supervisors.pending_request(&id), None);
            assert_eq!(shell.machine_state(&id), Some(initial));
        }
    }

    #[test]
    fn attempt_logs_keep_the_class_and_not_the_operator_notice() {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("SHEPR_LOG", "debug");
        let scratch = shepr_test_support::ScratchDir::new("attempt-log");
        let log = scratch.join("client.log");
        let logging = shepr_platform::logging::init_file_logging(&log).expect("file logger");
        assert!(logging.unavailable.is_none());

        let machine = build_machine();
        let id = ClientEndpointId::Ssh(machine.label.clone());
        let mut hub = local_hub(RecordingTransport::default());
        let mut shell = shell_with(EndpointChoice::showing(id.clone()));
        shell.set_machines(&[machine]);
        let stderr = "PRIVATE_BANNER".repeat(1024);
        let failure = shepr_launch::EndpointFailure::ssh(
            shepr_launch::SshFailureClass::Authentication,
            stderr.clone(),
        );
        let effects = hub.attempt_failed(&mut shell, &id, test_generation(2), &failure);
        assert!(matches!(
            effects.as_slice(),
            [HubEffect::Notice(shell::EndpointNotice {
                kind: shell::EndpointNoticeKind::StatusFailure(message),
                ..
            })] if message == &stderr
        ));
        let retry = shepr_launch::EndpointFailure::retry(stderr);
        hub.attempt_failed(&mut shell, &id, test_generation(3), &retry);

        let text = std::fs::read_to_string(log).expect("attempt log");
        assert!(!text.contains("PRIVATE_BANNER"));
        let rows: Vec<_> = text
            .lines()
            .filter(|row| row.contains("endpoint.attempt"))
            .collect();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].contains("Ssh(Authentication)"));
        assert!(rows[1].contains("Retry"));
        assert!(
            rows.iter()
                .all(|row| row.contains("ssh:build") && row.len() < 512)
        );
    }

    /// A failed attempt sets the machine's entry from what the failure says, unless the
    /// operator's request is pending, whose entry it leaves alone.
    #[test]
    fn a_failed_attempt_sets_the_machine_entry_unless_a_request_is_pending() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let machine = build_machine();
        let id = ClientEndpointId::Ssh(machine.label.clone());
        let now = Instant::now();
        let mut hub = EndpointHub::new(
            EndpointRegistry::new(RecordingTransport::default(), test_generation(1)),
            EndpointSupervisors::unreachable_for_tests(std::slice::from_ref(&machine), now),
            LocalFailurePolicy::Reconnect,
        );
        let mut shell = shell_with(EndpointChoice::showing(ClientEndpointId::Local));
        shell.set_machines(std::slice::from_ref(&machine));
        // The launch attempt is the supervisor's first generation after Local's.
        let attempt = test_generation(2);
        let event = hub.supervisors.failed_attempt(
            &id,
            attempt,
            now,
            shepr_launch::EndpointFailure::no_server("no server"),
        );
        hub.supervisor_event(&mut shell, event, now);
        assert_eq!(
            shell.machine_state(&id),
            Some(shell::MachineState::NotRunning)
        );

        // The watch is already running when the operator asks to connect.
        let now = hub
            .supervisors
            .next_retry_deadline()
            .expect("watch scheduled");
        let attempt = test_generation(3);
        let event = hub.supervisors.failed_attempt(
            &id,
            attempt,
            now,
            shepr_launch::EndpointFailure::no_server("no server"),
        );
        hub.dispatch(
            &mut shell,
            vec![shell::ClientShellAction::ConnectMachine(id.clone())],
            now,
        );
        assert_eq!(
            shell.machine_state(&id),
            Some(shell::MachineState::Starting)
        );
        hub.supervisor_event(&mut shell, event, now);
        assert_eq!(
            shell.machine_state(&id),
            Some(shell::MachineState::Starting)
        );
    }

    #[test]
    fn waiting_notice_names_the_endpoint_and_its_current_status() {
        let local = ClientEndpointId::Local;
        let local_label = shepr_config::MachineLabel::parse("desk").expect("local label");
        let build = ClientEndpointId::Ssh(
            shepr_config::MachineLabel::parse("build").expect("machine label"),
        );
        assert_eq!(
            waiting_notice(local, Some(ClientEndpointStatus::Attention)).body(&local_label),
            "desk needs attention"
        );
        assert_eq!(
            waiting_notice(build.clone(), Some(ClientEndpointStatus::Reconnecting))
                .body(&local_label),
            "build is reconnecting; selection will resume when it is ready"
        );
        assert_eq!(
            waiting_notice(build, Some(ClientEndpointStatus::Online)).body(&local_label),
            "build is waiting for its workspace snapshot; selection will resume when it is ready"
        );
    }
}
