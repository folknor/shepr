use super::{BackgroundWork, Completion, LookupFailure, PendingReply, lookup};
use crate::limits::{API_REQUEST_DRAIN_LIMIT, PROFILE_LOOKUP_TIMEOUT};
use shepr_api::error::{ApiError, ApiErrorCode, ApiResult};
use shepr_api::schema::drive::LaunchProfile;
use shepr_api::schema::{DriveStart, MethodKind};
use shepr_config::projects::Catalog;
use std::sync::mpsc::Sender;

impl super::HeadlessServer {
    pub(super) fn handle_api_request_with_shutdown_check(
        &mut self,
        msg: shepr_api::ApiRequestMessage,
    ) -> bool {
        if !self.begin_request_dispatch() {
            self.reject_api_request_for_shutdown(&msg);
            return false;
        }
        self.dispatch_api_request(msg)
    }

    /// Plain starts are ready now. A selected profile needs a fresh read on
    /// the target. Only the loop can launch, so a worker that outlives its
    /// deadline or shutdown cannot run the prompt.
    pub(super) fn prepare_start(
        &mut self,
        id: String,
        params: DriveStart,
        reply: Sender<ApiResult>,
    ) -> bool {
        if params.profile.is_unprofiled() {
            return self.finish_start(&id, Ok((params, None)), &reply);
        }
        let Some(slot) = self.admit_completion(BackgroundWork::Start, PendingReply::Api(reply))
        else {
            return false;
        };
        let lane = self.profile_lookups.lane(params.project.as_str().into());
        let home = self.app.home_dir().map(|h| h.as_path().to_owned());
        let tx = self.completions.0.clone();
        tokio::spawn(async move {
            let prepared = lookup(lane, PROFILE_LOOKUP_TIMEOUT, move || {
                let profile = home
                    .ok_or_else(|| "Missing home".to_owned())
                    .and_then(|h| crate::app::resolve_profile(&Catalog::local(&h), &params))
                    .map_err(|reason| {
                        ApiError::new(ApiErrorCode::InvalidProfile, reason).refused()
                    })?;
                Ok((params, Some(profile)))
            })
            .await
            .unwrap_or_else(|reason| {
                let code = match reason {
                    LookupFailure::Timeout => ApiErrorCode::Timeout,
                    LookupFailure::Full => ApiErrorCode::EndpointBusy,
                    _ => ApiErrorCode::ProfileLookupFailed,
                };
                Err(ApiError::new(
                    code,
                    format!("Profile lookup refused before launch: {reason:?}"),
                )
                .refused())
            });
            let done = Completion::new(slot, move |server, reply| {
                let PendingReply::Api(reply) = reply else {
                    return;
                };
                if server.finish_start(&id, prepared, &reply) {
                    server.mark_view_changed();
                }
            });
            let _sent = tx.send(done).await;
        });
        false
    }

    /// Drain deaths before choosing geometry. Clients can arrive or leave
    /// during lookup. A start has no requester to navigate or claim control.
    fn finish_start(
        &mut self,
        id: &str,
        prepared: Result<(DriveStart, Option<LaunchProfile>), ApiError>,
        reply: &Sender<ApiResult>,
    ) -> bool {
        let method = MethodKind::DriveStart.name();
        let mut changed = self.drain_all_internal_events_with_forwarding();
        changed |= self.sync_pending_terminal_titles();
        // The initial gate or finish_completion admitted this turn. A stop
        // during the drain can still refuse the launch before handoff.
        if !self.begin_request_dispatch() {
            shepr_api::send_api_response(reply, id, method, Err(self.lifecycle.shutdown_error()));
            return changed;
        }
        let response = prepared.and_then(|(params, profile)| {
            let geometry = self.drive_start_geometry();
            let (outcome, effects) = self.app.drive_start(params, profile, geometry);
            changed |= outcome.view_changed;
            if effects.workspace_membership_changed {
                self.settle_workspace_creation(None);
                changed = true;
            }
            outcome.response
        });
        shepr_api::send_api_response(reply, id, method, response);
        changed |= self.create_automatic_workspace(None);
        changed
    }

    pub(super) fn probe_report(
        &mut self,
        request: shepr_api::schema::AppRequest,
        respond_to: std::sync::mpsc::Sender<shepr_api::error::ApiResult>,
        pane: shepr_core::layout::PaneId,
        target: shepr_mux::pane::ReportTarget,
        probe: shepr_api::ReportProbe,
    ) {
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
        let error = self.lifecycle.shutdown_error();
        let request_id = msg.request.id.clone();
        let method = msg.request.method.traits().name;
        let response = Err(error);
        shepr_api::send_api_response(&msg.respond_to, &request_id, method, response);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{shutdown_test_runtimes, test_client_writer, test_headless_server};
    use super::super::{ClientConnection, ClientId, HeadlessServer};
    use super::*;
    use crate::test_support::{ValidatedServerConfigFixture as _, WorkspaceFixture as _};
    use shepr_api::schema::{AppMethod, AppRequest, DriveAgent, ResponseResult, StartProfile};
    use shepr_test_support::{
        IsolatedEnv,
        fixture::{Step, stand_in},
    };

    fn start_fixture(
        env: &IsolatedEnv,
        profiled: bool,
    ) -> (
        HeadlessServer,
        shepr_api::ApiRequestMessage,
        std::sync::mpsc::Receiver<ApiResult>,
    ) {
        let home = env.home();
        let project = home.join("Programs/fern");
        std::fs::create_dir_all(&project).expect("project");
        std::fs::create_dir_all(home.join(".config/hrafnar")).expect("registry");
        std::fs::write(
            home.join(".config/hrafnar/config.toml"),
            "[profiles.review.codex]",
        )
        .expect("profile");
        let _program = stand_in(env.path(), "codex", &[Step::Cat]);
        env.set(shepr_core::env::EnvVar::Path, env.path());

        // The default test app has no home to resolve a profile against.
        let mut server = test_headless_server();
        let paths =
            shepr_paths::AppPaths::rooted_at(env.socket_root(), Some(&home), None).expect("paths");
        let config = shepr_config::ValidatedServerConfig::test_from_config_with_paths(
            shepr_config::ServerConfig::default(),
            paths.clone(),
        );
        let lease = shepr_mux::persist::DataDirLease::acquire(paths.data_dir()).expect("lease");
        (server.app, server.outputs) = crate::app::App::open(&config, lease, server.app.clock());
        let (respond_to, rx) = std::sync::mpsc::channel();
        let msg = shepr_api::ApiRequestMessage {
            request: AppRequest {
                id: "start".into(),
                method: AppMethod::DriveStart(DriveStart {
                    agent: DriveAgent::Codex,
                    project: project.display().to_string(),
                    profile: if profiled {
                        StartProfile::Named("review".into())
                    } else {
                        StartProfile::Unprofiled
                    },
                    text: "review".into(),
                }),
            },
            probe: None,
            respond_to,
        };
        (server, msg, rx)
    }

    async fn prepared_start(server: &mut HeadlessServer) -> Completion {
        tokio::time::timeout(PROFILE_LOOKUP_TIMEOUT * 2, server.completions.1.recv())
            .await
            .expect("lookup completed")
            .expect("prepared")
    }

    #[tokio::test]
    async fn starts_drain_deaths_and_only_fill_vacant_views() {
        for (profiled, survives) in [(false, false), (false, true), (true, false), (true, true)] {
            let env = IsolatedEnv::new();
            let (mut server, msg, rx) = start_fixture(&env, profiled);
            let keep = survives.then(|| {
                let first = shepr_mux::workspace::Workspace::test_new("keep");
                server.app.test_state_mut().test_push_workspace(first)
            });
            let last = shepr_mux::workspace::Workspace::test_new("close");
            let pane = last.tree().root();
            server.app.test_state_mut().test_push_workspace(last);
            server.app.insert_idle_test_runtime(pane);

            // Hold the lane while a viewer arrives and an exit queues.
            let lane = server
                .profile_lookups
                .lane(env.home().join("Programs/fern"))
                .expect("lane");
            let guard = lane.lock_owned().await;
            let request = if profiled {
                assert!(!server.handle_api_request_with_shutdown_check(msg));
                tokio::task::yield_now().await;
                assert!(rx.try_recv().is_err());
                None
            } else {
                Some(msg)
            };
            let (outbox, _control, _render) = test_client_writer();
            let client = ClientId::test_new(1);
            server.insert_test_client(
                client,
                ClientConnection::new((91, 27), shepr_core::geometry::HostCell::Unknown, 1, outbox),
            );
            assert_eq!(
                server.shell_target_for_client(client),
                Some(server.app.state().ws(0).id())
            );
            let expected = server.drive_start_geometry();
            let died = server.app.from_pane_runtime(
                pane,
                shepr_mux::events::RuntimeEvent::PaneDied {
                    ending: shepr_mux::pane::PaneEnding::new(
                        shepr_mux::pane::PaneEndReason::Exited,
                    ),
                    ended_at: server.app.clock().now,
                },
            );
            server.outputs.event_sender().try_send(died).expect("exit");
            drop(guard);
            let before = server.view_epoch;
            if let Some(msg) = request {
                assert!(server.handle_api_request_with_shutdown_check(msg));
            } else {
                let done = prepared_start(&mut server).await;
                server.finish_completion(done);
                assert_ne!(before, server.view_epoch);
            }
            let ResponseResult::Drive(status) = rx.try_recv().expect("reply").expect("start")
            else {
                panic!("drive status")
            };
            assert_eq!(status.profile.is_some(), profiled);
            assert!(server.app.state().pane(pane).is_none());
            let created = server.app.state().ws(usize::from(survives));
            assert_eq!(
                server.shell_target_for_client(client),
                Some(keep.unwrap_or_else(|| created.id()))
            );
            assert_eq!(&created.id(), status.pane_id.workspace_id());
            assert_eq!(created.spawn_geometry(), Some(expected));
            shutdown_test_runtimes(&mut server);
        }
    }

    #[tokio::test]
    async fn stop_refuses_a_plain_request_or_ready_profile_once() {
        for profiled in [false, true] {
            let env = IsolatedEnv::new();
            let (mut server, msg, rx) = start_fixture(&env, profiled);
            if profiled {
                assert!(!server.handle_api_request_with_shutdown_check(msg));
                let done = prepared_start(&mut server).await;
                server
                    .lifecycle
                    .stop_signal()
                    .request(shepr_api::StopReason::EventLoopExit);
                server.finish_completion(done);
                server.initiate_shutdown();
            } else {
                server.initiate_shutdown();
                assert!(!server.handle_api_request_with_shutdown_check(msg));
            }
            assert_eq!(
                rx.try_recv().expect("reply").expect_err("stop"),
                server.lifecycle.shutdown_error()
            );
            assert!(matches!(
                rx.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ));
            assert!(server.app.state().workspaces().is_empty());
        }
    }
}
