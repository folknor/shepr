# Findings: terminal emulation, input decoding and output

1. An entry is removed entirely when completely resolved. No historical record
   stays here.
2. Stable IDs never change and are never reused; removal leaves a gap.
3. An entry adjudicated against, verified incorrect, or whose outcome is that no
   action is taken owes comments at the code sites it names - and, where the
   claim touches a documented contract, the relevant `reference/` or `docs/`
   page - before the entry is removed, so the finding is not hunted again.
4. Once all findings are resolved, the file gets deleted.
5. Finding IDs are never written into the code or other documents. They are
   stable only until this document is drained; the next hunt writes new ones,
   and they are never deduplicated through git history. Carry the context
   inline instead.

Entries with a defect hunt account come first. The order carries no other
meaning, and nothing here has been verified. Accounts are the hunters' own
words; where several describe one mechanism, each is kept. Every report has its
own path shorthand, listed at the end.

## TRM-001 - Scrolling a region while viewing history can panic the renderer

**Defect hunt, terminal.**

*Scrolling a subregion while looking at history can panic the renderer*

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

## TRM-002 - An incomplete escape can turn a paste into keystrokes

**Defect hunt, terminal.**

*An incomplete escape can turn a bracketed paste into keystrokes*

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

## TRM-003 - Concealed text is drawn as ordinary text

**Defect hunt, terminal.**

*Concealed pane text renders as ordinary text on the default background*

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

## TRM-004 - A keyboard mode query can contradict the next key

**Defect hunt, terminal.**

*A kitty mode query can contradict the very next key*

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

**Design hunt, terminal.**

*The child can query a different keyboard from the one it gets*

High confidence. Feed a fresh Terminal `CSI > 1 u`, `CSI = 3 u`, `CSI ? u` in order, omitting the spaces. The reply says 1. Pane input sees 3. A trip to the alternate screen and back also reloads 1.

- vte src/ansi.rs dispatches those forms to push_keyboard_mode, set_keyboard_mode with Replace, and report_keyboard_mode. Union and Difference have the same problem.
- shepr-vt/src/handler.rs forwards all three to alacritty. KeyboardStackDepth tracks the two depths separately. At the cap it pops before pushing to avoid alacritty removing an element from its title stack.
- In alacritty_terminal src/term/mod.rs, push updates both the stack and TermMode. The two set_keyboard_mode methods change only TermMode. report_keyboard_mode reads the last stack entry, defaulting to zero. swap_alt and pop_keyboard_modes load that entry back into TermMode.
- shepr-vt/src/lib.rs Terminal::kitty_keyboard_flags reads TermMode. Terminal::input_modes feeds shepr-mux/src/pane/terminal/input.rs and ultimately shepr-term/src/key/encode.rs. Bit 2 in the numeric value 3 enables event reporting, so this changes which release bytes a program gets.

Own the two stacks of flags in shepr-vt in place of the shadow depths. Model a current value and bounded saved values for each screen. Apply replace, union, difference, push, pop and RIS there. Select by the actual active screen. Answer queries through the ordered handler reply queue and sample InputModes from that same value. Stop sending these operations to the inner stack. Preserve the established overflow behavior unless explicitly changing it. Check the existing cap, swap and RIS tests in shepr-vt/src/tests.rs and add set-without-push, set-after-push, nested pop and both apply behaviors, comparing child replies with encoded keys. Merely changing the query leaves the screen swap bug.

## TRM-005 - Disambiguated F3 and some modifiers are encoded wrongly

**Defect hunt, terminal.**

*Kitty disambiguation emits ambiguous F3 and drops modifiers*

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

## TRM-006 - Shift+Tab can lose its release

**Defect hunt, terminal.**

*Shift+Tab can lose its release when Shift comes up first*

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

## TRM-007 - Three editing controls produce the wrong grid

**Defect hunt, terminal.**

*Three forwarded editing controls produce incorrect grid contents*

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

## TRM-008 - Clearing the screen can cut a wrapped prompt

**Defect hunt, terminal.**

*Host clear cuts off a wrapped prompt even when the whole line fits*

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

## TRM-009 - Resizing can leave far more history than the budget

**Defect hunt, terminal.**

*Alternate-screen resize can leave the wrong history budget indefinitely*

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

**Hygiene hunt, terminal.**

- **History lines can cost orders of magnitude more after widening.** shepr-core/src/scrollback.rs lines_at, src/limits.rs ESTIMATED_CELL_BYTES (24), MIN_HISTORY_LINES (1000) and MAX_HISTORY_LINES (1000000), shepr-vt/src/lib.rs Terminal::resize and src/history.rs HistoryCapacity own pieces of the effective budget. With the documented 10000000 bytes, four columns buy 104166 history lines. Fill with short hard-ended lines and widen to 4096 columns. alacritty_terminal src/grid/resize.rs grow_columns grows each surviving row to the full width before shepr settles capacity, which then preserves the held rows. About 10.24 GB of cell storage alone is possible by the formula. Even a fresh 4096-column pane's minimum history costs about 98 MB when filled. Alternate-screen widening also skips the downward settlement. This is bounded and the preservation is deliberate, pinned by terminal_regression_history_purge_restores_the_wide_panes_scrollback_budget. docs/config.md calls the budget approximate but gives no idea of this amplification. Decide a hard total cell ceiling before reflow or keep old hard lines compact outside the rectangular grid. Test peak allocated cells with scaled-down limits, both screens and repeated width changes. Preserve the existing size_of::<Cell>() test. Actual peak and reachable layout combinations were not measured.

## TRM-010 - The palette preview can report the opposite polarity

**Defect hunt, terminal.**

*Palette preview reports a different polarity from the client*

High confidence. This affects the diagnostic label. The samples themselves
call the real palette derivation.

shepr-palette-preview/src/render.rs Preview::theme_section compares WCAG
relative luminance. shepr-term/src/host_tint.rs Polarity::of compares
Oklch lightness. With background #ff0000 and foreground #888888 the
preview says dark (0.2126 < about 0.2462), while derivation takes the
light branch (about 0.628 > 0.627). Without a foreground the preview
says unknown even though derivation uses a 0.6 lightness threshold.
Expose the actual polarity decision to the preview.

**Design hunt, terminal.**

*The palette preview can describe the opposite polarity*

High confidence. shepr-term/src/host_tint.rs Polarity::of compares Oklch lightness and has a threshold without foreground. Both UiPalette::derive and HostPillPalette::derive use it. shepr-palette-preview/src/render.rs Preview::theme_section compares relative luminance and prints unknown without foreground. For background #0000ff and foreground #505050, luminances are about 0.072 and 0.080, lightnesses about 0.452 and 0.431. The preview says dark while derivation takes the light branch. Swatches still come from the real derivation. Expose the chosen polarity and whether it was inferred. Keep luminance for contrast.

## TRM-011 - Both blit paths repeat the host transaction and link filtering

**Defect hunt, terminal.**

- In shepr-termio/src/blit.rs the diff builds sanitized hyperlink tables
  for comparison, then write_hyperlink_if_changed filters and allocates
  the requested URI again per painted linked cell, including a long
  contiguous run of one link. Reuse a sanitized table for emission too.
  I did not benchmark this.

**Hygiene hunt, terminal.**

- **Both blits spell out the host transaction.** blit_patch_to and blit_frame_to_with_cursor_memory_and_clear_policy duplicate synchronized output, cursor hiding, OSC 8 reset, final cursor placement, sync end, IME anchor and flush. Factor that sequence around just the paint operation. Compare ordering on full, diff and patch output, including hidden cursors and active links. sanitized_frame_hyperlinks prepares strings for comparison while write_hyperlink_if_changed sanitizes raw strings again per cell. Carry one sanitized table through equality and emission and test equal-after-filtering links. The ESC and BEL tests duplicate is_control.

## TRM-012 - A cell has no limit on combining text

**Hygiene hunt, terminal.**

- **A cell has no bound on combining text.** shepr-vt/src/handler.rs CoreHandler::input forwards combining characters. In alacritty_terminal src/term/mod.rs Term::input, width zero selects the preceding cell (including the wide spacer adjustment), appends and returns without advancing. src/term/cell.rs Cell::push_zerowidth grows a Vec<char> through Arc::make_mut. A base and repeated combining accents can grow a single live cell indefinitely, even with scrollback disabled. shepr-vt/src/cell.rs cell_text_into and CellView, and src/format.rs push_cell_text copy all those marks. A bound at the wire comes too late. Put a per-cell byte or scalar ceiling at the emulator append itself, ideally in the pinned dependency, and count omissions without logging text. Test repeated batches, wrap pending, wide cells, replacement and a following ordinary character. An input-run counter alone misses revisiting a cell.

## TRM-013 - Oversized links and titles are truncated instead of dropped

**Hygiene hunt, terminal.**

- **A link can cost nearly the entire OSC budget per distinct linked cell.** shepr-vt/src/limits.rs ties MAX_OSC_RAW_BYTES (524288) to clipboard size. The 16 KiB MAX_OSC_BYTES only limits scanner capture. vte src/ansi.rs OSC 8 builds the id and URI, shepr-vt/src/handler.rs set_hyperlink passes them through, alacritty retains shared links, and src/read.rs viewport_hyperlink_uri clones a URI for each lookup. shepr-mux/src/pane/terminal/backend.rs does that before interning each linked cell. Sharing helps repeated use of one link, not many different links. On overflow shepr-vt/src/lib.rs write_at inserts CAN, which vte src/lib.rs dispatches as an OSC end, so a cut link can also become a different, truncated destination. Bound id and URI separately at set_hyperlink, clear the active link on refusal, and budget retained link bytes. Test the next cell after an oversized link, including the scanner cut and a preceding valid link. I did not quantify later frame limits.

**Design hunt, terminal.**

*Two parsers decide where child controls end*

High confidence in the mechanics. shepr-vt/src/scan.rs Scanner::step mirrors vte src/lib.rs escape, CSI, OSC and DCS states before Processor sees the stream. Terminal::write_at and apply_scan_event in lib.rs slice input, inject replacement controls for ED3 and modifyOtherKeys, and emit some replies immediately. CoreHandler and alacritty handle the rest at replay. Inside synchronized output an earlier DA can therefore follow a later cell-size reply. The comment on Terminal::write explains why simply delaying every scanner answer until after replay would also break sentinel ordering.

There is a concrete mismatch between cutting a body and suppressing its effects. AbortOversizedOsc injects CAN at MAX_OSC_RAW_BYTES and skips the tail. In vte src/lib.rs advance_osc_string calls osc_end on CAN, and osc_end dispatches the accumulated prefix. vte src/ansi.rs osc_dispatch can install that prefix as an OSC 8 hyperlink or dispatch an OSC 2 title. The scanner omits oversized captured bodies. An over-limit OSC 8 with a long ASCII URI can thus leave a truncated link on subsequent cells. The title has a further cap in CoreHandler::set_title. I did not establish whether truncated effects are desired. The existing OSC 52 size accounting and recovery checks are different guarantees.

I would replace the parallel grammar with a narrow extension to the pinned parser, maintained locally if necessary. Expose bounded OSC discard before dispatch, and hooks for currently undispatched CSI/DCS operations at their actual parser positions. Keep raw side observations such as working directory and progress on their intended arrival clock. Explicitly test synchronized query order on both sides of DA, split terminators, CAN/SUB, and over-limit links followed by text. If keeping the scanner, define the cut policy per effect and test the emitted handler effects, not just recovery. A flag around the CAN write alone cannot survive buffered replay. This is the costliest recommendation because it adds dependency maintenance.

## TRM-014 - Child and host colours are parsed by different rules

**Hygiene hunt, terminal.**

- **Child and host colour parsing disagree, and the child path can panic.** shepr-term/src/seq.rs parse_rgb_color checks equal hash component lengths of 1 through 4 and rounds rgb: components. shepr-termio/src/host_term/theme.rs and shepr-palette-preview/src/main.rs use it. vte src/ansi.rs xparse_color, parse_rgb_color and parse_legacy_color handle OSC 4/10/11/12 before shepr-vt/src/handler.rs set_color. They truncate rgb: instead (8000 hex maps to 127 versus 128), divide the hash length by three and put the remainder in blue (#1234 is accepted), and shift a usize by 4 times the component length minus one digit without a length bound. A 17-digit zero component parses numerically and requests a 64-bit shift on a 64-bit build. Root Cargo.toml enables release overflow checks too. The parser can unwind before the adapter gets a colour. I did not establish the outer task's recovery. Fix validation in the parser before arithmetic, choose a single rounding rule and run a shared corpus through both sides including oversized zero-padded, unequal, signed and non-ASCII components. A dependency boundary warrants a differential test even if the parsers stay separate.

## TRM-015 - A width workaround has outlived its reason

**Hygiene hunt, terminal.**

- **The extra width path has outlived its premise.** shepr-vt/src/handler.rs input_halfwidth_voiced_mark prints a space and edits the grid because its comment says U+FF9E and U+FF9F have width zero. The single locked unicode-width version is 0.2.3. Its tests/tests.rs and shepr-term/src/width.rs document the one-column result. alacritty_terminal Term::input uses that character width. shepr-term also overrides the scalar width and exposes three names for the same string measurement (text_width, unicode_grapheme_width, standard_grapheme_width). In shepr-mux/src/pane/terminal/helpers.rs normalized_buffer_symbol, exceptions for a narrow single mark and a wide kana plus mark sit behind an actual-versus-expected mismatch that ordinary examples no longer reach. Remove the substitution and obsolete exceptions after comparing direct Term input and shepr over the whole accepted kana range, insert mode, character sets and wrapping. Keep the genuine grid-versus-grapheme distinction for emoji. High confidence on the obsolete premise, no claim of equivalence for every terminal state.

## TRM-016 - The adapter copies private details of its dependencies

**Hygiene hunt, terminal.**

- **Private implementation details are part of the adapter contract.** shepr-vt/src/limits.rs copies 4096 from alacritty_terminal src/term/mod.rs KEYBOARD_MODE_STACK_MAX_DEPTH. CoreHandler mirrors both depths because upstream push_keyboard_mode removes from title_stack on overflow. Existing deep-stack, alternate-screen and RIS tests in shepr-vt/src/tests.rs exercise the workaround. A higher upstream cap or a corrected implementation can leave unnecessarily different pop behaviour. src/rows.rs row_identity relies on retained row allocation addresses, ring recycling and per-call push bounds maintained in handler.rs. src/scan.rs separately follows vte's OSC cancellation, separator counting, DCS and CSI transitions because some actions never reach Handler. Existing chunk-equivalence tests compare the scanner to itself. Keep the pin and make a dependency bump run differential parser tests with split, cancelled and overflowing strings, and row identity tests against a simple labelled history model across purge, resize, sync replay and screen swap. Prefer exposing eviction counts, bounded OSC handling and the missing callbacks in the dependency over maintaining a parallel parser and address tracker. A lint cannot prove these behavioural assumptions.

## TRM-017 - Changing history drops whatever events the call emits

**Hygiene hunt, terminal.**

- **Changing history assumes exactly which events a library call emits.** shepr-vt/src/history.rs HistoryCapacity::set snapshots Effects::queued_len, calls Term::set_options and truncates everything since that length via src/effects.rs. The pinned implementation emits a synthetic title/reset synchronously. Exclusive mutation currently makes this safe, but an additional event would vanish too. Suppress only the expected title notification at the listener while setting options or expose a history-only operation. Test pending real titles and replies on both sides of a resize and fail on unexpected suppressed event types.

## TRM-018 - Title updates queue behind an all-events list

**Hygiene hunt, terminal.**

- **A latest-only title crosses an all-events queue.** In shepr-vt/src/effects.rs Listener queues every owned title until with_handler drains and retains just the last. alacritty_terminal push_title and pop_title clone/restore the title. A synchronized replay (vte src/ansi.rs buffers up to about 2 MiB) can repeat short push/pop controls against a 4096-byte title, queuing many copies even though stack depth stays near one. This is bounded per replay but the stack cap does not cover it. Coalesce title updates in the listener separately from ordered replies, then the history suppression above can preserve one prior value. Test queue high-water and last-title semantics under repeated push/pop. More generally write_at and take_effects are independent, so a caller that never takes effects can accumulate vectors indefinitely. Return a batch from the mutation or require a sink. I did not find evidence of a live pane omitting all drains.

## TRM-019 - Reply order has two definitions

**Hygiene hunt, terminal.**

- **Ordering has two definitions.** shepr-vt/src/lib.rs Terminal::write documents both byte order and the exception for scanner-only replies. apply_scan_event sends cell size, colour scheme and XTGETTCAP immediately, while vte defers earlier core queries inside mode 2026. src/effects.rs describes PtyResponse and pty_responses as byte/parser order without that qualification. The DA1 sentinel explains the choice. Specify actual emission order at the public drain and test a core query, scanner query and sentinel in a single synchronized frame, split over reads and ending by timeout. A shared parser dispatch point could restore request order without losing the sentinel.

## TRM-020 - Reading text repeats cell and wrap rules

**Hygiene hunt, terminal.**

- **Read formatting repeats cell and wrap rules.** shepr-vt/src/format.rs push_cell_text reimplements src/cell.rs cell_text_into except for clearing the destination. format_range reads WRAPLINE separately from src/read.rs row_wrap and retains a Vec of cell references for an entire soft-wrapped line, even though only the last physical row is trimmed. shepr-mux/src/pane/terminal/helpers.rs terminal_extract_selection uses this path. Share an append operation and wrap accessor, stream completed rows and track the last nonblank byte offset. Test a long wrapped selection, spacer boundaries and trailing blank rows. read_text_screen clamps columns via grid_point while viewport_hyperlink_uri returns ColumnOutOfRange. Make the selection clamp explicit in a selection-specific API and test it apart from strict point lookup.

**Design hunt, terminal.**

For pane reads, keep the distinction between physical detection rows, search with spans and selected text. shepr-vt/src/format.rs format_range and shepr-mux/src/pane/terminal/text.rs TextBufferBuilder independently suppress wide spacers and join soft wraps. The former reads raw flags and buffers a Vec of cell references for the whole logical line. The latter receives CellWide and RowWrap through visit_screen_row_text. Their trim policies differ. Selection trims CellText::Empty only on the final physical row, search uses Unicode trim_end on the joined line, and terminal_screen_row_into in mux terminal/helpers.rs trims each detection row. Do not force all three to return one string. Expose a borrowed row with wrap, cell coverage and blank classification from VT. Stream selection directly into its output with a last-kept byte offset, retaining the special start-on-wide-tail rule. Let search add spans and motion add atoms separately. The two boolean switches on TextBufferBuilder currently allow building neither, and building both is used by the test-only OwnedTextBuffer. Exercise the live separate paths against the same fixtures.

## TRM-021 - Render snapshots do not know their terminal

**Hygiene hunt, terminal.**

- **Render generations have no terminal identity.** shepr-vt/src/damage.rs starts each counter at one. src/render.rs RenderState::update accepts any Terminal and compares only dimensions and generations before reusing rows. Updating from a second same-size terminal at an equal generation can leave the first terminal's cells in the snapshot. shepr-mux/src/pane/terminal.rs PaneTerminalCore pairs the objects today and terminal/backend.rs constructs a fresh snapshot. I found no live cross-use. Bind the snapshot to a damage source or invalidate it on source change. Test two equal-sized terminals with different content at equal generations.

## TRM-022 - A stalled or oversized paste becomes typing or a partial draft

**Hygiene hunt, terminal.**

- **A paste can turn into normal input or a silent partial draft.** shepr-termio/src/input/raw_input.rs give_up_stalled_paste synthesizes an end after three seconds without progress on the next push. A delayed continuation is now ordinary keystrokes, including any carriage returns. cut_oversized_paste delivers the held head and discards the rest. It checks only incomplete bodies after appending a whole read. src/limits.rs says the 16 MiB head will be rejected visibly. shepr-client/src/shell/input/mod.rs route_committed_text calls master_paste and editor routes before push_text_to checks shepr-protocol/src/limits.rs MAX_INPUT_PAYLOAD (1 MiB). shell/master/input.rs directly inserts the text. The warning goes to logs and the editor gets an ordinary Paste. Return distinct incomplete/oversized outcomes, let each destination state its limit, display a refusal or recovery choice and keep uncertain continuations out of command dispatch. Test a paused paste into Master and a pane, split terminators, a delayed newline and both sides of the cap in one versus multiple reads. Existing stalled/cut tests deliberately pin current delivery. A byte stream alone cannot distinguish a disconnected paste from new typing.

## TRM-023 - Draft text is normalised differently per client

**Hygiene hunt, terminal.**

- **Master draft normalization varies by client.** The TUI multiline TextEditor::insert maps tabs to one space and drops other controls while normalizing line endings. shepr-gui/src/master/editor.rs replace normalizes CRLF/CR but preserves tabs and other characters at that point. Pasting indented material can change the submitted text. Put the intended multiline normalization in a shared pure function with parity tests, keeping single-line prompts separate. High confidence at these entry points, downstream submission transformations unchecked.

## TRM-024 - Long key sequences parse whole but not split

**Hygiene hunt, terminal.**

- **Incomplete and complete CSI have different acceptance limits.** shepr-termio/src/input/raw_input.rs drain_available_chunks extracts complete sequences before MAX_INCOMPLETE_CSI_BYTES (128), otherwise discard_oversized_csi_prefix drops the prefix. A valid associated-text CSI u longer than 256 bytes inside a 4096-byte read can parse. Split after byte 128, the prefix is dropped and discard_host_reply_csi_tail consumes only another 128 bytes before trailing digits can appear as keys. Control strings similarly have a bounded discard tail after which remaining bytes are framed normally. complete_escape_sequence_len also recurses once per leading ESC before checking length, including on startup's up-to-64 KiB buffered input (shepr-client/src/terminal_setup.rs and src/limits.rs). Stack exhaustion depends on build and thread stack, untested. Use iterative prefix scanning, one total frame limit and explicit discard/recovery states. Test every split of long keys, arbitrary ESC runs and recovery to the next key.

## TRM-025 - Mouse reports are validated by three grammars

**Hygiene hunt, terminal.**

- **SGR mouse validation has already diverged.** In raw_input.rs parse_sgr_mouse consumes three fields without checking for a fourth, so ESC [ < 0 ; 1 ; 1 ; 9 M can become a left press. plausible_sgr_mouse_prefix rejects extra fields and a completed zero column, even though parse_sgr_mouse deliberately accepts zero coordinates for drags/releases. classify_sgr_mouse_continuation uses the stricter prefix before the final parse. shepr-test-fixtures/src/termio.rs parse_sgr_mouse_report requires three digit fields but parses u32, while production uses u8/u16 and Rust unsigned parsing accepts a leading plus. A delayed edge report can therefore leave its tail as input. Use one incremental field grammar, validate zero after the button/final are known, and test whole, split and timed-out edge reports and malformed extras. Keep the independent fixture oracle explicit about its different purpose.

**Design hunt, terminal.**

*A delayed valid mouse release can become literal input*

High confidence. In that file parse_sgr_mouse accepts zero coordinates on drag and release. plausible_sgr_mouse_prefix rejects a completed zero column before seeing the final byte. retain_timed_out_mouse_prefix and classify_sgr_mouse_continuation use that predicate. After `ESC [ < 0` has timed out into MouseTail, `;0;4m` fails the prefix test, so drain_available_chunks clears the hold and parses the tail as keys. Together those bytes are a valid left release under the complete parser. A zero row with a positive column avoids the same early rejection.

Use a shared incremental field parser with a possible-completion result. Wait for M versus m where it changes legality. Preserve the stricter timeout policy for extra fields documented in timed_out_sgr_mouse_invalid_syntax_releases_continuation. That test's zero case reconstructs button 35, a move, so it does not cover the valid release. Test both axes, drag, release, move, and a real key following every split.

## TRM-026 - Keyboard fields are validated differently by spelling

**Hygiene hunt, terminal.**

- **Keyboard field validation also depends on spelling.** shepr-termio/src/input/parse.rs parse_kitty_key_sequence parses modifiers as u32 and masks high bits. parse_xterm_modified_special_sequence parses u8 before subtracting one even when parsing Kitty event types. Thus modifier 258 is accepted as Shift on CSI u and rejected on a CSI arrow. The key subfields discard an invalid shifted scalar with and_then and ignore every field after the second, while associated text and extra semicolon fields are checked. Define one Kitty modifier decoder for both finals, explicitly consume supported or ignored alternate fields and reject malformed ones. Test equivalent keys in both forms and invalid scalars. This concerns validation of supported keys.

## TRM-027 - Shifted characters assume a US keyboard

**Hygiene hunt, terminal.**

- **Shift fallback assumes a US keyboard.** shepr-term/src/key/mod.rs SHIFTED_ASCII_KEYS and produced_character infer e.g. Shift+2 as @ without host alternate evidence. CanonicalKey uses that for bindings. shepr-termio/src/text_editor.rs reaches it through input/keybind_help.rs keybind_help_text_char and copy_mode.rs copy_mode_key_char. shepr-term/src/key/encode.rs shifted_text_char deliberately declines that punctuation guess for Kitty text. On another layout with no alternate or committed text the prompt and binding can infer the wrong character. Keep explicit text, reported alternates and guesses distinct in the key type. Test Shift+2 with a reported double quote, committed text and no evidence across prompt, binding and pane paths. The absent layout cannot be recovered by a lint.

## TRM-028 - Input state allows combinations its contract forbids

**Hygiene hunt, terminal.**

- **Input state relies on callers constructing legal combinations.** shepr-term/src/key/mod.rs with_kind and with_generated_text clear release text, but all TerminalKey fields are public. shepr-termio/src/input/lease.rs HostKeyboardInputMode allows report-all without event types despite its contract. InputLeaseTable::prepare_press and complete_press take a separately constructed InputLeaseKey and key and must be called in order. shepr-client/src/terminal_setup.rs keyboard_input_mode and src/input.rs keyboard_mode_for_input currently maintain the flag dependency. Use a three-state mode and a press token computed from source and key, consumed when recording the outcome. Make release text impossible at construction. Test mode transitions, focus loss and missing releases. No actual mismatched caller established. Leases also have no small held-key bound if a host keeps reporting distinct character presses without releases. The key space is finite, but this can retain many cloned contexts and generated strings. Exercise a bounded reset policy with missing releases.

**Design hunt, terminal.**

HostKeyboardInputMode in termio input/lease.rs permits report-all without confirmed events despite its contract. Use three cases for unconfirmed, event types and all keys with events. terminal_setup.rs keyboard_input_mode, client input.rs keyboard_mode_for_input and shell/window.rs can then explicitly distinguish confirmed host behavior, per-frame downgrade and window input. The compatibility exception for plain Enter, Tab and Backspace is independently listed in press_takes_lease and term key/encode.rs try_encode_csi_u. They agree. Share precisely that key classification, leaving generated text, observed host capability and child flags separate.

TerminalKey in term key/mod.rs also exposes kind and generated_text independently despite both builders clearing text on release. shepr-protocol/src/input.rs ClientPaneInputEvent::Key repeats the pair and server apply_client_pane_input_event normalizes it again. Make release incapable of carrying a commit or make the fields private and convert wire events in one place. Preserve distinct physical spelling evidence at the host boundary and canonical chord matching for bindings.

## TRM-029 - Input framing samples time in several places

**Hygiene hunt, terminal.**

- **Time and framing policy span multiple owners.** shepr-termio/src/input/raw_input.rs push_at and flush_timeout_at accept time internally, yet pending_paste_is_unterminated and cut_oversized_paste read Instant::now again. push_at normally overwrites that timestamp. Public framing methods sample real time. shepr-client/src/input.rs idle_flush_timeout picks the first wait by querying framer internals, then flush_idle_input permits one further wait chosen by held_input_flush_timeout. Return a next deadline from the state machine with mouse mode and time as inputs. Test virtual time at each boundary and extend brokkr.toml terminal-core-clock-is-injected to the pure framer. shepr-vt/src/emulator.rs SyncUpdateTimeout likewise has a real-clock fallback marked unreachable. src/lib.rs sets the clock before advance and stop_sync today. Bind clock setup to the only parser-driving entry point and remove the fallback.

## TRM-030 - Host input is parsed twice and loses evidence

**Hygiene hunt, terminal.**

- **Framing parses the same event twice.** raw_input.rs drain_available_chunks calls extract_one_event and copies the raw chunk. framed_events_from_chunks calls it again, with an additional key fallback for timeout releases. A large paste is decoded and allocated twice and unsupported escapes can log twice. This duplication is acknowledged in the comment, but the cost assumption includes a potentially multi-megabyte event. Return the classified event with its raw range and distinguish timeout-produced keys. Test one diagnostic per unsupported frame and equivalent raw bytes for lossy paste decoding.

**Design hunt, terminal.**

*Host framing throws away the parse, then the client recovers the spelling*

High confidence. shepr-termio/src/input/raw_input.rs RawInputByteFramer::drain_available_chunks calls extract_one_event, uses the result for HostReplies::observe, copies consumed bytes, drains the front of the Vec and discards the event. RawInputFramer::framed_events_from_chunks calls extract_one_event again. Esc and timeout-released Alt prefixes need separate treatment. Paste text can be decoded and owned twice. Many single-byte keys repeatedly move the rest of the buffer. I did not measure the cost.

The second parse still leaves shepr-client/src/input.rs classify_unix_input testing a raw SGR prefix and keyboard_mode_for_input testing a CSI prefix. parse_sgr_mouse has already subtracted one from each u16 as if these were cells, saturating zero. The client adds one back for pixels. ParsedHostInput in events.rs can carry both a fake cell mouse event and an optional HostPixels, or pixels beside a key. The original one-based drag coordinate zero cannot be recovered. HostPixels::pane_position and HostPixelExtent::cell_for_event in termio input/mouse.rs have distinct out-of-window policies, so the loss occurs before the code that could use it.

Emit a parsed frame once with the evidence callers need. Use explicit legacy and CSI key origins, default mouse cells and unresolved SGR coordinates. Resolve SGR units with the reader's mode and geometry snapshot into either a host cell or a host pixel event. Preserve the existing no-extent drop and edge drag policy. Keep the one-report race across mode writes explicit. Have timeout paths construct the intended key or discarded frame directly. Advance a consumed cursor and compact once per batch. Keep raw spans only where exact replay is actually needed, such as unrelated bytes during a startup probe. Split the pure decoder, hold/timeout policy and probe collector around this interface. Held is a useful exclusive state already.

## TRM-031 - Keyboard mode changes are not safe to retry

**Hygiene hunt, terminal.**

- **Keyboard setup and restore are coupled across crates.** shepr-termio/src/host_term/modes.rs set_host_keyboard_protocol updates active only after flush and pops before a replacement push. shepr-client/src/terminal_setup.rs HostModes separately arms restore before writing. A failed partial change can pop an outer entry on restore, explicitly accepted in the comment. Make the restore obligation part of the writer that owns HostKeyboardState and test refusal at every write and flush. Actual delivery after partial IO cannot be proved. host_modify_other_keys_mode is read once in shepr-client/src/loop_config.rs through the core registry. TMUX wins over WEZTERM_PANE or TERM_PROGRAM=wezterm. Stale inherited markers can select the wrong level, absent markers select none. Keep precedence tests and expose the selected reason without logging raw values. No second environment resolution rule found here.

**Design hunt, terminal.**

*A retry can pop somebody else's keyboard entry*

High confidence in the path, unknown frequency on a real tty. In shepr-termio/src/host_term/modes.rs set_host_keyboard_protocol replaces an entry with separate pop and push writes, committing HostKeyboardState after flush. Its failure model assumes the client exits. In shepr-client/src/terminal_output.rs host_write_failure_action and record_host_mode_write retry transient mode failures. terminal_host.rs after_event runs sync_client_shell_keyboard_report_all again.

Suppose the client has pushed its startup entry. Enabling report-all pops that entry successfully and the push returns WouldBlock before writing. The cached entry and terminal_setup.rs keyboard_report_all_active still describe the old state. A retry pops again, this time reaching the surrounding shell's entry. If the desired state reverts before retry, apply_keyboard_report_all can skip repair instead. The conservative exit mask helps with an uncertain final write but cannot make a pop idempotent.

There are also two computations of the destination. HostKeyboardUpdate::restore_state predicts what HostKeyboardUpdate::apply plus the termio setters will install. They agree for the current startup paths. Runtime report-all separately calls record_keyboard_entry and keeps another active bit beside the flags. These are distinct from the legitimate distinction between desired, confirmed and possibly written modes.

Give termio a transition from current to desired HostKeyboardState with one destination, ordered operations, and an explicit write outcome. Derive the pending restore mask from current and destination, then narrow it on confirmed success. Track completed operations and any bytes outstanding before allowing another mode write. At minimum distinguish no progress from an uncertain partial transition and never replay a pop from stale state. Keep the client's panic-safe mask, shell and pane preferences and exit policy there. Test with a writer stopping between pop and push, partway through each, and on flush, with both stable and reversed intent. Startup abort and runtime retry are different policies.

## TRM-032 - Clamped pixel grids map to different columns

**Hygiene hunt, terminal.**

- **There are two child pixel grids after clamping.** shepr-core/src/geometry.rs PaneGeometry::pixel_extent clamps each axis at 65535. PanePixelExtent::cell_pitch and cell_origin use floor division, as do shepr-vt/src/lib.rs CellSizeQuery and shepr-term/src/mouse.rs cell fallback. shepr-termio/src/input/mouse.rs map_axis_within_cell uses floor(index * extent / count) for each target boundary. For 1000 columns at 80 pixels, extent 65535, column 999 begins at 64936 by pitch and 65470 by proportional mapping (one-based). A pixel can map to a different column for a child using reported pitch. The VT comment claiming pitch times grid always equals extent is false. Choose a representable whole-cell extent or share one pitch mapping everywhere. Assert every mapped pixel round-trips to its expected cell at clamped and non-divisible sizes.

## TRM-033 - Host padding is assumed to trail the text

**Hygiene hunt, terminal.**

- **The host grid assumes all padding trails the text.** shepr-client/src/terminal_geometry.rs ioctl_cell_size, shepr-termio/src/input/mouse.rs grid_extent and core cell_pitch repeat integer division with a floor of one. HostPixelExtent::cell clamps the remainder into the last cell, pane_position rejects it, pinned by integer_cell_pitch_ignores_trailing_pixel_remainder. A host with left/top or distributed padding shifts hit tests. A nonzero extent smaller than the grid can still be classed exact, leaving cells unreachable. Use one checked mapping with an explicit origin and mark impossible measurements inexact. Test asymmetric offsets and undersized extents. Actual padding is unknowable from winsize alone. HostPixelExtent::current separately reads window_size().ok() and has no named caller in the Rust tree. Remove it and keep the client snapshot as the sole IO boundary.

## TRM-034 - A blit can be committed against other data

**Hygiene hunt, terminal.**

- **A blit can be committed against different data.** shepr-termio/src/blit.rs encode returns public mutable bytes plus cursor memory. commit separately takes any frame. encode_patch checks hyperlink eligibility, commit_patch rechecks only shape with separately supplied rows and cursor. shepr-client/src/terminal_output.rs currently pairs them and writes before commit. Make a prepared presentation own the exact payload and borrow the encoder until written or discarded. Test aborted writes, retries and stale baselines. The full path logs and returns empty bytes on encoding error while the patch path drops the Result. Both use an infallible Vec today. Use an infallible buffer API or propagate failure consistently so an error cannot become a successful no-op.

**Design hunt, terminal.**

*Blit acceptance, output and commit should form one transaction*

High confidence in the API risk. The current caller in shepr-client/src/terminal_output.rs passes matching data. shepr-termio/src/blit.rs EncodedBlit holds public mutable bytes and next cursor memory. commit takes an unrelated frame and a borrowed encoding, commit_patch takes independently supplied rows and cursor. It is possible to commit twice, commit a patch as a full frame, or commit different valid spans. Revalidating bounds protects indexing and says nothing about what was written.

Use a pending paint borrowing the encoder exclusively, owning the full frame or borrowing the accepted patch, exposing bytes read-only and consuming itself to commit. Drop retains the old baseline. Preserve the explicit failure path for possible partial output, including repaint and invalidating the cursor shape. shepr-vt/src/render.rs DirtyRows is a local example. Keep shepr_protocol::CursorShapeParam until byte emission and represent an unknown cached shape with Option. Today the wire enum becomes u8, with 255 reserved for failed writes and 0 implicitly seeded by setup_terminal. Make that initial assumption explicit.

Two separate decisions belong inside this change.

- blit_patch_to and blit_frame_to_with_cursor_memory_and_clear_policy independently order synchronized output, cursor hide, OSC 8 reset, cursor restoration, sync end and IME anchor. They agree today. Use one envelope with a first-frame clear choice and a row source. Keep the metadata-only fast path.
- cell_grid_width repeats shepr-surface/src/glyph_repair.rs columns, also used by shepr-gui/src/terminal.rs. Grapheme width zero yields zero in the blitter and one in repair. Pane widths agree. Give GridCellWidth a placement method in shepr-protocol or use one shared surface implementation. Retain a separate measured host glyph width for spill repair. I did not establish visible damage from zero width. Test adjacent spans where a narrow-cell VS16 glyph spills into an unchanged successor in a second span. paint_row_cells resets invalidated per span and patch_cell_at suppresses restoring a successor present anywhere in the patch. validate_patch_rows permits adjacent spans. I did not verify that a current producer emits this case.

## TRM-035 - Terminal sequences are still spelled outside their owner

**Hygiene hunt, terminal.**

- **Shared VT spellings still have local owners.** shepr-term/src/seq.rs defines bracketed paste markers used by termio, but shepr-mux/src/pane/runtime/input.rs paste_payload spells both twice for stripping and wrapping. ColorReply and ColorQuerySequence repeat the OSC target match, HOST_COLOR_QUERY_SEQUENCE hardcodes two more, and termio host_term/theme.rs parses them again. CSI 16 t is in seq.rs, shepr-vt/src/scan.rs dispatch_csi and the reply pair in vt lib.rs and termio raw_input.rs. host_term/modes.rs HOST_MOUSE_REPORTING_DISABLE_MODES copies seven DecMode numbers plus host-only 1015. key/tables.rs defines drag as both offset 32 and a separate bit, raw_input.rs parse_mouse_cb repeats release 3 in its motion branch. Use typed builders and shared constants in shepr-term, retaining host-only cleanup order. Test exact bytes against independent literal fixtures, then round-trip the supported forms. A production-only text rule can guard paste markers and DEC numbers.

**Hygiene hunt, panes-persist.**

48. **Bracketed paste framing is duplicated.** mux/pane/runtime/input.rs paste_payload hardcodes both delimiters in removal and formatting. shepr-term/src/seq.rs already owns BRACKETED_PASTE_START and END. They agree today. Move framing and delimiter removal into a shared term helper with the pane's control filtering explicit. Keep literal byte tests for nested markers and ordinary whitespace and lint production spellings outside the owner.

## TRM-036 - Mode and key tables check only their last variant

**Hygiene hunt, terminal.**

- **Table checks stop at a named last variant.** shepr-vt/src/modes.rs MODES indexes shepr-term/src/modes.rs DecMode by discriminant. The compile-time assertion ends at InBandResize. Appending a variant and its number after that one leaves the assertion and uniqueness loop green while lookup can index past the array. Generate the enum and complete list together or use an exhaustive match. Similarly shepr-term/src/key/tables.rs functional_keys! repeats the matched KeyCode and returned KeyCode on each row. Generate both from one expression or check every row in both directions. Current rows appear consistent.

## TRM-037 - Help rows and editing rules live with the wrong owner

**Hygiene hunt, terminal.**

- **Help uses display strings as identity.** shepr-termio/src/input/keybind_help.rs insert_help_row_after and merge_help_row link or merge actions using labels from shepr-config's keybinding_rows! macro. The cross-repetition macro limitation is documented. every_indexed_row_follows_a_row_of_its_group checks target presence, and default_help_screen_rows_are_pinned checks output. Neither makes ambiguous duplicate labels impossible. Use action/group IDs for placement and merging. The literal unset and separator are also repeated across binding_label, indexed_label and merge_help_row. Use one label formatter and preserve the existing screen test.

**Design hunt, terminal.**

*Separate editable text, pane text and shell commands*

High confidence on ownership. shepr-termio/src/text_editor.rs TextEditor::word_boundary and shepr-gui/src/master/editor.rs class and word independently classify graphemes by first scalar, skip spaces and consume one identifier or punctuation run. They agree today. The GUI already imports repair_caret, previous_caret and next_caret from termio. Move grapheme movement, word boundaries and caret repair together into a small shared text module. Bind validated byte offsets to the text being sliced. previous_caret and next_caret currently accept any usize and slice directly. Keep GUI undo, selection, approval revision and TUI field normalization with their respective owners. Pane output has its own legitimate separator rules in shepr-term/src/word.rs.

TextEditor::handle_key currently reaches a printable character via input/keybind_help.rs keybind_help_text_char, then copy_mode.rs copy_mode_key_char. input/fixed_keys.rs FixedKey::Character also reaches into copy mode. Move that modifier and alternate rule to a named TerminalKey operation. Keep committed text precedence explicit. Copy commands, page overlap and help grouping are shell behavior. Put them beside shepr-client/src/shell/copy and the other overlay bindings. Preserve the shared config keybinding_rows table. Its indexed help_after and navigate merging in input/keybind_help.rs use display labels as identities. Give rows stable action or group keys so renaming prose cannot silently reorder or merge help. The current ordering test catches some drift.

## TRM-038 - Clipboard fallback is decided in two crates

**Hygiene hunt, terminal.**

- **Clipboard route and fallback are split.** shepr-termio/src/host_term/title.rs write_clipboard_bytes tries helpers then OSC 52. shepr-client/src/clipboard_forwarding.rs write_server_clipboard tries helpers itself, checks shutdown, then calls back through forward_clipboard with forced Osc52. No helper runs twice today. Put the decision in one route operation accepting a guarded terminal fallback, with the shutdown check immediately before actual output. Test helper success, timeout and shutdown during the helper. shepr-client/src/terminal_host.rs intentionally waits synchronously for user copies, so a slow helper stalls that event loop up to its deadline. Keep the user/program distinction explicit if moving this work to a queue. docs/clipboard.md still describes successful pane dictation as never pressing Enter, inconsistent with the conditional send described in docs/drive.md and the current scope. Link to the single authoritative decision rule and test ordinary paste separately from dictation.

## TRM-039 - The preview leaves a reader on the terminal

**Hygiene hunt, terminal.**

- **Preview query lifetime is detached from raw mode.** shepr-palette-preview/src/query.rs query_terminal_theme spawns a blocking stdin reader, never joins it and drops RawMode while the reader can still consume another read. On return to a slow output sink it can take subsequent input. stdin and stdout being terminals does not prove they are the same terminal. RawMode::drop ignores restore failure, the while-let loses read errors, and recv_timeout conflates timeout and disconnection with a successful partial theme. A missing background can therefore be reported as a colour limitation after an IO failure. Use one pollable terminal handle and an explicit fallible restore with Drop as backup, returning separate completion, partial, EOF and error outcomes. Inject a reader, writer and clock and test each failure, including terminal mismatch. The existing preview dependency rule would need a termio adapter to reach platform polling.

**Design hunt, terminal.**

*Host probes have different definitions of a reply*

High confidence. shepr-palette-preview/src/query.rs scan_replies and osc_end reframe OSC and CSI despite sharing the color payload parsers in shepr-termio/src/host_term/theme.rs. The preview accepts any private CSI ending in c as the device-attributes sentinel, including `CSI ? c`. termio input/raw_input.rs parse_host_keyboard_probe_response requires nonempty digits or semicolons. consume_host_keyboard_probe_responses skips bracketed paste and opaque control strings. The preview can take a pasted color or sentinel as a reply. It rescans accumulated bytes on each receive, uses an unbounded channel and leaves a blocking stdin reader alive while rendering.

Use one bounded probe reader in termio based on shepr-client/src/terminal_setup.rs query_host_escape_disambiguation and shepr_platform::{poll_fd_readable,read_fd}. Share frame recognition, DA completion and opaque regions, with per-probe accumulation and a deadline. The TUI must retain unrelated bytes. The preview can discard them and keep partial colors on timeout. Distinguish timeout, EOF and read failure from a completed probe lacking a background. Today the thread silently turns a read error into a partial theme and main.rs can blame the terminal's missing color. This is a small development tool, so remove the second reader rather than building a general query scheduler.

## TRM-040 - Preview input is collected without a limit

**Hygiene hunt, terminal.**

- **Preview collection is unbounded by bytes.** The same function uses an unbounded mpsc channel of 4096-byte chunks, accumulates a Vec and rescans the whole prefix per chunk. The two-second deadline begins after writes and is checked only after each scan. It bounds neither queue bytes nor a blocked write. In contrast shepr-client/src/terminal_setup.rs limits startup input to 64 KiB and uses a deadline. Both specify a 4096-byte read in their own limits.rs. Give the preview a bounded incremental decoder, a total byte budget and one IO deadline. Test endless input, fragmented OSC and a missing sentinel with virtual time. A shared terminal read adapter could own the chunk size.

## TRM-041 - Two reply framers disagree

**Hygiene hunt, terminal.**

- **Two reply framers disagree.** preview query.rs DEVICE_ATTRIBUTES_QUERY repeats the suffix of shepr-term/src/seq.rs HOST_KEYBOARD_QUERY_SEQUENCE. scan_replies accepts any CSI starting with ? and ending in c, even an empty parameter list, while shepr-termio/src/input/raw_input.rs parse_host_keyboard_probe_response requires nonempty digits/semicolons. Preview osc_end and termio osc_string_terminator independently recognize BEL/ST. Preview can also recognize reply-shaped text inside bracketed paste or another control string, which consume_host_keyboard_probe_responses explicitly skips. The assertion that every terminal replies in order conflicts with the timeout fallback. Share a bounded reply tokenizer and DA1 recognizer. Test opaque strings, an early sentinel and late replies, and label partial results. Real host ordering cannot be enforced.

## TRM-042 - Palette replies are assumed to carry one colour

**Hygiene hunt, terminal.**

- **Palette replies assume one pair per OSC.** shepr-termio/src/host_term/theme.rs parse_palette_color_response splits once, and raw_input.rs emits a one-element HostPaletteColors vector. The preview uses the same parser. A host combining pairs loses the entire response, whereas vte src/ansi.rs OSC 4 iterates pairs. raw_input.rs HostReplies counts messages against palette size plus two, without tracking distinct slots. Track actual returned slots and test combined, repeated and missing entries. I did not verify whether the owner's hosts combine replies.

## TRM-043 - The preview command can panic and misdescribes its input

**Hygiene hunt, terminal.**

- **Preview CLI errors can panic.** shepr-palette-preview/src/main.rs std::env::args fails on non-UTF-8 arguments and print!/eprintln! can panic on a closed pipe or failed descriptor. The library print seal in brokkr.toml leaves binary entry points free. Use args_os with explicit refusal and fallible output, test invalid Unix arguments and failing writers, and extend the print rule to this binary. parse_color accepts bare hex (tested), 9/12-digit hash and variable rgb: widths via seq.rs. USAGE and the refusal name a narrower set. Generate accepted spellings from one description and table-test help examples.

## TRM-044 - The preview repeats theme and hue policy

**Hygiene hunt, terminal.**

- **Preview duplicates theme policy.** main.rs Options::parse starts at HostHue::Blue while shepr-config/src/machine.rs DEFAULT_LOCAL_HUE also chooses Blue. The preview's dependency allowlist excludes config. Put the default with HostHue or check the two in a cross-crate test. Generate USAGE hue names from HostHue::ALL and name. shepr-term/src/host_tint.rs matching_slot and ansi_index duplicate six mappings with intentional orange/purple exceptions. Derive both from one row per hue. shepr-palette-preview/src/render.rs fg/bg repeat the RGB SGR format already in seq.rs ColorParam, and ui_tokens, surfaces and text_tokens maintain overlapping role lists. Derive those lists from role metadata and test completeness. Preview emits truecolour even for redirected output and limited-colour terminals, so printed numeric contrasts describe intended RGB values only. Document that assumption.

**Design hunt, terminal.**

The set of hues sharing an accent chroma is another decision. shepr-client/src/shell/sidebar/host_colors.rs HostHues::configured and preview main.rs Options::parse independently include local, deduplicate and order by HostHue::ALL. They agree. HostPillPalette::derive accepts any slice, including duplicates and missing local. Have one palette input built from local hue and additional hues. Derive UI, pills and polarity together. Keep HostHue and TerminalTheme available below config. Move the client color math, UI tokens and associated limits out of the emulator-facing vocabulary into a client presentation module shared with the preview, for example in termio once its presentation role is explicit. No need to link the client shell into the preview.

## TRM-045 - Two sRGB conversions

**Hygiene hunt, terminal.**

- **Two sRGB transfer functions.** shepr-term/src/color.rs relative_luminance linearizes f32 at 0.03928, src/host_tint.rs srgb_to_linear uses f64 at 0.04045. Both thresholds fall between channels 10 and 11 for u8, so the branch agrees today. Share a single conversion and test all 256 input values and current contrast targets. Keep the distinct gamma-encoded appearance classifier for child queries.

## TRM-046 - Unused public items in the terminal crates

**Hygiene hunt, terminal.**

- I found no callers of shepr-vt/src/lib.rs InputModes::focus_reporting_enabled or color_scheme_reporting_enabled in workspace Rust sources. Their fields are populated by input_modes and participate in derived traits. Check snapshot comparisons before removing the fields. Keep the underlying live terminal modes. shepr-termio/src/blit.rs BlitEncoder::is_current has only in-file test callers. Gate it for tests. The unused HostPixelExtent::current above is another exported item rustc considers reachable. Extend the name scan approach of scripts/check_dead_test_helpers.py to flag exported production items with no production references for review. Name searches cannot prove absence of macro-generated or external callers.

## TRM-047 - Two similar test parsers simulate different schedules

**Hygiene hunt, terminal.**

- Two test helpers named parse_raw_input_bytes_sync live in shepr-termio/src/input/raw_input.rs and shepr-test-fixtures/src/termio.rs. Both use the default framer and one flush. The test-fixtures crate depends on termio, and termio's local helpers are cfg(test), so there is a real boundary. Neither simulates the host's for_host_input plus follow-up wait. Keep these helpers labelled as one-read/one-flush fixtures and run a shared byte corpus through both and the actual host schedule. Avoid a new production API solely for this duplication.

## TRM-048 - Row numbers do not say which screen they belong to

**Design hunt, terminal.**

*Absolute rows lose their screen at the command boundary*

High confidence in the representation and race. I did not observe an actual stale copy. shepr-term/src/coords.rs distinguishes AbsRow, ScreenRow and ViewportRow well. But shepr-vt/src/rows.rs RowOrigin deliberately stops counting on the alternate screen and with disabled history. Terminal::{history_origin,absolute_row_for_screen,screen_row_for_absolute} in lib.rs use the same number space throughout. An alternate row can be numerically identical to a retained primary row. shepr-term/src/selection.rs Selection<P> binds a pane only.

The question "do these points still refer to this screen?" is answered independently in shepr-client/src/shell/input/selection.rs surface_presented and shell/copy/mod.rs surface_presented by comparing presented size and alternate_screen_active. Both clear on observed changes. shepr-mux/src/pane/terminal/backend.rs search_text_window compares columns and active screen between lock holds. It starts with the screen found at execution. Height matters for the two client layouts and need not invalidate a logical search. The shared problem is that none can detect an intervening switch back from those observations alone.

More importantly, shepr-protocol/src/command.rs PaneSelectionReadParams, PaneCopyMotionParams and PaneCopySearchParams send naked PaneTextPoints. shepr-server/src/app/api/panes/copy.rs pane_selection_text reconstructs a range and shepr-mux/src/pane/terminal/helpers.rs terminal_extract_selection resolves it against the current grid. A selection on primary row zero without history can read alternate row zero if the child switches after the frame and before the read. The client's later invalidation is too late. An evicted row and an unreadable core also collapse through Option into Unavailable(String).

Mint a screen generation in the adapter on actual screen replacement, including reset. Attach it once to a pane's row space in surface metadata, carry it with retained selections, search results and requests, and check it under the core lock, including across search chunks. Give stale screen, evicted row and unreadable core distinct outcomes through the endpoint. Keep ordinary selections live through edits and primary scrolling. A per-byte content revision would invalidate too much. Make viewport-only semantics explicit for disabled history and alternate rows. Exercise a queued read across one swap, a swap out and back, eviction and a harmless rewrite.

A smaller trap here is AbsRow::viewport_row(top). Below means the difference overflows u16. A point 30 rows down in a 24-row view returns At. shepr-client/src/shell/input/mouse.rs compensates with a separate height check. Put the bounded conversion on a viewport with top and actual presented height, leaving the unbounded difference as an offset.

## TRM-049 - Two key encoders answer differently

**Design hunt, terminal.**

*One pane key encoder and one host event model*

High confidence. shepr-mux/src/pane/terminal/input.rs encode_terminal_key_with_input_modes dispatches Char to encode_terminal_key and reconstructs KeyEncodeModes for other keys from either InputModes or a second core lock. runtime/input.rs already tried to take that snapshot. shepr-term/src/key/encode.rs has two public encoders accepting every TerminalKey. They give different answers for the same non-text input. With disambiguation alone bare Escape is CSI 27 u through the modes entry and a literal ESC through the protocol entry. Legacy Ctrl+Backspace is BS through the modes path and DEL through the other. Current mux routing normally selects the intended path. Many unit tests use encode_key, which calls the narrower implementation even for non-text cases.

Make InputModes expose one KeyEncodeModes projection and use a single public encoder, keeping character policy internal. Choose the unreadable-core fallback once in runtime. Return a typed disposition for bytes, suppressed release and unrepresentable key. Today all empty answers become success in shepr-server/src/server/pane_input.rs apply_key. Worse, encode_legacy prefixes Alt before checking encode_legacy_inner succeeded. Alt plus a decode-only key such as F13 produces a lone Escape if passed to this encoder. Suppress the unsupported chord as a unit. I did not verify that every host-only key reaches the server. This needs no expansion of the supported key set.

# How each report spells its paths

**Hygiene hunt, panes-persist.**

Static source review. Paths below use PTY for crates/shepr-pty/src, mux for crates/shepr-mux/src, server for crates/shepr-server/src, app for server/app and headless for server/server/headless. Confidence is high for the code paths described unless marked conditional. Examples are deductions and proposed tests, not observed runs. I did not build, run tests, inspect live state, simulate resource exhaustion or measure scheduling, disk or kernel behavior. I followed the shutdown sequence into headless.rs and selected dependencies. I sampled tests and surrounding callers, without auditing every platform implementation, emulator behavior or client rendering path.

The useful existing controls are brokkr.toml's clock, limits, printing, path and dependency rules, clippy.toml's environment and filesystem seals, and scripts/check_structured_logs.py. The logs check covers vocabulary and routing, not attribution, sensitive values or factual outcomes. The three limits.rs files already give a useful inventory. Several remaining policies are implicit in control flow or library defaults.

**Defect hunt, terminal.**

Static review only. I followed the Rust paths into the pinned
alacritty_terminal 0.26.0 and vte 0.15.0 sources and across the pane and
client boundaries. I did not build, run tests, start a terminal session or
query a host. The examples below are proposed regression cases derived from
the code, not observed runs. CSI stands for ESC followed by [.

**Hygiene hunt, terminal.**

Static reading only. Paths below start in crates/ unless otherwise stated. I followed the four terminal crates into their immediate consumers, the relevant documentation, build rules and the registry sources for Cargo.lock's alacritty_terminal 0.26.0, vte 0.15.0 and unicode-width 0.2.3. I did not build, run tests, exercise a terminal, measure memory, check live host behaviour or verify the behaviour of newer releases. Examples below are deductions or proposed test cases. Confidence is high for the source observations. I call out uncertain consequences separately. Findings are grouped by ownership, without ranking.

**Design hunt, terminal.**

I would start with three changes. Give the VT adapter its own bounded Kitty state, make the host keyboard writer account for partial transitions, and carry the screen that a row belongs to through copy requests. All three have concrete failure paths even when both ends run the same build. The next largest payoff is a single host input decoder that keeps enough information to interpret a report without rereading its bytes.

This is a source review. Paths below are relative to crates/ unless they name a registry dependency. I checked the relevant parser, handler, grid and stack code in vte 0.15.0 and alacritty_terminal 0.26.0. Examples are deductions from code. I did not build, run tests, start a terminal, or reproduce timing or performance results. CSI stands for ESC [ throughout.

# What the hunters would keep, and what they did not check

**Defect hunt, terminal.**

- I found no separate confirmed defect in grapheme editing, RGB reply
  scaling, mouse coordinate encoding or the palette contrast arithmetic.
  I did not exhaustively check all Unicode combinations, real terminal
  timing, every host protocol variant or the native renderer.

**Hygiene hunt, terminal.**

- I found no additional independent concern in selection shape, scrollbar geometry, word classification or the plain copy-motion vocabulary. No out-of-place filesystem writes, new environment readers bypassing the registry, or direct secret-bearing production log calls established in these four crates. TextEditor redacts Debug and the raw event log emits length and kind. RawInputEvent, FramedRawInputEvent and TerminalKey still derive Debug over typed or pasted content, so future generic diagnostics could expose it. Redacted Debug implementations plus a sentinel test would enforce that boundary more directly than scripts/check_structured_logs.py, which checks channels and keys. I did not audit arbitrary downstream logging or dependency feature combinations.

**Design hunt, terminal.**

The split between shepr-term vocabulary and shepr-vt implementation keeps parser dependencies off the client. The shared functional key and mouse tables, validated ScrollMetrics, separate ListScroll and typed clipboard sizes already express useful decisions once. Keep the distinction between synchronized buffering and replay-order mode state, and between host theme defaults and child overrides. Preserve the single physical grid under the VT adapter, independent damage consumers and short search lock holds. I would spend effort on the missing provenance and repeated decisions above before replacing those mechanisms.
