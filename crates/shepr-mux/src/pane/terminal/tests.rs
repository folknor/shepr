use super::*;
use ratatui::layout::Rect;
use shepr_vt::ViewportRow;

/// A full render of the pane into a blank frame of its own size.
/// The epoch of an idle synchronized-output state, `None` while an update is
/// open or the core is poisoned.
fn idle_epoch(state: SyncState) -> Option<u64> {
    match state {
        SyncState::Idle(epoch) => Some(epoch.get()),
        SyncState::Active | SyncState::Poisoned => None,
    }
}

fn render_frame(pane: &PaneTerminal, width: u16, height: u16) -> FrameData {
    let mut frame = FrameData::blank(width, height).expect("test frame size is valid");
    pane.render_into(&mut frame, Rect::new(0, 0, width, height));
    frame
}

fn frame_cell(frame: &FrameData, x: u16, y: u16) -> &CellData {
    frame.cell(x, y).expect("cell inside the test frame")
}

#[test]
fn plain_page_keys_host_scroll_for_shell_like_decckm_with_bracketed_paste() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1h\x1b[?2004h");
    let terminal = PaneTerminal::new(terminal);

    assert_eq!(terminal.plain_page_keys_use_host_scrollback(), Some(true));
}

fn text_cell(text: &str) -> OwnedTextCell {
    OwnedTextCell {
        wide: shepr_vt::CellWide::Narrow,
        graphemes: text.chars().collect(),
    }
}

fn rgb(r: u8, g: u8, b: u8) -> shepr_vt::RgbColor {
    shepr_vt::RgbColor { r, g, b }
}

#[test]
fn dirty_full_collects_bounded_viewport_patch() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(4, 3),
        shepr_core::scrollback::ScrollbackBudget::new(200),
    );
    terminal.write(b"one\r\ntwo\r\nthree");
    let pane = PaneTerminal::new(terminal);

    let patch = match pane.collect_dirty_patch(4, 3) {
        TerminalDirtyPatchOutcome::Patch(patch) => patch,
        outcome => panic!("expected viewport patch, got {outcome:?}"),
    };

    assert_eq!(patch.rows.len(), 3);
    assert_eq!(
        patch.rows.iter().map(|row| row.y).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(patch.rows.iter().all(|row| row.cells.len() == 4));
    assert!(matches!(
        pane.collect_dirty_patch(4, 3),
        TerminalDirtyPatchOutcome::Clean
    ));
}

#[test]
fn palette_overrides_are_none_without_an_osc4_write() {
    assert!(PaletteOverrides::new(&[None; 256]).is_none());
}

#[test]
fn redefined_palette_entries_render_as_rgb_and_others_stay_indexed() {
    let default = [rgb(1, 2, 3); 256];
    let mut active = default;
    active[18] = rgb(169, 177, 214);
    let overrides = PaletteOverrides::new(&std::array::from_fn(|index| {
        (index == 18).then_some(active[index])
    }))
    .expect("index 18 differs");

    assert_eq!(
        terminal_cell_color(shepr_vt::CellColor::Palette(18), Some(&overrides)),
        WireColor::Rgb(169, 177, 214)
    );
    // Untouched entries keep being forwarded, so they still follow the host theme.
    assert_eq!(
        terminal_cell_color(shepr_vt::CellColor::Palette(19), Some(&overrides)),
        WireColor::Indexed(19)
    );
    // ...and so does everything when the program never wrote a palette at all.
    assert_eq!(
        terminal_cell_color(shepr_vt::CellColor::Palette(18), None),
        WireColor::Indexed(18)
    );
}

#[test]
fn direct_rgb_cells_are_unaffected_by_palette_overrides() {
    let default = [rgb(1, 2, 3); 256];
    let mut active = default;
    active[18] = rgb(169, 177, 214);
    let overrides = PaletteOverrides::new(&std::array::from_fn(|index| {
        (index == 18).then_some(active[index])
    }))
    .expect("index 18 differs");
    assert_eq!(
        terminal_cell_color(
            shepr_vt::CellColor::Rgb(rgb(122, 162, 247)),
            Some(&overrides)
        ),
        WireColor::Rgb(122, 162, 247)
    );
}

fn wide_text_cells(text: &str) -> [OwnedTextCell; 2] {
    [
        OwnedTextCell {
            wide: shepr_vt::CellWide::Wide,
            graphemes: text.chars().collect(),
        },
        OwnedTextCell {
            wide: shepr_vt::CellWide::SpacerTail,
            graphemes: Vec::new(),
        },
    ]
}

fn text_row(cells: impl IntoIterator<Item = OwnedTextCell>, soft_wrapped: bool) -> OwnedTextRow {
    OwnedTextRow {
        cells: cells.into_iter().collect(),
        soft_wrapped,
    }
}

fn search_primary(
    buffer: &OwnedTextBuffer,
    query: &str,
    case_sensitive: bool,
) -> Vec<TerminalTextMatch> {
    buffer
        .search_window(
            shepr_vt::ActiveScreen::Primary,
            terminal_text_search(
                query,
                case_sensitive,
                TerminalSearchDirection::Forward,
                TerminalTextPoint {
                    row: AbsRow(0),
                    col: 0,
                },
                None,
                usize::MAX,
            ),
        )
        .matches
}

fn terminal_text_search<'a>(
    query: &'a str,
    case_sensitive: bool,
    direction: TerminalSearchDirection,
    cursor: TerminalTextPoint,
    previous: Option<TerminalTextRange>,
    limit: usize,
) -> TerminalTextSearch<'a> {
    TerminalTextSearch {
        query,
        case: if case_sensitive {
            TerminalSearchCase::Sensitive
        } else {
            TerminalSearchCase::Insensitive
        },
        direction,
        cursor,
        previous,
        limit: TerminalSearchLimit::new(limit),
    }
}

fn write_numbered_lines(terminal: &mut shepr_vt::Terminal, count: usize) {
    for i in 0..count {
        terminal.write(format!("{i:06}\r\n").as_bytes());
    }
}

fn write_wrapped_contract_lines(terminal: &mut shepr_vt::Terminal, count: usize) {
    for i in 0..count {
        terminal.write(format!("WRAP-{i:03}-abcdefghijklmnopqrstuvwxyz\r\n").as_bytes());
    }
    terminal.write(b"END");
}

#[test]
fn retained_text_search_crosses_soft_wraps_but_not_hard_lines() {
    let buffer = OwnedTextBuffer::new(
        5,
        vec![
            text_row("abcde".chars().map(|ch| text_cell(&ch.to_string())), true),
            text_row("fgh  ".chars().map(|ch| text_cell(&ch.to_string())), false),
            text_row("abc  ".chars().map(|ch| text_cell(&ch.to_string())), false),
        ],
    );

    let matches = search_primary(&buffer, "def", true);
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0].start,
        TerminalTextPoint {
            row: AbsRow(0),
            col: 3
        }
    );
    assert_eq!(
        matches[0].end,
        TerminalTextPoint {
            row: AbsRow(1),
            col: 0
        }
    );
    assert!(search_primary(&buffer, "hab", true).is_empty());
}

#[test]
fn retained_text_search_maps_wide_and_combining_graphemes_to_cells() {
    let mut cells = vec![text_cell("A")];
    cells.extend(wide_text_cells("界"));
    cells.push(text_cell("e\u{301}"));
    cells.push(text_cell("Z"));
    let buffer = OwnedTextBuffer::new(5, vec![text_row(cells, false)]);

    let matches = search_primary(&buffer, "界e\u{301}", true);
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0].start,
        TerminalTextPoint {
            row: AbsRow(0),
            col: 1
        }
    );
    assert_eq!(
        matches[0].end,
        TerminalTextPoint {
            row: AbsRow(0),
            col: 3
        }
    );
    assert!(search_primary(&buffer, "\u{301}", true).is_empty());
}

#[test]
fn retained_text_search_skips_wide_spacer_heads_at_soft_wraps() {
    let mut first = "abcd"
        .chars()
        .map(|ch| text_cell(&ch.to_string()))
        .collect::<Vec<_>>();
    first.push(OwnedTextCell {
        wide: shepr_vt::CellWide::SpacerHead,
        graphemes: Vec::new(),
    });
    let mut second = wide_text_cells("界").to_vec();
    second.extend("xyz".chars().map(|ch| text_cell(&ch.to_string())));
    let buffer = OwnedTextBuffer::new(5, vec![text_row(first, true), text_row(second, false)]);

    let matches = search_primary(&buffer, "d界", true);
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0].start,
        TerminalTextPoint {
            row: AbsRow(0),
            col: 3
        }
    );
    assert_eq!(
        matches[0].end,
        TerminalTextPoint {
            row: AbsRow(1),
            col: 1
        }
    );
}

#[test]
fn retained_text_word_motion_does_not_split_at_a_wide_spacer_head() {
    let mut first = "abcd"
        .chars()
        .map(|ch| text_cell(&ch.to_string()))
        .collect::<Vec<_>>();
    first.push(OwnedTextCell {
        wide: shepr_vt::CellWide::SpacerHead,
        graphemes: Vec::new(),
    });
    let mut second = wide_text_cells("界").to_vec();
    second.extend("xyz".chars().map(|ch| text_cell(&ch.to_string())));
    let buffer = OwnedTextBuffer::new(5, vec![text_row(first, true), text_row(second, false)]);

    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextStart),
        None
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextEnd),
        Some(TerminalTextPoint {
            row: AbsRow(1),
            col: 4
        })
    );
}

#[test]
fn retained_text_search_is_literal_and_unicode_case_aware() {
    let buffer = OwnedTextBuffer::new(
        12,
        vec![text_row(
            "CAFÉ a.b    ".chars().map(|ch| text_cell(&ch.to_string())),
            false,
        )],
    );

    assert_eq!(search_primary(&buffer, "café", false).len(), 1);
    assert!(search_primary(&buffer, "café", true).is_empty());
    assert_eq!(search_primary(&buffer, "a.b", true).len(), 1);
    assert!(search_primary(&buffer, "a?b", true).is_empty());
}

#[test]
fn retained_text_word_motions_use_tmux_separators_across_rows() {
    let buffer = OwnedTextBuffer::new(
        6,
        vec![
            text_row("a_b.c ".chars().map(|ch| text_cell(&ch.to_string())), false),
            text_row(
                "\u{2014}d    ".chars().map(|ch| text_cell(&ch.to_string())),
                false,
            ),
        ],
    );

    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 3
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 3, TerminalWordMotion::NextStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 4
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 4, TerminalWordMotion::NextStart),
        Some(TerminalTextPoint {
            row: AbsRow(1),
            col: 0
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(1), 1, TerminalWordMotion::PreviousStart),
        Some(TerminalTextPoint {
            row: AbsRow(1),
            col: 0
        })
    );
}

#[test]
fn retained_text_big_word_motions_treat_only_whitespace_as_separators() {
    let buffer = OwnedTextBuffer::new(
        20,
        vec![text_row(
            "foo.bar baz qux/quux"
                .chars()
                .map(|ch| text_cell(&ch.to_string())),
            false,
        )],
    );

    // `W` skips punctuation-separated segments and lands on the next
    // whitespace-delimited run.
    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 8
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 8, TerminalWordMotion::NextBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 12
        })
    );
    // `E` lands on the last character of the current/next run.
    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextBigEnd),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 6
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 6, TerminalWordMotion::NextBigEnd),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 10
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 12, TerminalWordMotion::NextBigEnd),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 19
        })
    );
    // `B` returns to the beginning of the previous run.
    assert_eq!(
        buffer.word_motion(AbsRow(0), 19, TerminalWordMotion::PreviousBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 12
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 12, TerminalWordMotion::PreviousBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 8
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 8, TerminalWordMotion::PreviousBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 0
        })
    );

    // Lowercase motions keep their punctuation-aware behavior.
    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 3
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 3, TerminalWordMotion::NextStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 4
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 4, TerminalWordMotion::PreviousStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 3
        })
    );
}

#[test]
fn retained_text_big_word_motions_cross_rows_and_blank_lines() {
    let buffer = OwnedTextBuffer::new(
        6,
        vec![
            text_row("a.b-c ".chars().map(|ch| text_cell(&ch.to_string())), false),
            text_row("      ".chars().map(|ch| text_cell(&ch.to_string())), false),
            text_row("d_e   ".chars().map(|ch| text_cell(&ch.to_string())), false),
        ],
    );

    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(2),
            col: 0
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(2), 0, TerminalWordMotion::PreviousBigStart),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 0
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 0, TerminalWordMotion::NextBigEnd),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 4
        })
    );
    assert_eq!(
        buffer.word_motion(AbsRow(0), 4, TerminalWordMotion::NextBigEnd),
        Some(TerminalTextPoint {
            row: AbsRow(2),
            col: 2
        })
    );
}

#[test]
fn live_readers_share_a_wide_wrap_but_keep_their_own_boundaries() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("abcd\u{754c}xyz".as_bytes());
    let mut line = String::new();
    terminal_screen_row_into(&terminal, ScreenRow(0), &mut line).expect("retained row");
    assert_eq!(line, "abcd");
    assert_eq!(
        terminal_screen_row_into(&terminal, ScreenRow(3), &mut line),
        Err(shepr_vt::ReadError::RowNotRetained)
    );
    assert_eq!(
        terminal
            .selection_text(Point::new(ScreenRow(0), 3), Point::new(ScreenRow(1), 1))
            .expect("retained selection"),
        "d\u{754c}"
    );

    let generation = terminal.screen_generation();
    let pane = PaneTerminal::new(terminal);
    let start = Point::new(AbsRow(0), 0);
    let request = terminal_text_search(
        "d\u{754c}",
        true,
        TerminalSearchDirection::Forward,
        start,
        None,
        1,
    );
    let (window, _) = pane
        .search_text_window(generation, request)
        .expect("live rows");
    assert_eq!(window.total, 1);
    assert_eq!(window.matches[0].start, Point::new(AbsRow(0), 3));
    assert_eq!(window.matches[0].end, Point::new(AbsRow(1), 1));
    assert_eq!(
        pane.word_motion_target(start, TerminalWordMotion::NextEnd),
        Some(Point::new(AbsRow(1), 4))
    );
}

#[test]
fn live_terminal_word_motion_expands_across_long_blank_history() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(200),
    );
    terminal.write(b"origin\r\n");
    for _ in 0..80 {
        terminal.write(b"\r\n");
    }
    let last_row =
        terminal.absolute_row_for_screen(ScreenRow(terminal.total_rows().saturating_sub(1)));
    let pane = PaneTerminal::new(terminal);

    assert_eq!(
        pane.word_motion_target(
            TerminalTextPoint {
                row: last_row,
                col: 0,
            },
            TerminalWordMotion::PreviousStart,
        ),
        Some(TerminalTextPoint {
            row: AbsRow(0),
            col: 0,
        })
    );
}

#[test]
fn live_terminal_word_end_expands_through_a_long_soft_wrap() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(2, 3),
        shepr_core::scrollback::ScrollbackBudget::new(200),
    );
    let word = "a".repeat(132);
    terminal.write(word.as_bytes());
    let generation = terminal.screen_generation();
    let pane = PaneTerminal::new(terminal);
    let text_match = pane
        .search_text_window(
            generation,
            terminal_text_search(
                &word,
                true,
                TerminalSearchDirection::Forward,
                TerminalTextPoint {
                    row: AbsRow(0),
                    col: 0,
                },
                None,
                1,
            ),
        )
        .expect("live rows")
        .0
        .matches[0];

    assert_eq!(
        pane.word_motion_target(text_match.start, TerminalWordMotion::NextEnd),
        Some(text_match.end)
    );
}

#[test]
fn live_terminal_word_end_expands_through_a_long_wide_soft_wrap() {
    // Four columns, the pane minimum: two wide glyphs per row, 66 rows.
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(4, 3),
        shepr_core::scrollback::ScrollbackBudget::new(200),
    );
    let word = "界".repeat(132);
    terminal.write(word.as_bytes());
    let generation = terminal.screen_generation();
    let pane = PaneTerminal::new(terminal);
    let text_match = pane
        .search_text_window(
            generation,
            terminal_text_search(
                &word,
                true,
                TerminalSearchDirection::Forward,
                TerminalTextPoint {
                    row: AbsRow(0),
                    col: 0,
                },
                None,
                1,
            ),
        )
        .expect("live rows")
        .0
        .matches[0];

    // The word end sits on the head cell of the final wide glyph, past the
    // initial read window, so the window has to expand to reach it.
    assert_eq!(
        pane.word_motion_target(text_match.start, TerminalWordMotion::NextEnd),
        Some(TerminalTextPoint {
            row: text_match.end.row,
            col: 2,
        })
    );
}

/// Room for a few times `MAX_WORD_MOTION_ROWS` history lines at ten columns
/// (more at fewer).
fn word_motion_history_budget() -> shepr_core::scrollback::ScrollbackBudget {
    shepr_core::scrollback::ScrollbackBudget::new(
        10 * 4 * crate::limits::MAX_WORD_MOTION_ROWS * shepr_core::scrollback::ESTIMATED_CELL_BYTES,
    )
}

/// A terminal holding `a`, `blank_lines` empty lines, then `b`, with history
/// deep enough to retain all of it. Returns the pane and where `a` and `b`
/// sit.
fn word_motion_blank_gap(
    blank_lines: usize,
) -> (PaneTerminal, TerminalTextPoint, TerminalTextPoint) {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        word_motion_history_budget(),
    );
    terminal.write(b"a\r\n");
    for _ in 0..blank_lines {
        terminal.write(b"\r\n");
    }
    terminal.write(b"b");
    let a = TerminalTextPoint {
        row: terminal.absolute_row_for_screen(ScreenRow(0)),
        col: 0,
    };
    let b = TerminalTextPoint {
        row: terminal.absolute_row_for_screen(ScreenRow(blank_lines + 1)),
        col: 0,
    };
    (PaneTerminal::new(terminal), a, b)
}

#[test]
fn live_terminal_word_motion_reaches_a_word_on_the_last_row_of_its_cap() {
    // `b` is on the last row a motion from `a` may read, counting its own.
    let (pane, a, b) = word_motion_blank_gap(crate::limits::MAX_WORD_MOTION_ROWS - 2);
    assert_eq!(
        pane.word_motion_target(a, TerminalWordMotion::NextStart),
        Some(b)
    );
    assert_eq!(
        pane.word_motion_target(b, TerminalWordMotion::PreviousStart),
        Some(a)
    );
}

#[test]
fn live_terminal_word_motion_stops_at_its_row_cap() {
    // One row further: the motion treats its cap as the end of the history
    // and does not move, rather than formatting the rest under the lock.
    let (pane, a, b) = word_motion_blank_gap(crate::limits::MAX_WORD_MOTION_ROWS - 1);
    assert_eq!(
        pane.word_motion_target(a, TerminalWordMotion::NextStart),
        None
    );
    assert_eq!(
        pane.word_motion_target(b, TerminalWordMotion::PreviousStart),
        None
    );
}

/// Columns of the terminal `word_motion_wrapped_word` builds: the narrowest a
/// pane geometry allows.
const WRAPPED_WORD_COLS: u16 = 4;

/// A terminal `WRAPPED_WORD_COLS` columns wide holding one word of `chars`
/// characters, soft-wrapped over `chars / WRAPPED_WORD_COLS` rows (rounded up),
/// with history deep enough to retain all of it. Returns the pane and the
/// screen-row-to-absolute-row mapping of its rows.
fn word_motion_wrapped_word(chars: usize) -> (PaneTerminal, Vec<AbsRow>) {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(WRAPPED_WORD_COLS, 3),
        word_motion_history_budget(),
    );
    terminal.write("a".repeat(chars).as_bytes());
    let rows = (0..chars.div_ceil(usize::from(WRAPPED_WORD_COLS)))
        .map(|row| terminal.absolute_row_for_screen(ScreenRow(row)))
        .collect();
    (PaneTerminal::new(terminal), rows)
}

#[test]
fn live_terminal_word_end_inside_the_cap_is_exact() {
    // A word whose last character is on the last row the motion may read.
    let cap = crate::limits::MAX_WORD_MOTION_ROWS;
    let (pane, rows) = word_motion_wrapped_word(cap * usize::from(WRAPPED_WORD_COLS) - 1);
    assert_eq!(
        pane.word_motion_target(
            TerminalTextPoint {
                row: rows[0],
                col: 0,
            },
            TerminalWordMotion::NextEnd,
        ),
        Some(TerminalTextPoint {
            row: rows[cap - 1],
            col: WRAPPED_WORD_COLS - 2,
        })
    );
    assert_eq!(
        pane.word_motion_target(
            TerminalTextPoint {
                row: rows[cap - 1],
                col: 0,
            },
            TerminalWordMotion::PreviousBigStart,
        ),
        Some(TerminalTextPoint {
            row: rows[0],
            col: 0,
        })
    );
}

#[test]
fn live_terminal_word_motion_through_a_wrapped_word_stops_at_its_row_cap() {
    // The word runs on well past the cap in both directions from where the
    // motions start, so each lands on the cap's boundary row.
    let cap = crate::limits::MAX_WORD_MOTION_ROWS;
    let (pane, rows) = word_motion_wrapped_word((cap + 100) * usize::from(WRAPPED_WORD_COLS));
    let last = rows.len() - 1;
    assert_eq!(
        pane.word_motion_target(
            TerminalTextPoint {
                row: rows[0],
                col: 0,
            },
            TerminalWordMotion::NextEnd,
        ),
        Some(TerminalTextPoint {
            row: rows[cap - 1],
            col: WRAPPED_WORD_COLS - 1,
        })
    );
    assert_eq!(
        pane.word_motion_target(
            TerminalTextPoint {
                row: rows[last],
                col: WRAPPED_WORD_COLS - 1,
            },
            TerminalWordMotion::PreviousStart,
        ),
        Some(TerminalTextPoint {
            row: rows[last - (cap - 1)],
            col: 0,
        })
    );
}

/// A terminal of `rows` rows reading `x`, except the blank row `blank`.
/// Returns the pane and the absolute row of each row.
fn paragraph_motion_rows(rows: usize, blank: usize) -> (PaneTerminal, Vec<AbsRow>) {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        word_motion_history_budget(),
    );
    for row in 0..rows {
        if row != blank {
            terminal.write(b"x");
        }
        if row + 1 < rows {
            terminal.write(b"\r\n");
        }
    }
    assert_eq!(terminal.total_rows(), rows, "test precondition");
    let abs = (0..rows)
        .map(|row| terminal.absolute_row_for_screen(ScreenRow(row)))
        .collect();
    (PaneTerminal::new(terminal), abs)
}

fn paragraph_point(row: AbsRow) -> TerminalTextPoint {
    TerminalTextPoint { row, col: 0 }
}

#[test]
fn paragraph_motion_reaches_a_blank_row_exactly_at_its_bound() {
    let max = crate::limits::MAX_PARAGRAPH_MOTION_ROWS;
    let (pane, rows) = paragraph_motion_rows(max + 2, max);
    assert_eq!(
        pane.paragraph_motion_target(paragraph_point(rows[0]), TerminalParagraphMotion::Next),
        Some(paragraph_point(rows[max]))
    );
    let (pane, rows) = paragraph_motion_rows(max + 2, 1);
    assert_eq!(
        pane.paragraph_motion_target(
            paragraph_point(rows[max + 1]),
            TerminalParagraphMotion::Previous
        ),
        Some(paragraph_point(rows[1]))
    );
}

#[test]
fn paragraph_motion_does_not_look_past_its_bound() {
    let max = crate::limits::MAX_PARAGRAPH_MOTION_ROWS;
    let (pane, rows) = paragraph_motion_rows(max + 3, max + 1);
    assert_eq!(
        pane.paragraph_motion_target(paragraph_point(rows[0]), TerminalParagraphMotion::Next),
        None
    );
    let (pane, rows) = paragraph_motion_rows(max + 2, 0);
    assert_eq!(
        pane.paragraph_motion_target(
            paragraph_point(rows[max + 1]),
            TerminalParagraphMotion::Previous
        ),
        None
    );
}

#[test]
fn paragraph_motion_reaches_a_blank_row_at_either_end_of_the_history() {
    let (pane, rows) = paragraph_motion_rows(5, 4);
    assert_eq!(
        pane.paragraph_motion_target(paragraph_point(rows[0]), TerminalParagraphMotion::Next),
        Some(paragraph_point(rows[4]))
    );
    let (pane, rows) = paragraph_motion_rows(5, 0);
    assert_eq!(
        pane.paragraph_motion_target(paragraph_point(rows[4]), TerminalParagraphMotion::Previous),
        Some(paragraph_point(rows[0]))
    );
    // With no blank row before the edge, neither direction moves.
    let (pane, rows) = paragraph_motion_rows(5, usize::MAX);
    assert_eq!(
        pane.paragraph_motion_target(paragraph_point(rows[0]), TerminalParagraphMotion::Next),
        None
    );
    assert_eq!(
        pane.paragraph_motion_target(paragraph_point(rows[4]), TerminalParagraphMotion::Previous),
        None
    );
}

fn current_palette_color(pane: &PaneTerminal, index: u8) -> shepr_vt::RgbColor {
    let mut core = pane.core.lock().expect("test precondition");
    let PaneTerminalCore {
        terminal,
        render_state,
        ..
    } = &mut *core;
    render_state.update(terminal);
    render_state.colors().palette[usize::from(index)]
}

fn expected_osc_rgb_response(command: &str, color: shepr_vt::RgbColor) -> Bytes {
    let r = u16::from(color.r) * 257;
    let g = u16::from(color.g) * 257;
    let b = u16::from(color.b) * 257;
    Bytes::from(format!("\x1b]{command};rgb:{r:04x}/{g:04x}/{b:04x}\x1b\\"))
}

#[test]
fn process_pty_bytes_reports_latest_working_directory_report() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let partial = pane.process_pty_bytes(pane_id, b"\x1b]7;file:///tmp/shepr%20");
    assert_eq!(partial.reported_cwd, None);

    let completed = pane.process_pty_bytes(pane_id, b"repo\x07");
    assert_eq!(
        completed.reported_cwd,
        Some(std::path::PathBuf::from("/tmp/shepr repo"))
    );

    let latest = pane.process_pty_bytes(
        pane_id,
        b"\x1b]9;9;/tmp/conemu\x1b\\\x1b]1337;CurrentDir=/tmp/iterm2\x1b\\",
    );
    assert_eq!(
        latest.reported_cwd,
        Some(std::path::PathBuf::from("/tmp/iterm2"))
    );
}

/// A pane matches `file://` hosts against the local host it was built with,
/// the server's startup answer, and nothing else.
#[test]
fn process_pty_bytes_matches_working_directory_host_against_the_pane_local_host() {
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let report = b"\x1b]7;file://buildbox/tmp/here\x07";

    let pane = PaneTerminal::new_with_pane_id(
        pane_id,
        shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(80, 24),
            shepr_core::scrollback::ScrollbackBudget::new(100),
        ),
        shepr_platform::HostNames::from_node_name("buildbox.lan").map(std::sync::Arc::new),
    );
    assert_eq!(
        pane.process_pty_bytes(pane_id, report).reported_cwd,
        Some(std::path::PathBuf::from("/tmp/here"))
    );
    let qualified = b"\x1b]7;file://buildbox.lan/tmp/there\x07";
    assert_eq!(
        pane.process_pty_bytes(pane_id, qualified).reported_cwd,
        Some(std::path::PathBuf::from("/tmp/there"))
    );

    let pane = PaneTerminal::new_with_pane_id(
        pane_id,
        shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(80, 24),
            shepr_core::scrollback::ScrollbackBudget::new(100),
        ),
        None,
    );
    assert_eq!(pane.process_pty_bytes(pane_id, report).reported_cwd, None);
}

#[test]
fn process_pty_bytes_flags_only_an_actual_screen_flip() {
    let pane = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    ));
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"plain output\r\n");
    assert!(
        !pane.screen_flip_pending(),
        "output on one screen is no flip"
    );

    pane.process_pty_bytes(pane_id, b"\x1b[?1049h");
    assert!(pane.take_screen_flip(), "entering the alternate screen");
    assert!(!pane.screen_flip_pending(), "taking the flag clears it");

    pane.process_pty_bytes(pane_id, b"\x1b[?1049h");
    assert!(!pane.screen_flip_pending(), "re-entering is no flip");

    pane.process_pty_bytes(pane_id, b"\x1b[?1049l\x1b[?1049h");
    assert!(
        !pane.screen_flip_pending(),
        "a round trip within one read leaves the screen, and the geometry, as it was"
    );

    pane.process_pty_bytes(pane_id, b"\x1b[?1049l");
    assert!(pane.take_screen_flip(), "leaving the alternate screen");
}

#[test]
fn process_pty_bytes_reports_only_completed_title_changes() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    assert!(
        !pane
            .process_pty_bytes(pane_id, b"\x1b]0;buil")
            .terminal_title_changed
    );
    assert!(
        pane.process_pty_bytes(pane_id, b"ding\x07")
            .terminal_title_changed
    );
    assert!(
        !pane
            .process_pty_bytes(pane_id, b"\x1b]2;building\x07")
            .terminal_title_changed
    );
    assert!(
        pane.process_pty_bytes(pane_id, b"\x1b]2;done\x07")
            .terminal_title_changed
    );
}

#[test]
fn process_pty_bytes_surfaces_clipboard_writes_without_other_results() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let pane = PaneTerminal::new(terminal);

    let result = pane.process_pty_bytes(
        shepr_test_fixtures::fixed_pane_id(1),
        b"output\x1b]52;c;Y2xpcGJvYXJk\x07",
    );

    assert_eq!(result.render_request, RenderRequest::Now);
    assert_eq!(result.clipboard_writes, vec![b"clipboard".to_vec()]);
    assert_eq!(result.reported_cwd, None);
    assert!(result.terminal_responses.is_empty());
}

fn expected_xtgettcap_response(cap_hex: &str, value: Option<&[u8]>) -> Bytes {
    let mut response = format!("\x1bP1+r{cap_hex}").into_bytes();
    if let Some(value) = value {
        response.push(b'=');
        append_upper_hex(value, &mut response);
    }
    response.extend_from_slice(b"\x1b\\");
    Bytes::from(response)
}

fn append_upper_hex(bytes: &[u8], output: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in bytes {
        output.push(HEX[usize::from(byte >> 4)]);
        output.push(HEX[usize::from(byte & 0x0f)]);
    }
}

#[test]
fn decscusr_cursor_shape_preserves_blinking_variants() {
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::Block, true),
        shepr_protocol::CursorShapeParam::BlinkingBlock
    );
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::Block, false),
        shepr_protocol::CursorShapeParam::SteadyBlock
    );
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::Underline, true),
        shepr_protocol::CursorShapeParam::BlinkingUnderline
    );
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::Underline, false),
        shepr_protocol::CursorShapeParam::SteadyUnderline
    );
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::Bar, true),
        shepr_protocol::CursorShapeParam::BlinkingBar
    );
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::Bar, false),
        shepr_protocol::CursorShapeParam::SteadyBar
    );
    assert_eq!(
        decscusr_cursor_shape(shepr_vt::CursorVisualStyle::BlockHollow, false),
        shepr_protocol::CursorShapeParam::SteadyBlock
    );
}

#[test]
fn cursor_state_uses_terminal_default_until_child_sets_shape() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::Default
    );

    pane.process_pty_bytes(pane_id, b"\x1b[6 q");

    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::SteadyBar
    );
}

#[test]
fn cursor_state_returns_terminal_default_after_decscusr_reset() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b[2 q");
    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::SteadyBlock
    );

    pane.process_pty_bytes(pane_id, b"\x1b[0 q");

    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::Default
    );
}

#[test]
fn cursor_shape_tracker_handles_split_decscusr_sequences() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b[");
    pane.process_pty_bytes(pane_id, b"5 ");
    pane.process_pty_bytes(pane_id, b"q");

    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::BlinkingBar
    );
}

#[test]
fn cursor_state_reports_the_live_position() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"x");
    let result = pane.process_pty_bytes(pane_id, b"\x1b[6;21H");

    assert_eq!(result.render_request, RenderRequest::Now);
    assert_eq!(
        pane.cursor_state()
            .map(|cursor| (cursor.x, cursor.y, cursor.visible)),
        Some((20, 5, true))
    );
}

#[test]
fn cursor_state_returns_terminal_default_after_ris() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b[4 q");
    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::SteadyUnderline
    );
    pane.process_pty_bytes(pane_id, b"\x1bc");

    assert_eq!(
        pane.cursor_state().expect("test precondition").shape,
        shepr_protocol::CursorShapeParam::Default
    );
}

/// The host theme is applied to the core directly, never written through
/// the child's parser: a CSI the child is halfway through must survive.
#[test]
fn host_theme_change_does_not_split_a_partial_child_sequence() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b[3");
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        background: None,
        ..Default::default()
    });
    pane.process_pty_bytes(pane_id, b"1mred");

    assert_eq!(pane.visible_text(), "red\n");
}

/// Rendering and synchronized-output reads leave an expired frame alone;
/// the runtime tick flushes it and returns every queued effect.
#[test]
fn expired_synchronized_update_is_flushed_only_by_tick() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let start = Instant::now();

    let begin = pane.process_pty_bytes_at(
        pane_id,
        b"\x1b[?2026h\x1b]52;c;aGk=\x07\x1b]2;framed\x07\x1b[6n",
        start,
    );
    assert!(begin.terminal_responses.is_empty());
    assert!(begin.clipboard_writes.is_empty());
    let deadline = pane
        .core
        .lock()
        .expect("test precondition")
        .terminal
        .synchronized_output_deadline()
        .expect("test precondition");
    assert_eq!(deadline, start + Duration::from_millis(150));
    assert!(pane.synchronized_output_active());
    assert_eq!(pane.synchronized_output_state(), SyncState::Active);
    // A synchronized update in flight is not drawn.
    assert_eq!(
        render_frame(&pane, 20, 5),
        FrameData::blank(20, 5).expect("test frame size is valid")
    );
    assert_eq!(
        pane.collect_dirty_patch(20, 5),
        TerminalDirtyPatchOutcome::Fallback
    );
    assert!(pane.synchronized_output_active());

    let not_yet_flushed = pane
        .tick(deadline - Duration::from_millis(1))
        .expect("terminal core is healthy");
    assert_eq!(not_yet_flushed.render_request, RenderRequest::None);
    let flushed = pane
        .tick(deadline + Duration::from_millis(1))
        .expect("terminal core is healthy");
    assert_eq!(flushed.render_request, RenderRequest::Now);
    assert_eq!(
        flushed.terminal_responses,
        vec![Bytes::from_static(b"\x1b[1;1R")]
    );
    assert_eq!(flushed.clipboard_writes, vec![b"hi".to_vec()]);
    assert!(flushed.terminal_title_changed);
    assert_eq!(pane.terminal_title().as_deref(), Some("framed"));
    assert_eq!(idle_epoch(pane.synchronized_output_state()), Some(2));

    assert!(
        pane.resize(shepr_core::geometry::PaneGeometry::cells_only(20, 5))
            .is_empty()
    );

    let next = pane.process_pty_bytes(pane_id, b"x");
    assert!(next.terminal_responses.is_empty());
    assert!(next.clipboard_writes.is_empty());
}

#[test]
fn tick_ends_an_expired_synchronized_update() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let begin = pane.process_pty_bytes(pane_id, b"\x1b[?2026h\x1b[5n");
    assert!(matches!(begin.render_request, RenderRequest::After(_)));
    let deadline = pane
        .core
        .lock()
        .expect("test precondition")
        .terminal
        .synchronized_output_deadline()
        .expect("test precondition");
    let not_yet_flushed = pane
        .tick(deadline - Duration::from_millis(1))
        .expect("terminal core is healthy");
    assert_eq!(not_yet_flushed.render_request, RenderRequest::None);
    let flushed = pane
        .tick(deadline + Duration::from_millis(1))
        .expect("terminal core is healthy");
    assert_eq!(flushed.render_request, RenderRequest::Now);
    assert_eq!(
        flushed.terminal_responses,
        vec![Bytes::from_static(b"\x1b[0n")]
    );
    assert!(idle_epoch(pane.synchronized_output_state()).is_some());
}

/// Reads the mirror while holding the core lock: a locking read would
/// deadlock, so this also proves the read is lock free.
fn mirror_while_core_held(pane: &PaneTerminal) -> bool {
    let _core = pane.core.lock().expect("test precondition");
    pane.synchronized_output_active()
}

#[test]
fn synchronized_output_mirror_follows_every_core_mutation() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    assert!(!mirror_while_core_held(&pane));
    assert!(!pane.surface_held());

    pane.process_pty_bytes(pane_id, b"\x1b[?2026h");
    assert!(
        mirror_while_core_held(&pane),
        "CSI ? 2026 h sets the mirror"
    );
    assert!(pane.surface_held());
    pane.process_pty_bytes(pane_id, b"\x1b[?2026l");
    assert!(!mirror_while_core_held(&pane), "CSI ? 2026 l clears it");

    let start = Instant::now();
    pane.process_pty_bytes_at(pane_id, b"\x1b[?2026hframe", start);
    assert!(mirror_while_core_held(&pane));
    let deadline = pane
        .core
        .lock()
        .expect("test precondition")
        .terminal
        .synchronized_output_deadline()
        .expect("test precondition");
    pane.tick(deadline + Duration::from_millis(1))
        .expect("terminal core is healthy");
    assert!(
        !mirror_while_core_held(&pane),
        "a timed-out update's flush through tick clears it"
    );

    pane.process_pty_bytes(pane_id, b"\x1b[?2026h");
    pane.resize(shepr_core::geometry::PaneGeometry::cells_only(30, 6));
    assert!(
        mirror_while_core_held(&pane),
        "a resize during an update keeps it"
    );
}

/// Output that arrives after an update expired first ends that update, under
/// the same lock: the expired frame's reply reaches the child before the
/// reply to the new bytes, and nothing needs a separate flush call.
#[test]
fn late_output_flushes_the_expired_update_first_and_keeps_reply_order() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let begin = pane.process_pty_bytes(pane_id, b"\x1b[?2026h\x1b[5n");
    assert!(begin.terminal_responses.is_empty());
    let deadline = pane
        .core
        .lock()
        .expect("test precondition")
        .terminal
        .synchronized_output_deadline()
        .expect("test precondition");

    // Before the deadline the new bytes join the open update.
    let inside = pane.process_pty_bytes_at(pane_id, b"a", deadline - Duration::from_millis(1));
    assert!(inside.terminal_responses.is_empty());
    assert!(matches!(inside.render_request, RenderRequest::After(_)));

    let late = pane.process_pty_bytes_at(pane_id, b"\x1b[6n", deadline + Duration::from_millis(1));
    assert_eq!(
        late.terminal_responses,
        vec![
            Bytes::from_static(b"\x1b[0n"),
            Bytes::from_static(b"\x1b[1;2R"),
        ]
    );
    assert_eq!(late.render_request, RenderRequest::Now);
    assert_eq!(idle_epoch(pane.synchronized_output_state()), Some(2));
}

#[test]
fn host_terminal_theme_restore_probe_skips_when_no_transient_override() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let core = pane.core.lock().expect("test precondition");

    assert_eq!(core.theme_restore_owner(), None);
}

#[test]
fn host_terminal_theme_restore_probe_skips_when_host_theme_unknown() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.transient_default_color_owner_pgid =
            Some(shepr_platform::Pgid::new(42).expect("test group"));
    }
    let core = pane.core.lock().expect("test precondition");

    assert_eq!(core.theme_restore_owner(), None);
}

#[test]
fn host_terminal_theme_restore_probe_skips_on_alternate_screen() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1049h");
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.transient_default_color_owner_pgid =
            Some(shepr_platform::Pgid::new(42).expect("test group"));
        core.host_terminal_theme = shepr_term::host::TerminalTheme {
            foreground: Some(shepr_term::host::RgbColor {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
            }),
            background: Some(shepr_term::host::RgbColor {
                r: 0x11,
                g: 0x22,
                b: 0x33,
            }),
            ..Default::default()
        };
    }
    let core = pane.core.lock().expect("test precondition");

    assert_eq!(core.theme_restore_owner(), None);
}

#[test]
fn host_terminal_theme_restore_probe_runs_when_restore_is_pending() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.transient_default_color_owner_pgid =
            Some(shepr_platform::Pgid::new(42).expect("test group"));
        core.host_terminal_theme = shepr_term::host::TerminalTheme {
            foreground: Some(shepr_term::host::RgbColor {
                r: 0xaa,
                g: 0xbb,
                b: 0xcc,
            }),
            background: Some(shepr_term::host::RgbColor {
                r: 0x11,
                g: 0x22,
                b: 0x33,
            }),
            ..Default::default()
        };
    }
    let core = pane.core.lock().expect("test precondition");

    assert_eq!(
        core.theme_restore_owner(),
        Some(shepr_platform::Pgid::new(42).expect("test group"))
    );
}

#[test]
fn terminal_keyboard_protocol_tracks_live_terminal_flags() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>3u");
    let pane = PaneTerminal::new(terminal);

    assert_eq!(
        pane.negotiated_keyboard_protocol(),
        Some(shepr_term::key::KeyboardProtocol::from_flags(
            shepr_protocol::KittyKeyboardFlags::from_bits_retain(3)
        ))
    );
}

#[test]
fn terminal_plain_text_chars_still_encode_as_text() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Char('a'),
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );

    assert_eq!(encoded, b"a");
}

#[test]
fn terminal_backtab_preserves_shift_across_keyboard_protocols() {
    let host_shift_tab =
        shepr_termio::input::parse_terminal_key_sequence("\x1b[9;2u").expect("test precondition");
    let legacy_pane = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    ));
    assert_eq!(
        legacy_pane
            .encode_terminal_key(host_shift_tab, shepr_term::key::KeyboardProtocol::legacy(),),
        b"\x1b[Z"
    );

    for (kitty_flags, expected) in [
        (None, b"\x1b[Z".as_slice()),
        (Some(1), b"\x1b[9;2u".as_slice()),
    ] {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(80, 24),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        if let Some(flags) = kitty_flags {
            terminal.write(format!("\x1b[>{flags}u").as_bytes());
        }
        let pane = PaneTerminal::new(terminal);
        let protocol = pane
            .negotiated_keyboard_protocol()
            .expect("test precondition");

        let host_shift_tab = shepr_termio::input::parse_terminal_key_sequence("\x1b[9;2u")
            .expect("test precondition");
        assert_eq!(
            pane.encode_terminal_key(host_shift_tab, protocol),
            expected,
            "host kitty Shift+Tab with pane flags {kitty_flags:?}"
        );

        for modifiers in [
            crossterm::event::KeyModifiers::empty(),
            crossterm::event::KeyModifiers::SHIFT,
        ] {
            let encoded = pane.encode_terminal_key(
                shepr_term::key::TerminalKey::new(crossterm::event::KeyCode::BackTab, modifiers),
                protocol,
            );
            assert_eq!(encoded, expected, "backtab with modifiers {modifiers:?}");
        }
    }

    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let encoded = pane.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Tab,
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );
    assert_eq!(encoded, b"\t");
}

#[test]
fn terminal_ctrl_tab_matches_the_pane_keyboard_protocol() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let legacy = PaneTerminal::new(terminal);
    let key = shepr_term::key::TerminalKey::new(
        crossterm::event::KeyCode::Tab,
        crossterm::event::KeyModifiers::CONTROL,
    );

    assert_eq!(
        legacy.encode_terminal_key(key.clone(), shepr_term::key::KeyboardProtocol::legacy()),
        b"\t"
    );

    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>3u");
    let kitty = PaneTerminal::new(terminal);
    // Flags 3 include REPORT_EVENT_TYPES; shepr's encoder always spells out
    // the press event type (`:1`), which the protocol allows.
    assert_eq!(
        kitty.encode_terminal_key(
            key,
            shepr_term::key::KeyboardProtocol::from_flags(
                shepr_protocol::KittyKeyboardFlags::from_bits_retain(3)
            )
        ),
        b"\x1b[9;5:1u"
    );
}

#[test]
fn terminal_legacy_modified_enter_is_shell_compatible() {
    use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};

    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let protocol = shepr_term::key::KeyboardProtocol::legacy();

    for modifiers in [
        KeyModifiers::empty(),
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL,
        KeyModifiers::SUPER,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
        KeyModifiers::ALT | KeyModifiers::CONTROL | KeyModifiers::SUPER,
    ] {
        let key = shepr_term::key::TerminalKey::new(KeyCode::Enter, modifiers);
        // Legacy encoding has no Super bit, so any Super chord is spelled as
        // CSI u (modifier parameter 1 + shift 1 + alt 2 + ctrl 4 + super 8).
        let expected = if modifiers.contains(KeyModifiers::SUPER) {
            let param = 1
                + u8::from(modifiers.contains(KeyModifiers::SHIFT))
                + 2 * u8::from(modifiers.contains(KeyModifiers::ALT))
                + 4 * u8::from(modifiers.contains(KeyModifiers::CONTROL))
                + 8;
            format!("\x1b[13;{param}u").into_bytes()
        } else if modifiers.contains(KeyModifiers::ALT) {
            b"\x1b\r".to_vec()
        } else {
            b"\r".to_vec()
        };
        let expected = expected.as_slice();
        for kind in [KeyEventKind::Press, KeyEventKind::Repeat] {
            assert_eq!(
                pane.encode_terminal_key(key.clone().with_kind(kind), protocol),
                expected,
                "{modifiers:?} {kind:?}"
            );
        }
        assert!(
            pane.encode_terminal_key(key.with_kind(KeyEventKind::Release), protocol)
                .is_empty(),
            "{modifiers:?} release"
        );
    }
}

#[test]
fn terminal_modified_enter_tracks_live_protocol_negotiation() {
    use crossterm::event::{KeyCode, KeyModifiers};

    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    // Legacy encoding has no Super bit, so Super alone is spelled as CSI u.
    let legacy = ["\r", "\r", "\x1b[13;9u", "\x1b\r"];
    let mode_one = ["\x1b[27;2;13~", "\x1b[27;5;13~", "\x1b[27;9;13~", "\x1b\r"];
    let mode_two = [
        "\x1b[27;2;13~",
        "\x1b[27;5;13~",
        "\x1b[27;9;13~",
        "\x1b[27;3;13~",
    ];
    let kitty = ["\x1b[13;2u", "\x1b[13;5u", "\x1b[13;9u", "\x1b[13;3u"];

    for (sequence, expected) in [
        ("", legacy),
        ("\x1b[>4;1m", mode_one),
        ("\x1b[>4;2m", mode_two),
        ("\x1b[>4n", legacy),
        ("\x1b[>4;2m", mode_two),
        ("\x1b[>4;0m", legacy),
        ("\x1b[>5u", kitty),
        ("\x1b[<u", legacy),
        ("\x1b[>4;2m\x1b[>1u", kitty),
        ("\x1b[<u", mode_two),
        ("\x1b[>4;0m", legacy),
        ("\x1b[>4;1m", mode_one),
        ("\x1b[>04n", legacy),
        ("\x1b[>4;2m", mode_two),
        ("\x1b[>4", mode_two),
        ("n", legacy),
    ] {
        pane.process_pty_bytes(pane_id, sequence.as_bytes());
        for (modifiers, expected) in [
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::SUPER,
            KeyModifiers::ALT,
        ]
        .into_iter()
        .zip(expected)
        {
            let key = shepr_term::key::TerminalKey::new(KeyCode::Enter, modifiers);
            assert_eq!(
                pane.encode_terminal_key(key, shepr_term::key::KeyboardProtocol::legacy()),
                expected.as_bytes(),
                "{modifiers:?} after {sequence:?}"
            );
        }
    }
}

#[test]
fn terminal_modified_enter_respects_existing_terminal_mode() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>4;2m");
    let pane = PaneTerminal::new(terminal);
    let key = shepr_term::key::TerminalKey::new(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::SHIFT,
    );

    assert_eq!(
        pane.encode_terminal_key(key, shepr_term::key::KeyboardProtocol::legacy()),
        b"\x1b[27;2;13~"
    );
}

#[test]
fn terminal_enter_backspace_release_in_legacy_pane_emits_nothing() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);

    for code in [
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyCode::Backspace,
    ] {
        let press = pane.encode_terminal_key(
            shepr_term::key::TerminalKey::new(code, crossterm::event::KeyModifiers::empty()),
            shepr_term::key::KeyboardProtocol::legacy(),
        );
        let release = pane.encode_terminal_key(
            shepr_term::key::TerminalKey::new(code, crossterm::event::KeyModifiers::empty())
                .with_kind(crossterm::event::KeyEventKind::Release),
            shepr_term::key::KeyboardProtocol::legacy(),
        );
        assert!(!press.is_empty(), "{code:?} press should emit bytes");
        assert!(
            release.is_empty(),
            "{code:?} release should emit nothing in a legacy pane, got {release:?}"
        );
    }
}

#[test]
fn terminal_report_event_pane_keeps_basic_compatibility_keys_legacy() {
    // Push kitty flags including `REPORT_EVENT_TYPES` (0b10) + `DISAMBIGUATE` (0b1).
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>3u");
    let pane = PaneTerminal::new(terminal);

    for (code, expected) in [
        (crossterm::event::KeyCode::Enter, b"\r".as_slice()),
        (crossterm::event::KeyCode::Backspace, b"\x7f".as_slice()),
    ] {
        let press = pane.encode_terminal_key(
            shepr_term::key::TerminalKey::new(code, crossterm::event::KeyModifiers::empty()),
            pane.negotiated_keyboard_protocol()
                .expect("test precondition"),
        );
        assert_eq!(
            press, expected,
            "{code:?} press should stay legacy-compatible without REPORT_ALL_KEYS"
        );

        let release = pane.encode_terminal_key(
            shepr_term::key::TerminalKey::new(code, crossterm::event::KeyModifiers::empty())
                .with_kind(crossterm::event::KeyEventKind::Release),
            pane.negotiated_keyboard_protocol()
                .expect("test precondition"),
        );
        assert!(
            release.is_empty(),
            "{code:?} release should not fall back to legacy bytes, got {release:?}"
        );
    }
}

#[test]
fn terminal_char_keys_still_use_shepr_encoding() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>1u");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Char('a'),
            crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::SHIFT,
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );

    assert_eq!(encoded, vec![1]);
}

#[test]
fn terminal_key_encoding_honors_application_cursor_mode() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1h");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Up,
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );

    assert_eq!(encoded, b"\x1bOA");
}

#[test]
fn text_key_under_report_all_without_associated_text_encodes_as_csi_u() {
    let shifted = shepr_term::key::TerminalKey::new(
        crossterm::event::KeyCode::Char('/'),
        crossterm::event::KeyModifiers::SHIFT,
    )
    .with_generated_text(Some("/".to_owned()));
    // Flags 15 (disambiguate + event types + alternate keys + report all
    // keys) reports every key as CSI u but, without flag 16
    // (REPORT_ASSOCIATED_TEXT), carries no committed text, so a text press
    // and its repeat are CSI u sequences rather than literal slashes.
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>15u");
    let pane = PaneTerminal::new(terminal);
    let kitty_protocol = shepr_term::key::KeyboardProtocol::from_flags(
        shepr_protocol::KittyKeyboardFlags::from_bits_retain(15),
    );
    let pressed = pane.encode_terminal_key(shifted.clone(), kitty_protocol);
    assert!(
        !pressed.is_empty() && pressed != b"/",
        "flags 15 without REPORT_ASSOCIATED_TEXT should encode as CSI u, not plain text"
    );
    let repeated = pane.encode_terminal_key(
        shifted.with_kind(crossterm::event::KeyEventKind::Repeat),
        kitty_protocol,
    );
    assert!(
        !repeated.is_empty() && repeated != b"/" && repeated != pressed,
        "a repeat under event types is its own CSI u event"
    );
}

#[test]
fn terminal_key_encoder_updates_after_terminal_mode_changes() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let before = pane.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Up,
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );
    assert_eq!(before, b"\x1b[A");

    pane.process_pty_bytes(pane_id, b"\x1b[?1h");

    let after = pane.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Up,
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );
    assert_eq!(after, b"\x1bOA");
}

#[test]
fn terminal_key_encoder_updates_after_kitty_flag_changes() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let key = shepr_term::key::TerminalKey::new(
        crossterm::event::KeyCode::Enter,
        crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::SHIFT,
    );

    let before = pane.encode_terminal_key(key.clone(), shepr_term::key::KeyboardProtocol::legacy());
    pane.process_pty_bytes(pane_id, b"\x1b[>1u");
    let after = pane.encode_terminal_key(key.clone(), shepr_term::key::KeyboardProtocol::legacy());

    assert_ne!(before, after);
    assert_eq!(after, b"\x1b[13;6u");
}

#[test]
fn terminal_kitty_pane_encodes_shift_enter_as_csi_u() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.process_pty_bytes(pane_id, b"\x1b[>5u");

    let key =
        shepr_termio::input::parse_terminal_key_sequence("\x1b[13;2u").expect("test precondition");
    let encoded =
        pane.encode_terminal_key(key.clone(), shepr_term::key::KeyboardProtocol::legacy());

    assert_eq!(
        pane.negotiated_keyboard_protocol(),
        Some(shepr_term::key::KeyboardProtocol::from_flags(
            shepr_protocol::KittyKeyboardFlags::from_bits_retain(5)
        ))
    );
    assert_eq!(encoded, b"\x1b[13;2u");
}

#[test]
fn terminal_modify_other_keys_mode_one_preserves_shift_enter() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let key =
        shepr_termio::input::parse_terminal_key_sequence("\x1b[13;2u").expect("test precondition");

    pane.process_pty_bytes(shepr_test_fixtures::fixed_pane_id(1), b"\x1b[>4;1m");
    assert_eq!(
        pane.modify_other_keys_level(),
        shepr_vt::ModifyOtherKeysLevel::ExceptWellDefined
    );
    let encoded =
        pane.encode_terminal_key(key.clone(), shepr_term::key::KeyboardProtocol::legacy());

    assert_eq!(encoded, b"\x1b[27;2;13~");
}

#[test]
fn terminal_kitty_pane_encodes_parsed_legacy_alt_backspace_as_csi_u() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.process_pty_bytes(pane_id, b"\x1b[>1u");

    let key =
        shepr_termio::input::parse_terminal_key_sequence("\x1b\x7f").expect("test precondition");
    let encoded =
        pane.encode_terminal_key(key.clone(), shepr_term::key::KeyboardProtocol::legacy());

    assert_eq!(encoded, b"\x1b[127;3u");
}

#[test]
fn terminal_kitty_pane_preserves_legacy_ctrl_alt_letter() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.process_pty_bytes(pane_id, b"\x1b[>5u");

    let mut events = shepr_test_fixtures::parse_raw_input_bytes_sync(b"\x1b\x06");
    let shepr_termio::input::raw_input::RawInputEvent::Key(key) = events.remove(0) else {
        panic!("expected key event");
    };
    let encoded = pane.encode_terminal_key(
        key,
        pane.negotiated_keyboard_protocol()
            .expect("test precondition"),
    );

    assert_eq!(encoded, b"\x1b[102;7u");
}

#[test]
fn terminal_pane_characterizes_ctrl_backspace_encoding() {
    let legacy = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    ));

    let ctrl_backspace = shepr_term::key::TerminalKey::new(
        crossterm::event::KeyCode::Backspace,
        crossterm::event::KeyModifiers::CONTROL,
    );
    assert_eq!(
        legacy.encode_terminal_key(
            ctrl_backspace.clone(),
            shepr_term::key::KeyboardProtocol::legacy()
        ),
        b"\x08"
    );

    let plain_backspace = shepr_term::key::TerminalKey::new(
        crossterm::event::KeyCode::Backspace,
        crossterm::event::KeyModifiers::empty(),
    );
    assert_eq!(
        legacy.encode_terminal_key(plain_backspace, shepr_term::key::KeyboardProtocol::legacy()),
        b"\x7f"
    );

    let kitty = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    ));
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    kitty.process_pty_bytes(pane_id, b"\x1b[>1u");

    assert_eq!(
        kitty.encode_terminal_key(ctrl_backspace, shepr_term::key::KeyboardProtocol::legacy()),
        b"\x1b[127;5u"
    );
}

#[test]
fn terminal_key_encoders_are_isolated_per_pane() {
    let first = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    ));
    let second = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    ));

    first.process_pty_bytes(shepr_test_fixtures::fixed_pane_id(1), b"\x1b[?1h");

    let first_encoded = first.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Up,
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );
    let second_encoded = second.encode_terminal_key(
        shepr_term::key::TerminalKey::new(
            crossterm::event::KeyCode::Up,
            crossterm::event::KeyModifiers::empty(),
        ),
        shepr_term::key::KeyboardProtocol::legacy(),
    );

    assert_eq!(first_encoded, b"\x1bOA");
    assert_eq!(second_encoded, b"\x1b[A");
}

#[test]
fn terminal_mouse_button_encoding_uses_live_terminal_state() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1000h\x1b[?1006h");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_mouse_button(
        crossterm::event::MouseEventKind::Up(crossterm::event::MouseButton::Left),
        shepr_term::mouse::Position::Cell { column: 11, row: 9 },
        crossterm::event::KeyModifiers::empty(),
    );

    assert_eq!(encoded.as_deref(), Some(&b"\x1b[<0;12;10m"[..]));
}

#[test]
fn terminal_mouse_drag_encoding_uses_motion_reporting_state() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1002h\x1b[?1006h");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_mouse_button(
        crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::SHIFT,
    );

    assert_eq!(encoded.as_deref(), Some(&b"\x1b[<36;5;7M"[..]));
}

#[test]
fn terminal_mouse_drag_without_motion_reporting_is_not_forwarded() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1000h\x1b[?1006h");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_mouse_button(
        crossterm::event::MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::empty(),
    );

    assert_eq!(encoded, None);
}

#[test]
fn terminal_mouse_moved_encoding_uses_any_motion_state() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1003h\x1b[?1006h");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_mouse_motion(
        crossterm::event::MouseEventKind::Moved,
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::empty(),
    );

    assert_eq!(encoded.as_deref(), Some(&b"\x1b[<35;5;7M"[..]));
}

#[test]
fn terminal_mouse_encoding_uses_the_captured_input_modes() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1003h\x1b[?1006h");
    let pane = PaneTerminal::new(terminal);
    let modes = pane.input_modes().expect("test precondition");

    pane.process_pty_bytes(shepr_test_fixtures::fixed_pane_id(1), b"\x1b[?1003l");

    let captured = pane.encode_mouse_motion_with_modes(
        modes,
        crossterm::event::MouseEventKind::Moved,
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::empty(),
    );
    let current = pane.encode_mouse_motion(
        crossterm::event::MouseEventKind::Moved,
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::empty(),
    );

    assert_eq!(captured.as_deref(), Some(&b"\x1b[<35;5;7M"[..]));
    assert_eq!(current, None);
}

#[test]
fn terminal_mouse_sgr_pixels_preserves_exact_and_maps_cell_input_to_pixels() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(10, 20),
    ));
    terminal.write(b"\x1b[?1003h\x1b[?1006h\x1b[?1016h");
    let pane = PaneTerminal::new(terminal);

    let exact = pane.encode_mouse_motion(
        crossterm::event::MouseEventKind::Moved,
        shepr_term::mouse::Position::Pixels {
            column: 4,
            row: 6,
            x: 48,
            y: 139,
        },
        crossterm::event::KeyModifiers::empty(),
    );
    let from_cell = pane.encode_mouse_motion(
        crossterm::event::MouseEventKind::Moved,
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::empty(),
    );

    assert_eq!(exact.as_deref(), Some(&b"\x1b[<35;48;139M"[..]));
    // Column 4 at 10 px per cell starts at pixel 41; row 6 at 20 px at 121.
    assert_eq!(from_cell.as_deref(), Some(&b"\x1b[<35;41;121M"[..]));
}

#[test]
fn terminal_mouse_sgr_pixels_without_pixel_geometry_sends_cells() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(80, 24));
    terminal.write(b"\x1b[?1003h\x1b[?1006h\x1b[?1016h");
    let pane = PaneTerminal::new(terminal);

    let encoded = pane.encode_mouse_motion(
        crossterm::event::MouseEventKind::Moved,
        shepr_term::mouse::Position::Cell { column: 4, row: 6 },
        crossterm::event::KeyModifiers::empty(),
    );

    assert_eq!(encoded.as_deref(), Some(&b"\x1b[<35;5;7M"[..]));
}

#[test]
fn normalized_buffer_symbol_prefers_grapheme_width_when_metadata_disagrees() {
    const WIDE_GRAPHEME: &str = "\u{1F642}";
    const FLAG_GRAPHEME: &str = "\u{1F1E7}\u{1F1F7}";
    const FAMILY_GRAPHEME: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
    const VS16_GRAPHEME: &str = "\u{26A0}\u{FE0F}";
    const EMOJI_GRAPHEME: &str = "\u{1F4B3}";

    assert_eq!(
        normalized_buffer_symbol(WIDE_GRAPHEME, shepr_vt::CellWide::Wide),
        WIDE_GRAPHEME
    );
    assert_eq!(
        normalized_buffer_symbol("a", shepr_vt::CellWide::Wide),
        "  "
    );
    assert_eq!(
        normalized_buffer_symbol(FLAG_GRAPHEME, shepr_vt::CellWide::Wide),
        FLAG_GRAPHEME
    );
    assert_eq!(
        normalized_buffer_symbol(FAMILY_GRAPHEME, shepr_vt::CellWide::Wide),
        FAMILY_GRAPHEME
    );
    assert_eq!(
        normalized_buffer_symbol("⌨\u{FE0F}", shepr_vt::CellWide::Narrow),
        "⌨\u{FE0F}"
    );
    assert_eq!(
        normalized_buffer_symbol(VS16_GRAPHEME, shepr_vt::CellWide::Narrow),
        VS16_GRAPHEME
    );
    assert_eq!(
        normalized_buffer_symbol(EMOJI_GRAPHEME, shepr_vt::CellWide::Narrow),
        EMOJI_GRAPHEME
    );
    assert_eq!(
        normalized_buffer_symbol(" ", shepr_vt::CellWide::SpacerTail),
        ""
    );
    assert_eq!(
        normalized_buffer_symbol("xx", shepr_vt::CellWide::SpacerHead),
        " "
    );
    assert_eq!(
        normalized_buffer_symbol("ｶ\u{ff9e}", shepr_vt::CellWide::Wide),
        "ｶ\u{ff9e}"
    );
    assert_eq!(
        normalized_buffer_symbol("ﾊ\u{ff9f}", shepr_vt::CellWide::Wide),
        "ﾊ\u{ff9f}"
    );
}

fn render_cells_to_symbols(terminal: &mut shepr_vt::Terminal) -> Vec<(shepr_vt::CellWide, String)> {
    let mut render_state = shepr_vt::RenderState::new();
    render_state.update(terminal);

    let mut symbol_scratch = String::new();
    let mut out = Vec::new();

    if let Some(row) = render_state.iter_rows().next() {
        for cells in row.cells() {
            let wide = cells.wide();
            let symbol =
                terminal_buffer_symbol_into(&cells, &cells.basic_data(), &mut symbol_scratch)
                    .to_string();
            out.push((wide, symbol));
        }
    }

    out
}

#[test]
fn conceal_blanks_display_symbols_at_their_grid_width() {
    use shepr_vt::CellWide;
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 1),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("\x1b[8ma\x1b[7m界\x1b[0mb".as_bytes());
    let cells = render_cells_to_symbols(&mut terminal);
    assert_eq!(cells[0], (CellWide::Narrow, " ".to_owned()));
    assert_eq!(cells[1], (CellWide::Wide, "  ".to_owned()));
    assert_eq!(cells[2], (CellWide::SpacerTail, String::new()));
    assert_eq!(cells[3], (CellWide::Narrow, "b".to_owned()));
}

// The core lays out one codepoint per cell group (no grapheme clustering):
// zero-width joiners and selectors attach to the preceding cell, so the
// rendered cells still spell out the original text in order.
#[test]
fn multi_codepoint_emoji_render_without_losing_text() {
    for text in [
        "\u{1F1E7}\u{1F1F7}",
        "\u{1F468}\u{200d}\u{1F469}\u{200d}\u{1F467}",
        "\u{26A0}\u{fe0f}",
    ] {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(40, 1),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.write(text.as_bytes());

        let cells = render_cells_to_symbols(&mut terminal);
        let rendered: String = cells.iter().map(|(_, symbol)| symbol.as_str()).collect();

        assert_eq!(rendered.trim_end(), text, "{cells:?}");
    }
}

#[test]
fn pane_frame_carries_narrow_vs16_grid_width_followed_by_a_space() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(3, 1),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("\u{26a0}\u{fe0f} Z".as_bytes());
    let pane = PaneTerminal::new(terminal);

    let frame = render_frame(&pane, 3, 1);

    assert_eq!(frame_cell(&frame, 0, 0).symbol, "\u{26a0}\u{fe0f}");
    assert_eq!(frame_cell(&frame, 0, 0).grid_width, GridCellWidth::One);
    assert_eq!(frame_cell(&frame, 1, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 1, 0).grid_width, GridCellWidth::One);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, "Z");
    assert_eq!(frame_cell(&frame, 2, 0).grid_width, GridCellWidth::One);
}

#[test]
fn pane_frame_carries_narrow_vs16_grid_width_at_the_row_edge() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(1, 1),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("\u{26a0}\u{fe0f}".as_bytes());
    let pane = PaneTerminal::new(terminal);

    let frame = render_frame(&pane, 1, 1);

    assert_eq!(frame_cell(&frame, 0, 0).symbol, "\u{26a0}\u{fe0f}");
    assert_eq!(frame_cell(&frame, 0, 0).grid_width, GridCellWidth::One);
}

#[test]
fn halfwidth_katakana_voiced_marks_render() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(40, 1),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("ｱｲｳｴｵ ｶﾞｷﾞｸﾞｹﾞｺﾞ ﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟ".as_bytes());

    let cells = render_cells_to_symbols(&mut terminal);
    let rendered: String = cells.iter().map(|(_, symbol)| symbol.as_str()).collect();

    assert!(
        rendered.contains("ｱｲｳｴｵ ｶﾞｷﾞｸﾞｹﾞｺﾞ ﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟ"),
        "expected halfwidth katakana with voiced marks to survive, got {cells:?}"
    );
}

#[test]
fn render_keeps_halfwidth_katakana_and_voiced_mark_in_their_own_cells() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 1),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("ｶﾞZ".as_bytes());
    let pane = PaneTerminal::new(terminal);

    let frame = render_frame(&pane, 20, 1);

    // The halfwidth voiced mark is a spacing character one cell wide.
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "ｶ");
    assert_eq!(frame_cell(&frame, 1, 0).symbol, "\u{ff9e}");
    assert_eq!(frame_cell(&frame, 2, 0).symbol, "Z");
}

#[test]
fn pane_scrollback_controls_round_trip_and_clamp_without_ui_interference() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    write_numbered_lines(&mut terminal, 1000);
    let pane = PaneTerminal::new(terminal);

    let before = pane.scroll_metrics().expect("scroll metrics before scroll");
    assert!(before.max_offset_from_bottom > 0);
    assert_eq!(before.offset_from_bottom, 0);

    for offset in [
        0,
        before.max_offset_from_bottom / 2,
        before.max_offset_from_bottom,
        usize::MAX,
    ] {
        pane.set_scroll_offset_from_bottom(offset);
        let after = pane.scroll_metrics().expect("scroll metrics after scroll");
        assert_eq!(
            after.offset_from_bottom,
            offset.min(after.max_offset_from_bottom)
        );
    }

    assert!(pane.visible_text().contains("000000"));
}

#[test]
fn empty_or_short_resize_keeps_following_bottom_when_output_creates_scrollback() {
    for initial in [b"".as_slice(), b"seed\r\n".as_slice()] {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(10, 3),
            shepr_core::scrollback::ScrollbackBudget::new(100),
        );
        terminal.write(initial);
        let pane = PaneTerminal::new(terminal);
        let pane_id = shepr_test_fixtures::fixed_pane_id(1);

        pane.resize(shepr_core::geometry::PaneGeometry::cells_only(10, 3));
        pane.process_pty_bytes(pane_id, b"000000\r\n000001\r\n000002\r\n000003\r\n000004");

        let metrics = pane.scroll_metrics().expect("scroll metrics after output");
        assert_eq!(metrics.offset_from_bottom, 0);
        assert!(pane.visible_text().contains("000004"));
    }
}

#[test]
fn resize_that_removes_scrollback_restores_live_follow() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"000000\r\n000001\r\n000002\r\n000003\r\n000004");
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.set_scroll_offset_from_bottom(1);
    pane.resize(shepr_core::geometry::PaneGeometry::cells_only(10, 5));
    let resized = pane.scroll_metrics().expect("scroll metrics after resize");
    assert_eq!(resized.max_offset_from_bottom, 0);

    pane.process_pty_bytes(pane_id, b"\r\n000005\r\n000006");

    let metrics = pane.scroll_metrics().expect("scroll metrics after output");
    assert_eq!(metrics.offset_from_bottom, 0);
    assert!(pane.visible_text().contains("000006"));
}

#[test]
fn detection_text_stays_at_bottom_when_viewport_is_scrolled() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    write_numbered_lines(&mut terminal, 10);
    let pane = PaneTerminal::new(terminal);

    let bottom_snapshot = pane.detection_text();
    assert_eq!(bottom_snapshot, pane.recent_text(3));
    assert!(bottom_snapshot.contains("000009"));

    let before = pane.scroll_metrics().expect("scroll metrics before scroll");
    pane.set_scroll_offset_from_bottom(before.max_offset_from_bottom);

    assert!(pane.visible_text().contains("000000"));
    assert_eq!(pane.detection_text(), bottom_snapshot);
}

#[test]
fn extract_selection_uses_stable_rows_after_viewport_moves() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1024),
    );
    write_numbered_lines(&mut terminal, 8);
    let pane = PaneTerminal::new(terminal);

    pane.set_scroll_offset_from_bottom(3);
    let metrics = pane
        .scroll_metrics()
        .expect("scroll metrics after initial scroll");
    let mut selection = shepr_vt::selection::Selection::anchor(
        shepr_test_fixtures::fixed_pane_id(1),
        Point::new(metrics.absolute_row_at_viewport(ViewportRow(0)), 0),
    );
    selection.drag(Point::new(
        metrics.absolute_row_at_viewport(ViewportRow(2)),
        5,
    ));

    pane.scroll_reset();

    let text = pane
        .extract_selection(metrics.screen_generation, &selection, usize::MAX)
        .expect("selection should extract text");
    assert_eq!(text, "000003\n000004\n000005");
}

#[test]
fn recent_reads_include_viewport_before_scrollback_exists() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 20),
        shepr_core::scrollback::ScrollbackBudget::new(shepr_config::DEFAULT_SCROLLBACK_LIMIT_BYTES),
    );
    terminal.write(b"hello123");
    let pane = PaneTerminal::new(terminal);

    assert_eq!(pane.recent_text(3), "hello123\n");
    assert_eq!(pane.recent_unwrapped_text(3), "hello123");
}

#[test]
fn alternate_screen_recent_reads_keep_physical_row_ranges() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 20),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"\x1b[?1049hhello123");
    let pane = PaneTerminal::new(terminal);

    assert_eq!(pane.recent_text(3), "");
    assert_eq!(pane.recent_unwrapped_text(3), "");
}

#[test]
fn recent_unwrapped_text_ignores_soft_wraps() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"ABCDEFGHIJ");
    let pane = PaneTerminal::new(terminal);

    assert_eq!(pane.recent_text(3), "ABCDE\nFGHIJ\n");
    assert_eq!(pane.recent_unwrapped_text(3), "ABCDEFGHIJ");
}

#[test]
fn recent_reads_limit_rendered_rows() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"one\r\ntwo\r\nthree\r\nfour");
    let pane = PaneTerminal::new(terminal);

    assert_eq!(pane.recent_text(2), "three\nfour\n");
    assert_eq!(pane.recent_unwrapped_text(2), "three\nfour");
    assert!(pane.recent_text(100).contains("one"));
}

#[test]
fn recent_reads_trim_trailing_blank_rows() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 10),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"one\r\ntwo");
    let pane = PaneTerminal::new(terminal);

    assert_eq!(pane.recent_text(5), "one\ntwo\n");
    assert_eq!(pane.recent_unwrapped_text(5), "one\ntwo");
}

#[test]
fn detection_text_ignores_the_frame_a_clear_pushed_into_history() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 4),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"a\r\nb\r\nc\r\nproceed? [y/n]");
    terminal.write(b"\x1b[H\x1b[2Jfresh");
    let pane = PaneTerminal::new(terminal);

    let detection = pane.detection_text();
    assert_eq!(detection, "fresh\n");
    assert!(!detection.contains("proceed"));
}

#[test]
fn plain_text_reads_skip_wide_character_spacer_cells() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(40, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write("日本語テスト ABC 123".as_bytes());
    let pane = PaneTerminal::new(terminal);

    assert_eq!(pane.visible_text(), "日本語テスト ABC 123\n");
    assert_eq!(pane.recent_text(3), "日本語テスト ABC 123\n");
    assert_eq!(pane.recent_unwrapped_text(3), "日本語テスト ABC 123");
    assert_eq!(pane.detection_text(), "日本語テスト ABC 123\n");
}

#[test]
fn recent_rows_preserve_combining_text_and_hide_image_placeholders() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(40, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1024 * 1024),
    );
    terminal.write("old\r\n".repeat(100).as_bytes());
    terminal.write("界 e\u{301} \u{10eeee} tail  ".as_bytes());
    let pane = PaneTerminal::new(terminal);
    assert_eq!(pane.recent_text(1), "界 e\u{301}   tail\n");
    let detection = pane.detection_text();
    assert_eq!(detection, "old\nold\n界 e\u{301}   tail\n");
    pane.set_scroll_offset_from_bottom(100);
    assert_eq!(pane.detection_text(), detection);
}

#[test]
fn resize_shrinks_both_axes_with_cursor_at_old_bottom() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 4),
        shepr_core::scrollback::ScrollbackBudget::new(10_000),
    );
    terminal.write(b"alpha\r\nbeta\r\ngamma\r\ndelta");
    let generation = terminal.screen_generation();
    let pane = PaneTerminal::new(terminal);

    pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
        7,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));

    assert_eq!(pane.visible_text(), "beta\ngamma\ndelta\n");
    assert_eq!(pane.detection_text(), "beta\ngamma\ndelta\n");
    let metrics = pane.scroll_metrics().expect("resized screen");
    assert_ne!(metrics.screen_generation, generation);
    assert_eq!(
        metrics,
        ScrollMetrics::new(0, 1, 3, AbsRow(4)).on_screen(metrics.screen_generation)
    );
}

#[test]
fn resize_reflow_keeps_scrolled_viewport_and_bottom_detection_sane() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(12, 4),
        shepr_core::scrollback::ScrollbackBudget::new(10_000),
    );
    write_wrapped_contract_lines(&mut terminal, 40);
    let pane = PaneTerminal::new(terminal);

    let bottom_snapshot = pane.detection_text();
    assert!(bottom_snapshot.contains("END"));

    let initial = pane.scroll_metrics().expect("initial scroll metrics");
    assert!(initial.max_offset_from_bottom > 0);
    pane.set_scroll_offset_from_bottom(initial.max_offset_from_bottom / 2);
    assert!(!pane.visible_text().trim().is_empty());

    for (rows, cols) in [(4, 10), (4, 7), (6, 18), (3, 9), (5, 12)] {
        let before_resize = pane.scroll_metrics().expect("scroll metrics before resize");
        pane.resize(shepr_core::geometry::PaneGeometry::cells_only(cols, rows));

        let metrics = pane.scroll_metrics().expect("scroll metrics after resize");
        assert_eq!(metrics.viewport_rows, rows as usize);
        assert_eq!(
            metrics.offset_from_bottom,
            before_resize
                .offset_from_bottom
                .min(metrics.max_offset_from_bottom)
        );
        assert!(
            metrics.offset_from_bottom > 0,
            "resize should preserve a scrolled viewport instead of jumping to bottom"
        );
        assert!(metrics.max_offset_from_bottom > 0);
        let visible = pane.visible_text();
        assert!(
            !visible.trim().is_empty(),
            "visible text should not be empty after resize to {rows}x{cols}; metrics={metrics:?}; detection={:?}; recent={:?}",
            pane.detection_text(),
            pane.recent_text(6)
        );
        assert!(
            pane.detection_text().contains("END"),
            "bottom detection should remain independent from the scrolled viewport after resize"
        );
    }
}

#[test]
fn resize_recovery_does_not_replay_history_when_visible_screen_was_blank() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(10_000),
    );
    terminal.write(b"old history\r\n\x1b[2J\x1b[H");
    let pane = PaneTerminal::new(terminal);

    assert!(pane.visible_text().trim().is_empty());
    assert!(pane.detection_text().trim().is_empty());

    pane.resize(shepr_core::geometry::PaneGeometry::cells_only(20, 3));

    assert!(pane.visible_text().trim().is_empty());
    assert!(pane.detection_text().trim().is_empty());
    assert!(pane.recent_text(3).trim().is_empty());
}

#[test]
fn resize_recovery_does_not_replay_scrolled_history_over_blank_bottom() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(10_000),
    );
    write_numbered_lines(&mut terminal, 20);
    terminal.write(b"\x1b[2J\x1b[H");
    let pane = PaneTerminal::new(terminal);

    assert!(pane.detection_text().trim().is_empty());
    let metrics = pane.scroll_metrics().expect("scroll metrics");
    pane.set_scroll_offset_from_bottom(metrics.max_offset_from_bottom);
    assert!(!pane.visible_text().trim().is_empty());

    pane.resize(shepr_core::geometry::PaneGeometry::cells_only(20, 3));

    assert!(pane.detection_text().trim().is_empty());
    assert!(pane.recent_text(3).trim().is_empty());
}

#[test]
fn process_pty_bytes_answers_xtwinops_size_queries() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(9, 18),
    ));

    let result = pane.process_pty_bytes(pane_id, b"\x1b[14t\x1b[16t\x1b[18t");

    assert_eq!(
        result.terminal_responses,
        vec![
            Bytes::from_static(b"\x1b[4;432;720t"),
            Bytes::from_static(b"\x1b[6;18;9t"),
            Bytes::from_static(b"\x1b[8;24;80t"),
        ]
    );
}

#[test]
fn xtwinops_size_queries_follow_successful_resize() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(9, 18),
    ));
    pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
        100,
        30,
        shepr_core::geometry::CellPx::new(10, 20),
    ));

    let result = pane.process_pty_bytes(pane_id, b"\x1b[14t\x1b[16t\x1b[18t");

    assert_eq!(
        result.terminal_responses,
        vec![
            Bytes::from_static(b"\x1b[4;600;1000t"),
            Bytes::from_static(b"\x1b[6;20;10t"),
            Bytes::from_static(b"\x1b[8;30;100t"),
        ]
    );
}

#[test]
fn xtwinops_size_queries_stay_silent_without_pixel_geometry() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    for (cell_width_px, cell_height_px) in [(0, 0), (0, 18), (9, 0)] {
        pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
            80,
            24,
            shepr_core::geometry::CellPx::new(cell_width_px, cell_height_px),
        ));
        let result = pane.process_pty_bytes(pane_id, b"\x1b[14t\x1b[16t\x1b[18t");
        // CSI 14 t (pixel geometry) and CSI 16 t (cell size in pixels) stay
        // silent without pixel geometry, but CSI 18 t reports characters,
        // which is always known, so it is answered regardless.
        assert_eq!(
            result.terminal_responses,
            vec![Bytes::from_static(b"\x1b[8;24;80t")]
        );
    }
}

#[test]
fn enabling_in_band_size_reports_after_alt_screen_resize_reports_current_size() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(91, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.process_pty_bytes(pane_id, b"\x1b[?1049h");
    assert!(
        pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
            92,
            24,
            shepr_core::geometry::CellPx::new(9, 18)
        ))
        .is_empty()
    );

    let result = pane.process_pty_bytes(pane_id, b"\x1b[?2048h");

    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b[48;24;92;432;828t")]
    );
}

#[test]
fn resize_returns_in_band_size_report_response() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?2048h");
    let pane = PaneTerminal::new(terminal);

    let responses = pane.resize(shepr_core::geometry::PaneGeometry::with_cell(
        100,
        40,
        shepr_core::geometry::CellPx::new(1_000, 20),
    ));

    assert_eq!(
        responses,
        vec![Bytes::from_static(b"\x1B[48;40;100;800;65535t")]
    );
}

#[test]
fn synchronized_output_suppresses_intermediate_render_requests_until_batch_ends() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane_terminal = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    assert_eq!(
        idle_epoch(pane_terminal.synchronized_output_state()),
        Some(0)
    );
    pane_terminal.process_pty_bytes(pane_id, b"ordinary output");
    assert_eq!(
        idle_epoch(pane_terminal.synchronized_output_state()),
        Some(0)
    );

    let begin = pane_terminal.process_pty_bytes(pane_id, b"\x1b[?2026h");
    assert!(matches!(begin.render_request, RenderRequest::After(_)));
    assert_eq!(pane_terminal.synchronized_output_state(), SyncState::Active);

    let body = pane_terminal.process_pty_bytes(pane_id, b"hello");
    assert!(matches!(body.render_request, RenderRequest::After(_)));
    assert_eq!(pane_terminal.synchronized_output_state(), SyncState::Active);

    let end = pane_terminal.process_pty_bytes(pane_id, b"\x1b[?2026l");
    assert_eq!(end.render_request, RenderRequest::Now);
    assert_eq!(
        idle_epoch(pane_terminal.synchronized_output_state()),
        Some(2)
    );
}

#[test]
fn render_leaves_unknown_host_default_background_transparent() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"hi");
    }

    let frame = render_frame(&pane, 20, 5);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "h");
    assert_eq!(frame_cell(&frame, 0, 0).fg, WireColor::Reset);
    assert_eq!(frame_cell(&frame, 0, 0).bg, WireColor::Reset);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 2, 0).fg, WireColor::Reset);
    assert_eq!(frame_cell(&frame, 2, 0).bg, WireColor::Reset);
}

#[test]
fn render_blanks_kitty_unicode_placeholders() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal
            .write("before\u{10eeee}\u{0305}\u{0305}after".as_bytes());
    }

    let frame = render_frame(&pane, 20, 5);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "b");
    assert_eq!(frame_cell(&frame, 6, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 7, 0).symbol, "a");
    assert_eq!(pane.visible_text().lines().next(), Some("before after"));
    assert_eq!(pane.recent_text(5), "before after\n");
}

#[test]
fn render_keeps_explicit_cell_foreground_when_host_is_unknown() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"\x1b[38;2;68;85;102mhi\x1b[0m");
    }

    let frame = render_frame(&pane, 20, 5);
    let expected_fg = WireColor::Rgb(0x44, 0x55, 0x66);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "h");
    assert_eq!(frame_cell(&frame, 0, 0).fg, expected_fg);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 2, 0).fg, WireColor::Reset);
}

#[test]
fn render_keeps_explicit_cell_background_when_host_is_unknown() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"\x1b[48;2;68;85;102mhi\x1b[0m");
    }

    let frame = render_frame(&pane, 20, 5);
    let expected_bg = WireColor::Rgb(0x44, 0x55, 0x66);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "h");
    assert_eq!(frame_cell(&frame, 0, 0).bg, expected_bg);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 2, 0).bg, WireColor::Reset);
}

#[test]
fn render_preserves_palette_colors_instead_of_flattening_to_rgb() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(
            b"\x1b[31mR\x1b[0m \x1b[38;5;171mI\x1b[0m \x1b[48;5;4mB\x1b[0m \x1b[38;2;1;2;3mT",
        );
    }

    let frame = render_frame(&pane, 20, 5);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "R");
    assert_eq!(frame_cell(&frame, 0, 0).fg, WireColor::Indexed(1));
    assert_eq!(frame_cell(&frame, 2, 0).symbol, "I");
    assert_eq!(frame_cell(&frame, 2, 0).fg, WireColor::Indexed(171));
    assert_eq!(frame_cell(&frame, 4, 0).symbol, "B");
    assert_eq!(frame_cell(&frame, 4, 0).bg, WireColor::Indexed(4));
    assert_eq!(frame_cell(&frame, 6, 0).symbol, "T");
    assert_eq!(frame_cell(&frame, 6, 0).fg, WireColor::Rgb(1, 2, 3));
}

#[test]
fn render_preserves_palette_background_fill_cells() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"\x1b[48;5;4m\x1b[K");
    }

    let frame = render_frame(&pane, 20, 5);
    for x in 0..20 {
        assert_eq!(frame_cell(&frame, x, 0).symbol, " ");
        assert_eq!(frame_cell(&frame, x, 0).bg, WireColor::Indexed(4));
    }
}

#[test]
fn render_preserves_rgb_background_fill_cells() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"\x1b[48;2;17;34;51m\x1b[K");
    }

    let frame = render_frame(&pane, 20, 5);
    for x in 0..20 {
        assert_eq!(frame_cell(&frame, x, 0).symbol, " ");
        assert_eq!(frame_cell(&frame, x, 0).bg, WireColor::Rgb(17, 34, 51));
    }
}

#[test]
fn process_pty_bytes_does_not_advertise_unsupported_glyph_protocol() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1b_25a1;s\x1b\\");

    assert!(result.terminal_responses.is_empty());
}

#[test]
fn process_pty_bytes_returns_core_query_responses_without_queuing_input() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1b[6n");

    assert_eq!(result.terminal_responses.len(), 1);
    assert!(String::from_utf8_lossy(&result.terminal_responses[0]).contains('R'));
}

#[test]
fn color_scheme_queries_and_live_updates_follow_terminal_mode() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    assert!(
        pane.apply_host_terminal_appearance(Some(shepr_term::host::HostAppearance::Dark))
            .is_none()
    );
    let query = pane.process_pty_bytes(pane_id, b"\x1b[?996n");
    assert_eq!(
        query.terminal_responses,
        vec![Bytes::from_static(b"\x1b[?997;1n")]
    );

    pane.process_pty_bytes(pane_id, b"\x1b[?2031h");
    assert!(
        pane.apply_host_terminal_appearance(Some(shepr_term::host::HostAppearance::Dark))
            .is_none()
    );
    assert_eq!(
        pane.apply_host_terminal_appearance(Some(shepr_term::host::HostAppearance::Light)),
        Some(Bytes::from_static(b"\x1b[?997;2n"))
    );

    assert!(pane.apply_host_terminal_appearance(None).is_none());
    let unknown_query = pane.process_pty_bytes(pane_id, b"\x1b[?996n");
    assert!(unknown_query.terminal_responses.is_empty());
    assert!(
        pane.apply_host_terminal_appearance(Some(shepr_term::host::HostAppearance::Dark))
            .is_none()
    );

    pane.process_pty_bytes(pane_id, b"\x1bc");
    assert!(
        pane.apply_host_terminal_appearance(Some(shepr_term::host::HostAppearance::Light))
            .is_none()
    );
}

#[test]
fn unchanged_host_appearance_does_not_advance_render_revision() {
    let pane = PaneTerminal::new(shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    ));
    let initial_revision = pane.core.lock().expect("terminal core").content_revision;
    pane.apply_host_terminal_appearance(None);
    assert_eq!(
        pane.core.lock().expect("terminal core").content_revision,
        initial_revision
    );

    let appearance = Some(shepr_term::host::HostAppearance::Dark);

    pane.apply_host_terminal_appearance(appearance);
    let changed_revision = pane.core.lock().expect("terminal core").content_revision;
    assert!(changed_revision.changed_since(initial_revision));
    let mut one_mutation = initial_revision;
    one_mutation.advance();
    assert_eq!(changed_revision, one_mutation);

    pane.apply_host_terminal_appearance(appearance);
    let repeated_revision = pane.core.lock().expect("terminal core").content_revision;
    assert_eq!(repeated_revision, changed_revision);
}

#[test]
fn process_pty_bytes_returns_xtgettcap_truecolor_query_responses_without_queuing_input() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(
        pane_id,
        b"\x1bP+q5463;524742;73657472676266;73657472676262\x1b\\",
    );

    assert_eq!(
        result.terminal_responses,
        vec![
            expected_xtgettcap_response("5463", None),
            expected_xtgettcap_response("524742", Some(b"8")),
            expected_xtgettcap_response("73657472676266", Some(b"\\E[38:2:%p1%d:%p2%d:%p3%dm")),
            expected_xtgettcap_response("73657472676262", Some(b"\\E[48:2:%p1%d:%p2%d:%p3%dm")),
        ]
    );
}

#[test]
fn process_pty_bytes_returns_fragmented_c1_xtgettcap_once_in_order() {
    // Raw C1 bytes (0x90 here) are text/no-ops to the 7-bit vte parser
    // and never open a DCS: only the ESC-introduced form is a real
    // query. See the framing note atop `shepr-vt/src/scan.rs`.
    for (query, opens_dcs) in [
        (b"\x90+q5463;524742\x9c".as_slice(), false),
        (b"\x1bP+q5463;524742\x9c".as_slice(), true),
        (b"\x90+q5463;524742\x1b\\".as_slice(), false),
    ] {
        for fragmented in [false, true] {
            let terminal = shepr_vt::Terminal::new(
                shepr_core::geometry::PaneGeometry::cells_only(20, 5),
                shepr_core::scrollback::ScrollbackBudget::new(0),
            );
            let pane = PaneTerminal::new(terminal);
            let pane_id = shepr_test_fixtures::fixed_pane_id(1);
            pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
                background: Some(shepr_term::host::RgbColor {
                    r: 0,
                    g: 0x2b,
                    b: 0x36,
                }),
                ..Default::default()
            });
            let mut replies = pane
                .process_pty_bytes(pane_id, b"\x1b]11;?\x07")
                .terminal_responses;
            for chunk in query.chunks(if fragmented { 1 } else { query.len() }) {
                replies.extend(pane.process_pty_bytes(pane_id, chunk).terminal_responses);
            }
            replies.extend(
                pane.process_pty_bytes(pane_id, b"\x1b]11;?\x1b\\\x1bP+q5375\x1b\\")
                    .terminal_responses,
            );
            let expected = if opens_dcs {
                vec![
                    Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\"),
                    expected_xtgettcap_response("5463", None),
                    expected_xtgettcap_response("524742", Some(b"8")),
                    Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\"),
                    expected_xtgettcap_response("5375", None),
                ]
            } else {
                vec![
                    Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\"),
                    Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\"),
                    expected_xtgettcap_response("5375", None),
                ]
            };
            assert_eq!(
                replies, expected,
                "query={query:?}, fragmented={fragmented}"
            );
        }
    }
}

#[test]
fn process_pty_bytes_returns_split_xtgettcap_query_response() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1bP+q4");
    assert!(result.terminal_responses.is_empty());
    let result = pane.process_pty_bytes(pane_id, b"d73");
    assert!(result.terminal_responses.is_empty());
    // The parser ends DCS on ESC, before the final ST backslash.
    // Splitting ST must not lose the reply or emit it again on completion.
    let result = pane.process_pty_bytes(pane_id, b"\x1b");

    assert_eq!(
        result.terminal_responses,
        vec![expected_xtgettcap_response(
            "4D73",
            Some(b"\\E]52;%p1%s;%p2%s\\007")
        )]
    );
    let result = pane.process_pty_bytes(pane_id, b"\\");
    assert!(result.terminal_responses.is_empty());
}

#[test]
fn process_pty_bytes_orders_device_attribute_reply_before_following_xtgettcap_reply() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1b[c\x1bP+q5463\x1b\\");

    assert_eq!(result.terminal_responses.len(), 2);
    assert!(String::from_utf8_lossy(&result.terminal_responses[0]).contains('c'));
    assert_eq!(
        result.terminal_responses[1],
        expected_xtgettcap_response("5463", None)
    );
}

#[test]
fn process_pty_bytes_orders_xtgettcap_reply_before_following_device_attribute_reply() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1bP+q5463\x1b\\\x1b[c");

    assert_eq!(result.terminal_responses.len(), 2);
    assert_eq!(
        result.terminal_responses[0],
        expected_xtgettcap_response("5463", None)
    );
    assert!(String::from_utf8_lossy(&result.terminal_responses[1]).contains('c'));
}

#[test]
fn process_pty_bytes_orders_xtgettcap_reply_before_following_default_color_reply() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0x00,
            g: 0x2b,
            b: 0x36,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1bP+q5463\x1b\\\x1b]11;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![
            expected_xtgettcap_response("5463", None),
            Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\"),
        ]
    );
}

#[test]
fn host_theme_update_preserves_child_default_color_override() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;#112233\x07");
    assert!(result.terminal_responses.is_empty());

    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;?\x07");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:1111/2222/3333\x07")]
    );
}

#[test]
fn child_default_color_reset_restores_cached_host_color() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b]11;#112233\x07");
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        ..Default::default()
    });
    pane.process_pty_bytes(pane_id, b"\x1b]111\x07");
    assert!(!pane.has_transient_default_color_override());

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;?\x07");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:aaaa/bbbb/cccc\x1b\\")]
    );
}

#[test]
fn process_pty_bytes_recovers_xtgettcap_after_osc_bel_terminator() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1b]0;title\x07\x1bP+q5463\x1b\\");

    assert_eq!(
        result.terminal_responses,
        vec![expected_xtgettcap_response("5463", None)]
    );
}

#[test]
fn process_pty_bytes_orders_default_color_reset_reply_before_xtgettcap() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        background: Some(shepr_term::host::RgbColor {
            r: 0x00,
            g: 0x2b,
            b: 0x36,
        }),
        ..Default::default()
    });

    // OSC ends at the ESC of its string terminator, so the reply to the
    // query arrives with the chunk that carries that ESC.
    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;#112233\x07\x1b]111\x07\x1b]11;?\x1b");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\")]
    );
    let result = pane.process_pty_bytes(pane_id, b"\\\x1bP+q436f\x1b\\");

    assert_eq!(
        result.terminal_responses,
        vec![expected_xtgettcap_response("436F", Some(b"256"))]
    );
}

#[test]
fn process_pty_bytes_ignores_unknown_and_unsupported_xtgettcap_queries() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1bP+q6E6F7065;4D7\x1b\\");

    assert!(result.terminal_responses.is_empty());
}

#[test]
fn process_pty_bytes_returns_underline_color_xtgettcap_query_responses() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1bP+q5375;536D756C78;536574756C63\x1b\\");

    assert_eq!(
        result.terminal_responses,
        vec![
            expected_xtgettcap_response("5375", None),
            expected_xtgettcap_response("536D756C78", Some(b"\\E[4:%p1%dm")),
            expected_xtgettcap_response(
                "536574756C63",
                Some(b"\\E[58:2::%p1%{65536}%/%d:%p1%{256}%/%{255}%&%d:%p1%{255}%&%d%;m")
            ),
        ]
    );
}

#[test]
fn full_frame_preserves_every_underline_shape() {
    use shepr_vt::UnderlineStyle;
    for (sequence, shape) in [
        ("\x1b[4mU", UnderlineStyle::Single),
        ("\x1b[4:2mU", UnderlineStyle::Double),
        ("\x1b[4:3mU", UnderlineStyle::Curly),
        ("\x1b[4:4mU", UnderlineStyle::Dotted),
        ("\x1b[4:5mU", UnderlineStyle::Dashed),
        ("\x1b[4:3m\x1b[24mU", UnderlineStyle::None),
    ] {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(20, 5),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.write(sequence.as_bytes());
        let pane = PaneTerminal::new(terminal);

        let frame = render_frame(&pane, 20, 5);

        assert_eq!(frame.cells()[0].symbol, "U");
        assert_eq!(frame.cells()[0].style.underline, shape, "{sequence:?}");
        // The next cell is not underlined by the shape of the one before.
        assert_eq!(frame.cells()[1].style.underline, UnderlineStyle::None);
    }
}

#[test]
fn full_frame_links_cells_by_uri_in_one_table() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(
        b"\x1b]8;;https://a.example\x1b\\ab\x1b]8;;\x1b\\-\x1b]8;;https://b.example\x1b\\c\x1b]8;;\x1b\\\r\n\x1b]8;;https://a.example\x1b\\d\x1b]8;;\x1b\\",
    );
    let pane = PaneTerminal::new(terminal);

    let frame = render_frame(&pane, 20, 3);

    assert_eq!(
        frame.hyperlinks(),
        [
            "https://a.example".to_owned(),
            "https://b.example".to_owned()
        ]
    );
    let links = (0..20)
        .map(|x| frame_cell(&frame, x, 0).hyperlink)
        .collect::<Vec<_>>();
    assert_eq!(&links[..5], &[Some(0), Some(0), None, Some(1), None]);
    assert_eq!(frame_cell(&frame, 0, 1).hyperlink, Some(0));
    assert_eq!(frame_cell(&frame, 1, 1).hyperlink, None);
}

#[test]
fn full_frame_indexes_distinct_hyperlinks_and_existing_entries() {
    use std::fmt::Write as _;

    let mut input = String::new();
    for (index, symbol) in "abcdefghijklmnop".chars().enumerate() {
        write!(
            &mut input,
            "\x1b]8;;https://link-{index}.example\x1b\\{symbol}\x1b]8;;\x1b\\"
        )
        .expect("test input string accepts formatting");
    }
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(16, 1),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(input.as_bytes());
    let pane = PaneTerminal::new(terminal);
    let mut frame = FrameData::blank(16, 1).expect("test frame size is valid");
    frame
        .set_hyperlinks(vec![
            "https://link-0.example".to_owned(),
            "https://existing.example".to_owned(),
        ])
        .expect("no cell links yet");

    pane.render_into(&mut frame, Rect::new(0, 0, 16, 1));

    assert_eq!(frame.hyperlinks().len(), 17);
    assert_eq!(frame.hyperlinks()[0], "https://link-0.example");
    assert_eq!(frame.hyperlinks()[1], "https://existing.example");
    assert_eq!(frame_cell(&frame, 0, 0).hyperlink, Some(0));
    for x in 1..16 {
        assert_eq!(frame_cell(&frame, x, 0).hyperlink, Some(u32::from(x) + 1));
    }
}

#[test]
fn render_into_a_sub_rect_touches_only_that_rect_and_clips_to_the_frame() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(6, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"abcdef\r\nghijkl");
    let pane = PaneTerminal::new(terminal);
    let mut frame = FrameData::blank(8, 4).expect("test frame size is valid");
    for cell in frame.cells_mut() {
        cell.symbol = "#".into();
    }

    pane.render_into(&mut frame, Rect::new(1, 1, 6, 3));

    let row = |y: u16| {
        (0..8)
            .map(|x| frame_cell(&frame, x, y).symbol.as_str())
            .collect::<String>()
    };
    assert_eq!(row(0), "########");
    assert_eq!(row(1), "#abcdef#");
    assert_eq!(row(2), "#ghijkl#");
    assert_eq!(row(3), "#      #");

    // Larger than the frame: the overhang is dropped, not a panic.
    let mut small = FrameData::blank(4, 2).expect("test frame size is valid");
    pane.render_into(&mut small, Rect::new(0, 0, 6, 3));
    assert_eq!(frame_cell(&small, 3, 1).symbol, "j");
}

#[test]
fn process_pty_bytes_orders_default_color_reply_before_following_device_attribute_reply() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0x00,
            g: 0x2b,
            b: 0x36,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;?\x07\x1b[c");

    assert_eq!(result.terminal_responses.len(), 2);
    assert_eq!(
        result.terminal_responses[0],
        Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\")
    );
    assert!(String::from_utf8_lossy(&result.terminal_responses[1]).contains('c'));
}

#[test]
fn process_pty_bytes_returns_host_palette_color_without_queuing_input() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(
        shepr_term::host::TerminalTheme::default().with_palette_color(
            0,
            shepr_term::host::RgbColor {
                r: 0x11,
                g: 0x22,
                b: 0x33,
            },
        ),
    );

    let result = pane.process_pty_bytes(pane_id, b"\x1b]4;0;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]4;0;rgb:1111/2222/3333\x1b\\")]
    );
}

#[test]
fn opentui_256_palette_query_burst_uses_host_snapshot() {
    use std::fmt::Write as _;

    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let mut theme = shepr_term::host::TerminalTheme::default();
    let mut queries = String::new();
    for index in 0..=u8::MAX {
        theme = theme.with_palette_color(
            index,
            shepr_term::host::RgbColor {
                r: index,
                g: 0x22,
                b: 0x33,
            },
        );
        write!(queries, "\x1b]4;{index};?\x07").expect("writing into a String cannot fail");
    }
    pane.apply_host_terminal_theme(theme);

    let result = pane.process_pty_bytes(pane_id, queries.as_bytes());

    assert_eq!(result.terminal_responses.len(), 256);
    assert_eq!(
        result.terminal_responses[0],
        Bytes::from_static(b"\x1b]4;0;rgb:0000/2222/3333\x1b\\")
    );
    assert_eq!(
        result.terminal_responses[255],
        Bytes::from_static(b"\x1b]4;255;rgb:ffff/2222/3333\x1b\\")
    );
}

#[test]
fn child_palette_override_survives_host_refresh_until_reset() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(
        shepr_term::host::TerminalTheme::default().with_palette_color(
            7,
            shepr_term::host::RgbColor {
                r: 0x11,
                g: 0x22,
                b: 0x33,
            },
        ),
    );
    pane.process_pty_bytes(pane_id, b"\x1b]4;7;rgb:aa/bb/cc\x1b\\");

    pane.apply_host_terminal_theme(
        shepr_term::host::TerminalTheme::default().with_palette_color(
            7,
            shepr_term::host::RgbColor {
                r: 0x44,
                g: 0x55,
                b: 0x66,
            },
        ),
    );
    let overridden = pane.process_pty_bytes(pane_id, b"\x1b]4;7;?\x1b\\");
    assert_eq!(
        overridden.terminal_responses,
        vec![Bytes::from_static(b"\x1b]4;7;rgb:aaaa/bbbb/cccc\x1b\\")]
    );

    pane.process_pty_bytes(pane_id, b"\x1b]104;7\x1b\\");
    let reset = pane.process_pty_bytes(pane_id, b"\x1b]4;7;?\x1b\\");
    assert_eq!(
        reset.terminal_responses,
        vec![Bytes::from_static(b"\x1b]4;7;rgb:4444/5555/6666\x1b\\")]
    );
}

#[test]
fn process_pty_bytes_returns_split_palette_color_query_response() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let color = current_palette_color(&pane, 255);

    let result = pane.process_pty_bytes(pane_id, b"\x1b]4;25");
    assert!(result.terminal_responses.is_empty());
    // The OSC is complete at the ESC of its terminator.
    let result = pane.process_pty_bytes(pane_id, b"5;?\x1b");
    assert_eq!(
        result.terminal_responses,
        vec![expected_osc_rgb_response("4;255", color)]
    );
    let result = pane.process_pty_bytes(pane_id, b"\\");

    assert!(result.terminal_responses.is_empty());
}

#[test]
fn process_pty_bytes_ignores_malformed_and_preserves_multi_palette_queries() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(
            pane_id,
            b"\x1b]4;;?\x07\x1b]4;-1;?\x07\x1b]4;256;?\x07\x1b]4;0;?;1;?\x07\x1b]4;0;rgb:1111/2222/3333\x07",
        );

    // A multi-entry query is answered one entry per reply.
    assert_eq!(result.terminal_responses.len(), 2);
    assert!(result.terminal_responses[0].starts_with(b"\x1b]4;0;rgb:"));
    assert!(result.terminal_responses[1].starts_with(b"\x1b]4;1;rgb:"));
}

#[test]
fn process_pty_bytes_orders_palette_reply_before_following_terminal_replies() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let color = current_palette_color(&pane, 0);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0x00,
            g: 0x2b,
            b: 0x36,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]4;0;?\x07\x1b]11;?\x07\x1b[c");

    assert_eq!(result.terminal_responses.len(), 3);
    assert_eq!(
        result.terminal_responses[0],
        expected_osc_rgb_response("4;0", color)
    );
    assert_eq!(
        result.terminal_responses[1],
        Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\")
    );
    assert!(String::from_utf8_lossy(&result.terminal_responses[2]).contains('c'));
}

#[test]
fn process_pty_bytes_returns_default_color_query_responses_without_queuing_input() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0x00,
            g: 0x2b,
            b: 0x36,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:0000/2b2b/3636\x1b\\")]
    );
}

#[test]
fn process_pty_bytes_preserves_untracked_multi_color_query_responses() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0x65,
            g: 0x7b,
            b: 0x83,
        }),
        background: Some(shepr_term::host::RgbColor {
            r: 0xfd,
            g: 0xf6,
            b: 0xe3,
        }),
        ..Default::default()
    });

    let palette = pane.process_pty_bytes(pane_id, b"\x1b]4;0;?;1;?\x1b\\");
    let palette_response = palette.terminal_responses.concat();
    assert!(palette_response.starts_with(b"\x1b]4;0;rgb:"));
    assert_eq!(
        palette_response
            .windows(4)
            .filter(|window| *window == b"rgb:")
            .count(),
        2
    );

    let defaults = pane.process_pty_bytes(pane_id, b"\x1b]10;?;?;?\x1b\\");
    let default_response = defaults.terminal_responses.concat();
    assert!(
        default_response.starts_with(b"\x1b]10;rgb:"),
        "unexpected default-color report: {:?}",
        String::from_utf8_lossy(&default_response)
    );
    assert_eq!(
        default_response
            .windows(4)
            .filter(|window| *window == b"rgb:")
            .count(),
        3
    );
    let core = pane.core.lock().expect("test precondition");
    assert!(!has_default_color_override(&core.terminal));
    drop(core);
}

#[test]
fn process_pty_bytes_preserves_earlier_aggregate_palette_reply() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    let result = pane.process_pty_bytes(pane_id, b"\x1b]4;0;?;1;?\x1b\\\x1b]4;0;?\x1b\\");

    assert_eq!(result.terminal_responses.len(), 3);
    assert!(result.terminal_responses[0].starts_with(b"\x1b]4;0;rgb:"));
    assert!(result.terminal_responses[1].starts_with(b"\x1b]4;1;rgb:"));
    assert!(result.terminal_responses[2].starts_with(b"\x1b]4;0;rgb:"));
}

#[test]
fn process_pty_bytes_preserves_core_reply_for_child_color_override() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b]10;rgb:11/22/33\x07");
    let result = pane.process_pty_bytes(pane_id, b"\x1b]10;?\x1b\\");

    assert_eq!(result.terminal_responses.len(), 1);
    assert!(result.terminal_responses[0].starts_with(b"\x1b]10;rgb:1111/2222/3333"));
}

#[test]
fn process_pty_bytes_tracks_later_multi_value_color_set() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);

    pane.process_pty_bytes(pane_id, b"\x1b]10;?;rgb:44/55/66\x1b\\");

    let core = pane.core.lock().expect("test precondition");
    assert_eq!(
        core.terminal
            .default_color_override(shepr_vt::DefaultColor::Foreground),
        None
    );
    assert_eq!(
        core.terminal
            .default_color_override(shepr_vt::DefaultColor::Background),
        Some(rgb(0x44, 0x55, 0x66))
    );
}

#[test]
fn process_pty_bytes_returns_cursor_color_query_response_from_foreground_fallback() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0x65,
            g: 0x7b,
            b: 0x83,
        }),
        background: None,
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]12;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]12;rgb:6565/7b7b/8383\x1b\\")]
    );
}

#[test]
fn process_pty_bytes_returns_cursor_color_query_response_from_child_foreground() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0x65,
            g: 0x7b,
            b: 0x83,
        }),
        background: None,
        ..Default::default()
    });

    pane.process_pty_bytes(pane_id, b"\x1b]10;rgb:11/22/33\x07");
    let result = pane.process_pty_bytes(pane_id, b"\x1b]12;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]12;rgb:1111/2222/3333\x1b\\")]
    );
}

#[test]
fn process_pty_bytes_returns_explicit_cursor_color_query_response() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0x65,
            g: 0x7b,
            b: 0x83,
        }),
        background: None,
        ..Default::default()
    });

    pane.process_pty_bytes(pane_id, b"\x1b]12;rgb:11/22/33\x07");
    let result = pane.process_pty_bytes(pane_id, b"\x1b]12;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]12;rgb:1111/2222/3333\x1b\\")]
    );
}

#[test]
fn process_pty_bytes_returns_default_color_query_responses_in_order() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0x65,
            g: 0x7b,
            b: 0x83,
        }),
        background: Some(shepr_term::host::RgbColor {
            r: 0xfd,
            g: 0xf6,
            b: 0xe3,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07");

    assert_eq!(
        result.terminal_responses,
        vec![
            Bytes::from_static(b"\x1b]10;rgb:6565/7b7b/8383\x1b\\"),
            Bytes::from_static(b"\x1b]11;rgb:fdfd/f6f6/e3e3\x1b\\"),
            Bytes::from_static(b"\x1b]12;rgb:6565/7b7b/8383\x1b\\"),
        ]
    );
}

#[test]
fn process_pty_bytes_returns_split_default_color_query_response() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0xfd,
            g: 0xf6,
            b: 0xe3,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11");
    assert!(result.terminal_responses.is_empty());
    let result = pane.process_pty_bytes(pane_id, b";?\x1b");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:fdfd/f6f6/e3e3\x1b\\")]
    );
    let result = pane.process_pty_bytes(pane_id, b"\\");

    assert!(result.terminal_responses.is_empty());
}

#[test]
fn process_pty_bytes_returns_split_cursor_color_query_response() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0xfd,
            g: 0xf6,
            b: 0xe3,
        }),
        background: None,
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]12");
    assert!(result.terminal_responses.is_empty());
    let result = pane.process_pty_bytes(pane_id, b";?\x1b");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]12;rgb:fdfd/f6f6/e3e3\x1b\\")]
    );
    let result = pane.process_pty_bytes(pane_id, b"\\");

    assert!(result.terminal_responses.is_empty());
}

#[test]
fn process_pty_bytes_tracks_default_color_set_and_reset_before_replying() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.apply_host_terminal_theme(shepr_term::host::TerminalTheme {
        foreground: None,
        background: Some(shepr_term::host::RgbColor {
            r: 0xfd,
            g: 0xf6,
            b: 0xe3,
        }),
        ..Default::default()
    });

    let result = pane.process_pty_bytes(pane_id, b"\x1b]11;rgb:11/22/33\x07\x1b]11;?\x07");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:1111/2222/3333\x07")]
    );

    let result = pane.process_pty_bytes(pane_id, b"\x1b]111\x07\x1b]11;?\x07");
    assert_eq!(
        result.terminal_responses,
        vec![Bytes::from_static(b"\x1b]11;rgb:fdfd/f6f6/e3e3\x1b\\")]
    );
}

#[test]
fn render_leaves_host_default_background_transparent() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let host_theme = shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        background: Some(shepr_term::host::RgbColor {
            r: 0x11,
            g: 0x22,
            b: 0x33,
        }),
        ..Default::default()
    };
    pane.apply_host_terminal_theme(host_theme);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"hi");
    }

    let frame = render_frame(&pane, 20, 5);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "h");
    assert_eq!(frame_cell(&frame, 0, 0).fg, WireColor::Reset);
    assert_eq!(frame_cell(&frame, 0, 0).bg, WireColor::Reset);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 2, 0).fg, WireColor::Reset);
    assert_eq!(frame_cell(&frame, 2, 0).bg, WireColor::Reset);
}

#[test]
fn render_keeps_explicit_default_foreground_when_it_differs_from_host() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let host_theme = shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        background: Some(shepr_term::host::RgbColor {
            r: 0x11,
            g: 0x22,
            b: 0x33,
        }),
        ..Default::default()
    };
    pane.apply_host_terminal_theme(host_theme);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"\x1b]10;rgb:44/55/66\x1b\\hi");
    }

    let frame = render_frame(&pane, 20, 5);
    let expected_fg = WireColor::Rgb(0x44, 0x55, 0x66);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "h");
    assert_eq!(frame_cell(&frame, 0, 0).fg, expected_fg);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 2, 0).fg, expected_fg);
}

#[test]
fn render_keeps_explicit_default_background_when_it_differs_from_host() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let host_theme = shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        background: Some(shepr_term::host::RgbColor {
            r: 0x11,
            g: 0x22,
            b: 0x33,
        }),
        ..Default::default()
    };
    pane.apply_host_terminal_theme(host_theme);
    {
        let mut core = pane.core.lock().expect("test precondition");
        core.terminal.write(b"\x1b]11;rgb:44/55/66\x1b\\hi");
    }

    let frame = render_frame(&pane, 20, 5);
    let expected_bg = WireColor::Rgb(0x44, 0x55, 0x66);
    assert_eq!(frame_cell(&frame, 0, 0).symbol, "h");
    assert_eq!(frame_cell(&frame, 0, 0).bg, expected_bg);
    assert_eq!(frame_cell(&frame, 2, 0).symbol, " ");
    assert_eq!(frame_cell(&frame, 2, 0).bg, expected_bg);
}

#[test]
fn render_inverse_text_swaps_fg_and_resolved_bg_when_bg_is_transparent() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let host_theme = shepr_term::host::TerminalTheme {
        foreground: Some(shepr_term::host::RgbColor {
            r: 0xaa,
            g: 0xbb,
            b: 0xcc,
        }),
        background: Some(shepr_term::host::RgbColor {
            r: 0x11,
            g: 0x22,
            b: 0x33,
        }),
        ..Default::default()
    };
    pane.apply_host_terminal_theme(host_theme);
    {
        let mut core = pane.core.lock().expect("test precondition");
        // SGR 7 enables inverse/reverse video
        core.terminal.write(b"\x1b[7mhi\x1b[27m");
    }

    let frame = render_frame(&pane, 20, 5);
    let cell = frame_cell(&frame, 0, 0);
    assert_eq!(cell.symbol, "h");
    // After inverse: fg should be the resolved bg, bg should be the original fg.
    // fg is never WireColor::Reset here, which would be the same hue as bg.
    assert_eq!(cell.fg, WireColor::Rgb(0x11, 0x22, 0x33));
    assert_eq!(cell.bg, WireColor::Rgb(0xaa, 0xbb, 0xcc));
}

#[test]
fn trim_trailing_blank_rows_drops_empty_viewport_tail() {
    let mut rows = vec!["hello".to_string(), String::new(), "   ".to_string()];
    trim_trailing_blank_rows(&mut rows);
    assert_eq!(rows, vec!["hello".to_string()]);
}

#[test]
fn drawn_rows_cannot_be_read_from_a_later_screen() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"first");
    let pane = PaneTerminal::new(terminal);
    let mut frame = FrameData::blank(10, 3).expect("frame");
    let PaneDraw::Drawn { scroll, .. } = pane.render_into(&mut frame, Rect::new(0, 0, 10, 3))
    else {
        panic!("draw expected");
    };
    let row = scroll.viewport_top_row();
    let selection = shepr_vt::selection::Selection::line_range((), row, row);
    assert_eq!(
        pane.extract_selection(scroll.screen_generation, &selection, usize::MAX)
            .as_deref(),
        Ok("first")
    );
    pane.process_pty_bytes(shepr_test_fixtures::fixed_pane_id(1), b"\x1b[?1049hsecond");
    assert_eq!(
        pane.extract_selection(scroll.screen_generation, &selection, usize::MAX),
        Err(SelectionError::Read(
            TerminalCopyMotionError::ScreenReplaced
        ))
    );
}

#[test]
fn output_between_chunks_keeps_the_selection_unless_its_rows_are_lost() {
    let lines = crate::limits::SCAN_CHUNK_ROWS * 2;
    let scan = |disturb: &dyn Fn(&PaneTerminal)| {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(8, 3),
            shepr_core::scrollback::ScrollbackBudget::new(4_000_000),
        );
        write_numbered_lines(&mut terminal, lines);
        let generation = terminal.screen_generation();
        let pane = PaneTerminal::new(terminal);
        let bottom = AbsRow(0).saturating_add(lines);
        let selection = shepr_vt::selection::Selection::line_range((), bottom, AbsRow(0));
        let mut holds = 1;
        let text = pane.selection_with_yield(generation, &selection, usize::MAX, || {
            holds += 1;
            disturb(&pane);
        });
        assert_eq!(holds, 2);
        text
    };
    let write = |pane: &PaneTerminal, bytes: &[u8]| {
        pane.process_pty_bytes(shepr_test_fixtures::fixed_pane_id(1), bytes);
    };
    let expected = (0..lines)
        .map(|i| format!("{i:06}"))
        .collect::<Vec<_>>()
        .join("\n");
    // More output, and edits to selected rows still on the live screen.
    for bytes in [&b"more\r\nmore\r\nmore\r\nmore"[..], b"\x1b[H\x1b[2Kedited"] {
        assert_eq!(
            scan(&|pane| write(pane, bytes)).as_deref(),
            Ok(expected.as_str())
        );
    }
    assert_eq!(
        scan(&|pane| write(pane, b"\x1b[3J")),
        Err(SelectionError::Read(
            TerminalCopyMotionError::RowUnavailable
        ))
    );
    assert_eq!(
        scan(&|pane| write(pane, b"\x1b[?1049h\x1b[?1049l")),
        Err(SelectionError::Read(
            TerminalCopyMotionError::ScreenReplaced
        ))
    );
    assert_eq!(
        scan(&|pane| {
            pane.resize(shepr_core::geometry::PaneGeometry::cells_only(8, 6));
        }),
        Err(SelectionError::Changed)
    );
}

#[test]
fn selection_keeps_soft_spaces_and_internal_breaks_across_chunks() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(4_000_000),
    );
    let rows = crate::limits::SCAN_CHUNK_ROWS;
    terminal.write(&b"\r\n".repeat(rows - 1));
    terminal.write(b"abc     z\r\n\r\nend\r\n");
    let generation = terminal.screen_generation();
    let pane = PaneTerminal::new(terminal);
    let bottom = AbsRow(0).saturating_add(rows + 3);
    let selection = shepr_vt::selection::Selection::line_range((), AbsRow(0), bottom);
    let expected = format!("{}abc     z\n\nend", "\n".repeat(rows - 1));
    let mut holds = 1;
    let text = pane
        .selection_with_yield(generation, &selection, expected.len(), || {
            holds += 1;
            pane.set_scroll_offset_from_bottom(1);
        })
        .expect("scrolling preserves text");
    assert_eq!(holds, 2);
    assert_eq!(text, expected);
    assert_eq!(
        pane.extract_selection(generation, &selection, expected.len() - 1),
        Err(SelectionError::TooLarge(expected.len()))
    );
}

#[test]
fn search_drops_matches_when_the_screen_is_replaced_between_chunks() {
    let scan = |bytes: &[u8], cursor_row| {
        let mut terminal = shepr_vt::Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(10, 3),
            shepr_core::scrollback::ScrollbackBudget::new(4_000_000),
        );
        write_numbered_lines(&mut terminal, crate::limits::SCAN_CHUNK_ROWS);
        let generation = terminal.screen_generation();
        let pane = PaneTerminal::new(terminal);
        let request = terminal_text_search(
            "000000",
            true,
            TerminalSearchDirection::Forward,
            Point::new(cursor_row, 0),
            None,
            8,
        );
        pane.search_with_yield(generation, request, || {
            pane.process_pty_bytes(shepr_test_fixtures::fixed_pane_id(1), bytes);
        })
    };
    let (live, origin) = scan(b"rewrite", AbsRow(0)).expect("same screen");
    assert_eq!(origin, Some(AbsRow(0)));
    assert_eq!(live.matches.len(), 1);

    // Purging history evicts the first row, but leaves the live cursor
    // searchable. Its count can include rows that are no longer present.
    let bottom = AbsRow(0).saturating_add(crate::limits::SCAN_CHUNK_ROWS);
    let (_, origin) = scan(b"\x1b[3J", bottom).expect("cursor retained");
    assert_eq!(origin, None);
    assert_eq!(
        scan(b"\x1b[3J", AbsRow(0)),
        Err(TerminalCopyMotionError::RowUnavailable)
    );

    for bytes in [
        b"\x1b[?1049h".as_slice(),
        b"\x1b[?1049h\x1b[?1049l",
        b"\x1bc",
    ] {
        assert_eq!(
            scan(bytes, AbsRow(0)),
            Err(TerminalCopyMotionError::ScreenReplaced)
        );
    }
}

/// Once history is full every line of output evicts one; absolute rows still
/// name the lines they named before.
#[test]
fn absolute_rows_survive_eviction() {
    // One byte of budget buys the minimum history.
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    write_numbered_lines(&mut terminal, 1_100);
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    let position = pane.scroll_metrics().expect("test precondition");
    assert!(position.history_origin > AbsRow(0), "history must be full");
    assert_eq!(
        position.viewport_top_row(),
        position
            .history_origin
            .saturating_add(position.max_offset_from_bottom)
    );

    // Line i was written on absolute row i.
    let found = pane
        .search_text_window(
            position.screen_generation,
            terminal_text_search(
                "001050",
                true,
                TerminalSearchDirection::Forward,
                TerminalTextPoint {
                    row: position.history_origin,
                    col: 0,
                },
                None,
                8,
            ),
        )
        .expect("live rows")
        .0;
    assert_eq!(found.total, 1);
    let line = found.matches[0].start.row;
    assert_eq!(line, AbsRow(1_050));
    let selection = shepr_vt::selection::Selection::range(
        shepr_test_fixtures::fixed_pane_id(1),
        Point::new(line, 0),
        Point::new(line, 5),
    );
    assert_eq!(
        pane.extract_selection(position.screen_generation, &selection, usize::MAX)
            .as_deref(),
        Ok("001050")
    );

    for i in 1_100..1_150 {
        pane.process_pty_bytes(pane_id, format!("{i:06}\r\n").as_bytes());
    }
    assert_eq!(
        pane.scroll_metrics()
            .expect("test precondition")
            .history_origin,
        position.history_origin.saturating_add(50)
    );
    assert_eq!(
        pane.extract_selection(position.screen_generation, &selection, usize::MAX)
            .as_deref(),
        Ok("001050")
    );
    assert_eq!(
        pane.word_motion_target(
            TerminalTextPoint { row: line, col: 0 },
            TerminalWordMotion::NextEnd,
        ),
        Some(TerminalTextPoint { row: line, col: 5 })
    );
    let origin = pane
        .scroll_metrics()
        .expect("test precondition")
        .history_origin;

    // An evicted row is refused rather than read.
    let evicted = origin.saturating_sub(1);
    let gone = shepr_vt::selection::Selection::range(
        shepr_test_fixtures::fixed_pane_id(1),
        Point::new(evicted, 0),
        Point::new(evicted, 5),
    );
    assert_eq!(
        pane.extract_selection(position.screen_generation, &gone, usize::MAX),
        Err(SelectionError::Read(
            TerminalCopyMotionError::RowUnavailable
        ))
    );
    let cursor = Point::new(evicted, 0);
    for motion in [
        TerminalCopyMotion::Word(TerminalWordMotion::NextStart),
        TerminalCopyMotion::Paragraph(TerminalParagraphMotion::Next),
    ] {
        assert_eq!(
            pane.copy_motion(position.screen_generation, cursor, motion),
            Err(TerminalCopyMotionError::RowUnavailable)
        );
    }
    let search = terminal_text_search(
        "001050",
        true,
        TerminalSearchDirection::Forward,
        cursor,
        None,
        8,
    );
    assert_eq!(
        pane.search_text_window(position.screen_generation, search),
        Err(TerminalCopyMotionError::RowUnavailable)
    );
}

#[test]
fn paragraph_motion_finds_blank_rows_by_absolute_row() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    write_numbered_lines(&mut terminal, 1_100);
    terminal.write(b"\r\npara\r\ngraph");
    let pane = PaneTerminal::new(terminal);
    assert!(
        pane.scroll_metrics()
            .expect("test precondition")
            .history_origin
            > AbsRow(0),
        "history must be full"
    );
    // Rows: ..., 001099 on row 1099, blank on 1100, "para" on 1101.
    assert_eq!(
        pane.paragraph_motion_target(
            TerminalTextPoint {
                row: AbsRow(1_101),
                col: 5,
            },
            TerminalParagraphMotion::Previous,
        ),
        Some(TerminalTextPoint {
            row: AbsRow(1_100),
            col: 5
        })
    );
}

/// The streaming search reads the grid in chunks under short lock holds;
/// it must find exactly what a search of the whole buffer at once finds,
/// including a match whose soft-wrapped rows straddle a chunk boundary.
#[test]
fn chunked_search_matches_a_whole_buffer_search() {
    let mut terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1_000_000),
    );
    write_numbered_lines(&mut terminal, 2_046);
    terminal.write(b"abcdefghijklmnopqrstuvwxyz0123\r\n");
    for i in 3_000..3_100 {
        terminal.write(format!("{i:06}\r\n").as_bytes());
    }
    assert_eq!(
        terminal.history_origin(),
        AbsRow(0),
        "history must not be full"
    );
    let whole = OwnedTextBuffer::from_terminal(&terminal);
    let generation = terminal.screen_generation();
    let pane = PaneTerminal::new(terminal);

    let at = |row: u64| TerminalTextPoint {
        row: AbsRow(row),
        col: 0,
    };
    for (query, direction, cursor) in [
        ("00", TerminalSearchDirection::Forward, at(1_000)),
        ("00", TerminalSearchDirection::Backward, at(1_000)),
        ("00", TerminalSearchDirection::Forward, at(2_100)),
        ("00", TerminalSearchDirection::Backward, at(0)),
        (
            "abcdefghijklmnopqrstuvwxyz",
            TerminalSearchDirection::Forward,
            at(0),
        ),
        ("nothing", TerminalSearchDirection::Forward, at(0)),
    ] {
        let expected = whole.search_window(
            shepr_vt::ActiveScreen::Primary,
            terminal_text_search(query, true, direction, cursor, None, 16),
        );
        let actual = pane
            .search_text_window(
                generation,
                terminal_text_search(query, true, direction, cursor, None, 16),
            )
            .expect("live rows")
            .0;
        assert_eq!(actual, expected, "{query} {direction:?} from {cursor:?}");
    }
    let word = pane
        .search_text_window(
            generation,
            terminal_text_search(
                "abcdefghijklmnopqrstuvwxyz",
                true,
                TerminalSearchDirection::Forward,
                at(0),
                None,
                1,
            ),
        )
        .expect("live rows")
        .0;
    assert_eq!(
        (word.matches[0].start, word.matches[0].end),
        (
            TerminalTextPoint {
                row: AbsRow(2_046),
                col: 0
            },
            TerminalTextPoint {
                row: AbsRow(2_048),
                col: 5
            }
        )
    );
}

/// The window kept while matches stream past agrees with slicing the
/// complete match list, for every target position and window size.
#[test]
fn match_window_agrees_with_the_complete_match_list() {
    let all: Vec<TerminalTextMatch> = (0..40u64)
        .map(|row| TerminalTextMatch {
            start: TerminalTextPoint {
                row: AbsRow(row),
                col: 2,
            },
            end: TerminalTextPoint {
                row: AbsRow(row),
                col: 4,
            },
            source_fingerprint: row,
            scan_cols: 10,
            scan_screen: shepr_vt::ActiveScreen::Primary,
        })
        .collect();
    let complete = |direction: TerminalSearchDirection, origin: TerminalTextPoint, limit: usize| {
        let mut target = None;
        for (index, text_match) in all.iter().enumerate() {
            match direction {
                TerminalSearchDirection::Forward
                    if target.is_none() && text_match.start > origin =>
                {
                    target = Some(index);
                }
                TerminalSearchDirection::Backward if text_match.end < origin => {
                    target = Some(index);
                }
                _ => {}
            }
        }
        let total = all.len();
        let target = target.unwrap_or(match direction {
            TerminalSearchDirection::Forward => 0,
            TerminalSearchDirection::Backward => total - 1,
        });
        let retained = limit.min(total);
        let start = target.saturating_sub(retained / 2).min(total - retained);
        TerminalSearchWindow {
            matches: all[start..start + retained].to_vec(),
            current: Some(TerminalSearchPosition {
                window_index: target - start,
                global_index: target,
            }),
            total,
        }
    };
    for direction in [
        TerminalSearchDirection::Forward,
        TerminalSearchDirection::Backward,
    ] {
        for origin_row in [0u64, 1, 7, 20, 38, 39, 45] {
            for origin_col in [0u16, 3, 9] {
                for limit in [1usize, 2, 3, 7, 16, 39, 40, 100] {
                    let origin = TerminalTextPoint {
                        row: AbsRow(origin_row),
                        col: origin_col,
                    };
                    let mut window = MatchWindow {
                        direction,
                        origin,
                        limit,
                        total: 0,
                        target: None,
                        first: Vec::new(),
                        recent: VecDeque::new(),
                        boundary: None,
                        after: Vec::new(),
                    };
                    for text_match in &all {
                        window.push(*text_match);
                    }
                    assert_eq!(
                        window.finish(),
                        complete(direction, origin, limit),
                        "{direction:?} from {origin:?}, limit {limit}"
                    );
                }
            }
        }
    }
}

/// A full render draws every row and must not consume the dirty rows
/// the next patch still has to send.
#[test]
fn full_render_leaves_dirty_rows_for_the_next_patch() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 4),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.collect_dirty_patch(8, 4);
    pane.process_pty_bytes(pane_id, b"\x1b[2;1HX");

    render_frame(&pane, 8, 4);

    let TerminalDirtyPatchOutcome::Patch(patch) = pane.collect_dirty_patch(8, 4) else {
        panic!("the row written before the render must still be sent");
    };
    assert!(patch.rows.iter().any(|row| row.y == 1));
}

/// Rows below a patch's area stay dirty, and so does the overall state:
/// a taller patch later still sends them.
#[test]
fn rows_below_a_patch_area_are_sent_by_a_later_taller_patch() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 6),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.collect_dirty_patch(8, 6);
    pane.process_pty_bytes(pane_id, b"\x1b[2;3HX\x1b[5;4HY");

    let TerminalDirtyPatchOutcome::Patch(short) = pane.collect_dirty_patch(8, 3) else {
        panic!("expected a patch");
    };
    assert_eq!(short.rows.iter().map(|row| row.y).collect::<Vec<_>>(), [1]);
    assert!(
        !matches!(
            pane.collect_dirty_patch(8, 3),
            TerminalDirtyPatchOutcome::Clean
        ),
        "a row is still waiting below the area"
    );
    let TerminalDirtyPatchOutcome::Patch(tall) = pane.collect_dirty_patch(8, 6) else {
        panic!("expected a patch");
    };
    assert_eq!(tall.rows.iter().map(|row| row.y).collect::<Vec<_>>(), [4]);
    assert!(matches!(
        pane.collect_dirty_patch(8, 6),
        TerminalDirtyPatchOutcome::Clean
    ));
}

#[test]
fn default_color_changes_ask_for_an_owner_only_while_an_override_stands() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = PaneTerminal::new(terminal);
    let mut core = pane.core.lock().expect("test precondition");
    core.terminal.write(b"\x1b]11;rgb:10/20/30\x07");
    let first_set = core.terminal.take_effects().default_color_set;
    let generation = note_default_color_change(&mut core, first_set).expect("an override was set");
    assert_ne!(generation, DefaultColorGeneration::default());
    assert_eq!(core.default_color_generation, generation);
    // Nothing new since.
    let no_new_set = core.terminal.take_effects().default_color_set;
    assert_eq!(note_default_color_change(&mut core, no_new_set), None);

    core.transient_default_color_owner_pgid =
        Some(shepr_platform::Pgid::new(42).expect("test group"));
    core.terminal.write(b"\x1b]111\x07");
    let reset_set = core.terminal.take_effects().default_color_set;
    assert_eq!(note_default_color_change(&mut core, reset_set), None);
    assert_eq!(core.transient_default_color_owner_pgid, None);
}

#[test]
fn live_text_reads_the_active_screen() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100_000),
    );
    let pane = PaneTerminal::new(terminal);
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    pane.process_pty_bytes(pane_id, b"one\r\ntwo\r\nthree\r\nfour\r\nfive");

    let primary = pane.visible_text();
    assert!(primary.contains("five"), "{primary:?}");

    pane.process_pty_bytes(pane_id, b"\x1b[?1049h\x1b[2J\x1b[Hframe");
    let alternate = pane.visible_text();
    assert!(alternate.contains("frame"), "{alternate:?}");
    assert!(!alternate.contains("five"), "{alternate:?}");
}

#[test]
fn a_core_poisoned_off_the_reader_is_reported_to_the_reader() {
    let terminal = shepr_vt::Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let pane = std::sync::Arc::new(PaneTerminal::new(terminal));
    let pane_id = shepr_test_fixtures::fixed_pane_id(1);
    assert!(
        pane.try_process_pty_bytes_at(pane_id, b"before", Instant::now())
            .is_ok()
    );
    assert!(!pane.core_poisoned());

    // A render or API read panicking while it holds the core lock.
    let poisoner = std::sync::Arc::clone(&pane);
    let joined = std::thread::spawn(move || {
        let _core = poisoner.core.lock();
        panic!("panic while holding the core lock");
    })
    .join();
    assert!(joined.is_err(), "test precondition");

    // Visible without any output, for the actor's idle check.
    assert!(pane.core_poisoned());
    assert!(
        pane.try_process_pty_bytes_at(pane_id, b"after", Instant::now())
            .is_err()
    );
    assert_eq!(pane.synchronized_output_state(), SyncState::Poisoned);
}
