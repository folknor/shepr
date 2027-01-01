use shepr_core::absolute_path::AbsolutePath;

use super::{App, SpawnGeometry};
use shepr_config::NewTerminalCwd;

/// `home_dir` and `fallback_cwd` are the launch's `AppPaths`
/// (`AppPaths::fallback_cwd` is the launch directory, else the root).
pub(crate) fn resolve_new_terminal_cwd(
    policy: &NewTerminalCwd,
    home_dir: Option<&AbsolutePath>,
    fallback_cwd: &AbsolutePath,
    follow_cwd: Option<AbsolutePath>,
) -> AbsolutePath {
    let home = home_dir.cloned();
    let fallback = || fallback_cwd.clone();
    match policy {
        NewTerminalCwd::Follow => follow_cwd.or(home).unwrap_or_else(fallback),
        NewTerminalCwd::Home => home.unwrap_or_else(fallback),
        NewTerminalCwd::Current => fallback(),
        // ServerConfig validation resolved it to an absolute directory at launch
        // (`~` expanded, relative paths joined to the launch directory).
        NewTerminalCwd::Path(path) => path.clone(),
    }
}

#[derive(Debug)]
pub(super) enum CreationFailure {
    NoId,
    Launch(std::io::Error),
    Commit,
}

impl From<CreationFailure> for std::io::Error {
    fn from(failure: CreationFailure) -> Self {
        match failure {
            CreationFailure::NoId => Self::other("workspace ID space exhausted"),
            CreationFailure::Launch(error) => error,
            CreationFailure::Commit => Self::other("the new workspace was refused by the session"),
        }
    }
}

// Only allocation failure rules out a fork. Even a launch error can follow
// process handle acquisition or PTY actor startup after the child ran.
fn launch_and_commit<P, R, O>(
    prepared: Option<P>,
    launch: impl FnOnce(&P) -> std::io::Result<R>,
    commit: impl FnOnce(P) -> Option<O>,
) -> Result<(O, R), CreationFailure> {
    let prepared = prepared.ok_or(CreationFailure::NoId)?;
    let runtime = launch(&prepared).map_err(CreationFailure::Launch)?;
    let outcome = commit(prepared).ok_or(CreationFailure::Commit)?;
    Ok((outcome, runtime))
}

impl App {
    pub(super) fn seed_cwd_from_workspace(
        &self,
        id: &shepr_protocol::WorkspaceId,
    ) -> Option<AbsolutePath> {
        let workspace = self.state.workspace(id)?;
        Some(workspace.resolved_identity_cwd(&self.terminal_runtimes))
    }

    pub(super) fn launch_cwd_for_pane(
        &self,
        pane_id: shepr_core::layout::PaneId,
    ) -> Option<AbsolutePath> {
        let terminal = self.state.terminal(pane_id)?;
        shepr_mux::workspace::terminal_cwd(
            self.terminal_runtimes.get(&pane_id),
            Some(terminal),
            shepr_mux::workspace::CwdPurpose::FollowForNewPane,
        )
    }

    pub(super) fn focused_pane_cwd_in_workspace(
        &self,
        id: &shepr_protocol::WorkspaceId,
    ) -> Option<AbsolutePath> {
        let pane_id = self.state.workspace(id)?.tree().focused();
        self.launch_cwd_for_pane(pane_id)
    }

    /// This host's home directory, which clients shorten the paths they show against.
    pub(crate) fn home_dir(&self) -> Option<&AbsolutePath> {
        self.paths.home_dir()
    }

    pub(super) fn resolve_new_terminal_cwd(
        &self,
        follow_cwd: Option<AbsolutePath>,
    ) -> AbsolutePath {
        resolve_new_terminal_cwd(
            &self.state.settings().new_terminal_cwd,
            self.paths.home_dir(),
            self.paths.fallback_cwd(),
            follow_cwd,
        )
    }

    /// Where a new workspace starts when spawned from workspace `id`: the
    /// focused pane's launch cwd, else the workspace's identity cwd, resolved
    /// through the new-terminal cwd policy.
    pub(crate) fn resolved_new_workspace_cwd(
        &self,
        id: &shepr_protocol::WorkspaceId,
    ) -> AbsolutePath {
        let follow_cwd = self
            .focused_pane_cwd_in_workspace(id)
            .or_else(|| self.seed_cwd_from_workspace(id));
        self.resolve_new_terminal_cwd(follow_cwd)
    }

    /// The geometry a workspace is created in when no client presents one: the
    /// headless area, with no cell size.
    pub(crate) fn headless_spawn_geometry(&self) -> SpawnGeometry {
        SpawnGeometry {
            area: self.state.settings().headless_rect(),
            cell: None,
        }
    }

    /// Spawns a workspace of one shell pane in `initial_cwd`, sized for
    /// `geometry`: the grid the pane will have there and the pixel size of one
    /// cell, so the shell's first `TIOCSWINSZ` already carries pixel
    /// dimensions. The geometry is recorded for the workspace at once, so a
    /// later split sizes against it before any geometry pass has run. No client
    /// is moved onto the workspace.
    pub(crate) fn create_workspace(
        &mut self,
        initial_cwd: &AbsolutePath,
        geometry: SpawnGeometry,
    ) -> std::io::Result<shepr_protocol::WorkspaceId> {
        self.create_workspace_outcome(initial_cwd, geometry)
            .map(|outcome| outcome.workspace_id)
    }

    /// Like a split, the first pane is a `Fresh` launch: a shell that cannot
    /// enter `initial_cwd` starts in the home directory instead (see
    /// `LaunchKind::Fresh`). The workspace keeps the name it was given; its
    /// identity cwd follows the root pane's actual directory.
    pub(crate) fn create_workspace_outcome(
        &mut self,
        initial_cwd: &AbsolutePath,
        geometry: SpawnGeometry,
    ) -> std::io::Result<super::actions::WorkspaceCreationOutcome> {
        self.create_workspace_with_agent(initial_cwd, geometry, None)
            .map_err(Into::into)
    }

    /// An `agent` runs in the first pane instead of a shell, and its launch
    /// then counts as `LaunchKind::Agent`.
    pub(super) fn create_workspace_with_agent(
        &mut self,
        initial_cwd: &AbsolutePath,
        geometry: SpawnGeometry,
        agent: Option<(&str, Vec<String>)>,
    ) -> Result<super::actions::WorkspaceCreationOutcome, CreationFailure> {
        let chrome = self.state.settings().chrome_in(geometry.area);
        let presentation = shepr_mux::pane::LaunchPresentation::Live {
            theme: self.state.host_terminal_theme(),
            appearance: self.state.host_terminal_appearance(),
        };
        let (outcome, (runtime, public_id)) = launch_and_commit(
            self.state.prepare_workspace(initial_cwd),
            |prepared| {
                let request = shepr_mux::pane::PaneLaunchRequest {
                    pane_id: prepared.root_pane(),
                    public_id: prepared.root_public_id(),
                    geometry: chrome.sole_pane_spawn_geometry(geometry.cell),
                    cwd: initial_cwd,
                    kind: shepr_mux::pane::LaunchKind::Fresh,
                    presentation,
                };
                let runtime = match agent {
                    Some((program, args)) => {
                        self.pane_launcher.launch_agent(request, program, args)
                    }
                    None => self.pane_launcher.launch(request),
                }?;
                Ok((runtime, request.public_id))
            },
            |prepared| self.state.commit_workspace_creation(prepared, geometry),
        )?;
        self.install_runtime(outcome.root_pane, runtime);
        crate::logging::workspace_created(&outcome.workspace_id, public_id);
        Ok(outcome)
    }

    /// The reply acknowledges the pane target and includes its scroll position.
    /// Focus belongs to the requester-specific shell snapshot; the per-pane
    /// snapshot entry with the `/proc` reads is `snapshot_pane`.
    pub(super) fn pane_info(
        &self,
        pane_id: shepr_core::layout::PaneId,
    ) -> Option<shepr_protocol::command::PaneInfo> {
        let pane = self.state.pane(pane_id)?;
        let scroll = self
            .terminal_runtimes
            .get(&pane_id)
            .and_then(|runtime| runtime.read().scroll_metrics());
        Some(shepr_protocol::command::PaneInfo {
            pane_id: pane.public_id(),
            scroll,
        })
    }

    pub(super) fn lookup_runtime(
        &self,
        pane_id: shepr_core::layout::PaneId,
    ) -> Option<&shepr_mux::pane::PaneRuntime> {
        self.terminal_runtimes.get(&pane_id)
    }

    /// `None` when `id` names no workspace, like `pane_info`: a caller may
    /// carry the id across an event, and a closed workspace must not panic the
    /// server.
    pub(super) fn workspace_info(
        &self,
        id: &shepr_protocol::WorkspaceId,
    ) -> Option<shepr_protocol::command::WorkspaceInfo> {
        let ws = self.state.workspace(id)?;
        let agg_state = ws.aggregate_state();
        Some(shepr_protocol::command::WorkspaceInfo {
            workspace_id: ws.id(),
            label: ws.name().to_owned(),
            pane_count: ws.tree().len(),
            agent_status: agg_state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creation_failure_tracks_whether_launch_was_attempted() {
        let calls = std::cell::Cell::new(0);
        let launch = |_: &()| {
            calls.set(calls.get() + 1);
            Ok(())
        };
        assert!(matches!(
            launch_and_commit(None, launch, |_| Some(())),
            Err(CreationFailure::NoId)
        ));
        assert_eq!(calls.get(), 0);
        assert!(matches!(
            launch_and_commit(Some(()), launch, |_| None::<()>),
            Err(CreationFailure::Commit)
        ));
        assert_eq!(calls.get(), 1);
        let failed = |_: &()| Err::<(), _>(std::io::Error::other("launch"));
        assert!(matches!(
            launch_and_commit(Some(()), failed, |_| -> Option<()> { panic!("commit") }),
            Err(CreationFailure::Launch(_))
        ));
    }
}
