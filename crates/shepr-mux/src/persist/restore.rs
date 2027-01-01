use std::collections::HashSet;

use crate::pane::PaneRuntimeRegistry;
use crate::terminal::{PaneStartFailure, TerminalState};
use crate::workspace::{PaneTree, SavedTreeState, TreePlan, Workspace, WorkspaceChrome};

use shepr_core::absolute_path::AbsolutePath;
use shepr_core::layout::PaneId;
use shepr_protocol::{PublicPaneId, WorkspaceId};

use super::schema::{PaneSnapshot, SavedAgent, SessionSnapshot, WorkspaceSnapshot};

/// Validated state plus child launch descriptions. Building this plan requires
/// no runtime, PTY, channels, or filesystem probes.
pub(super) struct SessionRestorePlan {
    workspaces: Vec<Workspace>,
    active: Option<usize>,
    /// Every saved part dropped or repaired so far.
    damage: shepr_protocol::SessionRestoreDamage,
    launches: Vec<RestoredLaunch>,
    theme: shepr_term::host::TerminalTheme,
}

/// A running pane's launch, before the workspace around it exists to size it.
struct UnsizedLaunch {
    /// The workspace's index in the plan's `workspaces`.
    workspace: usize,
    pane_id: PaneId,
    public_id: PublicPaneId,
    saved_cwd: AbsolutePath,
}

impl UnsizedLaunch {
    fn sized(self, geometry: shepr_core::geometry::PaneGeometry) -> RestoredLaunch {
        RestoredLaunch {
            workspace: self.workspace,
            pane_id: self.pane_id,
            public_id: self.public_id,
            geometry,
            saved_cwd: self.saved_cwd,
        }
    }
}

struct RestoredLaunch {
    /// The workspace's index in the plan's `workspaces`.
    workspace: usize,
    pane_id: PaneId,
    public_id: PublicPaneId,
    geometry: shepr_core::geometry::PaneGeometry,
    saved_cwd: AbsolutePath,
}

impl SessionRestorePlan {
    pub(super) fn launch(mut self, launcher: &crate::pane::PaneLauncher) -> RestoredSession {
        let mut terminal_runtimes = PaneRuntimeRegistry::default();
        for launch in self.launches {
            let result = launcher.launch(crate::pane::PaneLaunchRequest {
                pane_id: launch.pane_id,
                public_id: launch.public_id,
                geometry: launch.geometry,
                cwd: &launch.saved_cwd,
                kind: crate::pane::LaunchKind::Restored,
                presentation: crate::pane::LaunchPresentation::Saved(self.theme),
            });
            match result {
                Ok(runtime) => {
                    if !terminal_runtimes.insert_new(launch.pane_id, runtime) {
                        shepr_platform::structured_log!(
                            ERROR, event = persist.restore, outcome = Duplicate,
                            public_pane_id = %launch.public_id,
                            "dropping a second runtime for the same restored pane"
                        );
                    }
                }
                Err(err) => {
                    // Every launcher refusal logs its stage and both pane identities.
                    // Keep this restore path silent to avoid reporting it twice.
                    let record = self
                        .workspaces
                        .get_mut(launch.workspace)
                        .and_then(|workspace| workspace.pane_mut(launch.pane_id));
                    match record {
                        Some(record) => record
                            .terminal_mut()
                            .record_start_failure(PaneStartFailure::shell_start_failed(&err)),
                        None => shepr_platform::structured_log!(
                            ERROR, event = persist.restore, outcome = Missing,
                            public_pane_id = %launch.public_id,
                            "a pane whose launch failed is not in its restored workspace"
                        ),
                    }
                }
            }
        }
        RestoredSession {
            workspaces: self.workspaces,
            terminal_runtimes,
            active: self.active,
            restore_loss: (!self.damage.is_empty()).then_some(self.damage),
        }
    }
}

/// Everything a restore produces. Restore can drop saved workspaces (invalid
/// pane tree, or an unassignable duplicate ID), so saved indices into that
/// list no longer name the same item; `active` is already remapped onto
/// `workspaces` and must be used as it is, not re-derived from the snapshot by
/// clamping.
pub(super) struct RestoredSession {
    pub(super) workspaces: Vec<Workspace>,
    pub(super) terminal_runtimes: PaneRuntimeRegistry,
    /// The saved bookmarked workspace as an index into `workspaces`; if it was
    /// dropped, its nearest surviving neighbour. `None` if nothing was
    /// bookmarked or nothing survived.
    pub(super) active: Option<usize>,
    /// What saved data restore dropped or repaired, never empty when present.
    /// The caller preserves the source session file whenever it is present.
    pub(super) restore_loss: Option<shepr_protocol::SessionRestoreDamage>,
}

// Plain validated data only: constructing these never launches children or
// reserves agent sessions. The whole snapshot is planned before execution.
struct WorkspaceRestorePlan<'a> {
    snapshot: &'a WorkspaceSnapshot,
    identity_cwd: AbsolutePath,
    /// The panes' tree, numbers and focus admitted.
    plan: TreePlan<&'a PaneSnapshot>,
}

/// Plan the complete saved session before any child is launched.
/// `workspace_ids` is the allocator of the workspace set the restored
/// workspaces join (`WorkspaceSet::restored` takes it over): it is moved past
/// every saved ID first, and a repeated saved ID takes a fresh one from it
/// when the number space permits; otherwise that duplicate workspace is
/// dropped.
pub(super) fn plan_restore(
    snapshot: &SessionSnapshot,
    chrome: WorkspaceChrome,
    workspace_ids: &mut crate::workspace::WorkspaceIdAllocator,
) -> SessionRestorePlan {
    let mut workspaces = Vec::new();
    let mut launches = Vec::new();
    let mut resumed_agent_sessions = HashSet::new();
    let host_theme = snapshot.host_theme.to_theme();
    // Where each saved workspace ended up, `None` for a dropped one.
    let mut restored_index = Vec::with_capacity(snapshot.workspaces.len());
    let plans: Vec<_> = snapshot.workspaces.iter().map(plan_workspace).collect();
    let mut damage = shepr_protocol::SessionRestoreDamage::default();
    // Before any allocation below, so a fresh ID is never one a saved
    // workspace owns.
    workspace_ids.reserve(snapshot.workspaces.iter().map(|ws| &ws.id));
    let mut used_ids = HashSet::new();

    for (plan, saved) in plans.into_iter().zip(&snapshot.workspaces) {
        let saved_id = saved.id;
        let Some(plan) = plan else {
            damage.dropped_workspaces += 1;
            restored_index.push(None);
            continue;
        };
        let Some(workspace_id) = restored_workspace_id(saved_id, &mut used_ids, workspace_ids)
        else {
            // A duplicate at the end of the reserved number space has no
            // collision-free replacement. Keep the earlier workspace and drop
            // this one whole, counted like any other dropped workspace.
            shepr_platform::structured_log!(
                WARN, event = persist.restore, outcome = Exhausted,
                workspace = %saved_id,
                "dropping saved workspace: duplicate ID has no available replacement"
            );
            damage.dropped_workspaces += 1;
            restored_index.push(None);
            continue;
        };
        let restored = restore_workspace(
            plan,
            workspace_id,
            workspaces.len(),
            &chrome,
            &mut resumed_agent_sessions,
        );
        if let Some((workspace, restored_launches, dropped_sessions)) = restored {
            if workspace_id != saved_id {
                damage.renamed_workspaces += 1;
                shepr_platform::structured_log!(
                    WARN, event = persist.restore, outcome = Changed,
                    workspace = %saved_id,
                    replacement = %workspace_id,
                    "reassigned duplicate saved workspace ID"
                );
            }
            damage.dropped_agent_sessions.extend(dropped_sessions);
            launches.extend(restored_launches);
            restored_index.push(Some(workspaces.len()));
            workspaces.push(workspace);
        } else {
            damage.dropped_workspaces += 1;
            restored_index.push(None);
        }
    }
    let active = snapshot.active.and_then(|active| {
        if active >= restored_index.len() {
            damage.repaired_bookmark = true;
            shepr_platform::structured_log!(
                WARN,
                event = persist.restore,
                outcome = Changed,
                saved_index = active,
                saved_workspaces = restored_index.len(),
                "repairing out-of-range saved workspace bookmark"
            );
        }
        remap_saved_index(active, &restored_index)
    });
    SessionRestorePlan {
        workspaces,
        active,
        damage,
        launches,
        theme: host_theme,
    }
}

/// Where a saved index into a list lands once restore has dropped some of
/// its items. `restored[i]` is the new index of saved item `i`, `None` if it
/// was dropped. A surviving item keeps pointing at itself; a dropped one
/// resolves to the nearest survivor after it, else the nearest before it
/// (what closing the item would have selected). An index past the end of the
/// saved list (a hand-edited file) resolves to the last survivor. `None` only
/// when nothing survived.
fn remap_saved_index(saved: usize, restored: &[Option<usize>]) -> Option<usize> {
    let split = saved.min(restored.len());
    restored[split..]
        .iter()
        .flatten()
        .next()
        .or_else(|| restored[..split].iter().rev().flatten().next())
        .copied()
}

/// The ID a restored workspace gets: its saved ID (decoding admits only
/// canonical ones), unless an earlier workspace of the same file already took
/// it, in which case a fresh one if the caller's reservation left one. The
/// caller reserved every saved ID before restoring, so a fresh ID is past all
/// of them.
fn restored_workspace_id(
    saved: WorkspaceId,
    used_ids: &mut HashSet<WorkspaceId>,
    workspace_ids: &mut crate::workspace::WorkspaceIdAllocator,
) -> Option<WorkspaceId> {
    if used_ids.insert(saved) {
        return Some(saved);
    }
    workspace_ids.try_allocate()
}

/// One saved workspace, or `None` when a layout defect leaves nothing usable
/// to restore.
///
/// A file that does not match the saved schema (a missing key, a wrong type,
/// a layout leaf without its pane record) never gets here: it fails to parse
/// and is refused whole, backed up as unusable. The snapshot types are part of
/// that schema: a workspace ID decodes only from its canonical spelling, a
/// pane number or next pane number only as nonzero, a split ratio only
/// when finite and within bounds, and a pane cwd only as an absolute path,
/// exactly what a shepr save writes. What does
/// get here parsed, so its defects are values the snapshot types can hold but
/// a restore cannot use, such as pane numbers that collide
/// or reach the next number. Such a defect drops this one workspace,
/// rather than refusing the whole session (which would lose every healthy
/// workspace for one bad value) or repairing it (which silently rewrites a
/// corrupt file). The workspace is not lost on disk: the workspace-drop case
/// in `RestoredSession::restore_loss` makes the first save back the original
/// file up before overwriting it. A saved pane label must decode as a
/// nonempty `Label` with no surrounding whitespace; empty or padded text fails
/// this strict schema and refuses the whole file before planning.
fn plan_workspace(snapshot: &WorkspaceSnapshot) -> Option<WorkspaceRestorePlan<'_>> {
    // A saved cwd is an `AbsolutePath`, so a relative one (which would resolve
    // against the server's own working directory in splits and cwd following)
    // never gets here: the file that held it failed to parse. A directory that
    // went missing is not a schema fact and stays the child's chdir to judge.
    let shape = snapshot.layout.to_shape();
    let saved = SavedTreeState {
        focus: snapshot.focused,
        root: snapshot.root_pane,
        zoomed: snapshot.zoomed,
        next_number: snapshot.next_public_pane_number,
    };
    let plan = match PaneTree::plan(shape, |pane| pane.public_number, saved) {
        Ok(plan) => plan,
        Err(rejection) => {
            shepr_platform::structured_log!(
                WARN, event = persist.restore, outcome = Invalid,
                workspace = %snapshot.id,
                error = ?rejection,
                "dropping saved workspace with invalid saved pane tree"
            );
            return None;
        }
    };
    let identity_cwd = plan.root_leaf().cwd.clone();
    Some(WorkspaceRestorePlan {
        snapshot,
        identity_cwd,
        plan,
    })
}

/// Builds the state of one planned workspace and the launches its shell panes
/// need; nothing is launched here. Every saved-file defect was found while
/// planning, before any agent session was reserved; what can still refuse
/// the workspace guards internal invariants only. Also returns the panes
/// whose saved agent session was dropped, because this build cannot use it
/// or an earlier pane already owns it.
/// `workspace_index` is where the workspace will sit in the plan's list.
fn restore_workspace(
    plan: WorkspaceRestorePlan<'_>,
    workspace_id: WorkspaceId,
    workspace_index: usize,
    chrome: &WorkspaceChrome,
    resumed_agent_sessions: &mut HashSet<shepr_agent::resume::AgentResumeKey>,
) -> Option<(Workspace, Vec<RestoredLaunch>, Vec<PublicPaneId>)> {
    let WorkspaceRestorePlan {
        snapshot,
        identity_cwd,
        plan,
    } = plan;
    let mut launches = Vec::new();
    let mut dropped_sessions = Vec::new();
    let built = plan.build(|pane_id, saved| {
        // Nothing here looks at the saved directory: restore runs on the
        // server's startup path, and a stat of a directory on a hung mount
        // would hold the server before it serves anyone. The pane's launch
        // enters it by chdir (never falling back), and a directory that is
        // gone or unreadable settles that launch as a placeholder pane.
        let mut terminal = TerminalState::new(saved.cwd.clone());
        if let Some(label) = &saved.label {
            terminal.set_manual_label(label.clone());
        }
        let waiting = match saved.saved_agent() {
            SavedAgent::Plain => None,
            SavedAgent::Waiting(agent) => Some(agent),
            SavedAgent::Damaged {
                agent,
                source,
                error,
            } => {
                let public_id = PublicPaneId::new(&workspace_id, saved.public_number);
                shepr_platform::structured_log!(
                    WARN, event = persist.restore, outcome = Invalid,
                    workspace = %workspace_id,
                    public_pane_id = %public_id,
                    source = source.unwrap_or("unknown"),
                    error = %error,
                    "dropping saved agent session this build cannot use"
                );
                dropped_sessions.push(public_id);
                // The shell choice and its next save both require a known
                // Agent. Without one, keep the pane as a plain shell. Guessing
                // a kind would persist a false identity across restarts.
                agent
            }
            SavedAgent::Resumable(session) => {
                let plan = session.resume_plan();
                if resumed_agent_sessions.insert(plan.key().clone()) {
                    terminal.ownership_mut().seed_restore(session.clone());
                    return terminal.with_pending_agent_resume_plan(plan);
                }
                // Never offer the same conversation twice, even in different workspaces.
                let public_id = PublicPaneId::new(&workspace_id, saved.public_number);
                shepr_platform::structured_log!(
                    WARN, event = persist.restore, outcome = Duplicate,
                    public_pane_id = %public_id,
                    "another restored pane already owns this session"
                );
                dropped_sessions.push(public_id);
                Some(session.agent())
            }
        };
        if let Some(agent) = waiting {
            terminal.wait_for_shell(agent);
            return terminal;
        }
        launches.push(UnsizedLaunch {
            workspace: workspace_index,
            pane_id,
            public_id: PublicPaneId::new(&workspace_id, saved.public_number),
            saved_cwd: saved.cwd.clone(),
        });
        terminal
    });
    let tree = match built {
        Ok(tree) => tree,
        Err(rejection) => {
            // Fresh IDs and a resolved focus rule this out, and planning
            // already refused every defect the saved data can have.
            shepr_platform::structured_log!(
                ERROR, event = persist.restore, outcome = Error,
                workspace = %workspace_id,
                error = ?rejection,
                "a planned workspace failed to build; dropping it"
            );
            return None;
        }
    };

    // Restore runs before any client has attached, so there is no cell
    // size to give the shell; the first client geometry pass supplies it.
    let spawn_sizes = chrome.resume_panes(tree.layout(), tree.zoomed());
    let launches = launches
        .into_iter()
        .map(|launch| {
            let grid = match spawn_sizes
                .iter()
                .find(|pane| pane.chrome.id == launch.pane_id)
            {
                Some(pane) => shepr_core::geometry::PaneGeometry::with_cell(
                    pane.content.width,
                    pane.content.height,
                    None,
                ),
                None => {
                    let grid = chrome.sole_pane_size();
                    shepr_core::geometry::PaneGeometry::with_cell(grid.cols(), grid.rows(), None)
                }
            };
            launch.sized(grid)
        })
        .collect();
    // The schema already refused a blank or padded name, with the whole file.
    let workspace = Workspace::from_tree(
        workspace_id,
        Some(snapshot.name.clone()),
        identity_cwd,
        tree,
    );
    Some((workspace, launches, dropped_sessions))
}

#[cfg(test)]
use crate::events::AppEvent;
#[cfg(test)]
use crate::render_signal::RenderSignal;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use tokio::sync::{Notify, mpsc};

#[cfg(test)]
fn restore(
    snapshot: &SessionSnapshot,
    chrome: WorkspaceChrome,
    scrollback_bytes: usize,
    shell_config: crate::pane::PaneShellConfig<'_>,
    socket_path: &std::path::Path,
    events: &mpsc::Sender<AppEvent>,
    render_notify: &Arc<Notify>,
    render_dirty: &Arc<RenderSignal>,
    pane_teardowns: &Arc<crate::pane::PaneTeardownTracker>,
) -> RestoredSession {
    let launcher = crate::pane::PaneLauncher::new(
        crate::pane::PaneSpawnHandles {
            events: events.clone(),
            render_notify: Arc::clone(render_notify),
            render_dirty: Arc::clone(render_dirty),
            pane_teardowns: Arc::clone(pane_teardowns),
            socket_path: socket_path.to_path_buf(),
        },
        shell_config,
        shepr_core::scrollback::ScrollbackBudget::new(scrollback_bytes),
        None,
    );
    plan_restore(
        snapshot,
        chrome,
        &mut crate::workspace::WorkspaceIdAllocator::new(),
    )
    .launch(&launcher)
}

#[cfg(test)]
mod tests {
    use shepr_test_support::fixture::resolved_shell as test_shell;
    use std::path::{Path, PathBuf};

    use super::super::schema::{
        DirectionSnapshot, LayoutSnapshot, SNAPSHOT_VERSION, SavedHostTheme,
    };
    use super::*;
    use crate::Label;
    use crate::workspace::{PaneRecord, WorkspaceSet};
    use shepr_protocol::PanePublicNumber;

    std::thread_local! {
        static RESTORE_TEST_SCRATCH: crate::test_support::ScratchDir =
            crate::test_support::ScratchDir::new("restore-test-paths");
    }

    fn test_split_ratio(value: f32) -> shepr_core::layout::SplitRatio {
        shepr_core::layout::SplitRatio::new(value).expect("test split ratio is valid")
    }

    fn number(value: usize) -> PanePublicNumber {
        PanePublicNumber::new(value).expect("nonzero literal")
    }

    fn persisted_test_session(
        source: &str,
        session_ref: shepr_agent::resume::AgentSessionRef,
    ) -> shepr_agent::resume::PersistedAgentSession {
        shepr_agent::resume::PersistedAgentSession::new(
            shepr_agent::AgentSource::parse(source).expect("bundled test source"),
            session_ref,
        )
        .expect("test session is valid")
    }

    fn restore_test_path(name: &str) -> PathBuf {
        RESTORE_TEST_SCRATCH.with(|scratch| scratch.join(name))
    }

    /// A saved cwd from a path the test knows is absolute.
    fn abs(path: impl Into<PathBuf>) -> AbsolutePath {
        AbsolutePath::new(path).expect("test cwd is absolute")
    }

    fn test_restore_shell() -> &'static str {
        shepr_test_support::fixture::idle_shell()
    }

    /// Workspaces laid out in `rows` by `cols` cells without scrollbars, so a
    /// workspace's only pane has that size less its border cells.
    fn test_geometry(rows: u16, cols: u16) -> WorkspaceChrome {
        WorkspaceChrome {
            area: shepr_core::geometry::Rect::new(0, 0, cols, rows),
            pane_gaps: false,
            pane_scrollbars: false,
        }
    }

    /// A pane snapshot whose saved directory does not exist.
    fn pane_snapshot(public_number: usize) -> PaneSnapshot {
        let cwd = restore_test_path("__shepr_missing_restore_directory__");
        assert!(!cwd.try_exists().expect("test stat"));
        PaneSnapshot {
            cwd: abs(cwd),
            public_number: number(public_number),
            label: None,
            agent_session: None,
            unusable_agent_session: None,
            agent: None,
        }
    }

    fn leaf(public_number: usize) -> LayoutSnapshot {
        LayoutSnapshot::Pane(pane_snapshot(public_number))
    }

    /// A workspace restore drops: its two panes share one public number.
    fn rejected_workspace(id: &str, name: &str, public_number: usize) -> WorkspaceSnapshot {
        workspace_snapshot(id, name, split(leaf(public_number), leaf(public_number)))
    }

    fn split(first: LayoutSnapshot, second: LayoutSnapshot) -> LayoutSnapshot {
        LayoutSnapshot::Split {
            direction: DirectionSnapshot::Horizontal,
            ratio: test_split_ratio(0.5),
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// A workspace of `layout`; focus and root are its first pane and its
    /// next number follows the highest.
    fn workspace_snapshot(id: &str, name: &str, layout: LayoutSnapshot) -> WorkspaceSnapshot {
        let numbers: Vec<_> = layout
            .panes()
            .into_iter()
            .map(|pane| pane.public_number)
            .collect();
        let first = numbers[0];
        let highest = numbers.iter().map(|number| number.get()).max().unwrap_or(1);
        WorkspaceSnapshot {
            id: id.parse().expect("canonical workspace ID"),
            name: crate::Label::new(name).expect("test workspace name"),
            next_public_pane_number: number(highest + 1),
            layout,
            zoomed: false,
            focused: first,
            root_pane: first,
        }
    }

    fn one_pane_workspace(id: &str, name: &str, public_number: usize) -> WorkspaceSnapshot {
        workspace_snapshot(id, name, leaf(public_number))
    }

    fn session(workspaces: Vec<WorkspaceSnapshot>, active: Option<usize>) -> SessionSnapshot {
        SessionSnapshot {
            version: SNAPSHOT_VERSION,
            host_theme: Default::default(),
            workspaces,
            active,
        }
    }

    fn only_pane(workspace: &WorkspaceSnapshot) -> &PaneSnapshot {
        let LayoutSnapshot::Pane(pane) = &workspace.layout else {
            panic!("a one-pane workspace saves one leaf");
        };
        pane
    }

    fn only_pane_mut(workspace: &mut WorkspaceSnapshot) -> &mut PaneSnapshot {
        let LayoutSnapshot::Pane(pane) = &mut workspace.layout else {
            panic!("a one-pane workspace saves one leaf");
        };
        pane
    }

    fn root_terminal(workspace: &Workspace) -> &TerminalState {
        terminal_of(workspace, workspace.tree().root())
    }

    fn terminal_of(workspace: &Workspace, pane: PaneId) -> &TerminalState {
        workspace
            .tree()
            .pane(pane)
            .expect("the pane is in the workspace")
            .terminal()
    }

    fn numbers_in_layout_order(workspace: &Workspace) -> Vec<usize> {
        workspace
            .tree()
            .pane_ids()
            .into_iter()
            .filter_map(|pane| workspace.tree().pane(pane))
            .map(|record| record.number().get())
            .collect()
    }

    #[test]
    fn complete_restore_planning_keeps_a_missing_directory_and_launch_geometry() {
        // This checks the returned plan; it cannot observe filesystem reads.
        let cwd = Path::new("/nonexistent/shepr-plan-directory");
        let snapshot = one_pane_session_in(cwd);
        let plan = plan_restore(
            &snapshot,
            test_geometry(12, 40),
            &mut crate::workspace::WorkspaceIdAllocator::new(),
        );
        assert_eq!(plan.workspaces.len(), 1);
        assert_eq!(plan.workspaces[0].tree().len(), 1);
        assert_eq!(plan.launches.len(), 1);
        let launch = &plan.launches[0];
        assert_eq!(launch.saved_cwd, cwd);
        assert_eq!(
            launch.geometry,
            shepr_core::geometry::PaneGeometry::cells_only(38, 10)
        );
        assert!(
            plan.workspaces[0].tree().pane(launch.pane_id).is_some(),
            "a planned launch names a pane of its workspace"
        );
        assert_eq!(launch.workspace, 0);
        assert_eq!(plan.active, Some(0));
    }

    #[test]
    fn mixed_zoomed_workspaces_wait_across_two_restarts() {
        let mut snapshot = session(
            (1..=30)
                .map(|n| {
                    let mut ws = workspace_snapshot(
                        &WorkspaceId::from_number(n).expect("id").to_string(),
                        "mixed",
                        split(leaf(1), leaf(2)),
                    );
                    ws.zoomed = true;
                    let pane = ws.layout.pane_mut(number(1)).expect("agent");
                    if n % 2 == 0 {
                        pane.agent_session = Some(persisted_test_session(
                            "shepr:codex",
                            shepr_agent::resume::AgentSessionRef::id(format!("session-{n}"))
                                .expect("id"),
                        ));
                    } else {
                        pane.agent = Some(shepr_agent::Agent::Claude);
                    }
                    ws
                })
                .collect(),
            Some(0),
        );
        for _ in 0..2 {
            let mut ids = crate::workspace::WorkspaceIdAllocator::new();
            let plan = plan_restore(&snapshot, test_geometry(24, 80), &mut ids);
            assert_eq!(plan.launches.len(), 30);
            assert!(
                plan.launches
                    .iter()
                    .all(|launch| launch.public_id.to_string().ends_with(":p2"))
            );
            let workspaces = WorkspaceSet::restored(ids, plan.workspaces, plan.active);
            assert_eq!(
                workspaces
                    .records()
                    .filter(|(_, r)| r.terminal().agent_resume().waiting_agent().is_some())
                    .count(),
                30
            );
            assert_eq!(
                workspaces
                    .records()
                    .filter(|(_, r)| r.terminal().agent_resume().plan().is_some())
                    .count(),
                15
            );
            let saved =
                crate::persist::capture(&workspaces, &Default::default(), Default::default())
                    .expect("capture");
            snapshot =
                serde_json::from_str(&serde_json::to_string(&saved).expect("save")).expect("read");
        }
    }

    #[test]
    fn deepest_layout_round_trips_with_agent_and_neighbor() {
        use crate::persist::files::{read_session_file, save_to_path};
        use shepr_core::layout::MAX_SPLIT_DEPTH;

        let mut deepest = pane_snapshot(MAX_SPLIT_DEPTH + 1);
        deepest.agent_session = Some(persisted_test_session(
            "shepr:codex",
            shepr_agent::resume::AgentSessionRef::id("deep-session").expect("session id"),
        ));
        let mut layout = LayoutSnapshot::Pane(deepest);
        for index in (1..=MAX_SPLIT_DEPTH).rev() {
            layout = split(leaf(index), layout);
        }
        let snapshot = session(
            vec![
                workspace_snapshot("w1", "deep", layout),
                one_pane_workspace("w2", "neighbor", 1),
            ],
            Some(0),
        );
        let path = restore_test_path("deep.json");
        save_to_path(&path, &snapshot).expect("save");
        let bytes = read_session_file(&path).expect("read");
        let loaded = crate::persist::schema::parse_session_file(&bytes).expect("decode");
        assert_eq!(loaded.workspaces.len(), 2);
        let panes = loaded.workspaces[0].layout.panes();
        assert_eq!(panes.len(), MAX_SPLIT_DEPTH + 1);
        assert!(panes[MAX_SPLIT_DEPTH].agent_session.is_some());
        assert_eq!(loaded.workspaces[1].layout.panes().len(), 1);
    }

    #[test]
    fn damaged_agent_json_never_reserves_a_conversation() {
        use shepr_agent::Agent::{Codex, Pi};

        // Keep the original spelling. A JSON Value would erase duplicates.
        for (fields, waiting) in [
            (
                r#""agent_session":{"source":"shepr:codex","session_ref":{"kind":"id","value":"a","value":"b"}}"#,
                Some(Codex),
            ),
            (
                r#""agent_session":{"source":"shepr:codex","source":"shepr:pi","session_ref":{"kind":"id","value":"b"}}"#,
                None,
            ),
            (
                r#""agent":"pi","agent_session":{"source":"shepr:codex","session_ref":{"kind":"id","value":"b"}}"#,
                Some(Pi),
            ),
            (
                r#""agent_session":{"source":"shepr:removed","session_ref":{"kind":"id","value":"b"}}"#,
                None,
            ),
        ] {
            let mut snapshot = one_pane_session_in(Path::new("/"));
            let json = format!(r#"{{"cwd":"/","public_number":1,"label":null,{fields}}}"#);
            *only_pane_mut(&mut snapshot.workspaces[0]) =
                serde_json::from_str(&json).expect("damage stays local to the session");
            let mut valid = pane_snapshot(1);
            valid.agent_session = Some(persisted_test_session(
                "shepr:codex",
                shepr_agent::resume::AgentSessionRef::id("b").expect("session id"),
            ));
            snapshot.workspaces.push(workspace_snapshot(
                "w2",
                "valid",
                LayoutSnapshot::Pane(valid),
            ));
            let plan = plan_restore(
                &snapshot,
                test_geometry(12, 40),
                &mut crate::workspace::WorkspaceIdAllocator::new(),
            );
            let workspace = &plan.workspaces[0];
            let resume = root_terminal(workspace).agent_resume();
            assert!(resume.plan().is_none(), "{fields}");
            let later = root_terminal(&plan.workspaces[1]).agent_resume();
            assert!(later.plan().is_some(), "{fields}");
            assert_eq!(resume.waiting_agent(), waiting, "{fields}");
            assert_eq!(plan.launches.is_empty(), waiting.is_some(), "{fields}");
            assert_eq!(
                plan.damage.dropped_agent_sessions,
                vec![PublicPaneId::new(&workspace.id(), number(1))],
                "{fields}"
            );
        }
    }

    #[test]
    fn only_one_pane_offers_a_duplicate_session() {
        let cwd = Path::new("/__shepr_plan_agent_directory__");
        let mut snapshot = one_pane_session_in(cwd);
        let workspace = &mut snapshot.workspaces[0];
        let pane = only_pane_mut(workspace);
        pane.agent_session = Some(persisted_test_session(
            "shepr:codex",
            shepr_agent::resume::AgentSessionRef::id("planned-session").expect("session id"),
        ));
        let mut duplicate = pane.clone();
        duplicate.agent = Some(shepr_agent::Agent::Codex);
        duplicate.public_number = number(2);
        let first = pane.clone();
        workspace.next_public_pane_number = number(3);
        workspace.layout = split(LayoutSnapshot::Pane(first), LayoutSnapshot::Pane(duplicate));
        let plan = plan_restore(
            &snapshot,
            test_geometry(12, 40),
            &mut crate::workspace::WorkspaceIdAllocator::new(),
        );
        let tree = plan.workspaces[0].tree();
        assert_eq!(tree.len(), 2);
        assert_eq!(
            tree.panes()
                .filter(|(_, record)| record.terminal().agent_resume().plan().is_some())
                .count(),
            1
        );
        assert!(plan.launches.is_empty());
        assert!(tree.panes().all(
            |(_, record)| record.terminal().agent_resume().waiting_agent()
                == Some(shepr_agent::Agent::Codex)
        ));
        // The duplicate loses its session record, so the drop is restore
        // damage: reported by pane and backed up before the first save.
        assert_eq!(
            plan.damage.dropped_agent_sessions,
            vec![PublicPaneId::new(&plan.workspaces[0].id(), number(2))]
        );
    }

    /// Capture writes a restorable file: the layout, focus, root, zoom, public
    /// numbers (gaps and all) and each pane's saved fields come back.
    #[test]
    fn capture_then_restore_keeps_layout_records_focus_zoom_and_numbers() {
        let mut original = Workspace::test_new("round trip");
        let first = original.tree().root();
        let second = original.test_split(shepr_core::layout::Direction::Horizontal);
        let third = original.test_split(shepr_core::layout::Direction::Vertical);
        assert!(original.close_pane(second).is_some());
        let fourth = original.test_split(shepr_core::layout::Direction::Horizontal);
        for (pane, label) in [(first, "one"), (third, "three"), (fourth, "four")] {
            original
                .pane_mut(pane)
                .expect("a live pane")
                .terminal_mut()
                .set_manual_label(Label::new(label).expect("test label"));
        }
        assert!(original.focus_pane(third));
        assert!(original.set_zoomed(true));
        let id = original.id();
        let shape_before = original
            .tree()
            .map_shape(|_, record| record.number().get())
            .expect("a tree maps");
        let numbers_before = numbers_in_layout_order(&original);
        assert_eq!(numbers_before, vec![1, 3, 4]);
        let workspaces = WorkspaceSet::restored(
            crate::workspace::WorkspaceIdAllocator::new(),
            vec![original],
            Some(0),
        );

        let snapshot = crate::persist::capture(
            &workspaces,
            &crate::pane::PaneRuntimeRegistry::default(),
            Default::default(),
        )
        .expect("fixture workspace trees capture consistently");
        let plan = plan_restore(
            &snapshot,
            test_geometry(24, 80),
            &mut crate::workspace::WorkspaceIdAllocator::new(),
        );

        assert!(plan.damage.is_empty());
        assert_eq!(plan.active, Some(0));
        let restored = &plan.workspaces[0];
        assert_eq!(restored.id(), id);
        assert_eq!(restored.name(), "round trip");
        assert_eq!(
            restored
                .tree()
                .map_shape(|_, record| record.number().get())
                .expect("a tree maps"),
            shape_before
        );
        let focused = restored.tree().focused();
        assert_eq!(
            restored.tree().pane(focused).map(PaneRecord::number),
            Some(number(3))
        );
        assert_eq!(
            restored
                .tree()
                .pane(restored.tree().root())
                .map(PaneRecord::number),
            Some(number(1))
        );
        assert!(restored.tree().zoomed());
        assert_eq!(restored.tree().next_number(), number(5));
        let labels: Vec<_> = restored
            .tree()
            .pane_ids()
            .into_iter()
            .map(|pane| {
                terminal_of(restored, pane)
                    .manual_label()
                    .map(str::to_owned)
            })
            .collect();
        assert_eq!(
            labels,
            vec![
                Some("one".to_owned()),
                Some("three".to_owned()),
                Some("four".to_owned())
            ]
        );
    }

    /// Restored panes keep every saved field whichever way they come back.
    #[tokio::test]
    async fn restored_panes_keep_saved_fields() {
        // (resume agents, saved cwd missing, shell missing)
        for (resume, missing_cwd, missing_shell) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let scratch = crate::test_support::ScratchDir::new("restore-saved-fields");
            let mut snapshot = one_pane_session_in(scratch.path());
            let pane = only_pane_mut(&mut snapshot.workspaces[0]);
            pane.label = Some(Label::new("keep me").expect("test label"));
            pane.agent_session = Some(persisted_test_session(
                "shepr:codex",
                shepr_agent::resume::AgentSessionRef::id("codex-session")
                    .expect("test precondition"),
            ));
            if !resume {
                pane.agent_session = None;
            }
            if missing_cwd {
                pane.cwd = abs(pane.cwd.join("__shepr_missing_restore_directory__"));
                assert!(!pane.cwd.try_exists().expect("test stat"));
            }
            let saved_cwd = pane.cwd.clone();
            let (events, _rx) = mpsc::channel(8);
            let RestoredSession {
                workspaces,
                terminal_runtimes: runtimes,
                ..
            } = restore(
                &snapshot,
                test_geometry(5, 40),
                4096,
                crate::pane::PaneShellConfig::new(
                    &test_shell(if missing_shell {
                        "/__shepr_missing_restore_shell__\0"
                    } else {
                        test_restore_shell()
                    }),
                    false,
                ),
                &restore_test_path("server.sock"),
                &events,
                &Arc::new(Notify::new()),
                &Arc::new(RenderSignal::new()),
                &Arc::default(),
            );
            let case =
                format!("resume={resume} missing_cwd={missing_cwd} missing_shell={missing_shell}");
            // A deferred resume and a refused shell leave no runtime. A saved
            // directory that is gone leaves one whose shell never launches.
            let runtimeless = resume || missing_shell;
            assert_eq!(runtimes.is_empty(), runtimeless, "{case}");
            let workspaces = WorkspaceSet::restored(
                crate::workspace::WorkspaceIdAllocator::new(),
                workspaces,
                Some(0),
            );
            let captured = crate::persist::capture(&workspaces, &runtimes, Default::default())
                .expect("fixture workspace trees capture consistently");
            let pane = only_pane(&captured.workspaces[0]);
            assert_eq!(
                pane.label.as_ref().map(Label::as_str),
                Some("keep me"),
                "{case}"
            );
            assert_eq!(pane.cwd, saved_cwd, "{case}");
            assert_eq!(
                pane.agent_session
                    .as_ref()
                    .map(|session| session.session_ref().value_str()),
                resume.then_some("codex-session"),
                "{case}"
            );
            for (_, runtime) in runtimes {
                drop(runtime);
            }
        }
    }

    #[test]
    fn saved_indices_follow_their_item_past_dropped_ones() {
        // Saved items 0 and 2 were dropped.
        let restored = [None, Some(0), None, Some(1)];
        assert_eq!(remap_saved_index(1, &restored), Some(0));
        assert_eq!(remap_saved_index(3, &restored), Some(1));
        // A dropped item resolves to the next survivor, else the previous one.
        assert_eq!(remap_saved_index(0, &restored), Some(0));
        assert_eq!(remap_saved_index(2, &restored), Some(1));
        assert_eq!(remap_saved_index(1, &[Some(0), None]), Some(0));
        // Past the end (a hand-edited file): the last survivor.
        assert_eq!(remap_saved_index(9, &restored), Some(1));
        assert_eq!(remap_saved_index(0, &[None, None]), None);
        assert_eq!(remap_saved_index(0, &[]), None);
    }

    #[test]
    fn an_out_of_range_saved_bookmark_is_reported_as_restore_damage() {
        let snapshot = session(
            vec![
                one_pane_workspace("w1", "first", 1),
                one_pane_workspace("w2", "last", 2),
            ],
            Some(9),
        );

        let plan = plan_restore(
            &snapshot,
            test_geometry(5, 40),
            &mut crate::workspace::WorkspaceIdAllocator::new(),
        );

        assert_eq!(plan.active, Some(1));
        assert!(plan.damage.repaired_bookmark);
        assert!(!plan.damage.loses_data());
    }

    #[test]
    fn restore_plans_reject_collisions_and_exhaustion_before_execution() {
        let mut snap = workspace_snapshot("w1", "numbers", split(leaf(1), leaf(2)));
        // Both panes claim number 7, which is also past the next number.
        snap.layout = split(leaf(7), leaf(7));
        assert!(plan_workspace(&snap).is_none());
        // Distinct numbers, but one is not below the next number.
        snap.layout = split(leaf(7), leaf(usize::MAX));
        snap.next_public_pane_number = number(8);
        assert!(plan_workspace(&snap).is_none());
        // The same number twice, below the next number.
        snap.layout = split(leaf(3), leaf(3));
        snap.next_public_pane_number = number(8);
        assert!(plan_workspace(&snap).is_none());
        // A healthy workspace plans.
        // Focus and root name panes of the layout, which a plan now requires.
        snap.layout = split(leaf(3), leaf(4));
        snap.focused = number(3);
        snap.root_pane = number(3);
        assert!(plan_workspace(&snap).is_some());
    }

    #[test]
    fn restore_plans_derive_identity_cwd_from_the_root_pane() {
        let mut layout = split(leaf(1), leaf(2));
        layout.pane_mut(number(1)).expect("pane").cwd = abs("/root-pane");
        layout.pane_mut(number(2)).expect("pane").cwd = abs("/other-pane");
        let snap = workspace_snapshot("w1", "paths", layout);

        let plan = plan_workspace(&snap).expect("a healthy workspace plans");

        assert_eq!(plan.identity_cwd, PathBuf::from("/root-pane"));
        assert_eq!(plan.plan.root_leaf().public_number, number(1));
    }

    /// An injected NUL makes command encoding fail before any fork, so every pane
    /// comes back as a placeholder without a runtime.
    fn restore_runtimeless(snapshot: &SessionSnapshot) -> RestoredSession {
        let (events, _rx) = mpsc::channel(8);
        let restored = restore(
            snapshot,
            test_geometry(5, 40),
            0,
            crate::pane::PaneShellConfig::new(
                &test_shell("/__shepr_refused_restore_shell__\0"),
                false,
            ),
            &restore_test_path("server.sock"),
            &events,
            &Arc::new(Notify::new()),
            &Arc::new(RenderSignal::new()),
            &Arc::default(),
        );
        assert!(restored.terminal_runtimes.is_empty());
        restored
    }

    /// Capture writes one number per pane, so two panes sharing one is a
    /// damaged file; the workspace is dropped like any other defect rather
    /// than renumbered, and the first save backs the original up.
    #[test]
    fn restore_drops_a_workspace_whose_panes_share_a_public_number() {
        let mut duplicated = workspace_snapshot("w1", "duplicated", split(leaf(1), leaf(2)));
        duplicated.layout = split(leaf(3), leaf(3));
        duplicated.next_public_pane_number = number(4);
        let snapshot = session(
            vec![duplicated, one_pane_workspace("w2", "healthy", 3)],
            Some(1),
        );

        let restored = restore_runtimeless(&snapshot);

        assert_eq!(
            restored
                .restore_loss
                .expect("a workspace was dropped")
                .dropped_workspaces,
            1
        );
        let names: Vec<_> = restored.workspaces.iter().map(Workspace::name).collect();
        assert_eq!(names, vec!["healthy"]);
    }

    #[test]
    fn dropped_workspaces_do_not_shift_the_saved_bookmark() {
        let snapshot = session(
            vec![
                // Rejected: its panes share a public number.
                rejected_workspace("w1", "dropped", 1),
                one_pane_workspace("w2", "kept", 2),
                rejected_workspace("w3", "gone", 4),
                one_pane_workspace("w4", "active", 5),
            ],
            Some(3),
        );

        let restored = restore_runtimeless(&snapshot);

        let names: Vec<_> = restored.workspaces.iter().map(Workspace::name).collect();
        assert_eq!(names, vec!["kept", "active"]);
        assert_eq!(
            restored
                .restore_loss
                .expect("workspaces were dropped")
                .dropped_workspaces,
            2
        );
        assert_eq!(restored.active, Some(1));
    }

    #[test]
    fn a_dropped_active_workspace_falls_back_to_its_neighbour() {
        let snapshot = session(
            vec![
                one_pane_workspace("w1", "before", 1),
                rejected_workspace("w2", "dropped", 2),
            ],
            Some(1),
        );

        let restored = restore_runtimeless(&snapshot);

        assert_eq!(restored.workspaces.len(), 1);
        assert_eq!(restored.active, Some(0));
    }

    #[test]
    fn a_saved_zoom_survives_restore_only_with_a_second_pane() {
        // (layout, focused, whether the workspace restores zoomed)
        for (layout, focused, zoomed) in [
            (split(leaf(1), split(leaf(2), leaf(3))), 2, true),
            (split(leaf(1), leaf(2)), 2, true),
            // One pane cannot be zoomed: the saved zoom is damage, and the
            // workspace is dropped rather than silently repaired.
            (leaf(1), 1, false),
        ] {
            let mut workspace = workspace_snapshot("w1", "ws", layout);
            workspace.zoomed = true;
            workspace.focused = number(focused);
            let snapshot = session(vec![workspace], Some(0));

            let restored = restore_runtimeless(&snapshot);

            if zoomed {
                assert!(restored.workspaces[0].tree().zoomed());
            } else {
                assert!(restored.workspaces.is_empty());
                assert_eq!(
                    restored
                        .restore_loss
                        .expect("the workspace was dropped")
                        .dropped_workspaces,
                    1
                );
            }
        }
    }

    #[test]
    fn restored_workspace_ids_are_unique() {
        // The ID the state's allocator would hand out next is also saved on
        // a workspace; a second workspace repeats that saved ID.
        let mut workspace_ids = crate::workspace::WorkspaceIdAllocator::new();
        let taken = crate::workspace::WorkspaceIdAllocator::new()
            .try_allocate()
            .expect("workspace id available")
            .to_string();
        let snapshot = session(
            vec![
                one_pane_workspace(&taken, "owner", 2),
                one_pane_workspace(&taken, "repeat", 3),
            ],
            Some(0),
        );

        let restored = plan_restore(&snapshot, test_geometry(5, 40), &mut workspace_ids);

        let ids: Vec<_> = restored.workspaces.iter().map(Workspace::id).collect();
        assert_eq!(
            ids.len(),
            2,
            "a duplicate saved ID is replaced, not dropped"
        );
        assert_eq!(restored.damage.renamed_workspaces, 1);
        assert_eq!(
            ids[0].to_string(),
            taken,
            "the first owner of a saved ID keeps it"
        );
        assert_ne!(
            ids[1].to_string(),
            taken,
            "a duplicate saved ID is replaced"
        );
        let unique: HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "{ids:?}");
        // A later new workspace does not reuse any restored ID either.
        let fresh = workspace_ids
            .try_allocate()
            .expect("workspace id available");
        assert!(!ids.contains(&fresh), "fresh workspace id reused: {ids:?}");
    }

    #[test]
    fn restore_drops_an_unassignable_duplicate_workspace_id() {
        let id = WorkspaceId::from_number(usize::MAX)
            .expect("nonzero workspace id")
            .to_string();
        let snapshot = session(
            vec![
                one_pane_workspace(&id, "owner", 1),
                one_pane_workspace(&id, "duplicate", 2),
            ],
            Some(1),
        );
        let mut workspace_ids = crate::workspace::WorkspaceIdAllocator::new();

        let restored = plan_restore(&snapshot, test_geometry(5, 40), &mut workspace_ids);

        assert_eq!(restored.damage.renamed_workspaces, 0);
        assert_eq!(restored.damage.dropped_workspaces, 1);
        assert_eq!(restored.workspaces.len(), 1);
        assert_eq!(restored.workspaces[0].id().to_string(), id);
        assert_eq!(restored.active, Some(0));
        assert_eq!(workspace_ids.try_allocate(), None);
    }

    /// Validation precedes every side effect: a workspace the plan refuses
    /// reserves no agent session, so a later pane with the same session
    /// resumes it instead of starting as a duplicate shell.
    #[test]
    fn a_rejected_workspace_reserves_no_agent_session() {
        let session_of = || {
            persisted_test_session(
                "shepr:codex",
                shepr_agent::resume::AgentSessionRef::id("shared-session").expect("session id"),
            )
        };
        let with_session = |public_number: usize| {
            let mut pane = pane_snapshot(public_number);
            pane.agent_session = Some(session_of());
            LayoutSnapshot::Pane(pane)
        };
        // The first workspace repeats a public number and is dropped.
        let mut rejected =
            workspace_snapshot("w1", "rejected", split(with_session(1), with_session(1)));
        rejected.next_public_pane_number = number(2);
        let snapshot = session(
            vec![
                rejected,
                workspace_snapshot("w2", "accepted", with_session(1)),
            ],
            Some(0),
        );

        let plan = plan_restore(
            &snapshot,
            test_geometry(5, 40),
            &mut crate::workspace::WorkspaceIdAllocator::new(),
        );

        assert_eq!(plan.damage.dropped_workspaces, 1);
        assert_eq!(plan.workspaces.len(), 1);
        assert_eq!(plan.workspaces[0].name(), "accepted");
        assert!(
            root_terminal(&plan.workspaces[0])
                .agent_resume()
                .is_pending(),
            "the surviving pane resumes the session"
        );
        assert!(plan.launches.is_empty(), "it is not planned as a shell");
    }

    #[tokio::test]
    async fn failed_cold_restore_preserves_panes_and_saved_directories() {
        for missing_shell in [false, true] {
            let mut snapshot: SessionSnapshot = serde_json::from_value(serde_json::json!({
                "version": SNAPSHOT_VERSION,
                "host_theme": SavedHostTheme::default(),
                "workspaces": [
                    {
                        "id": "w1",
                        "name": "a",
                        "next_public_pane_number": 2,
                        "layout": { "Pane": { "cwd": restore_test_path("cold-a"), "public_number": 1, "label": null } },
                        "zoomed": false,
                        "focused": 1,
                        "root_pane": 1
                    },
                    {
                        "id": "w2",
                        "name": "b",
                        "next_public_pane_number": 2,
                        "layout": { "Pane": { "cwd": restore_test_path("cold-b"), "public_number": 1, "label": null } },
                        "zoomed": false,
                        "focused": 1,
                        "root_pane": 1
                    }
                ],
                "active": 0
            }))
            .expect("test precondition");
            let scratch = crate::test_support::ScratchDir::new("restore-cold-cwd");
            let cwd = scratch.to_path_buf();
            let missing = cwd.join("__shepr_missing_restore_directory__");
            assert!(!missing.try_exists().expect("test stat"));
            for workspace in &mut snapshot.workspaces {
                only_pane_mut(workspace).cwd = abs(cwd.clone());
            }
            let failed = only_pane_mut(&mut snapshot.workspaces[0]);
            failed.cwd = abs(missing.clone());
            failed.label = Some(Label::new("keep my pane").expect("test label"));
            let (events, mut events_rx) = mpsc::channel(32);
            let RestoredSession {
                workspaces,
                terminal_runtimes: runtimes,
                ..
            } = restore(
                &snapshot,
                test_geometry(24, 80),
                0,
                crate::pane::PaneShellConfig::new(
                    &test_shell(if missing_shell {
                        "/__shepr_missing_restore_shell__\0"
                    } else {
                        test_restore_shell()
                    }),
                    false,
                ),
                &restore_test_path("server.sock"),
                &events,
                &Arc::new(Notify::new()),
                &Arc::new(RenderSignal::new()),
                &Arc::default(),
            );
            let workspaces = WorkspaceSet::restored(
                crate::workspace::WorkspaceIdAllocator::new(),
                workspaces,
                Some(0),
            );
            let captured = crate::persist::capture(&workspaces, &runtimes, Default::default())
                .expect("fixture workspace trees capture consistently");
            assert_eq!(
                captured.workspaces.len(),
                2,
                "a launch failure must not delete a workspace"
            );
            let pane = only_pane(&captured.workspaces[0]);
            assert_eq!(
                pane.cwd, missing,
                "fallback cwd must not replace saved intent"
            );
            assert_eq!(pane.label.as_ref().map(Label::as_str), Some("keep my pane"));

            let root = workspaces.as_slice()[0].tree().root();
            let terminal = terminal_of(&workspaces.as_slice()[0], root);
            if missing_shell {
                // The launch is refused before any fork.
                assert!(runtimes.get(&root).is_none());
                assert!(terminal.start_failure().is_some());
            } else {
                // The child's chdir finds the saved directory gone and the
                // launch settles as a failure, never in another directory.
                assert!(matches!(
                    launch_settlement(&mut events_rx, root).await,
                    crate::pane::LaunchSettlement {
                        kind: crate::pane::LaunchKind::Restored,
                        outcome: crate::pane::LaunchOutcome::Failed(
                            PaneStartFailure::DirectoryUnavailable { ref path, .. }
                        ),
                    } if *path == missing
                ));
                assert!(
                    !runtimes
                        .get(&root)
                        .is_some_and(crate::pane::PaneRuntime::launched),
                    "do not open a replacement shell elsewhere"
                );
            }
            let healthy = workspaces.as_slice()[1].tree().root();
            assert_eq!(runtimes.get(&healthy).is_some(), !missing_shell);
        }
    }

    /// The settlement of `pane`'s launch, from the restore's event channel.
    async fn launch_settlement(
        events: &mut mpsc::Receiver<crate::events::AppEvent>,
        pane: shepr_core::layout::PaneId,
    ) -> crate::pane::LaunchSettlement {
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
                .await
                .expect("the launch settles")
                .expect("the event channel stays open");
            let crate::events::AppEvent::Runtime { pane_id, event, .. } = event else {
                continue;
            };
            if let crate::events::RuntimeEvent::PaneLaunchSettled { settlement } = *event
                && pane_id == pane
            {
                return settlement;
            }
        }
    }

    /// A launch that fails (no shell can be started) replaces the pane's
    /// planned terminal in place with one that keeps everything saved.
    #[test]
    fn a_waiting_pane_keeps_the_saved_state_without_a_shell() {
        let mut snapshot = session(vec![one_pane_workspace("w1", "failed", 4)], Some(0));
        let pane = only_pane_mut(&mut snapshot.workspaces[0]);
        pane.label = Some(Label::new("keep me").expect("test label"));
        pane.agent_session = Some(persisted_test_session(
            "shepr:codex",
            shepr_agent::resume::AgentSessionRef::id("codex-session").expect("test precondition"),
        ));
        let saved_cwd = pane.cwd.clone();

        let restored = restore_runtimeless(&snapshot);

        let workspace = &restored.workspaces[0];
        let record = workspace
            .tree()
            .pane(workspace.tree().root())
            .expect("the root pane is restored");
        assert_eq!(record.number(), number(4));
        let terminal = record.terminal();
        assert!(terminal.agent_resume().is_pending());
        assert_eq!(terminal.manual_label(), Some("keep me"));
        assert_eq!(terminal.cwd(), &saved_cwd);
        assert_eq!(
            terminal
                .ownership()
                .persisted_agent_session()
                .map(|session| session.session_ref().value_str()),
            Some("codex-session")
        );
        assert_eq!(workspace.tree().len(), 1);
    }

    #[tokio::test]
    async fn restore_carries_persisted_agent_session_metadata() {
        let scratch = crate::test_support::ScratchDir::new("restore-agent-metadata-cwd");
        let cwd = abs(scratch.to_path_buf());
        let mut snapshot = session(vec![one_pane_workspace("w1", "metadata", 1)], Some(0));
        let pane = only_pane_mut(&mut snapshot.workspaces[0]);
        pane.cwd = cwd;
        pane.label = Some(Label::new("reviewer").expect("test label"));
        pane.agent_session = Some(persisted_test_session(
            "shepr:opencode",
            shepr_agent::resume::AgentSessionRef::id("opencode-session")
                .expect("test precondition"),
        ));
        let (events, _event_rx) = mpsc::channel(4);

        let RestoredSession {
            workspaces,
            terminal_runtimes: _runtimes,
            ..
        } = restore(
            &snapshot,
            test_geometry(24, 80),
            0,
            crate::pane::PaneShellConfig::new(&test_shell(test_restore_shell()), false),
            &restore_test_path("server.sock"),
            &events,
            &Arc::new(Notify::new()),
            &Arc::new(RenderSignal::new()),
            &Arc::default(),
        );

        let terminal = root_terminal(&workspaces[0]);
        assert_eq!(terminal.manual_label(), Some("reviewer"));
        let session = terminal
            .ownership()
            .persisted_agent_session()
            .expect("persisted agent session should survive restore");
        assert_eq!(session.source().as_str(), "shepr:opencode");
        assert_eq!(session.agent().label(), "opencode");
        assert_eq!(session.session_ref().value_str(), "opencode-session");
    }

    #[tokio::test]
    async fn restore_keeps_each_panes_public_id() {
        let scratch = crate::test_support::ScratchDir::new("restore-public-id-cwd");
        let cwd = abs(scratch.to_path_buf());
        let mut layout = split(leaf(1), leaf(3));
        for public_number in [1, 3] {
            layout.pane_mut(number(public_number)).expect("pane").cwd = cwd.clone();
        }
        let mut workspace = workspace_snapshot("w1", "ids", layout);
        workspace.next_public_pane_number = number(4);
        let snapshot = session(vec![workspace], Some(0));
        let (events, _event_rx) = mpsc::channel(4);

        let RestoredSession {
            workspaces,
            terminal_runtimes: _runtimes,
            ..
        } = restore(
            &snapshot,
            test_geometry(24, 80),
            0,
            crate::pane::PaneShellConfig::new(&test_shell(test_restore_shell()), false),
            &restore_test_path("server.sock"),
            &events,
            &Arc::new(Notify::new()),
            &Arc::new(RenderSignal::new()),
            &Arc::default(),
        );

        let workspace = workspaces.first().expect("workspace should restore");
        let mut public_numbers: Vec<_> = workspace
            .tree()
            .panes()
            .map(|(_, record)| record.number().get())
            .collect();
        public_numbers.sort_unstable();
        assert_eq!(public_numbers, vec![1, 3]);
        assert_eq!(workspace.tree().next_number().get(), 4);
        assert!(
            workspace.tree().pane_by_number(number(3)).is_some(),
            "a public ID resolves to its pane after the pane IDs were reallocated"
        );
    }

    #[test]
    fn a_saved_zero_pane_number_is_refused_at_decode() {
        let snap = one_pane_workspace("w1", "zero number", 10);
        let mut json = serde_json::to_value(snap).expect("snapshot JSON");
        json["layout"]["Pane"]["public_number"] = serde_json::json!(0);
        assert!(serde_json::from_value::<WorkspaceSnapshot>(json).is_err());
    }

    #[tokio::test]
    async fn waiting_pane_with_gapped_public_numbers_has_no_live_agent() {
        let scratch = crate::test_support::ScratchDir::new("restore-public-pane-cwd");
        let cwd = abs(scratch.to_path_buf());
        let mut layout = split(leaf(4), leaf(7));
        for public_number in [4, 7] {
            layout.pane_mut(number(public_number)).expect("pane").cwd = cwd.clone();
        }
        let final_pane = layout.pane_mut(number(7)).expect("pane");
        final_pane.label = Some(Label::new("planner").expect("test label"));
        final_pane.agent_session = Some(persisted_test_session(
            "shepr:codex",
            shepr_agent::resume::AgentSessionRef::id("codex-session").expect("test precondition"),
        ));
        let mut workspace = workspace_snapshot("w1", "gapped", layout);
        // Numbers 1 to 3 were public panes that are gone.
        workspace.next_public_pane_number = number(8);
        workspace.focused = number(7);
        workspace.root_pane = number(4);
        let snapshot = session(vec![workspace], Some(0));
        let (events, _event_rx) = mpsc::channel(4);

        let RestoredSession {
            workspaces,
            terminal_runtimes: _runtimes,
            ..
        } = restore(
            &snapshot,
            test_geometry(24, 80),
            0,
            crate::pane::PaneShellConfig::new(&test_shell(test_restore_shell()), false),
            &restore_test_path("server.sock"),
            &events,
            &Arc::new(Notify::new()),
            &Arc::new(RenderSignal::new()),
            &Arc::default(),
        );

        let workspace = workspaces.first().expect("workspace should restore");
        let agent_pane = workspace.tree().focused();
        assert_eq!(
            workspace
                .tree()
                .pane(agent_pane)
                .map(|record| record.number().get()),
            Some(7)
        );
        assert!(
            terminal_of(workspace, agent_pane)
                .ownership()
                .effective_agent()
                .is_none()
        );
    }

    #[tokio::test]
    async fn native_agent_restore_defers_runtime_launch() {
        let scratch = crate::test_support::ScratchDir::new("restore-native-agent-cwd");
        let cwd = abs(scratch.to_path_buf());
        let mut snapshot = session(vec![one_pane_workspace("w1", "native", 1)], Some(0));
        let pane = only_pane_mut(&mut snapshot.workspaces[0]);
        pane.cwd = cwd;
        pane.agent_session = Some(persisted_test_session(
            "shepr:codex",
            shepr_agent::resume::AgentSessionRef::id("codex-session").expect("test precondition"),
        ));
        let (events, _event_rx) = mpsc::channel(4);

        let RestoredSession {
            workspaces,
            terminal_runtimes: runtimes,
            ..
        } = restore(
            &snapshot,
            test_geometry(24, 80),
            0,
            crate::pane::PaneShellConfig::new(&test_shell(test_restore_shell()), false),
            &restore_test_path("server.sock"),
            &events,
            &Arc::new(Notify::new()),
            &Arc::new(RenderSignal::new()),
            &Arc::default(),
        );

        let terminal = root_terminal(&workspaces[0]);
        assert!(
            terminal.agent_resume().is_pending(),
            "only an explicit choice launches the agent"
        );
        assert!(
            runtimes.is_empty(),
            "native agent restore should not spawn a fallback-size runtime during snapshot restore"
        );
    }

    /// Each restored shell starts at its own size in its workspace's layout, not
    /// at one size shared by every pane; a pane hidden behind a zoomed one
    /// starts at its tiled size.
    #[tokio::test]
    async fn restored_panes_start_at_their_own_layout_size() {
        for zoomed in [false, true] {
            let scratch = crate::test_support::ScratchDir::new("restore-pane-size");
            let mut layout = LayoutSnapshot::Split {
                direction: DirectionSnapshot::Horizontal,
                ratio: test_split_ratio(0.25),
                first: Box::new(leaf(1)),
                second: Box::new(leaf(2)),
            };
            for public_number in [1, 2] {
                layout.pane_mut(number(public_number)).expect("pane").cwd =
                    abs(scratch.to_path_buf());
            }
            let mut workspace = workspace_snapshot("w1", "split", layout);
            workspace.zoomed = zoomed;
            workspace.focused = number(2);
            workspace.root_pane = number(1);
            workspace.next_public_pane_number = number(3);
            let snapshot = session(vec![workspace], Some(0));
            let (events, _rx) = mpsc::channel(8);
            let RestoredSession {
                workspaces,
                terminal_runtimes: runtimes,
                ..
            } = restore(
                &snapshot,
                test_geometry(24, 80),
                0,
                crate::pane::PaneShellConfig::new(&test_shell(test_restore_shell()), false),
                &restore_test_path("server.sock"),
                &events,
                &Arc::new(Notify::new()),
                &Arc::new(RenderSignal::new()),
                &Arc::default(),
            );
            let workspace = &workspaces[0];
            assert_eq!(workspace.tree().zoomed(), zoomed);
            let size = |pane_id| {
                runtimes
                    .get(&pane_id)
                    .expect("restored runtime")
                    .grid_size()
            };
            let focused = workspace.tree().focused();
            let other = workspace.tree().root();
            assert_ne!(focused, other);
            let other_size = size(other);
            let (other_rows, other_cols) = (other_size.rows.get(), other_size.cols.get());
            let focused_size = size(focused);
            let (focused_rows, focused_cols) = (focused_size.rows.get(), focused_size.cols.get());
            // Every pane is 24 rows less its top and bottom border.
            assert_eq!((other_rows, focused_rows), (22, 22), "zoomed={zoomed}");
            // The first pane has a quarter of the width in the tiled layout.
            assert!(other_cols < 40, "zoomed={zoomed} cols={other_cols}");
            if zoomed {
                assert_eq!(focused_cols, 78);
            } else {
                // 80 columns less the outer left and right borders and the
                // one divider the two panes share.
                assert_eq!(other_cols + focused_cols, 77);
            }
            for (_, runtime) in runtimes {
                drop(runtime);
            }
        }
    }

    /// A session of one workspace whose only pane was saved in `cwd`.
    fn one_pane_session_in(cwd: &Path) -> SessionSnapshot {
        let mut pane = pane_snapshot(1);
        pane.cwd = abs(cwd);
        session(
            vec![workspace_snapshot("w1", "one", LayoutSnapshot::Pane(pane))],
            Some(0),
        )
    }
}
