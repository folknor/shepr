# Terminal defect hunt

Static review only. I followed the Rust paths into the pinned
alacritty_terminal 0.26.0 and vte 0.15.0 sources and across the pane and
client boundaries. I did not build, run tests, start a terminal session or
query a host. The examples below are proposed regression cases derived from
the code, not observed runs. CSI stands for ESC followed by [.

## 1. Scrolling a subregion while looking at history can panic the renderer

High confidence. This is the first thing I would fix.

The viewport must stay inside the retained grid. In alacritty_terminal
src/grid/mod.rs, Grid::scroll_up increments a nonzero display_offset up to
max_scroll_limit before checking whether the region starts at row zero.
Only a region starting at zero adds history. For a region starting lower
down, the rows are swapped in place. The viewport nonetheless moves back
through history, potentially past its beginning.

Use a fresh 80 by 4 pane with the default scrollback budget. Send CSI S
once to put one row in history, then set_scroll_offset_from_bottom(1).
Send CSI 2;4r and CSI S. The region is three lines tall and the single
scroll takes the swap path. There is still one row in history but the
offset is now two. shepr-term/src/scroll.rs ScrollMetrics::new masks the
problem by clamping the reported offset. shepr-vt/src/render.rs
RenderState::update uses the raw offset and reads grid[Line(-2)].
The full damage from Term::scroll_up_relative ensures it visits that row.
The same bad conversion exists in read.rs viewport_line for hyperlinks.

In src/grid/storage.rs Storage::compute_index the positive index is 5
for a logical length of 5, failing the debug assertion. Release builds
can show spare rows and eventually panic too. With the same setup, use
1001 single-line region scrolls in total before rendering. The first
full-screen scroll grew the initial four slots by MAX_CACHE_SIZE (1000)
and rotated zero to 1003. The region swaps never rotate or grow storage.
Offset 1002 gives positive index 1005. Subtracting 1004 once from
1003 + 1005 gives 1004, outside the allocation. The default history
limit at 80 columns exceeds 1002. PaneTerminal::render_into in
shepr-mux/src/pane/terminal/backend.rs updates under the core mutex.
A panic there also risks poisoning the pane core. I did not establish
which outer task would survive unwinding.

Fix the offset adjustment at the grid scroll itself, only when the
history moves. Clamping at render time alone still drifts through valid
history and leaves the scrollbar and grid with different positions.

## 2. An incomplete escape can turn a bracketed paste into keystrokes

High confidence. No timeout or oversized paste required.

docs/clipboard.md promises terminal paste into panes and prompt editors.
In shepr-termio/src/input/raw_input.rs feed RawInputFramer::for_host_input
this single read, or split it immediately before the second ESC without
an idle flush.

    \x1b[\x1b[200~hello\r\x1b[201~

The first two bytes are also the supported legacy Alt+[ binding. In
complete_escape_sequence_len, find_csi_final scans past the second ESC
and takes the following [ as the first CSI's final byte. extract_one_event
consumes both introducers as one unsupported sequence. The remaining
200~hello and carriage return become ordinary key events. The final
paste marker is unsupported. The same problem occurs with a truncated
numeric CSI before the paste. An ESC O prefix consumes the next ESC as
its third byte too.

The shell in shepr-client/src/shell/input/mod.rs therefore misses its
Paste branch. A pasted CR can act as Enter in a prompt, and pane input
bypasses PaneRuntime::paste_payload even when the child enabled bracketed
paste. This is separate from the deliberate idle timeout for ambiguous
bindings. The new ESC already establishes a new sequence here.
Stop CSI/SS3 framing at an intervening ESC and reprocess it as the next
introducer. Preserve the explicit doubled-ESC key forms. Check each
split of this input for one paste and no Enter.

## 3. Concealed pane text renders as ordinary text on the default background

High confidence. The loss is in shepr-mux.

Send CSI 8m, print sample, then CSI 0m in an otherwise default pane.
Alacritty sets HIDDEN and shepr-vt/src/cell.rs sets CellStyle::invisible.
In shepr-mux/src/pane/terminal/helpers.rs, terminal_default_bg returns
None unless the child overrode the default. terminal_cell_paint tries to
conceal the glyph by setting fg to bg.or(default_bg), also None here.
Both colors become WireColor::Reset. The function never sets
WireStyleFlags::HIDDEN. terminal_buffer_symbol_into retains the glyph.

On both full and patch output shepr-termio/src/blit.rs consequently
emits normal default foreground and background (39 and 49), without
SGR 8, and writes sample visibly. With inverse also set, the two missing
colors are resolved independently and swapped, again showing the text.
Carry concealment through painting or blank the displayed glyph while
preserving its grid width. This concerns display semantics only. I found
no claim that SGR 8 removes text from copy or other read APIs.

## 4. A kitty mode query can contradict the very next key

High confidence. Affects disambiguation alone.

Send CSI =1u followed by CSI ?u on a fresh pane. vte src/ansi.rs
dispatches set_keyboard_mode with Replace, then report_keyboard_mode.
shepr-vt/src/handler.rs forwards both. In alacritty_terminal
src/term/mod.rs, set_keyboard_mode changes self.mode only, whereas
report_keyboard_mode reads keyboard_mode_stack.last(), defaulting to
zero. The answer is CSI ?0u. Terminal::kitty_keyboard_flags in
shepr-vt/src/lib.rs reads self.mode, so the pane actually gets
disambiguated keys, for example CSI 27u for Escape.

There is a second consequence. CSI >1u then CSI =0u switches to legacy,
but a round trip through mode 1049 restores 1 because Term::swap_alt
reloads the unchanged stack top. Pushing and popping a temporary mode
can similarly lose the previous effective flags. Make each screen's
active flags, stack restoration and query use one authoritative state.
The adapter currently mirrors depths alone. Also correct the comment on
CoreHandler::push_keyboard_mode. At capacity replacing the top instead
of evicting the bottom is observable on the very first pop if the last
two old entries differed. The existing flood test uses repeated modes.

## 5. Kitty disambiguation emits ambiguous F3 and drops modifiers

High confidence. These are ordinary modeled keys.

In shepr-term/src/key/encode.rs, encode_kitty_functional_key explicitly
uses the 13~ form of F3 to avoid a cursor position report. With only
DISAMBIGUATE set, try_encode_csi_u returns None for functional keys
without Super or an event suffix before that encoder runs. Ctrl+F3
therefore goes through encode_modified_special and the F3 table row in
key/tables.rs, producing CSI 1;5R, identical to a cursor report for
row 1 column 5. The host parser accepts CSI 13;5~ for the same chord.

The same early return routes Hyper+Up (CSI 1;17A at the host) through
xterm_modifier, which counts only Shift, Alt and Ctrl. It emits plain
Up. Meta has the same problem. The kitty modifier table already models
both. Keep the kitty functional encoder for F3 and for modifiers the
legacy spelling cannot carry. Test through encode_terminal_key_with_modes,
the path used by shepr-mux/src/pane/terminal/input.rs.

## 6. Shift+Tab can lose its release when Shift comes up first

High confidence for the stated reports. I did not measure which hosts
send this ordering.

With event types and report-all confirmed, feed CSI 9;2:1u followed by
CSI 9;1:3u, representing Shift+Tab pressed and Tab released after Shift.
shepr-termio/src/input/parse.rs canonicalizes the first to BackTab and
the second to Tab. input/lease.rs InputLeaseKey::new keys by code.
The client shell's release branch in shell/input/mod.rs looks up Tab,
misses the forwarded BackTab lease and sends no release to the original
pane. A repeat after the modifier change can likewise be routed in the
current context. A stale lease can later produce a synthetic release.

The table deliberately ignores modifiers so releases follow the press.
Use the underlying Tab identity for lease lookup and keep the actual
chord for routing. Check the reverse modifier transition as well.

## 7. Three forwarded editing controls produce incorrect grid contents

High confidence. These are implemented operations whose behavior breaks
their own scope. The dispatch path for each runs from vte src/ansi.rs
through shepr-vt/src/handler.rs to alacritty_terminal src/term/mod.rs.

- Delete characters can erase text to the left of the cursor. In an
  eight-column pane print ABCDEFGH, then CSI 6G and CSI 5P. The prefix
  ABCDE should remain. Term::delete_chars caps count at the entire width,
  then clears from columns - count (index 3). Only ABC remains. Clamp
  the count to the suffix beginning at the cursor.
- Erase above leaves row one intact when the cursor is on row two.
  Print old, send CSI 2;1H then CSI 1J. Term::clear_screen for
  ClearMode::Above resets preceding rows only when cursor.line > 1.
  Row two has zero-based line 1, so old survives. Reset the preceding
  range even when it contains exactly one row.
- Horizontal absolute positioning moves vertically in origin mode.
  On a ten-line screen send CSI 3;9r, CSI ?6h, CSI 5G and print X.
  Setting origin puts the cursor on physical row 3. Term::goto_col
  passes that absolute zero-based line 2 to goto, which adds the
  region origin again. X lands on row 5. move_up, move_down and their
  carriage-return forms also pass absolute lines to this relative
  calculation. Separate origin-relative addressing from physical motion.

## 8. Host clear cuts off a wrapped prompt even when the whole line fits

High confidence against Terminal::clear_screen's contract in
shepr-vt/src/lib.rs. It promises to keep the cursor's soft-wrapped
line. In a four-column, two-row pane with history, print ABCDEFGHI.
ABCD is in history, EFGH and I are live. Send CSI 1;1H to return to
the middle of the logical line, then CSI K to erase EFGH and its wrap
flag. The cursor's logical line now spans ABCD and the cleared first
live row, and fits in two rows. The backward walk stops at Line(0)
without inspecting grid[Line(-1)]'s WRAPLINE. clear_history discards
ABCD. A simpler case without erasing anything is to print ABCDE,
then CSI S to scroll ABCD into history with E at the top and move the
cursor to E with CSI 1;1H. Clear retains only E.

Determine the logical range across retained rows before purging. Define
which portion to retain when it exceeds the screen height. The existing
clear_screen_keeps_the_cursor_line_and_drops_history test has a prompt
entirely on the live screen.

## 9. Alternate-screen resize can leave the wrong history budget indefinitely

High confidence in the capacity calculation. Memory figures are estimates.

docs/config.md describes scrollback_limit_bytes as an approximate budget
converted for the pane width. Terminal::resize deliberately preserves
already held content, but it also preserves unused capacity while the
primary is hidden. Start at 4 columns with empty history, enter 1049,
widen to 200, then leave 1049. No content needs preserving. With the
default 10000000 bytes and estimated 24 bytes per cell, the old capacity
is 104166 rows versus 2083 at the new width. The columns_changed &&
!alternate settlement never runs. CoreHandler::unset_private_mode
resumes row tracking without settling capacity. Future hard lines can
therefore fill roughly 500 MB of cells before eviction. This persists
until a primary width change or purge. It does not require a large
history before widening.

Remember deferred settlement and apply the existing held-content floor
when the primary becomes inspectable again. This preserves the documented
zoom behavior without granting the old capacity to new output.

## 10. Palette preview reports a different polarity from the client

High confidence. This affects the diagnostic label. The samples themselves
call the real palette derivation.

shepr-palette-preview/src/render.rs Preview::theme_section compares WCAG
relative luminance. shepr-term/src/host_tint.rs Polarity::of compares
Oklch lightness. With background #ff0000 and foreground #888888 the
preview says dark (0.2126 < about 0.2462), while derivation takes the
light branch (about 0.628 > 0.627). Without a foreground the preview
says unknown even though derivation uses a 0.6 lightness threshold.
Expose the actual polarity decision to the preview.

## Other observations

- docs/clipboard.md says successful pane dictation never presses Enter.
  docs/drive.md and shepr-mux/src/pane/runtime/input.rs try_send_dictation
  explicitly support conditional submission. The clipboard text is stale.
- In shepr-termio/src/blit.rs the diff builds sanitized hyperlink tables
  for comparison, then write_hyperlink_if_changed filters and allocates
  the requested URI again per painted linked cell, including a long
  contiguous run of one link. Reuse a sanitized table for emission too.
  I did not benchmark this.
- I found no separate confirmed defect in grapheme editing, RGB reply
  scaling, mouse coordinate encoding or the palette contrast arithmetic.
  I did not exhaustively check all Unicode combinations, real terminal
  timing, every host protocol variant or the native renderer.
