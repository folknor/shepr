use super::*;
use crate::app::SpawnGeometry;
use crate::app::tests::test_app;
use crate::test_support::*;
use shepr_config::ServerConfig;
use shepr_mux::workspace::Workspace;
use shepr_protocol::command::{
    EndpointCommand, EndpointError, EndpointReply, PaneCopyMotion, PaneCopySearchDirection,
    PaneLineMotion, PaneParagraphMotion, PaneSplitParams, PaneTarget, PaneTextPoint,
    PaneWordMotion, SplitDirection,
};
use shepr_protocol::{PublicPaneId, WorkspaceId};
use std::time::{Duration, Instant};

fn app_with_test_workspace() -> (crate::app::TestApp, PublicPaneId) {
    let mut app = App::new(&ServerConfig::default());
    app.state
        .test_set_workspaces(vec![Workspace::test_new("metadata")]);
    let pane_id = app.state.ws(0).tree().root();
    let public_pane_id = app
        .state
        .pane(pane_id)
        .expect("test precondition")
        .public_id();
    (app, public_pane_id)
}

fn displayed_generation(app: &App, pane_id: PaneId) -> u64 {
    app.pane_runtime(pane_id)
        .expect("runtime")
        .read()
        .scroll_metrics()
        .expect("display")
        .screen_generation
}

/// A pane id in a workspace that does not exist.
fn missing_pane() -> PublicPaneId {
    PublicPaneId::new(
        &WorkspaceId::from_number(9_999).expect("nonzero number"),
        shepr_protocol::PanePublicNumber::new(1).expect("nonzero literal"),
    )
}

fn ctx() -> EndpointContext {
    EndpointContext::without_geometry()
}

#[test]
fn pane_input_set_changes_only_the_target_pane() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let target = app.state.ws(0).tree().root();
    let other = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);

    let handled = app
        .handle_pane_input_set(&PaneInputSetParams {
            pane_id: public_pane_id,
            right_click: shepr_protocol::command::PaneRightClickTarget::Pane,
        })
        .expect("input is set");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None);
    assert!(
        app.state
            .ws(0)
            .tree()
            .pane(target)
            .expect("test precondition")
            .right_click_passthrough()
    );
    assert!(
        !app.state
            .ws(0)
            .tree()
            .pane(other)
            .expect("test precondition")
            .right_click_passthrough()
    );
}

fn app_with_scrollback_runtime() -> (crate::app::TestApp, PublicPaneId, PaneId) {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    let lines = (0..20)
        .map(|line| format!("line {line:02}\n"))
        .collect::<String>();
    let runtime =
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(20, 5, 1000, lines.as_bytes());
    app.insert_test_runtime(pane_id, runtime);
    (app, public_pane_id, pane_id)
}

#[tokio::test]
async fn clear_pane_mutates_endpoint_owned_history() {
    let (mut app, public_pane_id, pane_id) = app_with_scrollback_runtime();
    let command = EndpointCommand::PaneClear(PaneTarget {
        pane_id: public_pane_id,
    });
    let response = app.handle_endpoint_command(command, &ctx()).result;
    assert_eq!(response, Ok(EndpointReply::Done));
    let runtime = app
        .terminal_runtimes
        .get(&pane_id)
        .expect("test precondition");
    assert_eq!(
        runtime
            .read()
            .scroll_metrics()
            .expect("test precondition")
            .max_offset_from_bottom,
        0
    );
}

#[tokio::test]
async fn pane_info_exposes_scroll_metrics() {
    let (app, _public_pane_id, pane_id) = app_with_scrollback_runtime();
    let runtime = app.terminal_runtimes.get(&pane_id).expect("runtime");
    runtime.scroll_up(3);

    let pane = app.pane_info(pane_id).expect("pane info");
    let scroll = pane.scroll.expect("scroll metrics");
    assert_eq!(scroll.offset_from_bottom, 3);
    assert!(scroll.max_offset_from_bottom >= scroll.offset_from_bottom);
    assert_eq!(scroll.viewport_rows, 5);
}

#[tokio::test]
async fn pane_scroll_sets_and_clamps_endpoint_owned_history() {
    let (mut app, public_pane_id, pane_id) = app_with_scrollback_runtime();
    let runtime = app.terminal_runtimes.get(&pane_id).expect("runtime");
    let max_offset = runtime
        .read()
        .scroll_metrics()
        .expect("scroll metrics")
        .max_offset_from_bottom;

    let handled = app
        .handle_pane_scroll(&PaneScrollParams {
            pane_id: public_pane_id,
            offset_from_bottom: usize::MAX,
        })
        .expect("the pane scrolls");

    assert_eq!(handled.navigate, None);
    let EndpointReply::PaneInfo { pane } = handled.reply else {
        panic!("expected pane info, got {:?}", handled.reply);
    };
    assert_eq!(
        pane.scroll.expect("scroll metrics").offset_from_bottom,
        max_offset
    );
}

#[tokio::test]
async fn pane_selection_read_uses_endpoint_terminal_text() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(20, 5, 1000, b"hello world"),
    );
    let screen_generation = displayed_generation(&app, pane_id);

    let runtime = app
        .terminal_runtimes
        .get(&pane_id)
        .expect("test precondition");
    runtime.test_process_pty_bytes(b"\r\nagent is still working");
    let params = PaneSelectionReadParams {
        screen_generation,
        pane_id: public_pane_id,
        anchor: PaneTextPoint {
            row: shepr_vt::AbsRow(0),
            col: 0,
        },
        cursor: PaneTextPoint {
            row: shepr_vt::AbsRow(0),
            col: 4,
        },
    };
    let handled = app
        .handle_pane_selection_read(params)
        .expect("the selection reads");

    assert_eq!(
        handled.reply,
        EndpointReply::PaneSelection {
            screen_generation,
            pane_id: public_pane_id,
            text: "hello".into(),
        }
    );
}

#[tokio::test]
async fn queued_copy_reads_refuse_a_screen_round_trip() {
    use shepr_term::copy_motion::CopyReadError;

    let (mut app, pane_id) = app_with_test_workspace();
    let id = app.state.ws(0).tree().root();
    let runtime = shepr_mux::pane::PaneRuntime::test_with_screen_bytes(20, 5, b"first");
    let generation = runtime
        .read()
        .scroll_metrics()
        .expect("display")
        .screen_generation;
    runtime.test_process_pty_bytes(b"\x1b[?1049hother\x1b[?1049l");
    let current = runtime
        .read()
        .scroll_metrics()
        .expect("new display")
        .screen_generation;
    assert_ne!(current, generation);
    app.insert_test_runtime(id, runtime);

    let cursor = PaneTextPoint::new(shepr_term::AbsRow(0), 0);
    let params = PaneSelectionReadParams {
        pane_id,
        screen_generation: generation,
        anchor: cursor,
        cursor,
    };
    let replaced = EndpointError::CopyRead(CopyReadError::ScreenReplaced);
    assert_eq!(app.pane_selection_text(&params), Err(replaced.clone()));
    for motion in [
        PaneCopyMotion::Line(PaneLineMotion::End),
        PaneCopyMotion::Word(PaneWordMotion::NextEnd),
        PaneCopyMotion::Paragraph(PaneParagraphMotion::Next),
    ] {
        let result = app.handle_pane_copy_motion(PaneCopyMotionParams {
            pane_id,
            screen_generation: generation,
            cursor,
            motion,
        });
        assert_eq!(result.expect_err("old motion").error, replaced);
    }
    let result = app.handle_pane_copy_search(&PaneCopySearchParams {
        pane_id,
        screen_generation: generation,
        query: "first".into(),
        direction: PaneCopySearchDirection::Forward,
        cursor,
        previous: None,
    });
    assert_eq!(result.expect_err("old search").error, replaced);
    let handled = app
        .handle_pane_selection_read(PaneSelectionReadParams {
            screen_generation: current,
            ..params
        })
        .expect("current selection");
    assert_eq!(
        handled.reply,
        EndpointReply::PaneSelection {
            pane_id,
            screen_generation: current,
            text: "f".into(),
        }
    );
}

#[tokio::test]
async fn copy_motion_uses_endpoint_terminal_word_semantics() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(20, 5, 1000, b"hello world"),
    );
    let screen_generation = displayed_generation(&app, pane_id);

    let handled = app
        .handle_pane_copy_motion(PaneCopyMotionParams {
            screen_generation,
            pane_id: public_pane_id,
            cursor: PaneTextPoint {
                row: shepr_vt::AbsRow(0),
                col: 0,
            },
            motion: PaneCopyMotion::Word(PaneWordMotion::NextStart),
        })
        .expect("the motion resolves");

    assert_eq!(
        handled.reply,
        EndpointReply::PaneCopyMotion {
            screen_generation,
            pane_id: public_pane_id,
            cursor: PaneTextPoint {
                row: shepr_vt::AbsRow(0),
                col: 6
            },
        }
    );
}

#[tokio::test]
async fn line_motions_land_on_the_ends_of_the_row() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(20, 5, 1000, b"  hello  "),
    );
    let screen_generation = displayed_generation(&app, pane_id);

    for (motion, col) in [(PaneLineMotion::FirstNonBlank, 2), (PaneLineMotion::End, 6)] {
        let handled = app
            .handle_pane_copy_motion(PaneCopyMotionParams {
                screen_generation,
                pane_id: public_pane_id,
                cursor: PaneTextPoint {
                    row: shepr_vt::AbsRow(0),
                    col: 0,
                },
                motion: PaneCopyMotion::Line(motion),
            })
            .expect("the motion resolves");
        assert_eq!(
            handled.reply,
            EndpointReply::PaneCopyMotion {
                screen_generation,
                pane_id: public_pane_id,
                cursor: PaneTextPoint {
                    row: shepr_vt::AbsRow(0),
                    col
                },
            },
            "{motion:?}"
        );
    }
}

/// Output that evicts history between two requests does not move the line a
/// copy-mode point names: motions and searches read absolute rows.
#[tokio::test]
async fn copy_motion_and_search_keep_their_line_across_eviction() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    let initial: String = (0..1_100).map(|i| format!("{i:06}\r\n")).collect();
    // One byte of scrollback budget buys the minimum history, so every
    // further line evicts one.
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(10, 3, 1, initial.as_bytes()),
    );
    let screen_generation = displayed_generation(&app, pane_id);
    let search = |app: &mut App| {
        let handled = app
            .handle_pane_copy_search(&PaneCopySearchParams {
                screen_generation,
                pane_id: public_pane_id,
                query: "001099".into(),
                direction: PaneCopySearchDirection::Forward,
                cursor: PaneTextPoint {
                    row: shepr_vt::AbsRow(1_098),
                    col: 0,
                },
                previous: None,
            })
            .expect("the search runs");
        let EndpointReply::PaneCopySearch { search, .. } = handled.reply else {
            panic!("expected copy search, got {:?}", handled.reply);
        };
        search.matches
    };
    let found = search(&mut app);
    assert_eq!(found.len(), 1);
    let line = found[0].start;
    assert_eq!(line.row, shepr_vt::AbsRow(1_099));

    let runtime = app
        .terminal_runtimes
        .get(&pane_id)
        .expect("test precondition");
    let origin_before = runtime
        .read()
        .scroll_metrics()
        .expect("test precondition")
        .history_origin;
    runtime.test_process_pty_bytes(b"x\r\n");
    assert!(
        runtime
            .read()
            .scroll_metrics()
            .expect("test precondition")
            .history_origin
            > origin_before,
        "the output must evict history"
    );

    assert_eq!(search(&mut app)[0].start, line);
    let handled = app
        .handle_pane_copy_motion(PaneCopyMotionParams {
            screen_generation,
            pane_id: public_pane_id,
            cursor: line,
            motion: PaneCopyMotion::Word(PaneWordMotion::NextEnd),
        })
        .expect("the motion resolves");
    assert_eq!(
        handled.reply,
        EndpointReply::PaneCopyMotion {
            screen_generation,
            pane_id: public_pane_id,
            cursor: PaneTextPoint {
                row: line.row,
                col: 5
            },
        }
    );

    // A line motion on a row history has evicted is refused.
    let evicted = app.handle_pane_copy_motion(PaneCopyMotionParams {
        screen_generation,
        pane_id: public_pane_id,
        cursor: PaneTextPoint {
            row: shepr_vt::AbsRow(0),
            col: 0,
        },
        motion: PaneCopyMotion::Line(PaneLineMotion::End),
    });
    let error = evicted.expect_err("an evicted row is refused");
    assert_eq!(
        error.error,
        EndpointError::CopyRead(shepr_term::copy_motion::CopyReadError::RowUnavailable)
    );
}

#[tokio::test]
async fn paragraph_motion_preserves_the_copy_cursor_column() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(20, 5, 1000, b"one\r\n\r\nthree"),
    );
    let screen_generation = displayed_generation(&app, pane_id);
    let handled = app
        .handle_pane_copy_motion(PaneCopyMotionParams {
            screen_generation,
            pane_id: public_pane_id,
            cursor: PaneTextPoint {
                row: shepr_vt::AbsRow(0),
                col: 2,
            },
            motion: PaneCopyMotion::Paragraph(PaneParagraphMotion::Next),
        })
        .expect("the motion resolves");
    assert_eq!(
        handled.reply,
        EndpointReply::PaneCopyMotion {
            screen_generation,
            pane_id: public_pane_id,
            cursor: PaneTextPoint {
                row: shepr_vt::AbsRow(1),
                col: 2
            },
        }
    );
}

#[tokio::test]
async fn copy_search_uses_endpoint_terminal_matches_and_wraps() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(20, 5, 1000, b"alpha beta alpha"),
    );
    let screen_generation = displayed_generation(&app, pane_id);

    let handled = app
        .handle_pane_copy_search(&PaneCopySearchParams {
            screen_generation,
            pane_id: public_pane_id,
            query: "alpha".into(),
            direction: PaneCopySearchDirection::Forward,
            cursor: PaneTextPoint {
                row: shepr_vt::AbsRow(0),
                col: 0,
            },
            previous: None,
        })
        .expect("the search runs");

    let EndpointReply::PaneCopySearch {
        pane_id, search, ..
    } = handled.reply
    else {
        panic!("expected copy search");
    };
    assert_eq!(pane_id, public_pane_id);
    assert_eq!(search.history_origin, Some(shepr_vt::AbsRow(0)));
    assert_eq!(search.matches.len(), 2);
    assert_eq!(
        search.matches[0].start,
        PaneTextPoint {
            row: shepr_vt::AbsRow(0),
            col: 0
        }
    );
    assert_eq!(
        search.matches[1].start,
        PaneTextPoint {
            row: shepr_vt::AbsRow(0),
            col: 11
        }
    );
    assert_eq!(
        search.current,
        Some(shepr_protocol::command::PaneCopySearchPosition {
            window_index: 1,
            global_index: 1,
        })
    );
    assert_eq!(search.total, 2);
}

#[tokio::test]
async fn copy_search_bounds_returned_matches_but_keeps_exact_total() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane_id = app.state.ws(0).tree().root();
    let total = crate::limits::MAX_RETURNED_MATCHES + 1;
    let text = "a ".repeat(total);
    app.insert_test_runtime(
        pane_id,
        shepr_mux::pane::PaneRuntime::test_with_scrollback_bytes(200, 20, 4000, text.as_bytes()),
    );
    let screen_generation = displayed_generation(&app, pane_id);
    let handled = app
        .handle_pane_copy_search(&PaneCopySearchParams {
            screen_generation,
            pane_id: public_pane_id,
            query: "a".into(),
            direction: PaneCopySearchDirection::Forward,
            cursor: PaneTextPoint {
                row: shepr_vt::AbsRow(0),
                col: 0,
            },
            previous: None,
        })
        .expect("the search runs");
    let EndpointReply::PaneCopySearch { search, .. } = handled.reply else {
        panic!("expected copy search");
    };
    assert_eq!(search.total, total);
    assert_eq!(search.matches.len(), crate::limits::MAX_RETURNED_MATCHES);
}

#[test]
fn pane_rename_returns_the_renamed_pane() {
    let (mut app, public_pane_id) = app_with_test_workspace();

    let handled = app
        .handle_pane_rename(PaneRenameParams {
            pane_id: public_pane_id,
            label: Some("build".into()),
        })
        .expect("the pane is renamed");

    let EndpointReply::PaneInfo { pane } = handled.reply else {
        panic!("expected pane info");
    };
    assert_eq!(pane.pane_id, public_pane_id);
    assert_eq!(handled.navigate, None);
    let pane_id = app.state.ws(0).tree().root();
    assert_eq!(
        app.state
            .terminal(pane_id)
            .expect("test precondition")
            .manual_label(),
        Some("build")
    );
}

#[test]
fn pane_rename_sets_and_clears_the_manual_label() {
    let (mut app, public_pane_id) = app_with_test_workspace();
    let pane = app.state.ws(0).tree().root();

    app.handle_pane_rename(PaneRenameParams {
        pane_id: public_pane_id,
        label: Some("reviewer".into()),
    })
    .expect("the pane is renamed");
    assert_eq!(
        app.state
            .terminal(pane)
            .expect("test precondition")
            .manual_label(),
        Some("reviewer")
    );

    let response = app.handle_pane_rename(PaneRenameParams {
        pane_id: public_pane_id,
        label: None,
    });
    assert!(matches!(
        response,
        Ok(Handled {
            reply: EndpointReply::PaneInfo { .. },
            ..
        })
    ));
    assert!(
        app.state
            .terminal(pane)
            .expect("test precondition")
            .manual_label()
            .is_none()
    );
}

fn app_with_workspace() -> crate::app::TestApp {
    let mut app = App::new(&ServerConfig::default());
    app.state
        .test_set_workspaces(vec![Workspace::test_new("issue")]);
    app
}

#[test]
fn pane_close_of_last_pane_closes_workspace() {
    let mut app = app_with_workspace();
    let pane_id = app.state.ws(0).tree().root();
    let public_pane_id = app
        .state
        .pane(pane_id)
        .expect("test precondition")
        .public_id();

    let handled = app
        .handle_pane_close(&PaneTarget {
            pane_id: public_pane_id,
        })
        .expect("the pane closes");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None);
    assert!(app.state.workspaces().is_empty());
}

#[test]
fn pane_close_keeps_the_workspace_when_other_panes_remain() {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    let survivor = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);
    let public_pane_id = app.state.pane(root).expect("test precondition").public_id();

    app.handle_pane_close(&PaneTarget {
        pane_id: public_pane_id,
    })
    .expect("the pane closes");

    assert_eq!(app.state.workspaces().len(), 1);
    assert_eq!(app.state.ws(0).tree().len(), 1);
    assert!(app.state.ws(0).tree().contains(survivor));
}

/// Lays the first workspace out in a 100x20 area, as the server does when it
/// applies PTY geometry.
fn lay_out_first_workspace(app: &mut App) {
    let id = app.state.ws(0).id();
    app.state.record_workspace_geometry(
        &id,
        SpawnGeometry {
            area: shepr_core::geometry::Rect::new(0, 0, 100, 20),
            cell: None,
        },
    );
}

/// The panes of the first workspace in layout order.
fn workspace_pane_order(app: &App) -> Vec<PaneId> {
    app.state.ws(0).tree().layout().pane_ids()
}

/// A workspace of two panes, side by side and laid out, with `root` focused.
fn app_with_two_panes() -> (crate::app::TestApp, PaneId, PaneId) {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    let right = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);
    app.state.ws_mut(0).focus_pane(root);
    lay_out_first_workspace(&mut app);
    (app, root, right)
}

#[test]
fn pane_swap_explicit_panes_swap_and_keep_focus_on_the_source() {
    let mut app = app_with_workspace();
    let source = app.state.ws(0).tree().root();
    let target = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);
    app.state.ws_mut(0).focus_pane(source);
    lay_out_first_workspace(&mut app);
    let source_public = app
        .state
        .pane(source)
        .expect("test precondition")
        .public_id();
    let target_public = app
        .state
        .pane(target)
        .expect("test precondition")
        .public_id();
    assert_eq!(workspace_pane_order(&app), vec![source, target]);

    let handled = app
        .handle_pane_swap(&PaneSwapParams::Panes {
            source: source_public,
            target: target_public,
        })
        .expect("the swap succeeds");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert_eq!(workspace_pane_order(&app), vec![target, source]);
    assert_eq!(app.state.ws(0).tree().focused(), source);
}

#[test]
fn pane_swap_by_direction_swaps_with_the_neighbour_and_navigates() {
    let (mut app, root, right) = app_with_two_panes();
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    let handled = app
        .handle_pane_swap(&PaneSwapParams::Direction {
            pane_id: root_public,
            direction: PaneDirection::Right,
        })
        .expect("the swap succeeds");

    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert_eq!(workspace_pane_order(&app), vec![right, root]);
}

#[test]
fn pane_swap_without_a_neighbor_is_a_noop_that_moves_nobody() {
    let mut app = app_with_workspace();
    let source = app.state.ws(0).tree().root();
    lay_out_first_workspace(&mut app);
    let source_public = app
        .state
        .pane(source)
        .expect("test precondition")
        .public_id();

    let handled = app
        .handle_pane_swap(&PaneSwapParams::Direction {
            pane_id: source_public,
            direction: PaneDirection::Left,
        })
        .expect("nothing to swap is a success");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None, "the layout did not change");
    assert_eq!(workspace_pane_order(&app), vec![source]);
}

#[test]
fn pane_swap_with_an_unknown_pane_is_refused_by_direction_and_a_noop_by_id() {
    let (mut app, root, right) = app_with_two_panes();
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    // A direction from a pane that is gone has no source to swap.
    let refused = app.handle_pane_swap(&PaneSwapParams::Direction {
        pane_id: missing_pane(),
        direction: PaneDirection::Right,
    });
    assert!(matches!(
        refused,
        Err(error) if matches!(error.error, EndpointError::PaneGone(_))
    ));

    // Stale explicit ids are a successful no-op, whichever one is stale.
    for (source, target) in [(missing_pane(), root_public), (root_public, missing_pane())] {
        let handled = app
            .handle_pane_swap(&PaneSwapParams::Panes { source, target })
            .expect("a stale swap is a no-op");
        assert_eq!(handled.reply, EndpointReply::Done);
        assert_eq!(handled.navigate, None);
        assert_eq!(workspace_pane_order(&app), vec![root, right]);
    }

    // The same pane twice swaps nothing either.
    let handled = app
        .handle_pane_swap(&PaneSwapParams::Panes {
            source: root_public,
            target: root_public,
        })
        .expect("an identical swap is a no-op");
    assert_eq!(handled.navigate, None);
    assert_eq!(workspace_pane_order(&app), vec![root, right]);
}

#[test]
fn pane_swap_across_workspaces_is_a_noop() {
    let mut app = app_with_workspace();
    app.state.test_push_workspace(Workspace::test_new("other"));
    let source = app.state.ws(0).tree().root();
    let target = app.state.ws(1).tree().root();
    let source_public = app
        .state
        .pane(source)
        .expect("test precondition")
        .public_id();
    let target_public = app
        .state
        .pane(target)
        .expect("test precondition")
        .public_id();

    let handled = app
        .handle_pane_swap(&PaneSwapParams::Panes {
            source: source_public,
            target: target_public,
        })
        .expect("a cross-workspace swap is a no-op");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None);
    assert_eq!(app.state.ws(0).tree().root(), source);
    assert_eq!(app.state.ws(1).tree().root(), target);
}

#[test]
fn pane_zoom_toggles_zoom_and_navigates() {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    let _right = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);
    app.state.ws_mut(0).focus_pane(root);
    let root_public = app.state.pane(root).expect("test precondition").public_id();
    let params = PaneZoomParams {
        pane_id: root_public,
    };

    let handled = app.handle_pane_zoom(&params).expect("the pane zooms");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert!(app.state.ws(0).tree().zoomed());
    assert_eq!(app.state.ws(0).tree().focused(), root);

    app.handle_pane_zoom(&params).expect("the pane unzooms");
    assert!(!app.state.ws(0).tree().zoomed());
}

#[test]
fn pane_zoom_of_a_single_pane_is_a_no_op() {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    let handled = app
        .handle_pane_zoom(&PaneZoomParams {
            pane_id: root_public,
        })
        .expect("a lone pane is a valid target");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None);
    assert_eq!(handled.effects, EndpointEffects::default());
    assert!(!app.state.ws(0).tree().zoomed());
}

#[test]
fn pane_zoom_on_another_pane_of_a_zoomed_workspace_focuses_it_and_toggles() {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    let right = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);
    app.state.ws_mut(0).focus_pane(root);
    app.state.ws_mut(0).set_zoomed(true);
    let right_public = app
        .state
        .pane(right)
        .expect("test precondition")
        .public_id();

    let handled = app
        .handle_pane_zoom(&PaneZoomParams {
            pane_id: right_public,
        })
        .expect("the toggle succeeds");

    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert_eq!(app.state.ws(0).tree().focused(), right);
    assert!(!app.state.ws(0).tree().zoomed());
}

#[test]
fn pane_resize_changes_target_ratio_without_changing_focus_or_navigating() {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    let right = app
        .state
        .test_split_workspace(0, shepr_core::layout::Direction::Horizontal);
    app.state.ws_mut(0).focus_pane(right);
    lay_out_first_workspace(&mut app);
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    let handled = app
        .handle_pane_resize(&PaneResizeParams {
            pane_id: root_public,
            direction: PaneDirection::Right,
        })
        .expect("the resize succeeds");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None);
    let area = app.state.layout_area(app.state.ws(0));
    let splits = app.state.ws(0).tree().layout().splits(area);
    let expected = shepr_core::layout::SplitRatio::EVEN.nudged(crate::limits::PANE_RESIZE_STEP);
    assert_eq!(splits[0].ratio, expected);
    assert_eq!(app.state.ws(0).tree().focused(), right);
}

#[test]
fn pane_focus_direction_focuses_the_neighbor_and_navigates() {
    let (mut app, root, right) = app_with_two_panes();
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    let handled = app
        .handle_pane_focus_direction(&PaneFocusDirectionParams {
            pane_id: root_public,
            direction: PaneDirection::Right,
        })
        .expect("the neighbour is focused");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert_eq!(app.state.ws(0).tree().focused(), right);
}

#[test]
fn pane_focus_direction_navigates_even_when_the_neighbor_already_has_focus() {
    let (mut app, root, right) = app_with_two_panes();
    app.state.ws_mut(0).focus_pane(right);
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    let handled = app
        .handle_pane_focus_direction(&PaneFocusDirectionParams {
            pane_id: root_public,
            direction: PaneDirection::Right,
        })
        .expect("the neighbour is found");

    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert_eq!(app.state.ws(0).tree().focused(), right);
}

#[test]
fn pane_focus_direction_without_a_neighbor_moves_nobody() {
    let mut app = app_with_workspace();
    let root = app.state.ws(0).tree().root();
    lay_out_first_workspace(&mut app);
    let root_public = app.state.pane(root).expect("test precondition").public_id();

    let handled = app
        .handle_pane_focus_direction(&PaneFocusDirectionParams {
            pane_id: root_public,
            direction: PaneDirection::Left,
        })
        .expect("an edge is a success");

    assert_eq!(handled.reply, EndpointReply::Done);
    assert_eq!(handled.navigate, None, "an edge navigates nobody");
    assert_eq!(app.state.ws(0).tree().focused(), root);
}

#[test]
fn pane_focus_focuses_the_target_and_navigates_across_workspaces() {
    let mut app = app_with_workspace();
    app.state.test_push_workspace(Workspace::test_new("other"));
    let target_pane = app.state.ws(1).tree().root();
    let target_public = app
        .state
        .pane(target_pane)
        .expect("test precondition")
        .public_id();
    app.state.seed_bookmark_index(Some(0));

    let handled = app
        .handle_pane_focus(&PaneTarget {
            pane_id: target_public,
        })
        .expect("the pane is focused");

    let EndpointReply::PaneInfo { pane } = handled.reply else {
        panic!("expected pane info");
    };
    assert_eq!(pane.pane_id, target_public);
    assert_eq!(handled.navigate, Some(app.state.ws(1).id()));
    assert_eq!(app.state.ws(1).tree().focused(), target_pane);
    // The app applies no navigation: the bookmark moves only from an active
    // client's effect, applied by the server loop.
    assert_eq!(app.state.bookmark_index(), Some(0));
}

#[test]
fn pane_focus_on_the_focused_pane_still_navigates() {
    let mut app = app_with_workspace();
    let pane_id = app.state.ws(0).tree().root();
    let public_pane_id = app
        .state
        .pane(pane_id)
        .expect("test precondition")
        .public_id();
    app.state.test_clear_session_dirty();

    let handled = app
        .handle_pane_focus(&PaneTarget {
            pane_id: public_pane_id,
        })
        .expect("the pane is focused");

    assert_eq!(handled.navigate, Some(app.state.ws(0).id()));
    assert!(!app.state.session_dirty(), "nothing was mutated");
    let EndpointReply::PaneInfo { pane } = handled.reply else {
        panic!("expected pane info");
    };
    assert_eq!(pane.pane_id, public_pane_id);
}

#[test]
fn a_rejected_focus_command_moves_nobody() {
    let (mut app, root, _right) = app_with_two_panes();
    let gone = WorkspaceId::from_number(9_999).expect("nonzero number");
    let commands = [
        EndpointCommand::WorkspaceFocus(shepr_protocol::command::WorkspaceTarget {
            workspace_id: gone,
        }),
        EndpointCommand::PaneFocus(PaneTarget {
            pane_id: missing_pane(),
        }),
        EndpointCommand::PaneFocusDirection(PaneFocusDirectionParams {
            pane_id: missing_pane(),
            direction: PaneDirection::Right,
        }),
        EndpointCommand::PaneZoom(PaneZoomParams {
            pane_id: missing_pane(),
        }),
        EndpointCommand::PaneSwap(PaneSwapParams::Direction {
            pane_id: missing_pane(),
            direction: PaneDirection::Right,
        }),
        EndpointCommand::PaneSplit(PaneSplitParams {
            pane_id: missing_pane(),
            direction: shepr_protocol::command::SplitDirection::Right,
        }),
    ];

    for command in commands {
        let name = command.name();
        let outcome = app.handle_endpoint_command(command, &ctx());
        assert!(
            matches!(
                outcome.result,
                Err(EndpointError::WorkspaceGone(_) | EndpointError::PaneGone(_))
            ),
            "{name}"
        );
        assert_eq!(outcome.navigate, None, "{name}");
    }
    assert_eq!(app.state.ws(0).tree().focused(), root);
}

#[test]
fn commands_that_only_change_state_in_place_navigate_nobody() {
    let (mut app, root, _right) = app_with_two_panes();
    let root_public = app.state.pane(root).expect("test precondition").public_id();
    let workspace_id = app.state.ws(0).id();
    let commands = [
        EndpointCommand::PaneInputSet(PaneInputSetParams {
            pane_id: root_public,
            right_click: shepr_protocol::command::PaneRightClickTarget::Pane,
        }),
        EndpointCommand::PaneRename(PaneRenameParams {
            pane_id: root_public,
            label: Some("x".into()),
        }),
        EndpointCommand::PaneResize(PaneResizeParams {
            pane_id: root_public,
            direction: PaneDirection::Right,
        }),
        EndpointCommand::WorkspaceRename(shepr_protocol::command::WorkspaceRenameParams {
            workspace_id,
            label: Some("renamed".into()),
        }),
        EndpointCommand::LayoutSetSplitRatio(shepr_protocol::command::LayoutSetSplitRatioParams {
            workspace_id,
            path: Vec::new(),
            epoch: app.state.ws(0).tree().layout_epoch(),
            ratio: shepr_core::layout::SplitRatio::new(0.4).expect("test split ratio is valid"),
        }),
        EndpointCommand::WorkspaceMove(shepr_protocol::command::WorkspaceMoveParams {
            workspace_id,
            before_workspace_id: None,
        }),
    ];

    for command in commands {
        let name = command.name();
        let outcome = app.handle_endpoint_command(command, &ctx());
        assert!(outcome.result.is_ok(), "{name}: {:?}", outcome.result);
        assert_eq!(outcome.navigate, None, "{name}");
    }
}

#[test]
fn pane_focus_rejects_a_pane_that_is_gone() {
    let mut app = app_with_workspace();

    let response = app.handle_pane_focus(&PaneTarget {
        pane_id: missing_pane(),
    });

    let error = response.expect_err("a missing pane is refused");
    assert_eq!(error.error, EndpointError::PaneGone(missing_pane()));
}

fn split_of(app: &App, ws_idx: usize) -> EndpointCommand {
    let target_pane = app.state.ws(ws_idx).tree().root();
    EndpointCommand::PaneSplit(PaneSplitParams {
        pane_id: app
            .state
            .pane(target_pane)
            .expect("test precondition")
            .public_id(),
        direction: SplitDirection::Right,
    })
}

fn shut_down_runtimes(app: &mut App) {
    let runtimes: Vec<_> = app.terminal_runtimes.drain().collect();
    for (_pane_id, runtime) in runtimes {
        drop(runtime);
    }
}

#[tokio::test]
async fn pane_split_request_focuses_the_new_pane_and_navigates_the_requester_only() {
    let _env = IsolatedEnv::new();

    let mut app = test_app();
    app.state.test_set_workspaces(vec![
        Workspace::test_new("api-pane-split-focused"),
        Workspace::test_new("api-pane-split-background"),
    ]);
    app.state.seed_bookmark_index(Some(0));
    let command = split_of(&app, 1);

    let outcome = app.handle_endpoint_command(command, &EndpointContext::without_geometry());
    let Ok(EndpointReply::PaneInfo { pane }) = outcome.result else {
        panic!("expected pane info");
    };

    let reply = app
        .state
        .resolve_pane(&pane.pane_id)
        .expect("test precondition");
    let reply_pane = reply.id();
    assert_eq!(reply.workspace().id(), app.state.ws(1).id());
    assert!(reply.workspace().tree().contains(reply_pane));
    assert_eq!(app.state.ws(1).tree().focused(), reply_pane);
    // A split navigates its requester to the split workspace; the effect is
    // returned and never applied to the session's bookmark.
    assert_eq!(outcome.navigate, Some(app.state.ws(1).id()));
    assert_eq!(app.state.bookmark_index(), Some(0));

    shut_down_runtimes(&mut app);
}

#[tokio::test]
async fn a_split_pane_child_sees_the_public_id_the_reply_names() {
    let _env = IsolatedEnv::new();
    let scratch = crate::test_support::ScratchDir::new("split-pane-id");
    let seen = scratch.join("pane-id");
    let shell = shepr_test_support::fixture::stand_in(
        scratch.path(),
        "sh",
        &[
            shepr_test_support::fixture::Step::To(seen.clone()),
            shepr_test_support::fixture::Step::PrintEnv("SHEPR_PANE_ID".into()),
            shepr_test_support::fixture::Step::Sleep(Duration::from_secs(30)),
        ],
    );

    let mut app = test_app();
    app.set_test_shell(&shell);
    // Its next public number differs from both its raw pane ids and its
    // pane count, so only the number the split took can match.
    app.state
        .test_set_workspaces(vec![Workspace::test_adversarial_identity_state()]);
    let command = split_of(&app, 0);

    let outcome = app.handle_endpoint_command(command, &EndpointContext::without_geometry());
    let Ok(EndpointReply::PaneInfo { pane }) = outcome.result else {
        panic!("expected pane info");
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut child_pane_id = String::new();
    while Instant::now() < deadline {
        child_pane_id = std::fs::read_to_string(&seen).unwrap_or_default();
        if child_pane_id.ends_with('\n') {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(child_pane_id.trim_end(), pane.pane_id.to_string());
    let live = app
        .state
        .resolve_pane(&pane.pane_id)
        .expect("the reply names a live pane");
    assert_eq!(live.public_id(), pane.pane_id);

    shut_down_runtimes(&mut app);
}

#[tokio::test]
async fn pane_split_request_splits_in_half_and_keeps_default_input_routing() {
    let _env = IsolatedEnv::new();

    let mut app = test_app();
    app.state
        .test_set_workspaces(vec![Workspace::test_new("api-pane-split-half")]);
    let command = split_of(&app, 0);

    let result = app.handle_endpoint_command(command, &ctx()).result;
    let Ok(EndpointReply::PaneInfo { pane }) = result else {
        panic!("expected pane info");
    };

    let splits = app
        .state
        .ws(0)
        .tree()
        .layout()
        .splits(shepr_core::geometry::Rect::new(0, 0, 100, 20));
    assert_eq!(splits.len(), 1);
    assert!((splits[0].ratio.get() - 0.5).abs() < f32::EPSILON);
    let response_pane_id = app
        .state
        .resolve_pane(&pane.pane_id)
        .expect("test precondition")
        .id();
    assert!(
        !app.state
            .ws(0)
            .tree()
            .pane(response_pane_id)
            .expect("test precondition")
            .right_click_passthrough()
    );

    shut_down_runtimes(&mut app);
}

#[tokio::test]
async fn a_split_sizes_against_the_recorded_geometry_and_only_then_the_requesters() {
    let _env = IsolatedEnv::new();

    let mut app = test_app();
    app.state.settings_mut().pane_scrollbars = false;
    app.state.test_set_workspaces(vec![
        Workspace::test_new("recorded"),
        Workspace::test_new("unrecorded"),
    ]);
    let recorded = SpawnGeometry {
        area: shepr_core::geometry::Rect::new(0, 0, 100, 20),
        cell: shepr_core::geometry::CellPx::new(8, 16),
    };
    let requester = SpawnGeometry {
        area: shepr_core::geometry::Rect::new(0, 0, 60, 10),
        cell: shepr_core::geometry::CellPx::new(9, 18),
    };
    let first_id = app.state.ws(0).id();
    app.state.record_workspace_geometry(&first_id, recorded);
    let ctx = EndpointContext {
        requester_geometry: Some(requester),
    };

    for (ws_idx, expected) in [(0, recorded), (1, requester)] {
        let command = split_of(&app, ws_idx);
        let Ok(EndpointReply::PaneInfo { pane }) =
            app.handle_endpoint_command(command, &ctx).result
        else {
            panic!("expected pane info");
        };
        let new_pane = app
            .state
            .resolve_pane(&pane.pane_id)
            .expect("test precondition")
            .id();
        let runtime = app.test_runtime(new_pane);
        let grid = runtime.grid_size();
        assert_eq!(
            u32::from(grid.rows.get()),
            // The split pane's top and bottom border rows are not content.
            u32::from(expected.area.height) - 2,
            "workspace {ws_idx} is sized against the geometry it has or the requester's"
        );
        assert_eq!(
            runtime.read().pixel_mouse().extent().map(|extent| (
                u32::from(extent.width().get()),
                u32::from(extent.height().get())
            )),
            expected.cell.map(|cell| (
                u32::from(grid.cols.get()) * cell.width().get(),
                u32::from(grid.rows.get()) * cell.height().get(),
            )),
            "workspace {ws_idx}"
        );
    }

    shut_down_runtimes(&mut app);
}

#[test]
fn pane_close_request_closes_only_the_target_pane_when_others_remain() {
    let mut app = test_app();
    let mut workspace = Workspace::test_new("api-pane-close");
    let target_pane = workspace.tree().root();
    workspace.test_split(shepr_core::layout::Direction::Horizontal);
    app.state.test_set_workspaces(vec![workspace]);

    let target_pane_id = app
        .pane_info(target_pane)
        .expect("test precondition")
        .pane_id;

    let result = app
        .handle_endpoint_command(
            EndpointCommand::PaneClose(PaneTarget {
                pane_id: target_pane_id,
            }),
            &ctx(),
        )
        .result;

    assert!(matches!(result, Ok(EndpointReply::Done)));
    assert_eq!(app.state.workspaces().len(), 1);
    assert_eq!(app.state.ws(0).tree().len(), 1);
    assert_eq!(app.state.ws(0).name(), "api-pane-close");
}

#[test]
fn pane_close_request_closes_workspace_when_it_removes_the_last_pane() {
    let mut app = test_app();
    let workspace = Workspace::test_new("api-pane-close-last");
    app.state.test_set_workspaces(vec![workspace]);

    let target_pane = app.state.ws(0).tree().root();
    let target_pane_id = app
        .pane_info(target_pane)
        .expect("test precondition")
        .pane_id;

    let result = app
        .handle_endpoint_command(
            EndpointCommand::PaneClose(PaneTarget {
                pane_id: target_pane_id,
            }),
            &ctx(),
        )
        .result;

    assert!(matches!(result, Ok(EndpointReply::Done)));
    assert!(app.state.workspaces().is_empty());
}
