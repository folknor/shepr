use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use shepr_protocol::command::{
    EndpointCommand, EndpointError, EndpointReply, LayoutSetSplitRatioParams,
};
use shepr_protocol::{BootId, ClientMessage, ConnectionGeneration, RequestId};

use super::{ClientEndpointId, EndpointRegistry, EndpointSendOutcome};
use crate::limits::{ENDPOINT_COMMAND_TIMEOUT, MAX_DELAYED_INPUT_BYTES};
use crate::shell::{ClientShellEndpointError, ClientShellEndpointRequest};

struct QueuedCommand {
    /// Input behind this command waits for writer admission, never for its reply.
    following: Vec<ClientMessage>,
    generation: ConnectionGeneration,
    boot_id: BootId,
    request: Box<ClientShellEndpointRequest>,
}

struct InFlightCommand {
    key: RequestKey,
    sent_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestKey {
    generation: ConnectionGeneration,
    boot_id: BootId,
    request_id: RequestId,
}

pub(crate) struct EndpointCommandResult {
    pub(crate) endpoint_id: ClientEndpointId,
    /// The connection generation the command was sent on. A timed-out command is answered
    /// with its timeout only while that connection is still current; otherwise it is
    /// dropped as interrupted.
    pub(crate) generation: ConnectionGeneration,
    pub(crate) boot_id: BootId,
    pub(crate) request_id: RequestId,
    pub(crate) result: Result<EndpointReply, ClientShellEndpointError>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct EndpointCommandCancellation {
    /// Commands the transport never accepted.
    pub(crate) unsent: Vec<RequestId>,
    /// Also unsent, but the shell reports why these actions were dropped.
    pub(crate) expired: Vec<RequestId>,
    /// Commands accepted by the writer but still awaiting a reply.
    pub(crate) possibly_sent: Vec<RequestId>,
}

#[derive(Default)]
struct EndpointCommandLane {
    queued: VecDeque<QueuedCommand>,
    /// What the input behind every queued command costs (`input_bytes`).
    delayed: usize,
    in_flight: Option<InFlightCommand>,
}

impl EndpointCommandLane {
    /// Check on timer ticks and before sending, since a reply can win the race
    /// with the timer. Never forward a paste or key release across a lost part
    /// of its input stream. Use the same failure policy as delayed input overflow.
    fn expire_queued(
        &mut self,
        endpoint_id: &ClientEndpointId,
        endpoints: &mut EndpointRegistry,
        now: Instant,
        cancelled: &mut EndpointCommandCancellation,
    ) {
        while let Some(queued) = self.queued.pop_front_if(|q| q.request.send_by <= now) {
            if !queued.following.is_empty() {
                self.delayed -= queued.following.iter().map(input_bytes).sum::<usize>();
                if endpoints.accepts(endpoint_id, queued.generation) {
                    endpoints.fail(
                        endpoint_id,
                        &std::io::Error::new(
                            std::io::ErrorKind::ConnectionAborted,
                            shepr_launch::EndpointFailure::backpressure(
                                "pane input waited too long behind a command",
                            ),
                        ),
                    );
                }
            }
            cancelled.expired.push(queued.request.id);
        }
    }
}

#[derive(Default)]
pub(crate) struct EndpointCommands {
    lanes: HashMap<ClientEndpointId, EndpointCommandLane>,
}

impl EndpointCommands {
    /// Queues `request` behind the lane's in-flight command. A split ratio supersedes a ratio
    /// still queued for the same split (same workspace, path and layout epoch) on the same
    /// connection and boot: a drag sends a ratio per step, and on a slow link only the newest
    /// is worth sending, so the older one leaves the queue and is returned as unsent. The new
    /// ratio joins the back of the queue, after everything issued before it. The in-flight
    /// command is never touched.
    pub(crate) fn enqueue(
        &mut self,
        endpoint_id: ClientEndpointId,
        generation: ConnectionGeneration,
        boot_id: BootId,
        request: Box<ClientShellEndpointRequest>,
    ) -> EndpointCommandCancellation {
        let lane = self.lanes.entry(endpoint_id).or_default();
        let mut cancelled = EndpointCommandCancellation::default();
        if let EndpointCommand::LayoutSetSplitRatio(params) = &request.command {
            // Pane input observes every ratio preceding it, so only ratios after the last
            // waiting input can go.
            let after_input = lane
                .queued
                .iter()
                .rposition(|queued| !queued.following.is_empty())
                .map_or(0, |index| index + 1);
            let superseded = lane
                .queued
                .iter()
                .enumerate()
                .skip(after_input)
                .find(|(_, queued)| {
                    queued.generation == generation
                        && queued.boot_id == boot_id
                        && matches!(
                            &queued.request.command,
                            EndpointCommand::LayoutSetSplitRatio(older) if same_split(older, params)
                        )
                })
                .map(|(index, _)| index);
            if let Some(superseded) = superseded.and_then(|index| lane.queued.remove(index)) {
                cancelled.unsent.push(superseded.request.id);
            }
        }
        lane.queued.push_back(QueuedCommand {
            following: Vec::new(),
            generation,
            boot_id,
            request,
        });
        cancelled
    }

    pub(super) fn send_input(
        &mut self,
        endpoint_id: &ClientEndpointId,
        endpoints: &mut EndpointRegistry,
        message: ClientMessage,
    ) {
        if let Some(lane) = self.lanes.get_mut(endpoint_id)
            && let Some(command) = lane.queued.back_mut()
        {
            // The writer's rule for a full queue. Refusing only the excess would let an
            // Enter through behind a paste that was dropped, or lose a key release.
            let delayed = lane.delayed.saturating_add(input_bytes(&message));
            if delayed > MAX_DELAYED_INPUT_BYTES {
                endpoints.fail(
                    endpoint_id,
                    &std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        shepr_launch::EndpointFailure::backpressure(
                            "too much pane input waited behind a command",
                        ),
                    ),
                );
                return;
            }
            lane.delayed = delayed;
            command.following.push(message);
        } else {
            endpoints.send_to(endpoint_id, &message);
        }
    }

    pub(crate) fn send_next(
        &mut self,
        endpoint_id: &ClientEndpointId,
        endpoints: &mut EndpointRegistry,
        now: Instant,
    ) -> EndpointCommandCancellation {
        let mut cancelled = EndpointCommandCancellation::default();
        let Some(lane) = self.lanes.get_mut(endpoint_id) else {
            return cancelled;
        };
        lane.expire_queued(endpoint_id, endpoints, now, &mut cancelled);
        if lane.in_flight.is_some() {
            return cancelled;
        }
        while let Some(queued) = lane.queued.pop_front() {
            lane.delayed -= queued.following.iter().map(input_bytes).sum::<usize>();
            let ClientShellEndpointRequest { id, command, .. } = *queued.request;
            if !endpoints.accepts(endpoint_id, queued.generation) {
                cancelled.unsent.push(id);
                continue;
            }
            let request_id = id;
            let message = ClientMessage::ClientShellEndpointRequest {
                boot_id: queued.boot_id.clone(),
                request_id: request_id.clone(),
                command,
            };
            if endpoints.send_to(endpoint_id, &message) == EndpointSendOutcome::Rejected {
                cancelled.unsent.push(request_id);
                continue;
            }
            for input in queued.following {
                if endpoints.send_to(endpoint_id, &input) == EndpointSendOutcome::Rejected {
                    break;
                }
            }
            lane.in_flight = Some(InFlightCommand {
                key: RequestKey {
                    generation: queued.generation,
                    boot_id: queued.boot_id,
                    request_id,
                },
                sent_at: now,
            });
            break;
        }
        cancelled
    }

    /// Retire the complete lane when an endpoint stops being shown. The in-flight request is
    /// released so late responses are ignored; every queued request is cancelled before
    /// it can run while another endpoint is shown. Other endpoint lanes are deliberately
    /// untouched.
    pub(crate) fn retire_lane(
        &mut self,
        endpoint_id: &ClientEndpointId,
    ) -> EndpointCommandCancellation {
        let Some(lane) = self.lanes.get_mut(endpoint_id) else {
            return EndpointCommandCancellation::default();
        };
        let mut cancelled = EndpointCommandCancellation::default();
        if let Some(command) = lane.in_flight.take() {
            cancelled.possibly_sent.push(command.key.request_id);
        }
        lane.delayed = 0;
        cancelled
            .unsent
            .extend(lane.queued.drain(..).map(|command| command.request.id));
        cancelled
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.lanes
            .values()
            .flat_map(|lane| {
                let reply = lane
                    .in_flight
                    .as_ref()
                    .and_then(|command| command.sent_at.checked_add(ENDPOINT_COMMAND_TIMEOUT));
                [reply, lane.queued.front().map(|q| q.request.send_by)]
            })
            .flatten()
            .min()
    }

    pub(super) fn expire_queued(
        &mut self,
        endpoints: &mut EndpointRegistry,
        now: Instant,
    ) -> EndpointCommandCancellation {
        let mut cancelled = EndpointCommandCancellation::default();
        for (id, lane) in &mut self.lanes {
            lane.expire_queued(id, endpoints, now, &mut cancelled);
        }
        cancelled
    }

    pub(crate) fn expire(&mut self, now: Instant) -> Vec<EndpointCommandResult> {
        self.lanes
            .iter_mut()
            .filter_map(|(endpoint_id, lane)| {
                let command = lane.in_flight.as_ref()?;
                if now.saturating_duration_since(command.sent_at) < ENDPOINT_COMMAND_TIMEOUT {
                    return None;
                }
                let command = lane.in_flight.take()?;
                Some(EndpointCommandResult {
                    endpoint_id: endpoint_id.clone(),
                    generation: command.key.generation,
                    boot_id: command.key.boot_id,
                    request_id: command.key.request_id,
                    result: Err(ClientShellEndpointError::Timeout),
                })
            })
            .collect()
    }

    /// Completes only the in-flight command this response answers. Retired,
    /// expired and unknown requests are ignored without retaining their identities.
    pub(crate) fn receive_response(
        &mut self,
        endpoint_id: &ClientEndpointId,
        response_generation: ConnectionGeneration,
        response_boot_id: &BootId,
        response_request_id: &RequestId,
        result: Result<EndpointReply, EndpointError>,
    ) -> Option<EndpointCommandResult> {
        let lane = self.lanes.get_mut(endpoint_id)?;
        let key = RequestKey {
            generation: response_generation,
            boot_id: response_boot_id.clone(),
            request_id: response_request_id.clone(),
        };
        if lane.in_flight.as_ref()?.key != key {
            return None;
        }
        let in_flight = lane.in_flight.take()?;
        Some(EndpointCommandResult {
            endpoint_id: endpoint_id.clone(),
            generation: in_flight.key.generation,
            boot_id: in_flight.key.boot_id,
            request_id: in_flight.key.request_id,
            result: result.map_err(ClientShellEndpointError::from),
        })
    }

    /// Disconnecting an endpoint also cancels its shell-pending requests. Connection generation
    /// rejection handles any late wire response after the lane itself is removed.
    pub(crate) fn disconnect(
        &mut self,
        endpoint_id: &ClientEndpointId,
    ) -> EndpointCommandCancellation {
        let Some(lane) = self.lanes.remove(endpoint_id) else {
            return EndpointCommandCancellation::default();
        };
        let mut cancelled = EndpointCommandCancellation {
            expired: Vec::new(),
            unsent: lane
                .queued
                .into_iter()
                .map(|command| command.request.id)
                .collect(),
            possibly_sent: Vec::new(),
        };
        if let Some(command) = lane.in_flight {
            cancelled.possibly_sent.push(command.key.request_id);
        }
        cancelled
    }
}

/// About what a pane input message takes on the wire.
fn input_bytes(message: &ClientMessage) -> usize {
    let ClientMessage::ClientShellPaneInput { events, .. } = message else {
        return 0;
    };
    events
        .iter()
        .map(|event| std::mem::size_of_val(event) + event.text_bytes())
        .sum()
}

/// Whether two ratio commands set the same split: the same workspace, and the same path at
/// the same layout epoch (a topology change can put another split at a path).
fn same_split(a: &LayoutSetSplitRatioParams, b: &LayoutSetSplitRatioParams) -> bool {
    a.workspace_id == b.workspace_id && a.path == b.path && a.epoch == b.epoch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_generation as generation;
    use std::time::Duration;

    fn endpoint() -> ClientEndpointId {
        ClientEndpointId::Local
    }

    fn boot_a() -> BootId {
        shepr_test_fixtures::fixed_boot_id(1)
    }

    fn boot_b() -> BootId {
        shepr_test_fixtures::fixed_boot_id(2)
    }

    fn request_a() -> RequestId {
        static ID: std::sync::OnceLock<RequestId> = std::sync::OnceLock::new();
        ID.get_or_init(RequestId::allocate).clone()
    }

    fn request_b() -> RequestId {
        static ID: std::sync::OnceLock<RequestId> = std::sync::OnceLock::new();
        ID.get_or_init(RequestId::allocate).clone()
    }

    fn commands_with_in_flight() -> EndpointCommands {
        EndpointCommands {
            lanes: HashMap::from([(
                endpoint(),
                EndpointCommandLane {
                    in_flight: Some(InFlightCommand {
                        key: RequestKey {
                            generation: generation(1),
                            boot_id: boot_a(),
                            request_id: request_a(),
                        },
                        sent_at: Instant::now(),
                    }),
                    ..EndpointCommandLane::default()
                },
            )]),
        }
    }

    fn has_in_flight(commands: &EndpointCommands) -> bool {
        commands
            .lanes
            .get(&endpoint())
            .is_some_and(|lane| lane.in_flight.is_some())
    }

    fn queued(request_id: RequestId, position: u64, boot_id: BootId) -> QueuedCommand {
        QueuedCommand {
            following: Vec::new(),
            generation: generation(position),
            boot_id,
            request: Box::new(ClientShellEndpointRequest {
                send_by: Instant::now() + crate::limits::COMMAND_QUEUE_TIMEOUT,
                id: request_id,
                command: shepr_protocol::command::EndpointCommand::PaneClear(
                    shepr_protocol::command::PaneTarget {
                        pane_id: shepr_test_fixtures::id("w1:p1"),
                    },
                ),
            }),
        }
    }

    fn ratio_request(
        path: Vec<shepr_core::layout::SplitBranch>,
        ratio: f32,
    ) -> Box<ClientShellEndpointRequest> {
        Box::new(ClientShellEndpointRequest {
            send_by: Instant::now() + crate::limits::COMMAND_QUEUE_TIMEOUT,
            id: RequestId::allocate(),
            command: EndpointCommand::LayoutSetSplitRatio(LayoutSetSplitRatioParams {
                workspace_id: shepr_test_fixtures::id("w1"),
                path,
                epoch: shepr_core::layout::LayoutEpoch::default(),
                ratio: shepr_core::layout::SplitRatio::clamped(ratio),
            }),
        })
    }

    fn queued_ids(commands: &EndpointCommands) -> Vec<RequestId> {
        commands
            .lanes
            .get(&endpoint())
            .map_or_else(Vec::new, |lane| {
                lane.queued
                    .iter()
                    .map(|command| command.request.id.clone())
                    .collect()
            })
    }

    #[test]
    fn pane_input_follows_wire_order_even_when_an_earlier_reply_is_pending() {
        for busy in [false, true] {
            let transport = crate::tests::endpoints::RecordingTransport::default();
            let mut endpoints = EndpointRegistry::new(transport.clone(), generation(1));
            let mut commands = if busy {
                commands_with_in_flight()
            } else {
                EndpointCommands::default()
            };
            let input = |text: &str| ClientMessage::ClientShellPaneInput {
                pane_id: crate::tests::test_pane_id("w1:p1"),
                events: vec![shepr_protocol::ClientPaneInputEvent::Paste(text.into())],
            };
            commands.send_input(&endpoint(), &mut endpoints, input("before"));
            commands.enqueue(
                endpoint(),
                generation(1),
                boot_a(),
                ratio_request(Vec::new(), 0.4),
            );
            let now = Instant::now();
            commands.send_next(&endpoint(), &mut endpoints, now);
            commands.send_input(&endpoint(), &mut endpoints, input("after"));
            if busy {
                assert_eq!(transport.take(), vec![input("before")]);
                commands
                    .receive_response(
                        &endpoint(),
                        generation(1),
                        &boot_a(),
                        &request_a(),
                        Ok(EndpointReply::Done),
                    )
                    .expect("earlier reply");
                commands.send_next(&endpoint(), &mut endpoints, now);
            }
            let sent = transport.take();
            if !busy {
                assert_eq!(sent[0], input("before"));
            }
            let tail = if busy { &sent[..] } else { &sent[1..] };
            assert!(matches!(
                tail,
                [
                    ClientMessage::ClientShellEndpointRequest { .. },
                    ClientMessage::ClientShellPaneInput { .. }
                ]
            ));
            assert_eq!(tail[1], input("after"));
        }
    }

    #[test]
    fn typing_behind_a_stalled_command_is_kept_until_the_byte_bound() {
        let transport = crate::tests::endpoints::RecordingTransport::default();
        let mut endpoints = EndpointRegistry::new(transport.clone(), generation(1));
        let mut commands = commands_with_in_flight();
        commands.enqueue(
            endpoint(),
            generation(1),
            boot_a(),
            ratio_request(Vec::new(), 0.4),
        );
        let input = |text: String| ClientMessage::ClientShellPaneInput {
            pane_id: crate::tests::test_pane_id("w1:p1"),
            events: vec![shepr_protocol::ClientPaneInputEvent::TextCommit(text)],
        };
        // More events than one wire batch carries.
        for _ in 0..5000 {
            commands.send_input(&endpoint(), &mut endpoints, input("x".into()));
        }
        assert!(transport.take().is_empty());
        assert!(endpoints.take_failures().is_empty());
        let paste = input("x".repeat(MAX_DELAYED_INPUT_BYTES));
        commands.send_input(&endpoint(), &mut endpoints, paste);
        assert_eq!(endpoints.take_failures().len(), 1);
        // The connection it waited for is gone, so nothing of it is sent.
        commands
            .receive_response(
                &endpoint(),
                generation(1),
                &boot_a(),
                &request_a(),
                Ok(EndpointReply::Done),
            )
            .expect("late reply");
        let cancelled = commands.send_next(&endpoint(), &mut endpoints, Instant::now());
        assert_eq!(cancelled.unsent.len(), 1);
        assert_eq!(commands.lanes[&endpoint()].delayed, 0);
    }

    #[test]
    fn a_reply_before_the_timer_cannot_release_expired_work_or_its_input() {
        let transport = crate::tests::endpoints::RecordingTransport::default();
        let mut endpoints = EndpointRegistry::new(transport.clone(), generation(1));
        let mut commands = commands_with_in_flight();
        let request = ratio_request(Vec::new(), 0.4);
        let id = request.id.clone();
        let deadline = request.send_by;
        commands.enqueue(endpoint(), generation(1), boot_a(), request);
        commands.send_input(
            &endpoint(),
            &mut endpoints,
            ClientMessage::ClientShellPaneInput {
                pane_id: crate::tests::test_pane_id("w1:p1"),
                events: vec![shepr_protocol::ClientPaneInputEvent::Paste("x".into())],
            },
        );
        commands
            .receive_response(
                &endpoint(),
                generation(1),
                &boot_a(),
                &request_a(),
                Ok(EndpointReply::Done),
            )
            .expect("earlier reply");
        let cancelled = commands.send_next(&endpoint(), &mut endpoints, deadline);
        assert_eq!(cancelled.expired, vec![id]);
        assert!(cancelled.possibly_sent.is_empty());
        assert!(transport.take().is_empty());
        assert_eq!(commands.lanes[&endpoint()].delayed, 0);
        assert_eq!(endpoints.take_failures().len(), 1);
    }

    #[test]
    fn a_split_ratio_that_later_input_observes_is_kept() {
        let transport = crate::tests::endpoints::RecordingTransport::default();
        let mut endpoints = EndpointRegistry::new(transport, generation(1));
        let mut commands = commands_with_in_flight();
        let first = ratio_request(Vec::new(), 0.4);
        let other = ratio_request(vec![shepr_core::layout::SplitBranch::Second], 0.3);
        let newer = ratio_request(Vec::new(), 0.5);
        let ids = [first.id.clone(), other.id.clone(), newer.id.clone()];
        commands.enqueue(endpoint(), generation(1), boot_a(), first);
        commands.enqueue(endpoint(), generation(1), boot_a(), other);
        // The input sits behind another command, but it was typed after the first ratio too.
        let input = ClientMessage::ClientShellPaneInput {
            pane_id: crate::tests::test_pane_id("w1:p1"),
            events: vec![shepr_protocol::ClientPaneInputEvent::Paste("x".into())],
        };
        commands.send_input(&endpoint(), &mut endpoints, input);
        assert_eq!(
            commands.enqueue(endpoint(), generation(1), boot_a(), newer),
            EndpointCommandCancellation::default()
        );
        assert_eq!(queued_ids(&commands), ids);
    }

    #[test]
    fn a_queued_split_ratio_is_replaced_by_a_newer_one_for_the_same_split() {
        let mut commands = commands_with_in_flight();
        let first = ratio_request(Vec::new(), 0.4);
        let first_id = first.id.clone();
        assert_eq!(
            commands.enqueue(endpoint(), generation(1), boot_a(), first),
            EndpointCommandCancellation::default()
        );
        let other_split = ratio_request(vec![shepr_core::layout::SplitBranch::Second], 0.3);
        let other_id = other_split.id.clone();
        assert_eq!(
            commands.enqueue(endpoint(), generation(1), boot_a(), other_split),
            EndpointCommandCancellation::default()
        );
        let newer = ratio_request(Vec::new(), 0.6);
        let newer_id = newer.id.clone();

        assert_eq!(
            commands.enqueue(endpoint(), generation(1), boot_a(), newer),
            EndpointCommandCancellation {
                expired: Vec::new(),
                unsent: vec![first_id],
                possibly_sent: Vec::new(),
            }
        );
        assert_eq!(queued_ids(&commands), vec![other_id, newer_id]);
        // The in-flight command is not part of the queue and stays in flight.
        assert!(has_in_flight(&commands));
    }

    #[test]
    fn a_split_ratio_queued_for_another_connection_or_boot_is_not_replaced() {
        let mut commands = commands_with_in_flight();
        let older_generation = ratio_request(Vec::new(), 0.4);
        let older_generation_id = older_generation.id.clone();
        let older_boot = ratio_request(Vec::new(), 0.45);
        let older_boot_id = older_boot.id.clone();
        let current = ratio_request(Vec::new(), 0.6);
        let current_id = current.id.clone();
        for (at, boot, request) in [
            (generation(1), boot_a(), older_generation),
            (generation(2), boot_b(), older_boot),
            (generation(2), boot_a(), current),
        ] {
            assert_eq!(
                commands.enqueue(endpoint(), at, boot, request),
                EndpointCommandCancellation::default()
            );
        }
        assert_eq!(
            queued_ids(&commands),
            vec![older_generation_id, older_boot_id, current_id]
        );
    }

    #[test]
    fn a_response_matches_only_the_in_flight_request() {
        let mut commands = commands_with_in_flight();
        for (at, boot, id) in [
            (generation(2), boot_a(), request_a()),
            (generation(1), boot_b(), request_a()),
            (generation(1), boot_a(), RequestId::allocate()),
        ] {
            assert!(
                commands
                    .receive_response(&endpoint(), at, &boot, &id, Ok(EndpointReply::Done))
                    .is_none()
            );
        }
        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(1),
                    &boot_a(),
                    &request_a(),
                    Ok(EndpointReply::Done)
                )
                .is_some()
        );
    }

    #[test]
    fn response_completion_is_correlated_and_clears_the_lane() {
        let mut commands = commands_with_in_flight();
        let completed = commands
            .receive_response(
                &endpoint(),
                generation(1),
                &boot_a(),
                &request_a(),
                Ok(EndpointReply::PaneSelection {
                    screen_generation: 0,
                    pane_id: shepr_test_fixtures::id("w1:p1"),
                    text: "selected".into(),
                }),
            )
            .expect("test precondition");

        assert_eq!(completed.endpoint_id, endpoint());
        assert_eq!(completed.generation, generation(1));
        assert_eq!(completed.boot_id, boot_a());
        assert_eq!(completed.request_id, request_a());
        assert!(matches!(
            completed.result,
            Ok(EndpointReply::PaneSelection { text, .. }) if text == "selected"
        ));
        assert!(!has_in_flight(&commands));
    }

    #[test]
    fn server_errors_are_wrapped_typed() {
        let mut commands = commands_with_in_flight();
        let completed = commands
            .receive_response(
                &endpoint(),
                generation(1),
                &boot_a(),
                &request_a(),
                Err(EndpointError::LimitExceeded(
                    shepr_protocol::LimitExceeded::new(
                        shepr_protocol::Limit::new(
                            shepr_protocol::LimitKind::EndpointResponseBytes,
                            8,
                        ),
                        9,
                    ),
                )),
            )
            .expect("test precondition");
        assert!(matches!(
            completed.result,
            Err(ClientShellEndpointError::Server(
                EndpointError::LimitExceeded(exceeded)
            )) if exceeded == shepr_protocol::LimitExceeded::new(
                shepr_protocol::Limit::new(shepr_protocol::LimitKind::EndpointResponseBytes, 8),
                9,
            )
        ));
    }

    #[test]
    fn in_flight_endpoint_command_expires_and_releases_the_lane() {
        let mut commands = commands_with_in_flight();
        let start = Instant::now();
        commands
            .lanes
            .get_mut(&endpoint())
            .expect("test command lane")
            .in_flight
            .as_mut()
            .expect("test in-flight command")
            .sent_at = start;
        let deadline = start + ENDPOINT_COMMAND_TIMEOUT;
        assert_eq!(commands.next_deadline(), Some(deadline));
        assert!(
            commands
                .expire(start + ENDPOINT_COMMAND_TIMEOUT - Duration::from_nanos(1))
                .is_empty()
        );
        let expired = commands
            .expire(start + ENDPOINT_COMMAND_TIMEOUT)
            .pop()
            .expect("expired endpoint command");

        assert_eq!(expired.endpoint_id, endpoint());
        assert_eq!(expired.boot_id, boot_a());
        assert_eq!(expired.request_id, request_a());
        assert!(matches!(
            expired.result,
            Err(ClientShellEndpointError::Timeout)
        ));
        assert!(!has_in_flight(&commands));
        assert_eq!(commands.next_deadline(), None);
        assert!(commands.expire(start + ENDPOINT_COMMAND_TIMEOUT).is_empty());
        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(1),
                    &boot_a(),
                    &request_a(),
                    Ok(EndpointReply::Done)
                )
                .is_none()
        );
        assert!(!has_in_flight(&commands));
    }

    #[test]
    fn endpoint_lanes_complete_independently() {
        let remote = ClientEndpointId::Ssh(
            crate::endpoint::MachineLabel::parse("build").expect("test precondition"),
        );
        let mut commands = commands_with_in_flight();
        commands.lanes.insert(
            remote.clone(),
            EndpointCommandLane {
                in_flight: Some(InFlightCommand {
                    key: RequestKey {
                        generation: generation(2),
                        boot_id: boot_b(),
                        request_id: request_b(),
                    },
                    sent_at: Instant::now(),
                }),
                ..EndpointCommandLane::default()
            },
        );

        let completed = commands
            .receive_response(
                &remote,
                generation(2),
                &boot_b(),
                &request_b(),
                Ok(EndpointReply::Done),
            )
            .expect("remote response");

        assert_eq!(completed.endpoint_id, remote);
        assert!(has_in_flight(&commands));
        assert!(
            commands
                .lanes
                .get(&completed.endpoint_id)
                .is_some_and(|lane| lane.in_flight.is_none())
        );
    }

    #[test]
    fn retiring_complete_source_lane_cancels_queued_ids_and_keeps_other_lanes() {
        let remote = ClientEndpointId::Ssh(
            crate::endpoint::MachineLabel::parse("build").expect("test precondition"),
        );
        let mut commands = commands_with_in_flight();
        let source = RequestId::allocate();
        commands
            .lanes
            .get_mut(&endpoint())
            .expect("test precondition")
            .queued
            .push_back(queued(source.clone(), 1, boot_a()));
        commands.lanes.insert(
            remote.clone(),
            EndpointCommandLane {
                queued: VecDeque::from([queued(request_b(), 2, boot_b())]),
                ..EndpointCommandLane::default()
            },
        );

        assert_eq!(
            commands.retire_lane(&endpoint()),
            EndpointCommandCancellation {
                expired: Vec::new(),
                unsent: vec![source],
                possibly_sent: vec![request_a()],
            }
        );
        assert!(!has_in_flight(&commands));
        assert!(
            commands
                .lanes
                .get(&endpoint())
                .is_some_and(|lane| lane.queued.is_empty())
        );
        assert!(
            commands
                .lanes
                .get(&remote)
                .is_some_and(|lane| !lane.queued.is_empty())
        );

        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(1),
                    &boot_a(),
                    &request_a(),
                    Ok(EndpointReply::Done)
                )
                .is_none()
        );
    }

    #[test]
    fn disconnect_returns_every_request_that_must_be_discarded() {
        let mut commands = commands_with_in_flight();
        let queued_a = RequestId::allocate();
        commands
            .lanes
            .get_mut(&endpoint())
            .expect("test precondition")
            .queued
            .push_back(queued(queued_a.clone(), 1, boot_a()));
        assert_eq!(
            commands.disconnect(&endpoint()),
            EndpointCommandCancellation {
                expired: Vec::new(),
                unsent: vec![queued_a],
                possibly_sent: vec![request_a()],
            }
        );
        assert!(!commands.lanes.contains_key(&endpoint()));
    }

    #[test]
    fn stale_or_unknown_responses_do_not_damage_the_live_lane() {
        let mut commands = commands_with_in_flight();
        let unknown = ClientEndpointId::Ssh(
            crate::endpoint::MachineLabel::parse("build").expect("test precondition"),
        );

        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(2),
                    &boot_a(),
                    &request_a(),
                    Ok(EndpointReply::Done)
                )
                .is_none()
        );
        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(1),
                    &boot_b(),
                    &request_a(),
                    Ok(EndpointReply::Done)
                )
                .is_none()
        );
        assert!(
            commands
                .receive_response(
                    &unknown,
                    generation(1),
                    &boot_a(),
                    &request_a(),
                    Ok(EndpointReply::Done)
                )
                .is_none()
        );
        assert!(has_in_flight(&commands));
    }

    #[test]
    fn stale_queued_request_is_cancelled_without_blocking_the_current_generation() {
        use crate::shell::tests::{pending_request, request_id};
        use crate::shell::{ClientShellAction, DropReason, LocationTarget};

        let (mut state, actions) = pending_request();
        let stale_id = request_id(&actions).to_owned();
        let current =
            state.focus_endpoint_target(LocationTarget::Workspace(shepr_test_fixtures::id("w1")));
        let current_id = request_id(&current).to_owned();
        let mut commands = EndpointCommands::default();
        for (generation, actions) in [(generation(1), actions), (generation(2), current)] {
            for action in actions {
                let ClientShellAction::Endpoint {
                    endpoint_id,
                    boot_id,
                    request,
                } = action
                else {
                    panic!("expected endpoint request");
                };
                commands.enqueue(endpoint_id, generation, boot_id, request);
            }
        }
        let mut endpoints = EndpointRegistry::new(
            crate::tests::endpoints::RecordingTransport::default(),
            generation(2),
        );
        let cancelled = commands.send_next(&endpoint(), &mut endpoints, Instant::now());
        assert_eq!(cancelled.unsent, vec![stale_id.clone()]);
        assert!(cancelled.possibly_sent.is_empty());
        state.drop_request(&stale_id, DropReason::Unsent);
        assert_eq!(state.visible_notice_title(), None);
        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(1),
                    &crate::tests::test_boot_id("boot-1"),
                    &stale_id,
                    Ok(EndpointReply::Done)
                )
                .is_none()
        );
        assert!(
            commands
                .receive_response(
                    &endpoint(),
                    generation(2),
                    &crate::tests::test_boot_id("boot-1"),
                    &current_id,
                    Ok(EndpointReply::Done)
                )
                .is_some()
        );
        assert!(state.has_request(&current_id));
    }
}
