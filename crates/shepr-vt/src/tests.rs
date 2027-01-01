use super::*;
use crate::handler::KeyboardStacks;
use crate::limits::{
    KEYBOARD_MODE_STACK_MAX_DEPTH, MAX_CLIPBOARD_BYTES, MAX_OSC_BYTES, MAX_OSC_RAW_BYTES,
    MAX_TITLE_BYTES,
};
use alacritty_terminal::term::cell::Cell;
use shepr_core::scrollback::{ESTIMATED_CELL_BYTES, MIN_HISTORY_LINES};

/// The screen point shown at viewport row `row`: screen rows count from the
/// oldest retained line, so the viewport starts below the history that is not
/// scrolled into view.
fn viewport_point(terminal: &Terminal, col: u16, row: u16) -> Point<ScreenRow> {
    let top = terminal.scrollbar().viewport_start().0;
    Point::new(ScreenRow(top + usize::from(row)), col)
}

fn sr(col: u16, row: usize) -> Point<ScreenRow> {
    Point::new(ScreenRow(row), col)
}

#[test]
fn region_scroll_keeps_oldest_viewport_inside_history() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 4),
        ScrollbackBudget::new(2_000_000),
    );
    terminal.write(b"x\x1b[S");
    terminal.set_scroll_offset_from_bottom(1);
    terminal.write(b"\x1b[2;4r\x1b[S");
    assert_eq!(terminal.emu.term.grid().display_offset(), 1);
    terminal.write(&b"\x1b[S".repeat(1000));
    let grid = terminal.emu.term.grid();
    assert_eq!(grid.history_size(), 1);
    assert_eq!(grid.display_offset(), 1);
    assert_eq!(grid[Line(-1)][Column(0)].c, 'x');
}

#[test]
fn delete_stops_at_right_margin_and_erase_above_includes_first_row() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 4),
        ScrollbackBudget::new(0),
    );
    terminal.write(b"ABCDEFGH\x1b[6G\x1b[5P");
    let row = &terminal.emu.term.grid()[Line(0)];
    assert_eq!(row[Column(4)].c, 'E');
    assert_eq!(row[Column(5)].c, ' ');

    terminal.write(b"\x1b[2;1Hxy\x1b[2;1H\x1b[1J");
    let grid = terminal.emu.term.grid();
    assert_eq!(grid[Line(0)][Column(0)].c, ' ');
    assert_eq!(grid[Line(1)][Column(0)].c, ' ');
    assert_eq!(grid[Line(1)][Column(1)].c, 'y');
}

#[test]
fn color_scheme_appearance_splits_at_the_gamma_encoded_midpoint() {
    let grey = |value| RgbColor {
        r: value,
        g: value,
        b: value,
    };
    assert_eq!(grey(127).appearance(), ColorScheme::Dark);
    assert_eq!(grey(128).appearance(), ColorScheme::Light);
    assert_eq!(grey(150).appearance(), ColorScheme::Light);
}

fn screen_row_cells(
    terminal: &Terminal,
    row: ScreenRow,
) -> (RowWrap, Vec<(u16, CellWide, String)>) {
    let mut scratch = String::new();
    let mut cells = Vec::new();
    let wrap = terminal
        .visit_screen_row_text(row, &mut scratch, |col, wide, text| {
            cells.push((col, wide, text.to_owned()));
        })
        .expect("screen row is retained");
    (wrap, cells)
}

fn write_numbered_lines(terminal: &mut Terminal, count: usize) {
    for i in 0..count {
        terminal.write(format!("{i:06}\r\n").as_bytes());
    }
}

fn write_padded_lines(terminal: &mut Terminal, count: usize, width: usize) {
    let line = format!("{}\r\n", "x".repeat(width));
    terminal.write(line.repeat(count).as_bytes());
}

fn core_replies(terminal: &mut Terminal) -> Vec<Vec<u8>> {
    terminal
        .take_pty_responses()
        .into_iter()
        .filter_map(PtyResponse::into_core_bytes)
        .collect()
}

fn first_rendered_row_text(terminal: &Terminal) -> String {
    let mut render_state = RenderState::new();
    render_state.update(terminal);
    let mut cell_text = String::new();
    let mut row_text = String::new();

    let row = render_state.iter_rows().next().expect("terminal has rows");
    for cells in row.cells() {
        cells.grapheme_text_into(&mut cell_text);
        // alacritty cannot tell a printed space from a blank cell, so both come
        // back empty; only wide-char spacers really contribute no text.
        if cell_text.is_empty() && cells.wide() == CellWide::Narrow {
            row_text.push(' ');
        } else {
            row_text.push_str(&cell_text);
        }
    }
    row_text.trim_end().to_owned()
}

#[test]
fn scrollback_policy_estimates_the_emulators_real_cell_size() {
    assert_eq!(ESTIMATED_CELL_BYTES, mem::size_of::<Cell>());
}

#[test]
fn terminal_regression_history_purge_restores_the_wide_panes_scrollback_budget() {
    const MAX_SCROLLBACK_BYTES: usize = 2_000_000;
    const NARROW_COLS: u16 = 20;
    const WIDE_COLS: u16 = 200;
    const INITIAL_LINES: usize = 2_500;
    let budget = ScrollbackBudget::new(MAX_SCROLLBACK_BYTES);
    let wide_budget = budget.lines_at(usize::from(WIDE_COLS)).get();
    assert!(wide_budget < INITIAL_LINES);
    assert!(budget.lines_at(usize::from(NARROW_COLS)).get() > wide_budget);

    for purge in 0..3 {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(NARROW_COLS, 3),
            shepr_core::scrollback::ScrollbackBudget::new(MAX_SCROLLBACK_BYTES),
        );
        terminal.write("x\r\n".repeat(INITIAL_LINES).as_bytes());
        terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
            WIDE_COLS,
            3,
            shepr_core::geometry::CellPx::new(8, 16),
        ));
        assert!(terminal.scrollback_rows() > wide_budget);

        let refill = "x\r\n".repeat(wide_budget + 32);
        match purge {
            0 => terminal.write(format!("\x1b[3J{refill}").as_bytes()),
            1 => terminal.write(format!("\x1bc{refill}").as_bytes()),
            _ => {
                assert_eq!(terminal.clear_screen(), ClearScreenOutcome::Cleared);
                terminal.write(refill.as_bytes());
            }
        }
        assert_eq!(terminal.scrollback_rows(), wide_budget);
    }
}

#[test]
fn unicode_width_helpers_match_terminal_layout_rules() {
    assert_eq!(unicode_codepoint_width('A'), 1);
    assert_eq!(unicode_codepoint_width('\u{301}'), 0);
    assert_eq!(unicode_codepoint_width('\u{ff9e}'), 1);
    assert_eq!(unicode_codepoint_width('\u{ff9f}'), 1);
    assert_eq!(unicode_codepoint_width('界'), 2);
    assert_eq!(unicode_text_width("\u{263a}\u{fe0f}"), 1);
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    assert_eq!(unicode_text_width(family), 6);
    assert_eq!(unicode_text_width("ｶﾞx"), 3);
    assert_eq!(
        unicode_display_units(family).collect::<Vec<_>>(),
        vec![
            ("\u{1f468}\u{200d}", 2),
            ("\u{1f469}\u{200d}", 2),
            ("\u{1f467}", 2),
        ]
    );
}

#[test]
fn focus_encoding_matches_expected_sequences() {
    assert_eq!(encode_focus(FocusEvent::Gained), b"\x1b[I");
    assert_eq!(encode_focus(FocusEvent::Lost), b"\x1b[O");
}

#[test]
fn terminal_reports_pty_responses_and_pwd_changes() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );

    terminal.write(b"\x1b[6n\x1b]7;file:///tmp/shepr\x07");

    let output = core_replies(&mut terminal).concat();
    assert_eq!(output, b"\x1b[1;1R");
    assert_eq!(
        terminal.take_effects().pwd_changes,
        [WorkingDirectoryReport::Uri(b"file:///tmp/shepr".to_vec())]
    );
}

#[test]
fn modes_and_kitty_flags_follow_terminal_state() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1h");
    terminal.write(b"\x1b[>1u\x1b[?1000h\x1b[?1006h");
    terminal.write(b"\x1b[?12h\x1b[?1042h");

    assert!(terminal.mode_get(DecMode::ApplicationCursorKeys));
    assert!(terminal.mode_get(DecMode::CursorBlink));
    assert!(terminal.mode_get(DecMode::UrgencyHints));
    assert_eq!(
        terminal.kitty_keyboard_flags(),
        KittyKeyboardFlags::DISAMBIGUATE
    );
    assert!(terminal.mouse_tracking_enabled());
    assert!(terminal.mode_get(DecMode::MousePressRelease));
    assert!(terminal.mode_get(DecMode::MouseSgr));
    assert_eq!(
        terminal.mouse_protocol(),
        Some(MouseProtocol {
            mode: MouseProtocolMode::PressRelease,
            encoding: MouseEncoding::Sgr,
        })
    );
    assert!(!terminal.input_modes().pixel_mouse().requested());

    // X10 replaces the other tracking modes; enabling 1003 cancels X10 again.
    terminal.write(b"\x1b[?9h");
    assert!(terminal.mode_get(DecMode::X10Mouse));
    assert!(!terminal.mode_get(DecMode::MousePressRelease));
    assert!(terminal.mouse_tracking_enabled());
    assert_eq!(
        terminal.mouse_protocol().map(|protocol| protocol.mode),
        Some(MouseProtocolMode::Press)
    );
    terminal.write(b"\x1b[?1003h");
    assert!(!terminal.mode_get(DecMode::X10Mouse));
    assert!(terminal.mode_get(DecMode::MouseAnyMotion));
    terminal.write(b"\x1b[?1016h");
    let input_modes = terminal.input_modes();
    assert_eq!(
        input_modes.mouse_protocol(),
        Some(MouseProtocol {
            mode: MouseProtocolMode::AnyMotion,
            encoding: MouseEncoding::Sgr,
        })
    );
    assert!(input_modes.pixel_mouse().requested());

    terminal.write(b"\x1b[<u");
    terminal.write(b"\x1b[?12l\x1b[?1042l");
    assert!(!terminal.mode_get(DecMode::CursorBlink));
    assert!(!terminal.mode_get(DecMode::UrgencyHints));
    assert!(terminal.kitty_keyboard_flags().is_empty());
}

#[test]
fn adapter_modes_answer_decrqm_and_reset_on_ris() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1005h\x1b[?1016h");
    assert!(!terminal.mode_get(DecMode::MouseUtf8));
    assert!(terminal.mode_get(DecMode::MouseSgrPixels));
    terminal.write(b"\x1b[?1005h");
    assert!(terminal.mode_get(DecMode::MouseUtf8));
    assert!(!terminal.mode_get(DecMode::MouseSgrPixels));

    terminal.write(b"\x1b[?1016h\x1b[?1016$p\x1b[?2031$p\x1b[?1004$p");
    assert_eq!(
        core_replies(&mut terminal),
        vec![
            b"\x1b[?1016;1$y".to_vec(),
            b"\x1b[?2031;2$y".to_vec(),
            b"\x1b[?1004;2$y".to_vec(),
        ]
    );

    terminal.write(b"\x1b[?2031h\x1bc");
    assert!(!terminal.mode_get(DecMode::ColorSchemeReport));
    assert!(!terminal.mode_get(DecMode::MouseSgrPixels));
}

#[test]
fn replies_keep_byte_order_across_core_and_adapter_sources() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.set_color_scheme(Some(ColorScheme::Light));
    terminal.write(b"\x1b[5n\x1bP+q5463\x1b\\\x1b[?996n\x1b]10;?\x07\x1b[c");
    let replies = terminal.take_pty_responses();
    assert_eq!(replies.len(), 5);
    assert!(matches!(&replies[0], PtyResponse::Bytes(bytes) if bytes == b"\x1b[0n"));
    assert!(matches!(&replies[1], PtyResponse::Bytes(bytes) if bytes == b"\x1bP1+r5463\x1b\\"));
    assert!(matches!(&replies[2], PtyResponse::Bytes(bytes) if bytes == b"\x1b[?997;2n"));
    match &replies[3] {
        PtyResponse::ColorQuery(query) => {
            assert_eq!(query.target(), ColorQueryTarget::Foreground);
            // Nothing set a foreground yet.
            assert_eq!(query.core_color(), None);
            assert_eq!(
                query.encode(RgbColor {
                    r: 0x11,
                    g: 0x22,
                    b: 0x33
                }),
                b"\x1b]10;rgb:1111/2222/3333\x07"
            );
        }
        other => panic!("expected colour query, got {other:?}"),
    }
    assert!(matches!(&replies[4], PtyResponse::Bytes(bytes) if bytes.ends_with(b"c")));
}

#[test]
fn color_queries_report_child_overrides_and_palette_defaults() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b]11;rgb:12/34/56\x07\x1b]11;?\x1b\\\x1b]4;1;?\x07");
    let replies = terminal.take_pty_responses();
    assert_eq!(replies.len(), 2);
    let PtyResponse::ColorQuery(background) = &replies[0] else {
        panic!("expected background query");
    };
    assert_eq!(
        background.core_color(),
        Some(RgbColor {
            r: 0x12,
            g: 0x34,
            b: 0x56
        })
    );
    let PtyResponse::ColorQuery(palette) = &replies[1] else {
        panic!("expected palette query");
    };
    assert_eq!(palette.target(), ColorQueryTarget::Palette(1));
    assert_eq!(palette.core_color(), Some(default_palette()[1]));
}

#[test]
fn terminal_regression_color_queries_capture_their_stream_position() {
    let host_foreground = RgbColor { r: 1, g: 2, b: 3 };
    let host_background = RgbColor { r: 4, g: 5, b: 6 };
    let child_background = RgbColor {
        r: 0x11,
        g: 0x22,
        b: 0x33,
    };
    let child_palette = RgbColor {
        r: 0xaa,
        g: 0xbb,
        b: 0xcc,
    };
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.set_default_colors(Some(host_foreground), Some(host_background));

    terminal.write(
        b"\x1b]11;?\x07\x1b]11;rgb:11/22/33\x07\x1b]11;?\x07\
          \x1b]4;1;?\x07\x1b]4;1;rgb:aa/bb/cc\x07\x1b]4;1;?\x07",
    );
    let replies = terminal.take_pty_responses();
    let queries: Vec<_> = replies
        .into_iter()
        .map(|reply| match reply {
            PtyResponse::ColorQuery(query) => {
                (query.target(), query.core_color(), query.child_override())
            }
            other => panic!("expected colour query, got {other:?}"),
        })
        .collect();
    assert_eq!(
        queries,
        vec![
            (ColorQueryTarget::Background, Some(host_background), false),
            (ColorQueryTarget::Background, Some(child_background), true),
            (
                ColorQueryTarget::Palette(1),
                Some(default_palette()[1]),
                false
            ),
            (ColorQueryTarget::Palette(1), Some(child_palette), false),
        ]
    );

    terminal.write(b"\x1b]111\x07");
    terminal.take_pty_responses();
    terminal.write(b"\x1b[?2026h\x1b]11;?\x07\x1b]11;rgb:11/22/33\x07\x1b]11;?\x07\x1b[?2026l");
    let replies = terminal.take_pty_responses();
    let queries: Vec<_> = replies
        .into_iter()
        .map(|reply| match reply {
            PtyResponse::ColorQuery(query) => (query.core_color(), query.child_override()),
            other => panic!("expected colour query, got {other:?}"),
        })
        .collect();
    assert_eq!(
        queries,
        vec![
            (Some(host_background), false),
            (Some(child_background), true)
        ]
    );
}

#[test]
fn pixel_size_reports_need_pixel_geometry_but_character_size_does_not() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[14t\x1b[16t\x1b[18t");
    assert_eq!(core_replies(&mut terminal), vec![b"\x1b[8;24;80t".to_vec()]);

    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(9, 18),
    ));
    terminal.write(b"\x1b[14t\x1b[16t\x1b[18t");
    assert_eq!(
        core_replies(&mut terminal),
        vec![
            b"\x1b[4;432;720t".to_vec(),
            b"\x1b[6;18;9t".to_vec(),
            b"\x1b[8;24;80t".to_vec(),
        ]
    );
}

/// Pixel replies are bounded by the same u16 geometry reported by TIOCGWINSZ.
#[test]
fn text_area_pixel_report_matches_winsize_limits_for_large_cells() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(
            shepr_core::geometry::CellPx::MAX_DIMENSION,
            shepr_core::geometry::CellPx::MAX_DIMENSION,
        ),
    ));
    terminal.write(b"\x1b[14t\x1b[?2048h");
    assert_eq!(
        core_replies(&mut terminal),
        vec![
            b"\x1b[4;65535;65535t".to_vec(),
            b"\x1b[48;24;80;65535;65535t".to_vec(),
        ]
    );
}

/// `CSI 16 t` answers the pitch of the extent the child was told, so a clamped
/// extent still divides back to the reported cell.
#[test]
fn cell_size_query_answers_the_published_pitch() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(
            shepr_core::geometry::CellPx::MAX_DIMENSION,
            shepr_core::geometry::CellPx::MAX_DIMENSION,
        ),
    ));
    terminal.write(b"\x1b[14t\x1b[16t");
    assert_eq!(
        core_replies(&mut terminal),
        vec![
            b"\x1b[4;65535;65535t".to_vec(),
            format!("\x1b[6;{};{}t", 65535 / 24, 65535 / 80).into_bytes(),
        ]
    );
}

/// The input modes carry the 1016 bit together with the extent the child was
/// told, read through the one `Terminal::pixel_mouse`.
#[test]
fn input_modes_carry_the_pixel_extent_with_the_1016_bit() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?1016h");
    assert!(terminal.pixel_mouse().requested());
    assert_eq!(terminal.pixel_mouse().extent(), None);
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(9, 18),
    ));
    let extent = terminal.pixel_mouse().extent().expect("cell known");
    assert_eq!((extent.width().get(), extent.height().get()), (720, 432));
    assert_eq!(terminal.input_modes().pixel_mouse(), terminal.pixel_mouse());
}

/// vte buffers a synchronized update and replays it at ESU; mode changes and
/// replies the adapter handles must follow the replayed order, not arrival.
#[test]
fn adapter_modes_and_replies_keep_byte_order_inside_synchronized_updates() {
    // X10 set after 1000 replaces it, even when both arrive inside a frame.
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?2026h\x1b[?1000h\x1b[?9h\x1b[?2026l");
    assert!(terminal.mode_get(DecMode::X10Mouse));
    assert!(!terminal.mode_get(DecMode::MousePressRelease));

    // DECRQM reports the state at its own position in the frame.
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?2026h\x1b[?1016$p\x1b[?1016h\x1b[?1016$p\x1b[?2026l");
    assert_eq!(
        core_replies(&mut terminal),
        vec![b"\x1b[?1016;2$y".to_vec(), b"\x1b[?1016;1$y".to_vec()]
    );

    // RIS inside a frame resets adapter modes set before it, not after it.
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?2026h\x1b[?2031h\x1bc\x1b[?1016h\x1b[?2026l");
    assert!(!terminal.mode_get(DecMode::ColorSchemeReport));
    assert!(terminal.mode_get(DecMode::MouseSgrPixels));

    // The in-band resize report follows a DSR requested earlier in the frame,
    // and nothing is answered before ESU.
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(9, 18),
    ));
    terminal.write(b"\x1b[?2026h\x1b[5n\x1b[?2048h");
    assert!(core_replies(&mut terminal).is_empty());
    terminal.write(b"\x1b[?2026l");
    assert_eq!(
        core_replies(&mut terminal),
        vec![b"\x1b[0n".to_vec(), b"\x1b[48;24;80;432;720t".to_vec()]
    );
}

#[test]
fn modify_other_keys_level_is_reported() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 2),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?4m\x1b[>4;2m\x1b[?4m");
    assert_eq!(
        core_replies(&mut terminal),
        vec![b"\x1b[>4;0m".to_vec(), b"\x1b[>4;2m".to_vec()]
    );
}

#[test]
fn in_band_resize_reports_on_enable_and_resize() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 24),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        24,
        shepr_core::geometry::CellPx::new(9, 18),
    ));
    terminal.write(b"\x1b[?2048h");
    assert_eq!(
        core_replies(&mut terminal),
        vec![b"\x1b[48;24;80;432;720t".to_vec()]
    );
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        100,
        40,
        shepr_core::geometry::CellPx::new(9, 18),
    ));
    assert_eq!(
        core_replies(&mut terminal),
        vec![b"\x1b[48;40;100;720;900t".to_vec()]
    );
}

#[test]
fn synchronized_output_buffers_until_end_or_timeout() {
    let start = Instant::now();
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write_at(b"\x1b[?2026hhidden", start);
    assert!(terminal.mode_get(DecMode::SynchronizedOutput));
    let deadline = start + std::time::Duration::from_millis(150);
    assert_eq!(terminal.synchronized_output_deadline(), Some(deadline));
    assert!(!terminal.tick(deadline - std::time::Duration::from_millis(1)));
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 19, 0)
            )
            .expect("test precondition"),
        ""
    );

    terminal.write_at(
        b"\x1b[?2026l",
        deadline - std::time::Duration::from_millis(1),
    );
    assert!(!terminal.mode_get(DecMode::SynchronizedOutput));
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 19, 0)
            )
            .expect("test precondition"),
        "hidden"
    );

    let second_start = deadline + std::time::Duration::from_millis(1);
    terminal.write_at(b"\x1b[?2026h forgotten", second_start);
    let second_deadline = second_start + std::time::Duration::from_millis(150);
    assert_eq!(
        terminal.synchronized_output_deadline(),
        Some(second_deadline)
    );
    assert!(terminal.tick(second_deadline));
    assert!(!terminal.mode_get(DecMode::SynchronizedOutput));
    assert!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 19, 0)
            )
            .expect("test precondition")
            .contains("forgotten")
    );
}

#[test]
fn terminal_selection_text_unwraps_soft_wrapped_selection() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("1ABCD2EFGH3IJKL".as_bytes());

    let text = terminal
        .selection_text(
            viewport_point(&terminal, 0, 1),
            viewport_point(&terminal, 2, 2),
        )
        .expect("test precondition");
    assert_eq!(text, "2EFGH3IJ");
}

#[test]
fn selection_keeps_wrapped_padding_and_drops_trailing_blank_rows() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 260),
        ScrollbackBudget::new(0),
    );
    let wrapped = "abc  ".repeat(256);
    terminal.write(wrapped.as_bytes());
    terminal.write(b"  \r\n\r\n");
    assert_eq!(
        terminal.selection_text(sr(0, 0), sr(4, 259)).expect("rows"),
        wrapped
    );
    terminal.write("z\u{a0} ".as_bytes());
    assert_eq!(
        terminal.selection_text(sr(0, 0), sr(4, 259)).expect("rows"),
        format!("{wrapped}\n\nz\u{a0}")
    );
}

#[test]
fn selection_clamps_both_columns_but_hyperlink_lookup_is_strict() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 3),
        ScrollbackBudget::new(0),
    );
    terminal.write(b"abcde");
    assert_eq!(
        terminal.selection_text(sr(9, 0), sr(8, 0)).as_deref(),
        Ok("e")
    );
    assert_eq!(
        terminal.selection_text(sr(0, 0), sr(8, 3)),
        Err(ReadError::RowNotRetained)
    );
    assert_eq!(
        terminal.viewport_hyperlink_uri(5, ViewportRow(0)),
        Err(ReadError::ColumnOutOfRange)
    );
}

#[test]
fn terminal_extracts_viewport_hyperlink_uri() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b]8;;https://example.com\x1b\\Link\x1b]8;;\x1b\\");

    assert_eq!(
        terminal
            .viewport_hyperlink_uri(0, ViewportRow(0))
            .expect("test precondition")
            .as_deref(),
        Some("https://example.com")
    );
    assert_eq!(
        terminal
            .viewport_hyperlink_uri(4, ViewportRow(0))
            .expect("test precondition"),
        None
    );
}

#[test]
fn terminal_selection_text_handles_wide_chars() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("1A\u{26A1}".as_bytes());

    let full = terminal
        .selection_text(
            viewport_point(&terminal, 0, 0),
            viewport_point(&terminal, 3, 0),
        )
        .expect("test precondition");
    assert_eq!(full, "1A\u{26A1}");

    let through_wide_head = terminal
        .selection_text(
            viewport_point(&terminal, 0, 0),
            viewport_point(&terminal, 2, 0),
        )
        .expect("test precondition");
    assert_eq!(through_wide_head, "1A\u{26A1}");

    let wide_only = terminal
        .selection_text(
            viewport_point(&terminal, 3, 0),
            viewport_point(&terminal, 3, 0),
        )
        .expect("test precondition");
    assert_eq!(wide_only, "\u{26A1}");
}

#[test]
fn zero_max_scrollback_disables_history() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    write_numbered_lines(&mut terminal, 3000);
    assert_eq!(terminal.scrollback_rows(), 0);
}

#[test]
fn max_scrollback_limit_bytes_retains_more_history_for_larger_limits() {
    let mut small = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1_000_000),
    );
    let mut large = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(10_000_000),
    );

    write_padded_lines(&mut small, 1_250, 70);
    write_padded_lines(&mut large, 1_250, 70);

    let small_scrollback = small.scrollback_rows();
    let large_scrollback = large.scrollback_rows();

    assert!(
        large_scrollback > small_scrollback,
        "expected larger byte limit to retain more history, got small={small_scrollback}, large={large_scrollback}"
    );
}

#[test]
fn large_older_scroll_reaches_top_of_scrollback() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1_000_000),
    );
    write_numbered_lines(&mut terminal, 1000);

    let before = terminal.scrollbar();
    assert!(before.max_offset_from_bottom > 0);

    terminal.scroll_viewport_bottom();
    terminal.scroll_viewport_delta(ScrollTowards::Older(10_000));

    let after = terminal.scrollbar();
    assert_eq!(after.viewport_start(), ScreenRow(0));
    assert_eq!(after.viewport_rows, before.viewport_rows);
}

#[test]
fn absolute_scroll_row_round_trips_and_clamps() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1_000_000),
    );
    write_numbered_lines(&mut terminal, 1000);

    let before = terminal.scrollbar();
    let max_row = before.max_offset_from_bottom;
    assert!(max_row > 0);

    for row in [0, max_row / 2, max_row, usize::MAX] {
        terminal.scroll_viewport_row(ScreenRow(row));
        let after = terminal.scrollbar();
        assert_eq!(after.viewport_start(), ScreenRow(row.min(max_row)));
        assert_eq!(after.viewport_rows, before.viewport_rows);
    }
}

#[test]
fn deep_scrollback_resize_preserves_unicode_and_hyperlinks() {
    use std::fmt::Write as _;

    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 5),
        shepr_core::scrollback::ScrollbackBudget::new(100_000_000),
    );
    let mut input =
        String::from("\x1b]8;;https://example.com\x1b\\FIRST \u{1F1E7}\u{1F1F7}\x1b]8;;\x1b\\\r\n");
    for line in 0..70_000 {
        write!(
            input,
            "{line:05} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\r\n"
        )
        .expect("test precondition");
    }
    terminal.write(input.as_bytes());

    assert!(terminal.scrollback_rows() > u16::MAX as usize);
    terminal.scroll_viewport_delta(ScrollTowards::Older(100_000));
    assert_eq!(terminal.scrollbar().viewport_start(), ScreenRow(0));
    assert!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 19, 0)
            )
            .expect("test precondition")
            .starts_with("FIRST \u{1F1E7}\u{1F1F7}")
    );
    assert_eq!(
        terminal
            .viewport_hyperlink_uri(0, ViewportRow(0))
            .expect("test precondition")
            .as_deref(),
        Some("https://example.com")
    );

    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        10,
        5,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    terminal.scroll_viewport_delta(ScrollTowards::Older(100_000));
    let metrics = terminal.scrollbar();
    assert_eq!(metrics.viewport_start(), ScreenRow(0));
    assert_eq!(metrics.viewport_rows, 5);
    assert!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 9, 0)
            )
            .expect("test precondition")
            .starts_with("FIRST")
    );
    assert_eq!(
        terminal
            .viewport_hyperlink_uri(0, ViewportRow(0))
            .expect("test precondition")
            .as_deref(),
        Some("https://example.com")
    );
}

#[test]
fn raw_resize_preserves_content_without_replaying_terminal_effects() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 6),
        shepr_core::scrollback::ScrollbackBudget::new(100_000),
    );
    terminal.write(b"header\r\n\x1b[6;1Htail\x1b[6;18H");
    for (cols, rows) in [(10, 3), (30, 8), (8, 4), (20, 6)] {
        terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
            cols,
            rows,
            shepr_core::geometry::CellPx::new(8, 16),
        ));
        terminal.write(b"X");
        let text = terminal
            .selection_text(
                sr(0, 0),
                sr(cols - 1, terminal.total_rows().saturating_sub(1)),
            )
            .expect("test precondition");
        assert!(
            text.contains("tail"),
            "lost tail after {cols}x{rows}: {text:?}"
        );
        assert_eq!(text.matches("tail").count(), 1);
        assert!(
            terminal.cursor_screen_row().0 - (terminal.total_rows() - usize::from(rows))
                < usize::from(rows)
        );
    }
    terminal.write(b"\x1b[2J\x1b[H");
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        12,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    assert!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 11, 2)
            )
            .expect("test precondition")
            .trim()
            .is_empty()
    );
}

#[test]
fn clipboard_queries_never_disclose_contents_and_split_writes_complete_once() {
    for suffix in [b"\x07".as_slice(), b"\x1b\\".as_slice()] {
        let bytes = [b"\x1b]52;c;YQBi".as_slice(), suffix].concat();
        for split in 0..=bytes.len() {
            let mut terminal = Terminal::new(
                shepr_core::geometry::PaneGeometry::cells_only(10, 3),
                shepr_core::scrollback::ScrollbackBudget::new(0),
            );
            terminal.write(&bytes[..split]);
            terminal.write(&bytes[split..]);
            let effects = terminal.take_effects();
            assert_eq!(effects.clipboard_writes, vec![b"a\0b".to_vec()]);
            assert!(effects.pty_responses.is_empty());
            terminal.write(b"\x1b]52;c;?\x07\x1b]52;p;?\x07");
            let effects = terminal.take_effects();
            assert!(effects.clipboard_writes.is_empty());
            assert!(effects.pty_responses.is_empty());
        }
    }
}

#[test]
fn osc52_clipboard_and_selection_stores_are_forwarded_as_copies() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );

    // An omitted target defaults to `c` in vte.
    for target in ["", "c", "p", "s"] {
        terminal.write(format!("\x1b]52;{target};Y2xpcA==\x07").as_bytes());
        assert_eq!(
            terminal.take_effects().clipboard_writes,
            vec![b"clip".to_vec()]
        );
    }
}

#[test]
fn osc52_can_and_sub_terminators_are_dispatched_like_vte() {
    for terminator in [b"\x18".as_slice(), b"\x1a".as_slice()] {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(10, 3),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.set_osc_body_capture(true);
        let mut sequence = b"\x1b]52;c;YQ==".to_vec();
        sequence.extend_from_slice(terminator);

        terminal.write(&sequence);

        let effects = terminal.take_effects();
        assert_eq!(effects.clipboard_writes, vec![b"a".to_vec()]);
        assert_eq!(effects.osc_bodies, vec![b"52;c;YQ==".to_vec()]);
    }
}

#[test]
fn oversized_decoded_osc52_clipboard_store_reports_its_exact_size() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let encoded_payload = "A".repeat((MAX_CLIPBOARD_BYTES / 3 + 1) * 4);
    let decoded_bytes = encoded_payload.len() / 4 * 3;
    let sequence = format!("\x1b]52;c;{encoded_payload}\x07");

    terminal.write(sequence.as_bytes());

    let effects = terminal.take_effects();
    assert!(effects.clipboard_writes.is_empty());
    assert_eq!(
        effects.dropped_clipboard_store_sizes,
        vec![ClipboardStoreSize::Exact(decoded_bytes)]
    );
    assert!(
        terminal
            .take_effects()
            .dropped_clipboard_store_sizes
            .is_empty()
    );
}

#[test]
fn oversized_osc52_cut_reports_a_decoded_size_lower_bound() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    // A's truncated base64 length is 1 mod 4, so Alacritty cannot decode it.
    let encoded_payload = "A".repeat(MAX_OSC_RAW_BYTES + 8);
    terminal.write(format!("\x1b]52;c;{encoded_payload}\x07").as_bytes());

    let effects = terminal.take_effects();
    assert!(effects.clipboard_writes.is_empty());
    let minimum_bytes = (MAX_OSC_RAW_BYTES - 3) / 4 * 3;
    assert!(minimum_bytes > MAX_CLIPBOARD_BYTES);
    assert_eq!(
        effects.dropped_clipboard_store_sizes,
        vec![ClipboardStoreSize::AtLeast(minimum_bytes)]
    );
}

#[test]
fn oversized_osc52_store_with_omitted_target_reports_its_size_lower_bound() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let encoded_payload = "A".repeat(MAX_OSC_RAW_BYTES + 8);
    terminal.write(format!("\x1b]52;;{encoded_payload}\x07").as_bytes());

    let effects = terminal.take_effects();
    assert!(effects.clipboard_writes.is_empty());
    let minimum_bytes = (MAX_OSC_RAW_BYTES - 2) / 4 * 3;
    assert!(minimum_bytes > MAX_CLIPBOARD_BYTES);
    assert_eq!(
        effects.dropped_clipboard_store_sizes,
        vec![ClipboardStoreSize::AtLeast(minimum_bytes)]
    );
}

#[test]
fn oversized_osc_body_is_skipped_and_parser_recovers_at_its_terminator() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let mut sequence = b"\x1b]7;".to_vec();
    // The OSC identifier `7` is raw payload; its following `;` is only a
    // parameter boundary and does not consume the parser's raw-byte bound.
    sequence.resize(3 + MAX_OSC_RAW_BYTES, b'x');
    terminal.write(&sequence);

    // The scanner has consumed the full raw-byte allowance. The next
    // body byte ends vte's OSC and later bytes wait for the real terminator.
    terminal.write(b"x");
    terminal.write(&vec![b'y'; MAX_OSC_RAW_BYTES * 2]);
    terminal.write(b"\x07after\x1b[5n");

    let effects = terminal.take_effects();
    assert!(effects.pwd_changes.is_empty());
    assert!(effects.dropped_clipboard_store_sizes.is_empty());
    let replies: Vec<_> = effects
        .pty_responses
        .into_iter()
        .filter_map(PtyResponse::into_core_bytes)
        .collect();
    assert_eq!(replies, vec![b"\x1b[0n".to_vec()]);
    assert_eq!(first_rendered_row_text(&terminal), "after");
}

#[test]
fn osc52_store_longer_than_the_scanner_retains_is_stored_whole() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    // "aaa" encodes to "YWFh", so the store is well past the scanner's bound.
    let text = b"aaa".repeat(MAX_OSC_BYTES);
    let encoded = "YWFh".repeat(MAX_OSC_BYTES);
    terminal.write(format!("\x1b]52;c;{encoded}\x07").as_bytes());

    assert_eq!(terminal.take_effects().clipboard_writes, vec![text]);
}

#[test]
fn osc52_writes_complete_for_bel_and_st_without_queries() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b]52;c;aGVs");
    assert!(terminal.take_effects().clipboard_writes.is_empty());
    terminal.write(b"bG8=\x07");
    assert_eq!(
        terminal.take_effects().clipboard_writes,
        vec![b"hello".to_vec()]
    );

    terminal.write(b"\x1b]52;c;d29ybGQ=\x1b\\");
    assert_eq!(
        terminal.take_effects().clipboard_writes,
        vec![b"world".to_vec()]
    );

    terminal.write(b"\x1b]52;c;?\x07");
    assert!(terminal.take_effects().clipboard_writes.is_empty());

    terminal.write(b"\x1b]52;c;\x07");
    assert!(terminal.take_effects().clipboard_writes.is_empty());
}

#[test]
fn dictation_checks_the_whole_cursor_tail_and_the_painted_cursor() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(24, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\r\n> \x1b[2mexample hint\x1b[0m\x1b[3G");
    assert_eq!(terminal.blank_or_faint_cursor_row(2), Some(1));
    terminal.write(b"\x1b[?25l");
    assert_eq!(terminal.blank_or_faint_cursor_row(2), None);
    terminal.write(b"\x1b[2;7me\x1b[0m\x1b[3G");
    assert_eq!(terminal.blank_or_faint_cursor_row(2), Some(1));
    terminal.write(b"\x1b[14Gt\x1b[3G");
    assert_eq!(terminal.blank_or_faint_cursor_row(2), None);
    terminal.write(b"\x1b[K\x1b[7m \x1b[0m");
    assert_eq!(terminal.blank_or_faint_cursor_row(2), None);
    terminal.write(b"\x1b[3G");
    assert_eq!(terminal.blank_or_faint_cursor_row(2), Some(1));
}

#[test]
fn a_filled_block_ends_where_its_background_does() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(12, 5),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    assert_eq!(terminal.cursor_fill_end(), None);
    terminal.write(b"\r\n\x1b[48;5;236m> \x1b[K\r\n\x1b[K\x1b[0m\r\nfooter\x1b[2;3H");
    assert_eq!(terminal.cursor_fill_end(), Some(3));
    terminal.write(b"\x1b[4;1H\x1b[48;5;236m\x1b[K\r\n\x1b[K\x1b[2;3H");
    assert_eq!(terminal.cursor_fill_end(), Some(5));
}

#[test]
fn active_screen_and_cursor_visibility_contract() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(12, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let mut render_state = RenderState::new();

    terminal.write(b"primary");
    assert_eq!(terminal.active_screen(), ActiveScreen::Primary);
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 6, 0)
            )
            .expect("test precondition"),
        "primary"
    );

    render_state.update(&terminal);
    assert!(render_state.cursor().visible);
    terminal.write(b"\x1b[?25l");
    render_state.update(&terminal);
    assert!(!render_state.cursor().visible);

    terminal.write(b"\x1b[?1049h\x1b[HALT");
    assert_eq!(terminal.active_screen(), ActiveScreen::Alternate);
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 2, 0)
            )
            .expect("test precondition"),
        "ALT"
    );

    terminal.write(b"\x1b[?1049l");
    assert_eq!(terminal.active_screen(), ActiveScreen::Primary);
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 6, 0)
            )
            .expect("test precondition"),
        "primary"
    );
}

#[test]
fn terminal_and_render_state_smoke_test() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    assert_eq!(terminal.cols(), 8);
    assert_eq!(terminal.rows(), 3);

    terminal.write(b"hello\r\nworld");

    let mut render_state = RenderState::new();
    render_state.update(&terminal);
    assert_eq!(render_state.cols(), 8);
    assert_eq!(render_state.rows(), 3);
    assert_ne!(render_state.dirty(), Dirty::Clean);

    let mut found_hello = false;
    let mut found_world = false;
    for (row_index, row) in render_state.iter_rows().enumerate() {
        let _ = row.is_dirty();
        let mut line = String::new();
        for cells in row.cells() {
            let text = cells.grapheme_text();
            if text.is_empty() {
                line.push(' ');
            } else {
                line.push_str(&text);
            }
        }
        let trimmed = line.trim_end().to_string();
        if row_index == 0 {
            found_hello = trimmed.starts_with("hello");
        }
        if row_index == 1 {
            found_world = trimmed.starts_with("world");
        }
    }

    assert!(found_hello);
    assert!(found_world);

    render_state.take_dirty_rows(u16::MAX).commit();
    assert_eq!(render_state.dirty(), Dirty::Clean);
}

#[test]
fn render_cells_preserve_issue_453_unicode_payload_exactly() {
    const PAYLOAD: &str = "README \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466} \u{1F9D1}\u{200D}\u{1F4BB} \u{2705} \u{26A1} 漢字 café é \u{1F3F3}\u{FE0F}\u{200D}\u{1F308} \u{1F680}";
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(format!("{PAYLOAD}\r\n").as_bytes());

    assert_eq!(first_rendered_row_text(&terminal), PAYLOAD);
}

#[test]
fn modify_other_keys_level_is_terminal_state() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 2),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::Off
    );
    terminal.write(b"\x1b[>4;");
    terminal.write(b"1m");
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::ExceptWellDefined
    );
    terminal.write(b"\x1b[>4;2m");
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::All
    );
    terminal.write(b"\x1b[>4n");
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::Off
    );
    terminal.write(b"\x1b[>4;2m\x1bc");
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::Off
    );
}

/// `CSI > 4 n` is a spelling vte drops; the scanner's replacement goes back
/// through the parser, so a synchronized update defers it with its frame.
#[test]
fn scanner_modify_other_keys_change_waits_for_the_synchronized_frame() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 2),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[>4;2m");
    terminal.write(b"\x1b[?2026h\x1b[>4n");
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::All
    );
    terminal.write(b"\x1b[?2026l");
    assert_eq!(
        terminal.modify_other_keys_level(),
        ModifyOtherKeysLevel::Off
    );
}

#[test]
fn unlisted_dec_modes_are_absent_from_number_lookup() {
    assert!(modes::lookup_number(47).is_none());
    assert!(modes::lookup_number(65_000).is_none());
}

/// The pinned alacritty evicts from the title stack when the keyboard-mode
/// stack is full: with no title pushed that panics the reader thread, with one
/// pushed the keyboard stack grows without bound. The adapter caps it first.
#[test]
fn kitty_keyboard_push_flood_is_bounded_without_panicking() {
    let max = KEYBOARD_MODE_STACK_MAX_DEPTH;
    let flood = b"\x1b[>1u".repeat(max + 10);
    // No title pushed, one title pushed, and inside a synchronized update
    // (whose buffered bytes reach the core only at ESU).
    let cases: [(&[u8], &[u8]); 3] = [
        (b"", b""),
        (b"\x1b[22t", b""),
        (b"\x1b[?2026h", b"\x1b[?2026l"),
    ];
    for (prefix, suffix) in cases {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(20, 3),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.write(prefix);
        terminal.write(&flood);
        terminal.write(suffix);
        assert_eq!(
            terminal.emu.keyboards.primary.saved.len(),
            max,
            "{prefix:?}"
        );
        assert_eq!(
            terminal.kitty_keyboard_flags(),
            KittyKeyboardFlags::DISAMBIGUATE
        );

        // At the cap a push evicts the oldest entry, so one pop still returns
        // to the mode that was active before the last push.
        terminal.write(b"\x1b[>2u\x1b[>3u");
        assert_eq!(terminal.emu.keyboards.primary.saved.len(), max);
        assert_eq!(
            terminal.kitty_keyboard_flags(),
            KittyKeyboardFlags::DISAMBIGUATE | KittyKeyboardFlags::REPORT_EVENT_TYPES
        );
        terminal.write(b"\x1b[<u");
        assert_eq!(
            terminal.kitty_keyboard_flags(),
            KittyKeyboardFlags::REPORT_EVENT_TYPES
        );

        terminal.write(format!("\x1b[<{}u", max - 2).as_bytes());
        assert_eq!(
            terminal.kitty_keyboard_flags(),
            KittyKeyboardFlags::DISAMBIGUATE
        );
        terminal.write(b"\x1b[<u");
        assert_eq!(terminal.emu.keyboards.primary.saved.len(), 0);
        assert!(terminal.kitty_keyboard_flags().is_empty());
    }
}

#[test]
fn kitty_keyboard_depth_follows_screen_swaps_and_ris() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(&b"\x1b[>1u".repeat(5));
    terminal.write(b"\x1b[?1049h");
    terminal.write(&b"\x1b[>2u".repeat(7));
    assert_eq!(
        (
            terminal.emu.keyboards.primary.saved.len(),
            terminal.emu.keyboards.alternate.saved.len()
        ),
        (5, 7)
    );
    terminal.write(b"\x1b[?1049l\x1b[<2u");
    assert_eq!(
        (
            terminal.emu.keyboards.primary.saved.len(),
            terminal.emu.keyboards.alternate.saved.len()
        ),
        (3, 7)
    );
    assert_eq!(
        terminal.kitty_keyboard_flags(),
        KittyKeyboardFlags::DISAMBIGUATE
    );
    terminal.write(b"\x1b[<9u");
    assert_eq!(terminal.emu.keyboards.primary.saved.len(), 0);
    terminal.write(b"\x1b[?1049h\x1bc");
    assert_eq!(terminal.emu.keyboards, KeyboardStacks::default());
    assert!(terminal.kitty_keyboard_flags().is_empty());
}

#[test]
fn halfwidth_kana_match_direct_term_input() {
    // unicode-width 0.2.3 gives both marks one column. Check the grid and
    // pending wrap independently, since Grid equality excludes its cursor.
    for charset in ["\x1b(B", "\x1b(0"] {
        for insert in ["\x1b[4l", "\x1b[4h"] {
            for wrap in ["\x1b[?7l", "\x1b[?7h"] {
                let new = || {
                    Terminal::new(
                        shepr_core::geometry::PaneGeometry::cells_only(6, 2),
                        ScrollbackBudget::new(0),
                    )
                };
                let mut direct = new();
                let mut adapted = new();
                for col in [2, 5, 6] {
                    let setup = format!("{charset}{wrap}\x1b[4l\x1b[H123456\x1b[{col}G{insert}");
                    for base in '\u{ff66}'..='\u{ff9d}' {
                        for mark in ['\u{ff9e}', '\u{ff9f}'] {
                            let pair = format!("{base}{mark}");
                            assert_eq!(width::text_width(&pair), 2);
                            assert_eq!(unicode_text_width(&pair), 2);
                            direct.write(setup.as_bytes());
                            adapted.write(setup.as_bytes());
                            for c in pair.chars() {
                                vte::ansi::Handler::input(&mut direct.emu.term, c);
                            }
                            adapted.write(pair.as_bytes());
                            let expected = direct.emu.term.grid();
                            let actual = adapted.emu.term.grid();
                            assert_eq!(actual, expected, "{setup:?} {pair}");
                            assert_eq!(actual.cursor, expected.cursor, "{setup:?} {pair}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn halfwidth_voiced_marks_take_their_own_cell() {
    // Whole, split mid-character, inside a synchronized update, and (below)
    // with the mark wrapping onto a new line.
    for chunks in [
        vec!["\u{ff76}\u{ff9e}Z".as_bytes().to_vec()],
        vec![b"\xef\xbd\xb6\xef".to_vec(), b"\xbe\x9eZ".to_vec()],
        vec![b"\xef\xbd\xb6\xef\xbe".to_vec(), b"\x9eZ".to_vec()],
        vec![
            b"\x1b[?2026h\xef\xbd\xb6\xef".to_vec(),
            b"\xbe\x9eZ\x1b[?2026l".to_vec(),
        ],
    ] {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(8, 2),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        for chunk in &chunks {
            terminal.write(chunk);
        }
        let (_, cells) = screen_row_cells(&terminal, ScreenRow(0));
        assert_eq!(
            cells[..3]
                .iter()
                .map(|(_, wide, text)| (*wide, text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (CellWide::Narrow, "ｶ"),
                (CellWide::Narrow, "ﾞ"),
                (CellWide::Narrow, "Z"),
            ],
            "{chunks:?}"
        );
    }

    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(4, 2),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("abcd\u{ff9f}".as_bytes());
    assert!(
        terminal
            .screen_row_wrap(ScreenRow(0))
            .expect("first screen row")
            .soft_wrapped
    );
    assert_eq!(screen_row_cells(&terminal, ScreenRow(1)).1[0].2, "ﾟ");
}

#[test]
fn screen_row_readers_preserve_wrap_and_grapheme_cells() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(5, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write("abcdef\r\n界e\u{301}".as_bytes());

    let first_wrap = terminal.screen_row_wrap(ScreenRow(0)).expect("first row");
    let second_wrap = terminal.screen_row_wrap(ScreenRow(1)).expect("second row");
    let third_wrap = terminal.screen_row_wrap(ScreenRow(2)).expect("third row");
    assert!(first_wrap.soft_wrapped);
    assert!(!first_wrap.wrap_continuation);
    assert!(!second_wrap.soft_wrapped);
    assert!(second_wrap.wrap_continuation);
    assert!(!third_wrap.wrap_continuation);
    let cells = screen_row_cells(&terminal, ScreenRow(2)).1;
    assert_eq!(cells[0].1, CellWide::Wide);
    assert_eq!(cells[0].2, "界");
    assert_eq!(cells[1].1, CellWide::SpacerTail);
    assert_eq!(cells[2].2, "e\u{301}");
}

#[test]
fn render_state_dirty_rows_commit_atomically() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let mut render_state = RenderState::new();
    render_state.update(&terminal);
    {
        let pending = render_state.take_dirty_rows(1);
        assert_eq!(pending.rows().count(), 1);
    }
    assert_eq!(render_state.dirty_rows().count(), 3);
    render_state.take_dirty_rows(1).commit();
    assert_eq!(render_state.dirty(), Dirty::Partial);
    assert_eq!(
        render_state
            .dirty_rows()
            .map(|row| row.y())
            .collect::<Vec<_>>(),
        vec![ViewportRow(1), ViewportRow(2)]
    );
    render_state.take_dirty_rows(u16::MAX).commit();
    assert_eq!(render_state.dirty(), Dirty::Clean);
    terminal.write(b"A");
    render_state.update(&terminal);
    assert_eq!(
        render_state
            .dirty_rows()
            .map(|row| row.y())
            .collect::<Vec<_>>(),
        vec![ViewportRow(0)]
    );
}

#[test]
fn scrolling_the_viewport_marks_every_row_dirty() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    write_numbered_lines(&mut terminal, 10);
    let mut render_state = RenderState::new();
    render_state.update(&terminal);
    render_state.clean();

    terminal.scroll_viewport_delta(ScrollTowards::Older(2));
    render_state.update(&terminal);
    assert_eq!(render_state.dirty(), Dirty::Full);
    // The cursor sits on the bottom row, which is now two rows below the viewport.
    assert_eq!(render_state.cursor().viewport, None);
}

#[test]
fn row_cell_basic_data_reports_palette_style() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"\x1b[31mA\x1b[0m");

    let mut render_state = RenderState::new();
    render_state.update(&terminal);

    let row = render_state.iter_rows().next().expect("terminal has rows");
    let cells = row.cells().next().expect("row has cells");
    let basic = cells.basic_data();
    assert_eq!(basic.wide, CellWide::Narrow);
    assert!(basic.has_styling);
    assert_eq!(basic.style.fg_color, Some(CellColor::Palette(1)));
    assert!(!basic.has_hyperlink);
    assert_eq!(cells.fg_color(), Some(default_palette()[1]));
    assert_eq!(cells.bg_color(), None);
}

#[test]
fn clear_screen_recovers_wrapped_history_and_prioritizes_the_cursor() {
    for (input, expected) in [
        (b"ABCDEFGHI\x1b[1;1H".as_slice(), ('A', 'E')),
        (b"ABCDEFGHI", ('E', 'I')),
    ] {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(4, 2),
            ScrollbackBudget::new(100_000),
        );
        terminal.write(input);
        assert_eq!(terminal.clear_screen(), ClearScreenOutcome::Cleared);
        assert_eq!(terminal.scrollback_rows(), 0);
        assert_eq!(terminal.cursor_screen_row(), ScreenRow(1));
        let grid = terminal.emu.term.grid();
        assert_eq!(
            (grid[Line(0)][Column(0)].c, grid[Line(1)][Column(0)].c),
            expected
        );
        assert!(!grid[Line(1)][Column(3)].flags.contains(Flags::WRAPLINE));
    }
}

#[test]
fn alternate_resize_releases_unused_primary_capacity_on_return() {
    let budget = ScrollbackBudget::new(2_000_000);
    let mut terminal = Terminal::new(shepr_core::geometry::PaneGeometry::cells_only(4, 3), budget);
    terminal.write(b"\x1b[?1049h");
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(200, 3));
    terminal.write(b"\x1b[?1049l");
    terminal.write("x\r\n".repeat(1_500).as_bytes());
    assert_eq!(terminal.scrollback_rows(), budget.lines_at(200).get());
}

#[test]
fn clear_screen_keeps_the_cursor_line_and_drops_history() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 4),
        shepr_core::scrollback::ScrollbackBudget::new(100_000),
    );
    write_numbered_lines(&mut terminal, 20);
    terminal.write(b"$ prompt");
    assert!(terminal.scrollback_rows() > 0);

    assert_eq!(terminal.clear_screen(), ClearScreenOutcome::Cleared);

    assert_eq!(terminal.scrollback_rows(), 0);
    assert_eq!(terminal.cursor_screen_row(), ScreenRow(0));
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 9, 3)
            )
            .expect("test precondition"),
        "$ prompt"
    );
}

#[test]
fn clear_screen_reports_alternate_screen_refusal() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 4),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    terminal.write(b"primary\x1b[?1049h");
    assert_eq!(
        terminal.clear_screen(),
        ClearScreenOutcome::AlternateScreenActive
    );
    terminal.write(b"\x1b[?1049l");
    assert_eq!(terminal.clear_screen(), ClearScreenOutcome::Cleared);
}

#[test]
fn clear_screen_moves_the_saved_cursor_and_fills_with_default_colours() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 4),
        shepr_core::scrollback::ScrollbackBudget::new(100_000),
    );
    // Save the cursor at the start of the prompt row (row 3), then leave a
    // background colour active.
    terminal.write(b"a\r\nb\r\nc\r\n\x1b7$ \x1b[44m");
    assert_eq!(terminal.clear_screen(), ClearScreenOutcome::Cleared);

    let grid = terminal.emu.term.grid();
    assert_eq!(grid.saved_cursor.point.line, Line(0));
    for line in 1..4 {
        for column in 0..10 {
            let cell = &grid[Line(line)][Column(column)];
            assert_eq!(
                cell.bg,
                Color::Named(NamedColor::Background),
                "row {line} col {column}"
            );
        }
    }
    // The child's pen survives the host action.
    assert_eq!(grid.cursor.template.bg, Color::Named(NamedColor::Blue));

    // DECRC lands back on the prompt row.
    terminal.write(b"\x1b8X");
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 9, 0)
            )
            .expect("test precondition"),
        "X"
    );
}

/// Widening a pane lowers the byte budget's line count; history that already
/// fit must survive a widen/narrow cycle (zoom, a wider client attaching).
#[test]
fn widening_resize_keeps_history_that_already_fit() {
    let per_line_narrow = 40 * mem::size_of::<Cell>();
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(40, 3),
        shepr_core::scrollback::ScrollbackBudget::new(per_line_narrow * 2_000),
    );
    write_numbered_lines(&mut terminal, 1_500);
    let before = terminal.scrollback_rows();
    assert!(before > 1_400);

    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        40,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));

    assert_eq!(terminal.scrollback_rows(), before);
    assert_eq!(
        terminal
            .selection_text(sr(0, 0), sr(39, 0))
            .expect("test precondition"),
        "000000"
    );
}

#[test]
fn widened_history_survives_height_and_further_width_changes() {
    let per_line_narrow = 40 * mem::size_of::<Cell>();
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(40, 3),
        shepr_core::scrollback::ScrollbackBudget::new(per_line_narrow * 2_000),
    );
    write_line_range(&mut terminal, 0..1_500, 1);
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    let before = terminal.scrollback_rows();
    assert!(before > terminal.history.budget_lines(80).get());
    let origin = terminal.history_origin();
    let ids = [
        origin,
        origin.saturating_add(750),
        origin.saturating_add(1_499),
    ];
    let texts = ids.map(|id| absolute_row_text(&terminal, id));

    // The newest history row moves onto the screen. Every retained row
    // keeps its id, and shrinking must have room to return it to history.
    for height in [8, 3, 1_600, 3] {
        terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
            80,
            height,
            shepr_core::geometry::CellPx::new(8, 16),
        ));
        assert_eq!(terminal.history_origin(), origin);
        assert_eq!(ids.map(|id| absolute_row_text(&terminal, id)), texts);
    }
    assert_eq!(terminal.scrollback_rows(), before);

    // A second width change while history is on screen must not lower the
    // capacity either. Width changes retire ids, so compare content here.
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        8,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        120,
        8,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        120,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    assert_eq!(terminal.scrollback_rows(), before);
    assert_eq!(
        terminal
            .selection_text(sr(0, 0), sr(119, 0))
            .expect("oldest row"),
        "000000"
    );
}

/// A pane that was once narrow must not keep the narrow line budget at a wider
/// width when it holds less than that: the byte budget bounds its growth.
#[test]
fn widening_with_short_history_settles_to_the_wider_budget() {
    let per_line_narrow = 40 * mem::size_of::<Cell>();
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(40, 3),
        shepr_core::scrollback::ScrollbackBudget::new(per_line_narrow * 2_000),
    );
    write_line_range(&mut terminal, 0..20, 1);
    let held = terminal.scrollback_rows();

    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    assert_eq!(terminal.history.lines(), terminal.history.budget_lines(80));
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        30,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
        80,
        3,
        shepr_core::geometry::CellPx::new(8, 16),
    ));
    assert_eq!(terminal.scrollback_rows(), held);
}

#[test]
fn unchanged_dimensions_do_not_retire_rows_in_full_history() {
    let height = u16::try_from(MIN_HISTORY_LINES + 100).expect("test height");
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, height),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    write_line_range(
        &mut terminal,
        0..MIN_HISTORY_LINES + usize::from(height) + 20,
        1,
    );
    assert_eq!(terminal.scrollback_rows(), MIN_HISTORY_LINES);
    let origin = terminal.history_origin();

    // Neither a cell-size update nor an identical geometry pushes a line.
    for _ in 0..2 {
        terminal.resize(shepr_core::geometry::PaneGeometry::with_cell(
            10,
            height,
            shepr_core::geometry::CellPx::new(8, 16),
        ));
        assert_eq!(terminal.history_origin(), origin);
        assert_rows_name_their_lines(&terminal, [origin, origin.saturating_add(500)]);
    }
}

#[test]
fn plain_reads_trim_trailing_blank_lines_and_spaces() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 4),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"a  \r\n\r\nb   ");
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 9, 3)
            )
            .expect("test precondition"),
        "a\n\nb"
    );
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 3),
                viewport_point(&terminal, 9, 3)
            )
            .expect("test precondition"),
        ""
    );
}

#[test]
fn a_long_title_is_dropped_before_alacritty_keeps_or_stacks_it() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    // Two-byte characters, twice the cap in bytes.
    let long = "\u{e9}".repeat(MAX_TITLE_BYTES);
    let mut input = format!("\x1b]2;good\x07\x1b]2;{long}\x07").into_bytes();
    for _ in 0..64 {
        input.extend_from_slice(b"\x1b[22t");
    }
    terminal.write(&input);
    let Some(TitleUpdate::Set(title)) = terminal.take_effects().title_update else {
        panic!("test precondition: a title was set");
    };
    assert_eq!(title, "good");

    terminal.write(b"\x1b]2;x\x07\x1b[23t");
    let Some(TitleUpdate::Set(popped)) = terminal.take_effects().title_update else {
        panic!("test precondition: a title was popped");
    };
    assert_eq!(popped, title);
}

#[test]
fn repeated_title_restores_survive_replay_and_resize() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    let title = "x".repeat(MAX_TITLE_BYTES);
    terminal.write(format!("\x1b]2;{title}\x07\x1b[?2026h").as_bytes());
    drop(terminal.take_effects());
    terminal.write(&b"\x1b[22t\x1b[23t".repeat(1024));
    terminal.write(b"\x1b[?2026l");
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(30, 5));
    assert_eq!(
        terminal.take_effects().title_update,
        Some(TitleUpdate::Set(title))
    );
}

#[test]
fn titles_follow_the_parser_title_stack_and_ris() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100),
    );
    assert_eq!(terminal.take_effects().title_update, None);

    // An OSC ends at any ESC, exactly as the parser sees it: the CSI after it
    // is not part of the title and the later OSC is a title of its own.
    terminal.write(b"\x1b]0;foo\x1b[m text \x1b]2;bar\x07");
    assert_eq!(
        terminal.take_effects().title_update,
        Some(TitleUpdate::Set("bar".to_owned()))
    );

    terminal.write(b"\x1b[22t\x1b]2;vim\x07");
    assert_eq!(
        terminal.take_effects().title_update,
        Some(TitleUpdate::Set("vim".to_owned()))
    );
    terminal.write(b"\x1b[23t");
    assert_eq!(
        terminal.take_effects().title_update,
        Some(TitleUpdate::Set("bar".to_owned()))
    );

    // Resizing re-announces the title inside alacritty; that is no change.
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(30, 5));
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(10, 2));
    assert_eq!(terminal.take_effects().title_update, None);

    terminal.write(b"\x1bc");
    assert_eq!(
        terminal.take_effects().title_update,
        Some(TitleUpdate::Reset)
    );
}

#[test]
fn only_conemu_progress_is_reported_as_progress() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b]9;4;3;\x07");
    assert_eq!(
        terminal.take_effects().progress_update,
        Some(Progress {
            state: ProgressState::Indeterminate,
            percent: None,
        })
    );
    terminal.write(b"\x1b]9;build finished\x07");
    assert_eq!(terminal.take_effects().progress_update, None);
}

#[test]
fn osc_bodies_are_collected_only_while_capture_is_on() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b]0;off\x07");
    assert!(terminal.take_effects().osc_bodies.is_empty());

    terminal.set_osc_body_capture(true);
    terminal.write(b"\x1b]0;on\x07\x1b]9;4;3;\x1b\\");
    assert_eq!(
        terminal.take_effects().osc_bodies,
        vec![b"0;on".to_vec(), b"9;4;3;".to_vec()]
    );
}

/// Inside a frame vte replays DECRQM after BSU and before ESU, so it must see
/// the update as active; outside one it is reset.
#[test]
fn decrqm_2026_reports_an_active_synchronized_update() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[?2026$p");
    terminal.write(b"\x1b[?2026h\x1b[?2026$p\x1bc\x1b[?2026$p\x1b[?2026l\x1b[?2026$p");
    assert_eq!(
        core_replies(&mut terminal),
        vec![
            b"\x1b[?2026;2$y".to_vec(),
            b"\x1b[?2026;1$y".to_vec(),
            b"\x1b[?2026;1$y".to_vec(),
            b"\x1b[?2026;2$y".to_vec(),
        ]
    );
    assert!(
        !terminal.mode_get(DecMode::SynchronizedOutput),
        "the parser agrees the update ended"
    );
}

#[test]
fn resetting_any_tracking_mode_ends_x10_mouse() {
    for mode in [1000u16, 1002, 1003] {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(20, 3),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.write(b"\x1b[?9h");
        assert!(terminal.mode_get(DecMode::X10Mouse));
        terminal.write(format!("\x1b[?{mode}l").as_bytes());
        assert!(!terminal.mode_get(DecMode::X10Mouse), "mode {mode}");
        assert!(!terminal.mouse_tracking_enabled(), "mode {mode}");
    }
}

#[test]
fn host_default_colors_sit_under_child_overrides() {
    let host_fg = RgbColor {
        r: 0xaa,
        g: 0xbb,
        b: 0xcc,
    };
    let host_bg = RgbColor {
        r: 0x11,
        g: 0x22,
        b: 0x33,
    };
    let child_bg = RgbColor {
        r: 0x44,
        g: 0x55,
        b: 0x66,
    };
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.set_default_colors(Some(host_fg), Some(host_bg));
    let mut render_state = RenderState::new();
    render_state.update(&terminal);
    let colors = render_state.colors();
    assert_eq!((colors.foreground, colors.background), (host_fg, host_bg));
    assert_eq!(
        terminal.default_color_override(DefaultColor::Background),
        None
    );

    terminal.write(b"\x1b]11;rgb:44/55/66\x07\x1b]11;?\x07");
    let first_effects = terminal.take_effects();
    assert!(first_effects.default_color_set);
    assert_eq!(
        terminal.default_color_override(DefaultColor::Background),
        Some(child_bg)
    );
    // A host theme change leaves the child's override alone.
    terminal.set_default_colors(Some(host_fg), Some(RgbColor::default()));
    terminal.write(b"\x1b]111\x07\x1b]11;?\x07");
    let reset_effects = terminal.take_effects();
    assert!(!reset_effects.default_color_set);
    let queries: Vec<_> = first_effects
        .pty_responses
        .into_iter()
        .chain(reset_effects.pty_responses)
        .map(|response| match response {
            PtyResponse::ColorQuery(query) => (query.core_color(), query.child_override()),
            other => panic!("expected colour query, got {other:?}"),
        })
        .collect();
    // OSC 111 falls back to the host default, not to the built-in one.
    assert_eq!(
        queries,
        vec![(Some(child_bg), true), (Some(RgbColor::default()), false)]
    );

    terminal.write(b"\x1b]10;rgb:01/02/03\x07");
    terminal.reset_default_color_overrides();
    assert_eq!(
        terminal.default_color_override(DefaultColor::Foreground),
        None
    );
    render_state.update(&terminal);
    assert_eq!(render_state.colors().foreground, host_fg);
}

#[test]
fn cursor_shape_override_follows_decscusr_osc50_and_ris() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    assert!(!terminal.cursor_shape_overridden());
    terminal.write(b"\x1b[5 q");
    assert!(terminal.cursor_shape_overridden());
    terminal.write(b"\x1b[0 q");
    assert!(!terminal.cursor_shape_overridden());
    terminal.write(b"\x1b]50;CursorShape=1\x07");
    assert!(terminal.cursor_shape_overridden());
    terminal.write(b"\x1bc");
    assert!(!terminal.cursor_shape_overridden());
}

#[test]
fn parser_completes_a_child_sequence_split_across_writes() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write(b"\x1b[3");
    terminal.write(b"1mred");
    assert!(!terminal.mode_get(DecMode::BracketedPaste));
    assert_eq!(
        terminal
            .selection_text(
                viewport_point(&terminal, 0, 0),
                viewport_point(&terminal, 19, 0)
            )
            .expect("test precondition"),
        "red"
    );
    let mut render_state = RenderState::new();
    render_state.update(&terminal);
    let row = render_state.iter_rows().next().expect("terminal has rows");
    let cell = row.cells().next().expect("row has cells");
    assert_eq!(
        cell.basic_data().style.fg_color,
        Some(CellColor::Palette(1))
    );
}

/// Writes lines `"{i:06}"` for `i` in `lines`, `per_write` lines per write.
fn write_line_range(terminal: &mut Terminal, lines: std::ops::Range<usize>, per_write: usize) {
    let lines: Vec<String> = lines.map(|i| format!("{i:06}\r\n")).collect();
    for chunk in lines.chunks(per_write.max(1)) {
        terminal.write(chunk.concat().as_bytes());
    }
}

/// The text of the line an absolute row id names, `None` once it is gone.
fn absolute_row_text(terminal: &Terminal, row: AbsRow) -> Option<String> {
    let y = terminal.screen_row_for_absolute(row)?;
    let last = terminal.cols().saturating_sub(1);
    terminal.selection_text(sr(0, y.0), sr(last, y.0)).ok()
}

/// Line `i` of `write_line_range` output was written on absolute row `i`.
fn assert_rows_name_their_lines(terminal: &Terminal, rows: impl IntoIterator<Item = AbsRow>) {
    for row in rows {
        assert_eq!(
            absolute_row_text(terminal, row),
            Some(format!("{:06}", row.0)),
            "absolute row {} (origin {})",
            row.0,
            terminal.history_origin().0
        );
    }
}

#[test]
fn absolute_rows_keep_naming_their_lines_while_full_history_evicts() {
    // One byte of budget buys the minimum history.
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    let limit = u64::try_from(MIN_HISTORY_LINES).expect("test precondition");
    write_line_range(&mut terminal, 0..900, 1);
    assert_eq!(
        terminal.history_origin(),
        AbsRow(0),
        "history is not full yet"
    );
    assert_rows_name_their_lines(&terminal, [AbsRow(0), AbsRow(450), AbsRow(899)]);

    write_line_range(&mut terminal, 900..1_500, 1);
    write_line_range(&mut terminal, 1_500..2_500, 37);
    // 2500 lines and the cursor's empty row were written; three screen rows
    // and a full history are retained.
    let origin = terminal.history_origin();
    assert_eq!(origin, AbsRow(2_501 - (limit + 3)));
    assert_eq!(absolute_row_text(&terminal, origin.saturating_sub(1)), None);
    assert_rows_name_their_lines(
        &terminal,
        [origin, origin.saturating_add(500), AbsRow(2_499)],
    );
    assert_eq!(terminal.absolute_row_for_screen(ScreenRow(0)), origin);

    // A single write longer than the whole history evicts the tracker's
    // reference row as well: every earlier id is retired rather than guessed.
    write_line_range(&mut terminal, 2_500..6_000, 3_500);
    assert!(terminal.history_origin() > AbsRow(2_499));
    assert_eq!(absolute_row_text(&terminal, AbsRow(2_499)), None);
}

/// A blank followed row and a flood of blank lines is the case an address
/// match cannot tell apart: every recycled row looks the same. One write
/// longer than the whole ring must still count every eviction.
#[test]
fn one_write_of_blank_lines_longer_than_the_ring_counts_every_eviction() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    let limit = MIN_HISTORY_LINES;
    let retained = u64::try_from(limit + 3).expect("test precondition");
    write_line_range(&mut terminal, 0..limit + 10, 1);
    // The newest history row, which the next batch follows, is blank.
    terminal.write(b"\r\n\r\n\r\n\r\n");
    let flood = 3 * (limit + 3) + 7;
    terminal.write("\r\n".repeat(flood).as_bytes());

    // Every "\r\n" moved the cursor one absolute row down.
    let written = u64::try_from(limit + 10 + 4 + flood).expect("test precondition");
    assert_eq!(
        terminal.history_origin(),
        AbsRow(written + 1 - retained),
        "the origin must count each evicted line exactly"
    );
    assert_eq!(
        terminal.absolute_row_for_screen(ScreenRow(terminal.total_rows() - 1)),
        AbsRow(written),
        "the cursor row keeps the id it was written on"
    );
}

#[test]
fn purges_retire_the_ids_of_purged_lines() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100_000),
    );
    write_line_range(&mut terminal, 0..50, 1);
    assert_rows_name_their_lines(&terminal, [AbsRow(0), AbsRow(49)]);

    // ED 3 drops the history; the screen's lines keep their ids.
    terminal.write(b"\x1b[3J");
    assert_eq!(terminal.history_origin(), AbsRow(48));
    assert_eq!(absolute_row_text(&terminal, AbsRow(47)), None);
    assert_rows_name_their_lines(&terminal, [AbsRow(48), AbsRow(49)]);

    // So does the `CSI ? 3 J` spelling the scanner feeds through.
    write_line_range(&mut terminal, 50..60, 1);
    terminal.write(b"\x1b[?3J");
    assert_eq!(terminal.history_origin(), AbsRow(58));
    assert_rows_name_their_lines(&terminal, [AbsRow(58), AbsRow(59)]);

    // The host's clear keeps the cursor line, moved to the top.
    terminal.write(b"$ prompt");
    assert_eq!(terminal.clear_screen(), ClearScreenOutcome::Cleared);
    assert_eq!(terminal.history_origin(), AbsRow(60));
    assert_eq!(
        absolute_row_text(&terminal, AbsRow(60)).as_deref(),
        Some("$ prompt")
    );
    assert_eq!(absolute_row_text(&terminal, AbsRow(59)), None);

    // RIS resets every line.
    terminal.write(b"\x1bc");
    assert!(terminal.history_origin() > AbsRow(60));
    assert_eq!(absolute_row_text(&terminal, AbsRow(60)), None);
}

#[test]
fn screen_generation_tracks_replacements_even_within_one_write() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    let initial = terminal.screen_generation();
    let other = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    assert_ne!(initial, other.screen_generation());
    assert_eq!(terminal.scrollbar().screen_generation, initial);
    terminal.write(b"before\rafter\x1b[?1049l");
    write_line_range(&mut terminal, 0..1_200, 1);
    assert!(terminal.history_origin() > AbsRow(0));
    assert_eq!(terminal.screen_generation(), initial);

    terminal.write(b"\x1b[?1049h");
    let alternate = terminal.screen_generation();
    assert_ne!(alternate, initial);
    terminal.write(b"\x1b[?1049h");
    assert_eq!(terminal.screen_generation(), alternate);
    terminal.write(b"\x1b[?1049l\x1b[?1049h");
    let replaced = terminal.screen_generation();
    assert_ne!(replaced, alternate);
    terminal.write(b"\x1bc");
    let primary = terminal.screen_generation();
    assert_ne!(primary, replaced);
    terminal.write(b"\x1bc");
    assert_ne!(terminal.screen_generation(), primary);
}

#[test]
fn the_alternate_screen_leaves_primary_row_ids_alone() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    write_line_range(&mut terminal, 0..1_200, 1);
    let origin = terminal.history_origin();
    assert!(origin > AbsRow(0));
    let primary_top = absolute_row_text(&terminal, origin).expect("primary top row is retained");

    terminal.write(b"\x1b[?1049h");
    for _ in 0..50 {
        terminal.write(b"full-screen\r\n");
    }
    assert_eq!(terminal.history_origin(), origin);
    // The same numeric coordinate now addresses an alternate viewport row.
    assert_ne!(absolute_row_text(&terminal, origin), Some(primary_top));
    terminal.write(b"\x1b[?1049l");
    assert_eq!(terminal.history_origin(), origin);
    assert_rows_name_their_lines(&terminal, [origin, AbsRow(1_199)]);

    write_line_range(&mut terminal, 1_200..1_300, 5);
    assert_rows_name_their_lines(&terminal, [terminal.history_origin(), AbsRow(1_299)]);

    // RIS from the alternate screen discards the primary screen too.
    terminal.write(b"\x1b[?1049h\x1bc");
    assert_eq!(absolute_row_text(&terminal, AbsRow(1_299)), None);
}

#[test]
fn height_resizes_keep_row_ids_and_column_resizes_retire_them() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(10, 5),
        shepr_core::scrollback::ScrollbackBudget::new(1),
    );
    write_line_range(&mut terminal, 0..1_500, 1);

    let generation = terminal.screen_generation();
    // Height changes move lines between screen and history, evicting at the
    // history limit.
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(10, 3));
    assert_rows_name_their_lines(&terminal, [terminal.history_origin(), AbsRow(1_499)]);
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(10, 8));
    assert_rows_name_their_lines(&terminal, [terminal.history_origin(), AbsRow(1_499)]);

    assert_eq!(terminal.screen_generation(), generation);

    // A column change re-wraps every line.
    let retained_end = terminal.absolute_row_for_screen(ScreenRow(terminal.total_rows()));
    terminal.resize(shepr_core::geometry::PaneGeometry::cells_only(12, 8));
    assert_ne!(terminal.screen_generation(), generation);
    assert!(terminal.history_origin() >= retained_end);
    assert_eq!(absolute_row_text(&terminal, AbsRow(1_499)), None);
}

#[test]
fn visited_rows_match_plain_screen_reads() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(6, 3),
        shepr_core::scrollback::ScrollbackBudget::new(100_000),
    );
    terminal.write("ab界e\u{301}\u{10eeee}x\r\nwrapped-row-text\r\n".as_bytes());
    let rows = terminal.total_rows();
    for y in 0..rows {
        let (_, cells) = screen_row_cells(&terminal, ScreenRow(y));
        let visited: String = cells
            .iter()
            .filter(|(_, wide, _)| *wide != CellWide::SpacerTail)
            .map(|(_, _, text)| text.as_str())
            .collect();
        let visited = visited.trim_end();
        let read = terminal
            .selection_text(sr(0, y), sr(terminal.cols() - 1, y))
            .expect("test precondition");
        assert_eq!(read, visited, "row {y}");
    }
    assert!(
        terminal
            .visit_screen_row_text(ScreenRow(rows), &mut String::new(), |_, _, _| {})
            .is_none(),
    );
}

#[test]
fn kitty_unicode_placeholder_is_blank_in_reads_and_rendering() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 2),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("A\u{10eeee}B".as_bytes());

    assert_eq!(
        terminal
            .selection_text(sr(0, 0), sr(2, 0))
            .expect("test precondition"),
        "A B"
    );

    let mut scratch = String::new();
    let mut visited = Vec::new();
    terminal
        .visit_screen_row_text(ScreenRow(0), &mut scratch, |x, _, text| {
            if x < 3 {
                visited.push(text.to_owned());
            }
        })
        .expect("screen row is retained");
    assert_eq!(visited, ["A", " ", "B"]);
    assert_eq!(first_rendered_row_text(&terminal), "A B");
}

#[test]
fn ris_drops_the_childs_colour_overrides() {
    let host_fg = RgbColor {
        r: 0xaa,
        g: 0xbb,
        b: 0xcc,
    };
    let host_bg = RgbColor {
        r: 0x11,
        g: 0x22,
        b: 0x33,
    };
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.set_default_colors(Some(host_fg), Some(host_bg));
    terminal.write(
        b"\x1b]10;rgb:01/02/03\x07\x1b]11;rgb:04/05/06\x07\
          \x1b]12;rgb:0a/0b/0c\x07\x1b]4;1;rgb:07/08/09\x07",
    );
    assert!(
        terminal
            .default_color_override(DefaultColor::Foreground)
            .is_some()
    );
    assert!(terminal.effective_cursor_color().is_some());

    terminal.write(b"\x1bc");

    assert_eq!(
        terminal.default_color_override(DefaultColor::Foreground),
        None
    );
    assert_eq!(
        terminal.default_color_override(DefaultColor::Background),
        None
    );
    assert_eq!(terminal.effective_cursor_color(), None);
    let mut render_state = RenderState::new();
    render_state.update(&terminal);
    let colors = render_state.colors();
    // The host's colours show again underneath.
    assert_eq!((colors.foreground, colors.background), (host_fg, host_bg));
    assert_eq!(colors.palette[1], default_palette()[1]);
}

#[test]
fn history_scroll_metrics_clamp_offsets_and_share_the_row_base() {
    let metrics = ScrollMetrics::new(usize::MAX, 10, 3, AbsRow(40));
    assert_eq!(metrics.offset_from_bottom, 10);
    assert_eq!(metrics.viewport_top_row(), AbsRow(40));
    let metrics = metrics.with_offset(4);
    assert_eq!(metrics.viewport_start(), ScreenRow(6));
    assert_eq!(metrics.absolute_row_at_viewport(ViewportRow(2)), AbsRow(48));
}

#[test]
fn explicit_viewport_directions_saturate_at_both_ends() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(80, 3),
        shepr_core::scrollback::ScrollbackBudget::new(1_000_000),
    );
    write_numbered_lines(&mut terminal, 30);
    terminal.scroll_viewport_delta(ScrollTowards::Older(usize::MAX));
    let metrics = terminal.scrollbar();
    assert!(metrics.max_offset_from_bottom > 3);
    assert_eq!(metrics.offset_from_bottom, metrics.max_offset_from_bottom);
    terminal.scroll_viewport_delta(ScrollTowards::Newer(2));
    assert_eq!(
        terminal.scrollbar().offset_from_bottom,
        metrics.max_offset_from_bottom - 2
    );
    terminal.scroll_viewport_delta(ScrollTowards::Newer(usize::MAX));
    assert_eq!(terminal.scrollbar().offset_from_bottom, 0);
}

#[test]
fn explicit_equal_colours_preserve_child_provenance_until_reset() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(8, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    let mut state = RenderState::new();
    terminal.write(b"\x1b]10;#ffffff\x07");
    state.update(&terminal);
    assert_eq!(state.colors().foreground_source, ColorSource::Child);
    assert_eq!(state.colors().foreground, DEFAULT_FOREGROUND);

    let host = RgbColor { r: 1, g: 2, b: 3 };
    terminal.set_default_colors(Some(host), Some(host));
    let mut palette = default_palette();
    palette[18] = host;
    terminal.set_default_palette(&palette);
    terminal.write(b"\x1b]10;#010203\x07\x1b]11;#010203\x07\x1b]4;18;#010203\x07");
    state.update(&terminal);
    let colors = state.colors();
    assert_eq!(colors.foreground_source, ColorSource::Child);
    assert_eq!(colors.background_source, ColorSource::Child);
    assert_eq!(colors.palette_overrides()[18], Some(host));

    terminal.write(b"\x1b]110\x07\x1b]111\x07\x1b]104;18\x07");
    state.update(&terminal);
    let colors = state.colors();
    assert_eq!(colors.foreground_source, ColorSource::Host);
    assert_eq!(colors.background_source, ColorSource::Host);
    assert_eq!(colors.palette_overrides()[18], None);
}

#[test]
fn kitty_queries_follow_sets_saved_modes_and_screen_changes() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(20, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    for (sequence, expected) in [
        ("=1u", 1),
        (">2u", 2),
        ("=3u", 3),
        ("=4;2u", 7),
        ("=2;3u", 5),
        (">8u", 8),
        ("<1u", 5),
        ("=0u", 0),
        ("?1049h", 0),
        ("=2u", 2),
        ("?1049l", 0),
        ("<1u", 1),
        ("?1049h", 2),
        ("<1u", 0),
        ("=1u", 1),
        (">2u", 2),
        ("<5u", 0),
    ] {
        terminal.write(format!("\x1b[{sequence}\x1b[?u").as_bytes());
        let replies = terminal.take_pty_responses();
        let report = format!("\x1b[?{expected}u");
        assert!(
            matches!(replies.as_slice(), [PtyResponse::Bytes(bytes)] if bytes == report.as_bytes())
        );
        assert_eq!(
            terminal.input_modes().kitty_keyboard_flags().bits(),
            expected
        );
    }
}

#[test]
fn combining_limit_follows_the_cell_across_batches_and_wrap() {
    let mut terminal = Terminal::new(
        shepr_core::geometry::PaneGeometry::cells_only(4, 3),
        shepr_core::scrollback::ScrollbackBudget::new(0),
    );
    terminal.write("ab界".as_bytes());
    let marks = "\u{301}".repeat(33);
    terminal.write(marks.as_bytes());
    terminal.write(marks.as_bytes());
    let row = &terminal.emu.term.grid()[Line(0)];
    assert_eq!(row[Column(2)].zerowidth().map(<[char]>::len), Some(32));
    terminal.write("x\rZ\u{301}y".as_bytes());
    let row = &terminal.emu.term.grid()[Line(1)];
    assert_eq!(row[Column(0)].zerowidth(), Some(&['\u{301}'][..]));
    assert_eq!(row[Column(1)].c, 'y');
}

#[test]
fn ranges_skipped_before_the_width_lookup_hold_no_zero_width_character() {
    // C0 and C1 controls have no width and never reach a cell.
    for c in ('\u{a0}'..=char::MAX).filter(|c| !crate::handler::may_be_zero_width(*c)) {
        assert_ne!(
            shepr_term::width::unicode_codepoint_width(c),
            0,
            "{:x}",
            u32::from(c)
        );
    }
    assert!(crate::handler::may_be_zero_width('\u{ad}'));
    assert!(crate::handler::may_be_zero_width('\u{301}'));
}

#[test]
fn rejected_links_clear_the_previous_destination_on_replay() {
    for (params, uri) in [
        ("id=".to_owned() + &"a".repeat(257), "x".to_owned()),
        (String::new(), "x".repeat(4097)),
        (String::new(), "x".repeat(MAX_OSC_RAW_BYTES + 1)),
    ] {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(20, 3),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.write(b"\x1b[?2026h\x1b]8;;old\x07a\x1b]8;");
        terminal.write(format!("{params};{uri}").as_bytes());
        terminal.write(b"\x1b");
        terminal.write(b"\\b\x1b[?2026l");
        assert_eq!(
            terminal
                .viewport_hyperlink_uri(1, ViewportRow(0))
                .expect("cell"),
            None
        );
    }
}

#[test]
fn child_colours_follow_host_parsing_across_writes() {
    for value in [
        "#abc",
        "#1234",
        "#123456789",
        "rgb:8000/f/0000",
        "rgb:+1/2/3",
        "#00000000000000000",
        "#é0000",
        "rgb:1/2/33333",
    ] {
        let mut terminal = Terminal::new(
            shepr_core::geometry::PaneGeometry::cells_only(20, 3),
            shepr_core::scrollback::ScrollbackBudget::new(0),
        );
        terminal.write(b"\x1b]11;");
        terminal.write(value.as_bytes());
        terminal.write(b"\x07\x1b]11;?\x07");
        let replies = terminal.take_pty_responses();
        let [PtyResponse::ColorQuery(query)] = replies.as_slice() else {
            panic!("expected one background query");
        };
        let expected = shepr_term::seq::parse_rgb_color(value);
        assert_eq!(query.child_override(), expected.is_some());
        if expected.is_some() {
            assert_eq!(query.core_color(), expected);
        }
    }
}
