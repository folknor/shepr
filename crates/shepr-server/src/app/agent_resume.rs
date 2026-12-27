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
        // Quote the planner's validated command before typing it into the shell.
        let mut resume_command = plan.to_shell_command();
        if plan.agent() == shepr_agent::Agent::Claude
            && let Some(args) = resume_command.strip_prefix("claude ")
            && let Some(path) = self.claude_launcher.as_deref()
        {
            resume_command = format!(
                "{} {} {args}",
                shepr_core::shell_quote::quote(path),
                crate::claude::LAUNCH
            );
        }
        shepr_platform::structured_log!(
            INFO, event = agent.resume, outcome = Started,
            public_pane_id = %public_id,
            pane = %pane_id,
            agent = plan.agent().label(),
            command = %resume_command,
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

        let mut input = resume_command;
        input.push('\r');
        self.install_runtime(pane_id, runtime);
        self.hold_resume_command(pane_id, Bytes::from(input));
        Ok(())
    }
}
