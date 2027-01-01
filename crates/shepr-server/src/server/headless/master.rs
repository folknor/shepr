//! Master uses the existing fleet connection even while viewing another host.
//! Never wait on the conversation worker in the headless loop.
use super::{BackgroundWork, ClientId, Completion, HeadlessServer, PendingReply};
use shepr_api::error::{ApiError, ApiErrorCode, encode_result};
use shepr_protocol::command::{MasterMessage, Responder};
use shepr_protocol::{BootId, RequestId};

impl HeadlessServer {
    pub(super) fn master_query(
        &mut self,
        client: ClientId,
        boot: BootId,
        request: RequestId,
        query: &MasterMessage,
        responder: Responder<MasterMessage>,
    ) {
        let Some(slot) = self.admit_completion(
            BackgroundWork::Master,
            PendingReply::Endpoint(client, boot.clone(), request.clone()),
        ) else {
            return;
        };
        let id = query.id;
        let (reply, answer) = tokio::sync::oneshot::channel();
        match serde_json::from_str(&query.body) {
            Ok(command) => self.app.master_request(command, move |result| {
                drop(reply.send(result));
            }),
            Err(_) => drop(reply.send(Err(
                ApiError::new(ApiErrorCode::InvalidRequest, "Invalid Master request").refused(),
            ))),
        }
        let tx = self.completions.0.clone();
        tokio::spawn(async move {
            let result = answer.await.unwrap_or_else(|_| {
                // The worker may have recorded the order before it went away.
                Err(ApiError::new(
                    ApiErrorCode::TransportError,
                    "Master reply lost. Outcome unknown. Check history. Do not repeat the request.",
                ))
            });
            let body = encode_result("master".into(), result);
            let message = crate::server::client_commands::response_message(
                boot,
                request,
                Ok(responder.respond(MasterMessage { id, body })),
            );
            let _sent = tx
                .send(Completion::new(slot, move |server, _| {
                    server.queue_endpoint_reply(client, &message);
                }))
                .await;
        });
    }
}
