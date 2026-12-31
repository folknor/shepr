use super::App;
use bytes::Bytes;
use shepr_protocol::command::EndpointError;

impl App {
    /// The displayed card is a single-use choice shared by all viewers.
    /// The event loop installs the runtime before taking another command.
    pub(crate) fn start_restored_pane(
        &mut self,
        public_id: shepr_protocol::PublicPaneId,
    ) -> Result<(), EndpointError> {
        let pane = self
            .state
            .resolve_pane(&public_id)
            .ok_or(EndpointError::PaneGone(public_id))?;
        let pane_id = pane.id();
        let terminal = pane.terminal();
        if terminal.agent_resume().waiting_agent().is_none() || self.pane_runtime(pane_id).is_some()
        {
            return Err(EndpointError::Unavailable(
                "This pane is no longer waiting for a choice".into(),
            ));
        }
        let ws = pane.workspace();
        let size = ws
            .spawn_geometry()
            .unwrap_or_else(|| self.headless_spawn_geometry());
        let info = self
            .state
            .settings()
            .chrome_in(size.area)
            .resume_panes(ws.tree().layout(), ws.tree().zoomed())
            .into_iter()
            .find(|info| info.chrome.id == pane_id)
            .ok_or_else(|| EndpointError::Unavailable("Enlarge the pane and try again".into()))?;
        let geometry = shepr_core::geometry::PaneGeometry::with_cell(
            info.content.width,
            info.content.height,
            size.cell,
        );
        let cwd = terminal.cwd();
        let Some(plan) = terminal.agent_resume().plan() else {
            let runtime = self
                .launch_pane(
                    pane_id,
                    public_id,
                    geometry,
                    cwd,
                    shepr_mux::pane::LaunchKind::Restored,
                )
                .map_err(|err| EndpointError::ResourceFailure(err.to_string()))?;
            self.install_runtime(pane_id, runtime);
            self.state.finish_agent_resume_launch(pane_id);
            return Ok(());
        };
        // Refuse before starting a shell. Keep the waiting plan intact and
        // offer the operator its portable command for manual recovery.
        let (program, args) = plan.command();
        let (program, args) = crate::claude::pane_command(
            &self.claude_launcher,
            plan.agent(),
            program,
            args.to_vec(),
        )
        .map_err(|error| {
            EndpointError::Unavailable(format!(
                "{error}. Manual resume: {}",
                plan.to_shell_command()
            ))
        })?;
        let mut input = shepr_core::shell_quote::join_argv(std::iter::once(program).chain(args));
        shepr_platform::structured_log!(
            INFO, event = agent.resume, outcome = Started,
            public_pane_id = %public_id,
            pane = %pane_id,
            agent = plan.agent().label(),
            "dispatching saved agent resume; command delivery does not confirm the agent resumed"
        );
        let runtime = match self.launch_agent_resume_pane(
            pane_id,
            public_id,
            geometry,
            cwd,
            plan.key().session_ref(),
        ) {
            Ok(runtime) => runtime,
            Err(err) => {
                // The pane launcher already logged the failure with its stage.
                self.abandon_agent_resume(
                    pane_id,
                    shepr_mux::terminal::PaneStartFailure::shell_start_failed(&err),
                    self.clock.now,
                );
                return Ok(());
            }
        };

        input.push('\r');
        self.install_runtime(pane_id, runtime);
        self.hold_resume_command(pane_id, Bytes::from(input));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::WorkspaceFixture as _;
    use shepr_agent::resume::{AgentSessionRef, PersistedAgentSession};
    use shepr_agent::{AgentSource, IntegrationTarget};

    #[test]
    fn missing_launcher_keeps_the_choice_and_offers_manual_resume() {
        let mut app = App::new(&shepr_config::ServerConfig::default());
        app.claude_launcher = Err(std::io::ErrorKind::PermissionDenied.into());
        let workspace = shepr_mux::workspace::Workspace::test_new("restore");
        let pane_id = workspace.tree().root();
        app.state.test_set_workspaces(vec![workspace]);
        let session = PersistedAgentSession::new(
            AgentSource::new(IntegrationTarget::Claude),
            AgentSessionRef::id("two words").expect("session id"),
        )
        .expect("saved Claude session");
        let terminal = app.state.terminal_mut(pane_id);
        terminal
            .ownership_mut()
            .set_persisted_agent_session(session.clone());
        terminal.plan_agent_resume(session.resume_plan());
        let public_id = app.state.pane(pane_id).expect("pane").public_id();

        let Err(EndpointError::Unavailable(message)) = app.start_restored_pane(public_id) else {
            panic!("expected a launcher refusal");
        };
        assert!(message.contains("cannot use Claude launcher"));
        assert!(message.ends_with("Manual resume: claude --resume 'two words'"));
        assert!(app.pane_runtime(pane_id).is_none());
        let terminal = app.state.terminal(pane_id).expect("waiting pane");
        assert_eq!(
            terminal.agent_resume().waiting_agent(),
            Some(session.agent())
        );
        assert_eq!(
            terminal.agent_resume().plan().expect("plan").key(),
            &session
        );
    }
}
