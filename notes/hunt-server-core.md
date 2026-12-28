# Server-core defect hunt

Static review only. I read source, tests and the relevant contracts. I did
not build, run tests, start a server or observe live clients. Paths beginning
with server/, app/ or ui/ are under crates/shepr-server/src/. The examples
below are proposed reproductions. Confidence refers to the code path, not
how often the owner hits it.

## 1. Dictation can submit someone else's pending input

High confidence. This can send a draft the owner meant to review.

docs/drive.md says existing text leaves Enter to the owner. The native
ShellPaneInput arm in server/headless.rs and the phone ObserverAction::Input
arm in server/headless/endpoint_requests.rs both reach server/pane_input.rs
dictate. They check the foreground job, ownership, screen and cursor. The
final check in shepr-mux/src/pane/runtime/input.rs try_send_dictation holds
the core lock through enqueue. That protects against redraws during the
check. It cannot see earlier input that has yet to produce a redraw.

Start with an eligible idle agent and an empty composer. Queue an ordinary
paste of "draft " from one client, then final dictation from another before
the first paste is echoed. Both events can run in one drain_server_events
batch. try_send_bytes hands the first payload to the PTY actor inbox
(shepr-pty/src/actor.rs try_write_user_input). It does not advance the
terminal's content revision. PaneTerminalCore::unchanged_prompt checks just
revision equality and synchronized output. The same empty row still
authorizes the second payload with Enter. The child can then receive
"draft ", the dictation and Enter in order. Two dictations can likewise
spend the same prompt evidence twice. No stale client or malformed request
is required.

Treat accepted prompt-changing input as consuming the evidence. Cover all
writers to the same runtime, including the observer. An empty actor inbox
alone would be insufficient since the child can have read the first input
without repainting. Test with a recording input sink and a fixed screen,
then with fresh prompt evidence. I did not measure actual agent echo times.

## 2. A restored shell can receive user input ahead of its resume command

High confidence in the ordering, timing-dependent in use.

app/agent_resume.rs start_restored_pane installs the runtime and holds the
known session's shell command until launch settlement. During Launching,
AgentResumeState::is_pending is true but waiting_agent returns None
(shepr-mux/src/terminal/state/mod.rs). ui/restore_card.rs therefore drops
the card, and server/pane_surface.rs publishes no restore_buttons. The
client's shell/restore_choice.rs stops intercepting input at that point.
This interval can be long if the child's directory is slow to enter.

The observer explicitly refuses pending panes. ShellPaneInput in
server/headless.rs checks for a runtime and visibility only. Type or paste
into this newly blank pane while launch is pending. The bytes can enter
the PTY queue before app/pane_launch.rs handles Launched and calls
send_resume_command. For example, a typed prefix can become part of the
shell command terminated by the server's carriage return. A successful
enqueue still clears the plan. This defeats the documented Enter action
to resume the saved conversation, even though launch succeeded.

Keep the launching pane unavailable to interactive input until the resume
command has queue priority. Show that state and report refusals. A test
can withhold settlement, submit text, then inspect the first queued bytes.
I did not check the line editing behavior of each supported shell.

## 3. Rendering can consume a screen flip without applying its PTY size

High confidence in the race. Persistence depends on subsequent output.

server/headless/client_views.rs settle_workspace_geometry_before_plan
relies on every screen flip raising a render signal. With scrollbars on,
entering the alternate screen frees a column and leaving it reserves one.
The child needs the corresponding resize.

1. Start a due render with ordinary PTY damage pending. In
   server/headless.rs run, render_plan(true) checks the flip flags.
2. After the workspace has been checked, the PTY parser changes screens.
   shepr-mux/src/render_signal.rs request_pty_coalesced can fold this
   change into the already queued pane slot.
3. run calls take(), clearing that slot and pending bit. Both pty_dirty
   and the earlier render_signal_pending are true. With no title, epoch
   change or refused viewer, the loop reuses the old plan.
4. server/headless/retained_surface.rs can detect AlternateScreenGeometry
   and promote to full rendering. Despite its comment, that runs the pure
   renderer, never geometry settlement. The next render_plan(false)
   skips the still-set flip flag.

A quiet application can now wait at the wrong width indefinitely, with a
clipped column or unused space. A timer-only full draw cannot fix this.
Settle against the batch after taking it, with new damage able to schedule
the next batch. Exercise a flip between planning and take with no further
PTY output.

## 4. Async completions can starve while rendering keeps up the load

High confidence in the scheduling hole. I did not benchmark the load
needed to sustain it.

server/headless.rs run drains app, API and client events each iteration.
The only receive from completions.1 is in next_loop_event, below an
unconditional continue after rendering. RenderCadence records the time
sampled before rendering. With continuous visible damage and passes taking
at least MIN_RENDER_INTERVAL (16 ms), each next pass can already be due.
The loop can service new requests indefinitely without polling any ready
completion. Tokio fairness inside select cannot help when select is skipped.

This affects actual commands. server/headless/master.rs hands the reply to
this queue, and server/headless/names.rs profile_start hands it the launch
itself. A completed lookup can wait past the caller's timeout and start the
agent when rendering finally quiets. The queue has 32 slots and additional
senders await space. I did not trace caller cancellation through every
frontend. The profile launch closure itself runs drive_start before trying
to send its result.

Drain a bounded number of ready completions on every running turn with the
same stop gate as other requests. Test a prequeued closure under repeated
over-budget render turns. This is a loop scheduling issue independent of
the workers producing the results.

## 5. A mouse event can change the extent it was just validated against

High confidence. An existing test expects the stale coordinates.

shepr-term/src/mouse.rs admit_pixel_report requires a report mapped to the
current pane extent and inside it. In server/headless.rs ShellPaneInput,
admit_pixel_reports runs before claim_client_geometry(Interaction). That
claim can immediately resize the PTY. encode_pane_mouse_report then uses
the already admitted x and y verbatim when mode 1016 is active.

Use two exact hosts with the same cell counts. Let the current controller
have 10 by 20 pixel cells and the other have 8 by 16. Both receive the
controller's extent. A move near the right edge from the second viewer is
mapped into the larger extent, passes admission, and makes that viewer the
controller. The same x can now be outside the child's new width. Even
in-bounds coordinates can name a different cell.

server/headless/tests/pixel_mouse.rs
non_source_client_with_matching_grid_captures_and_delivers_pixels uses
different cell pitches and asserts the old raw coordinates. The adjacent
different-grid test explicitly recognizes that interaction resizes before
encoding. Check against the resulting extent, falling back to the reported
cell when stale. Also recheck synthetic mouse-up events on teardown.
release_client_shell_inputs replays the stored position without admission
after any intervening resize.

## 6. One workspace's discrete action ends another's resize delay

High confidence. This breaks the per-workspace settle behavior described
in app/pane_resize.rs and AGENTS.md.

Have two presenting clients on different workspaces. Drag A's window,
which records its new area and queues a Settled resize. Before the deadline,
toggle zoom in B. In server/headless/client_views.rs claim_client_geometry
uses Immediate for this command. resize_shell_workspaces_sized_for checks
whether B sizes any workspace and then calls apply_all_workspace_geometry
for every workspace. App::apply_workspace_geometry unconditionally resizes
and clears A's pending entry for Immediate, even when A's target is
unchanged. More drag events cause another resize. An unrelated client
departure takes the same global immediate path.

Determine timing per affected workspace. Verify A's grid and original
deadline survive B's zoom while B updates immediately.

## 7. Drive-created workspaces skip the sole presenter's geometry

High confidence in the discrepancy. The visible effect depends on whether
another geometry event intervenes.

The rule above workspace_geometry_source in server/headless/client_views.rs
explicitly sizes every workspace for a sole presenter, including hidden
ones, so switching to one never resizes it. app/drive.rs drive_start always
passes headless_spawn_geometry to create_workspace_with_agent. Creation
records that geometry immediately. Neither dispatch_api_request nor the
profile_start completion reapplies the rule after the insertion. The
automatic-workspace helper returns early for a nonempty session, and
settle_workspace_geometry_before_plan sees an existing area.

With one large window attached, start a drive agent while viewing another
workspace. It can draw at the configured headless dimensions with no cell
size until navigation resizes it, rewrapping output. A screen flip or other
geometry settlement can mask this. Choose initial geometry for a new hidden
workspace using the presenter rule before spawning, for both launch paths.

## 8. CJK cursor reveal invents a cursor at the top left when clipped

High confidence. Requires the optional reveal setting.

app/pane_resize.rs promises an out-of-rect cursor stays undrawn. In
shepr-mux/src/pane/runtime/read.rs place_cursor returns CursorRead::Unavailable
for a cursor beyond either edge. ui/pane_surface.rs PaneSurface::cursor
maps that to None and, when reveal is enabled and scrollback is at bottom,
constructs a visible cursor at area.x, area.y. A large controlling client
and a narrower viewer with the cursor near the right margin suffice. The
smaller viewer gets a false input-method anchor. Both ui/surface.rs and
server/headless/retained_surface.rs use this function.

Reveal only a known in-bounds position. The Shown case already carries a
visibility bit for a program-hidden cursor. Test a hidden in-bounds cursor
and a clipped one separately.

## 9. Canvas overwrite leaves half a wide glyph at the right edge

High confidence for the public operation. I did not establish how often
the client supplies an oversized scratch buffer.

shepr-surface/src/compose.rs Canvas::overwrite promises to blank a scratch
glyph crossing the replacement boundary. Take a two-column canvas, a
three-column scratch row containing an ASCII cell followed by a wide
character and its continuation, and overwrite the two canvas columns.
The source call to split_glyph_cells uses the canvas width. In
glyph_repair.rs the glyph end is clamped to that length before testing
coverage. The lead at column 1 appears fully covered and is copied intact
without its continuation. The server's overlay_buffer already scans one
column beyond the scratch edge. Use the same source-boundary rule in
both paths and check the final cell is a styled blank.

## Documentation and remaining coverage

docs/clipboard.md says successful native pane dictation never presses
Enter. docs/drive.md and server/pane_input.rs dictate explicitly allow
automatic submission. High confidence. This can mislead someone relying
on a chance to review. Keep the ordinary paste guarantee and describe
dictation separately.

I found no separate concrete defect in the sampled Git refresh completion
and cwd checks, daemon argument handling, startup lease and socket order,
shutdown flush deadline, preamble or frame splitting. I did not simulate
host shutdown, backpressure or transport failures. I followed adjacent
client, mux, PTY and worker code where it determined the outcomes above.
I did not audit the internals of Master, JSON dispatch, usage, name
correction or session persistence.
