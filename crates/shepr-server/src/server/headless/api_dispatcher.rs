use crate::limits::API_REQUEST_DRAIN_LIMIT;

impl super::HeadlessServer {
    pub(super) fn handle_api_request_with_shutdown_check(
        &mut self,
        msg: shepr_api::ApiRequestMessage,
    ) -> bool {
        if !self.begin_request_dispatch() {
            self.reject_api_request_for_shutdown(&msg);
            return false;
        }
        // No socket method moves focus or changes the geometry of a workspace
        // that exists. A drive start appends a workspace already sized by
        // `drive_start_geometry`. The other topology changes this path can
        // still reach settle themselves: a pane death drained before the
        // request runs (`handle_admitted_pane_death`) and the automatic
        // workspace created after it (`create_automatic_workspace`) each
        // reconcile client locations, reapply geometry and sync pane focus.
        self.dispatch_api_request(msg)
    }

    pub(super) fn probe_report(
        &mut self,
        request: shepr_api::schema::AppRequest,
        respond_to: std::sync::mpsc::Sender<shepr_api::error::ApiResult>,
        pane: shepr_core::layout::PaneId,
        target: shepr_mux::pane::ReportTarget,
        probe: shepr_api::ReportProbe,
    ) {
        use super::{BackgroundWork, Completion, PendingReply};
        let Some(slot) =
            self.admit_completion(BackgroundWork::Report, PendingReply::Api(respond_to))
        else {
            return;
        };
        let tx = self.completions.0.clone();
        tokio::spawn(async move {
            let limits = matches!(
                request.method,
                shepr_api::schema::AppMethod::PaneClaudeLimits(_)
            );
            let evidence = probe
                .run(|peer, session, deadline| {
                    target.probe_with(peer, session, deadline, move |proof, peer| {
                        if limits {
                            crate::claude::pane_login(proof, peer)
                        } else {
                            None
                        }
                    })
                })
                .await;
            let done = Completion::new(slot, move |server, reply| {
                let PendingReply::Api(reply) = reply else {
                    return;
                };
                let mut changed = server.drain_all_internal_events_with_forwarding();
                // Even a timeout or a rejected peer can leave a new owner
                // behind. Reconcile the original watch, including any later
                // observation, through the normal generation/revision checks.
                if let Some(owner) = target.current() {
                    let event = shepr_mux::events::RuntimeEvent::OwnerObserved(owner);
                    changed |= server.handle_internal_event_with_forwarding(
                        event.enveloped(pane, owner.runtime),
                    );
                }
                server.refresh_app_clock();
                changed |= server.finish_api_request(request, &reply, evidence.as_ref());
                if changed {
                    server.mark_view_changed();
                }
            });
            let _sent = tx.send(done).await;
        });
    }

    pub(super) fn drain_api_requests_with_shutdown_check(&mut self) -> bool {
        let mut changed = false;
        for _ in 0..API_REQUEST_DRAIN_LIMIT {
            // Recheck before each dequeue so a stop during this batch leaves
            // later requests for shutdown refusal.
            if self.lifecycle.stop_requested() {
                break;
            }
            let Ok(msg) = self.api_request_rx.try_recv() else {
                break;
            };
            changed |= self.handle_api_request_with_shutdown_check(msg);
        }
        changed
    }

    pub(super) fn reject_queued_api_requests_for_shutdown(&mut self) {
        self.api_request_rx.close();
        // Closing first makes this exhaustive cleanup finite: every request
        // already accepted gets a refusal, and no new request can extend it.
        while let Ok(msg) = self.api_request_rx.try_recv() {
            self.reject_api_request_for_shutdown(&msg);
        }
    }

    pub(super) fn reject_api_request_for_shutdown(&self, msg: &shepr_api::ApiRequestMessage) {
        let error = self.lifecycle.shutdown_error().refused();
        let request_id = msg.request.id.clone();
        let method = msg.request.method.traits().name;
        let response = Err(error);
        shepr_api::send_api_response(&msg.respond_to, &request_id, method, response);
    }
}
