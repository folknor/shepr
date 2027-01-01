//! How the app takes a pane launch's settlement (see
//! `shepr_mux::pane::LaunchSettlement`). A runtime exists from the fork, but
//! its shell only from the settlement: a deferred agent resume types its
//! command then, and a launch that failed leaves the pane as a placeholder that
//! says why, instead of removing it. So does an agent or a resume that ended
//! before its start was confirmed. A plain shell that did so closes normally.

use bytes::Bytes;
use shepr_core::layout::PaneId;
use shepr_mux::pane::{LaunchKind, LaunchOutcome, LaunchSettlement};

use shepr_mux::terminal::{PaneStartFailure, ResumeUnavailableReason};

use super::App;

impl App {
    /// Holds a resume command until its shell launched. The terminal's plan
    /// stays until then, so a save keeps the agent identity, and a launch that
    /// fails still abandons the plan with the reason.
    pub(super) fn hold_resume_command(&mut self, pane_id: PaneId, command: Bytes) {
        self.state.begin_agent_resume_launch(pane_id, command);
    }

    pub(super) fn handle_pane_launch_settled(
        &mut self,
        pane_id: PaneId,
        settlement: LaunchSettlement,
    ) -> bool {
        if self.state.terminal(pane_id).is_none() {
            return false;
        }
        let kind = settlement.kind;
        match settlement.outcome {
            LaunchOutcome::Launched {
                cwd,
                requested_cwd,
                candidate_index,
                first_candidate_error,
            } => {
                self.drive.launched(pane_id);
                if let Some(error) = first_candidate_error {
                    shepr_platform::structured_log!(
                        WARN, event = pane.cwd, outcome = Fallback,
                        pane = %pane_id,
                        kind = ?kind,
                        cwd_candidate_index = candidate_index,
                        error_kind = ?error.kind(),
                        "pane launched in fallback working directory"
                    );
                }
                // The launch cwd is only a seed. A shell can emit OSC 7
                // before this settlement reaches the app, including a report
                // that equals the request but differs from a fallback cwd.
                // Keep any conflicting OSC 7 report, and also catch a report
                // already applied to app state. Save-time /proc observations
                // do not establish that the child has chosen a cwd.
                let reported_cwd_conflicts = self
                    .terminal_runtimes
                    .get(&pane_id)
                    .and_then(shepr_mux::pane::PaneRuntime::reported_cwd)
                    .is_some_and(|observed| observed.as_path() != cwd.as_path());
                let should_seed_cwd = !reported_cwd_conflicts
                    && self
                        .state
                        .terminal(pane_id)
                        .is_some_and(|terminal| terminal.cwd() == &requested_cwd);
                if should_seed_cwd {
                    self.state
                        .handle_state_event(super::events::StateEvent::TerminalCwdReported {
                            pane_id,
                            cwd,
                        });
                }
                let command = (kind == LaunchKind::AgentResume)
                    .then(|| self.state.take_agent_resume_command(pane_id))
                    .flatten();
                if kind == LaunchKind::AgentResume {
                    if let Some(command) = command {
                        self.send_resume_command(pane_id, command);
                    } else {
                        self.fail_agent_resume(
                            pane_id,
                            ResumeUnavailableReason::CommandSendFailed,
                            Some(&"the launch settled without a pending resume command"),
                        );
                    }
                }
                // A launched shell is a new Git status target or a moved one;
                // other workspaces keep the checkouts they already know.
                self.request_git_launch_refresh(self.clock.now);
                true
            }
            LaunchOutcome::Failed(failure) => {
                // The child already exited; its death is reported by the
                // runtime removed here, so it is not reported again.
                self.terminal_runtimes.remove(&pane_id);
                if kind == LaunchKind::AgentResume {
                    self.abandon_agent_resume(pane_id, failure, self.clock.now);
                } else {
                    self.state.record_pane_start_failure(pane_id, failure);
                }
                true
            }
            LaunchOutcome::Unconfirmed(error) if kind == LaunchKind::AgentResume => {
                self.fail_agent_resume(
                    pane_id,
                    ResumeUnavailableReason::ShellLaunchUnconfirmed,
                    Some(&error),
                );
                true
            }
            LaunchOutcome::StatusUnavailable(error) if kind == LaunchKind::AgentResume => {
                self.fail_agent_resume(
                    pane_id,
                    ResumeUnavailableReason::LaunchStatusUnavailable,
                    Some(&error),
                );
                true
            }
            // A shell the owner left at once looks the same as one that never
            // started. The death that follows closes the pane, as it would
            // for any shell, rather than leave a dead one to clear away.
            LaunchOutcome::Unconfirmed(_) if kind != LaunchKind::Agent => false,
            // Retire this generation to end any unobservable child and keep
            // its queued death from erasing the cause and drive submission.
            // A fast successful exec can also exit before confirmation.
            LaunchOutcome::Unconfirmed(error) | LaunchOutcome::StatusUnavailable(error) => {
                self.terminal_runtimes.remove(&pane_id);
                self.state.record_pane_start_failure(
                    pane_id,
                    PaneStartFailure::launch_unobservable(&error),
                );
                true
            }
        }
    }

    /// A deferred agent resume that cannot go on ends its shell too: the pane
    /// becomes a placeholder that says why and keeps the saved agent session,
    /// so a save writes it back and the next restore offers it. The failure
    /// is drawn only on a pane without a runtime; a live shell's rows are its
    /// own, and its PTY patches would repaint any notice laid over them.
    ///
    /// The one log line for the failure: `detail` carries the cause a caller
    /// observed (a send or launch-status error), so the caller does not log it
    /// again. The saved plan describes manual recovery. Its executable can
    /// differ from the launcher chosen for dispatch, so do not log it as such.
    fn fail_agent_resume(
        &mut self,
        pane_id: PaneId,
        reason: ResumeUnavailableReason,
        detail: Option<&dyn std::fmt::Display>,
    ) {
        let pane = self.state.pane(pane_id);
        let public_id = pane.map(|pane| pane.public_id());
        let session = pane.and_then(|pane| pane.terminal().ownership().persisted_agent_session());
        shepr_platform::structured_log!(
            WARN, event = agent.resume, outcome = Unavailable,
            workspace = ?public_id.map(|id| *id.workspace_id()),
            public_pane_id = ?public_id,
            pane = %pane_id,
            agent = ?session.map(shepr_agent::resume::PersistedAgentSession::agent),
            error_kind = reason.as_str(),
            error = detail.map(tracing::field::display),
            "deferred agent resume failed; keeping the pane as a placeholder with its saved session"
        );
        self.terminal_runtimes.remove(&pane_id);
        self.abandon_agent_resume(
            pane_id,
            PaneStartFailure::resume_unavailable(reason),
            self.clock.now,
        );
    }

    fn send_resume_command(&mut self, pane_id: PaneId, command: Bytes) {
        let sent = self
            .terminal_runtimes
            .get(&pane_id)
            .map(|runtime| runtime.try_send_bytes(command));
        match sent {
            Some(Ok(())) => {
                self.state.finish_agent_resume_launch(pane_id);
            }
            Some(Err(error)) => {
                self.fail_agent_resume(
                    pane_id,
                    ResumeUnavailableReason::CommandSendFailed,
                    Some(&error),
                );
            }
            // Admission of the settlement requires the runtime's current
            // generation, so this is unreachable today; it still fails the
            // resume rather than leave it pending forever.
            None => {
                self.fail_agent_resume(
                    pane_id,
                    ResumeUnavailableReason::CommandSendFailed,
                    Some(&"the pane has no live runtime to type the resume command into"),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::WorkspaceFixture as _;
    use shepr_mux::events::RuntimeEvent;

    /// An app with one pane whose terminal is launching an agent resume
    /// from a live (test) runtime.
    fn app_with_launching_resume() -> (crate::app::TestApp, PaneId) {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        let workspace = shepr_mux::workspace::Workspace::test_new("unconfirmed-resume");
        let pane_id = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let terminal = app.state.terminal_mut(pane_id);
        let plan = crate::test_support::test_codex_plan("unconfirmed", vec!["codex".into()]);
        terminal
            .ownership_mut()
            .set_persisted_agent_session(plan.key().clone());
        terminal.plan_agent_resume(plan);
        terminal.begin_agent_resume_launch(Bytes::from_static(b"codex resume\r"));
        app.insert_idle_test_runtime(pane_id);
        (app, pane_id)
    }

    fn settle(app: &mut App, pane_id: PaneId, kind: LaunchKind) -> bool {
        settle_as(
            app,
            pane_id,
            kind,
            LaunchOutcome::Unconfirmed(std::io::Error::other("missing handshake")),
        )
    }

    fn settle_as(app: &mut App, pane_id: PaneId, kind: LaunchKind, outcome: LaunchOutcome) -> bool {
        let settled = app.from_pane_runtime(
            pane_id,
            RuntimeEvent::PaneLaunchSettled {
                settlement: LaunchSettlement { kind, outcome },
            },
        );
        app.handle_internal_event_with_view_change(settled)
    }

    fn status_unavailable() -> LaunchOutcome {
        LaunchOutcome::StatusUnavailable(std::io::Error::other("status channel failed"))
    }

    #[test]
    fn a_launch_cwd_change_invalidates_immediately_and_a_repeat_does_not() {
        let (mut app, pane_id) = app_with_launching_resume();
        let scratch = crate::test_support::ScratchDir::new("launch-cwd-projection");
        let cwd = shepr_mux::UsableCwd::new(scratch.to_path_buf()).expect("usable cwd");
        let requested_cwd = app.state.terminal(pane_id).expect("pane").cwd().clone();
        let before = app.state.shell_projection_revision();
        app.state.test_clear_session_dirty();

        assert!(settle_as(
            &mut app,
            pane_id,
            LaunchKind::Fresh,
            LaunchOutcome::Launched {
                cwd: cwd.clone(),
                requested_cwd: requested_cwd.clone(),
                candidate_index: 1,
                first_candidate_error: Some(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "requested cwd unavailable",
                )),
            },
        ));
        assert_eq!(
            app.state.terminal(pane_id).expect("pane").cwd(),
            cwd.as_absolute()
        );
        assert_ne!(app.state.shell_projection_revision(), before);
        assert!(app.state.session_dirty());

        let before = app.state.shell_projection_revision();
        app.state.test_clear_session_dirty();
        assert!(settle_as(
            &mut app,
            pane_id,
            LaunchKind::Fresh,
            LaunchOutcome::Launched {
                cwd: cwd.clone(),
                requested_cwd,
                candidate_index: 1,
                first_candidate_error: Some(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "requested cwd unavailable",
                )),
            },
        ));
        assert_eq!(app.state.shell_projection_revision(), before);
        assert!(!app.state.session_dirty());
    }

    #[test]
    fn an_unobservable_fresh_launch_is_ended_into_a_placeholder() {
        let (mut app, pane_id) = app_with_launching_resume();

        assert!(settle_as(
            &mut app,
            pane_id,
            LaunchKind::Fresh,
            status_unavailable()
        ));

        let terminal = app.state.terminal(pane_id).expect("the pane stays");
        assert!(matches!(
            terminal.start_failure(),
            Some(shepr_mux::terminal::PaneStartFailure::LaunchUnobservable { .. })
        ));
        assert!(app.terminal_runtimes.get(&pane_id).is_none());
    }

    #[test]
    fn an_unobservable_resume_launch_keeps_the_saved_session_in_a_placeholder() {
        let (mut app, pane_id) = app_with_launching_resume();

        assert!(settle_as(
            &mut app,
            pane_id,
            LaunchKind::AgentResume,
            status_unavailable()
        ));

        let terminal = app.state.terminal(pane_id).expect("the pane stays");
        assert!(matches!(
            terminal.start_failure(),
            Some(shepr_mux::terminal::PaneStartFailure::ResumeFailed { .. })
        ));
        assert!(terminal.ownership().persisted_agent_session().is_some());
        assert!(
            terminal
                .start_failure()
                .expect("failure")
                .to_string()
                .contains(ResumeUnavailableReason::LaunchStatusUnavailable.as_str())
        );
        assert!(
            !app.state
                .terminal(pane_id)
                .expect("pane")
                .agent_resume()
                .is_pending()
        );
        assert!(app.terminal_runtimes.get(&pane_id).is_none());
    }

    #[test]
    fn a_launch_settlement_does_not_overwrite_a_cwd_reported_first() {
        let (mut app, pane_id) = app_with_launching_resume();
        let requested_dir = crate::test_support::ScratchDir::new("launch-requested-before-report");
        let requested_cwd =
            shepr_mux::UsableCwd::new(requested_dir.to_path_buf()).expect("requested cwd");
        app.state
            .terminal_mut(pane_id)
            .set_cwd(requested_cwd.clone());
        let reported_dir =
            crate::test_support::ScratchDir::new("reported-before-launch-settlement");
        let reported_cwd =
            shepr_mux::UsableCwd::new(reported_dir.to_path_buf()).expect("reported cwd");
        let report = app.from_pane_runtime(
            pane_id,
            RuntimeEvent::TerminalCwdReported {
                cwd: reported_cwd.clone(),
            },
        );
        assert!(app.handle_internal_event_with_view_change(report));

        assert!(settle_as(
            &mut app,
            pane_id,
            LaunchKind::Fresh,
            LaunchOutcome::Launched {
                cwd: requested_cwd.clone(),
                requested_cwd: requested_cwd.as_absolute().clone(),
                candidate_index: 0,
                first_candidate_error: None,
            },
        ));

        assert_eq!(
            app.state.terminal(pane_id).expect("terminal").cwd(),
            reported_cwd.as_absolute(),
        );
    }

    #[test]
    fn a_save_observation_before_the_child_chdirs_does_not_block_launch_cwd_seed() {
        let (mut app, pane_id) = app_with_launching_resume();
        let requested_dir = crate::test_support::ScratchDir::new("launch-cwd-requested");
        let requested_cwd =
            shepr_mux::UsableCwd::new(requested_dir.to_path_buf()).expect("requested cwd");
        app.state
            .terminal_mut(pane_id)
            .set_cwd(requested_cwd.clone());

        // The runtime has no child, so no save observation can be made here; the
        // mux crate tests that a save observation is not an OSC 7 report. This
        // test pins that settlement consults only the report.
        assert_eq!(
            app.test_runtime(pane_id).reported_cwd(),
            None,
            "no OSC 7 report has arrived"
        );

        let launched_dir = crate::test_support::ScratchDir::new("launch-cwd-launched");
        let launched_cwd =
            shepr_mux::UsableCwd::new(launched_dir.to_path_buf()).expect("launched cwd");
        assert!(settle_as(
            &mut app,
            pane_id,
            LaunchKind::Fresh,
            LaunchOutcome::Launched {
                cwd: launched_cwd.clone(),
                requested_cwd: requested_cwd.as_absolute().clone(),
                candidate_index: 1,
                first_candidate_error: Some(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "requested cwd unavailable",
                )),
            },
        ));

        assert_eq!(
            app.state.terminal(pane_id).expect("terminal").cwd(),
            launched_cwd.as_absolute(),
            "the launch settlement seeds its fallback cwd when no OSC 7 report conflicts"
        );
    }

    #[test]
    fn an_unconfirmed_resume_launch_is_abandoned_not_retried() {
        let (mut app, pane_id) = app_with_launching_resume();

        assert!(settle(&mut app, pane_id, LaunchKind::AgentResume));

        let terminal = app.state.terminal(pane_id).expect("terminal");
        assert!(
            !terminal.agent_resume().is_pending(),
            "nothing left to retry"
        );
        assert!(matches!(
            terminal.start_failure(),
            Some(shepr_mux::terminal::PaneStartFailure::ResumeFailed { .. })
        ));
        assert!(terminal.ownership().persisted_agent_session().is_some());
        assert!(
            !app.state
                .terminal(pane_id)
                .expect("pane")
                .agent_resume()
                .is_pending()
        );
        // The unconfirmed launch is retired before its queued exit can remove
        // the pane and its saved session.
        assert!(app.terminal_runtimes.get(&pane_id).is_none());
    }

    #[test]
    fn an_unconfirmed_agent_launch_keeps_the_reason_after_runtime_removal() {
        let (mut app, pane_id) = app_with_launching_resume();
        assert!(settle(&mut app, pane_id, LaunchKind::Agent));
        let terminal = app.state.terminal(pane_id).expect("terminal");
        let failure = terminal.start_failure().expect("placeholder");
        assert_eq!(failure.cause().as_deref(), Some("missing handshake"));
        assert!(app.terminal_runtimes.get(&pane_id).is_none());
    }

    #[test]
    fn a_shell_that_ends_before_confirmation_closes_its_pane() {
        for kind in [LaunchKind::Fresh, LaunchKind::Restored] {
            let mut app = App::new(&shepr_config::ServerConfig::default());
            let workspace = shepr_mux::workspace::Workspace::test_new("quick-exit");
            let pane_id = workspace.tree().root();
            app.state.test_set_workspaces(vec![workspace]);
            app.insert_idle_test_runtime(pane_id);
            assert!(!settle(&mut app, pane_id, kind));
            let terminal = app.state.terminal(pane_id).expect("terminal");
            assert!(terminal.start_failure().is_none());

            // The runtime stays current, so the ending the coordinator
            // always publishes next still closes the pane.
            let death = app.test_pane_death(
                pane_id,
                shepr_mux::pane::PaneEndReason::Exited,
                app.clock.now,
            );
            let prepared = crate::app::events::PreparedPaneExit::settled(death);
            assert!(app.handle_prepared_pane_exit(&prepared));
            assert!(app.state.terminal(pane_id).is_none());
        }
    }
}
