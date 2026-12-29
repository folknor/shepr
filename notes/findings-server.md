# Findings: the headless server, protocol and surfaces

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

## SRV-001 - Rendering can consume a screen flip without resizing the pane

**Defect hunt, server-core.**

*Rendering can consume a screen flip without applying its PTY size*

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

## SRV-002 - Finished background work can starve while rendering keeps up

**Defect hunt, server-core.**

*Async completions can starve while rendering keeps up the load*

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

**Hygiene hunt, server-core.**

* The render branch in HeadlessServer::run ends with continue. Completion
  closures are consumed only by next_loop_event, unlike app, API and client
  events with drains on every pass. If each render takes at least the
  16 ms cadence and PTY damage is continuous, the next pass can render
  again without ever polling completions. This matters even for a single
  command. The queue named NAME_COMPLETIONS in limits.rs also serves
  profile_start and master_query (headless/names.rs and headless/master.rs).
  Their spawned tasks await send with captured results. A bounded channel
  leaves the number of waiting producers unbounded if a peer keeps issuing
  requests. A selected Complete is also discarded by the stop branch and
  queued closures have no shutdown refusal operation. Use bounded admission
  before spawning, a typed completion with execute and cancel outcomes,
  and a fair drain before rendering. Simulate continuously overdue renders,
  blocked consumers and stop at dequeue. Verify bounded outstanding work
  and that late starts are refused, never replayed.

## SRV-003 - Mouse coordinates are used after the pane size changed

**Defect hunt, server-core.**

*A mouse event can change the extent it was just validated against*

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

**Design hunt, server-core.**

*Validate mouse coordinates at encoding and bind held input to its runtime*

High confidence in the ordering problem. server/headless.rs, apply_server_event
for ShellPaneInput, calls server/pane_input.rs::admit_pixel_reports with the
current pane extent. It then tracks the press and can claim geometry for an
interaction, resizing the pane immediately. apply_mouse reads fresh input
modes but strips the PixelReport down to x/y and cell coordinates.
shepr-mux/pane/terminal/input.rs::encode_mouse_event_with_modes passes the
new modes to shepr-term/mouse.rs::encode_pane_mouse_report. With 1016 still
on, a Pixels position goes straight through. The old extent is gone.

An even simpler case is disconnect during a drag. ClientConnection::
track_shell_input in server/clients.rs saves a synthetic Up with the old
position. Resize the PTY, then deactivate or disconnect the client.
HeadlessServer::release_client_shell_inputs resolves the public id and calls
apply_client_pane_input_events directly, bypassing pixel admission altogether.
The existing stale geometry unit case in server/pane_input.rs exercises the
helper with an already stale extent. It cannot catch either ordering.

Carry the report and host evidence up to the conversion to Position. Use
admit_pixel_report against the very InputModes used for encoding, after
geometry settlement, also on teardown. Fall back to the canonical cell when
evidence is missing. Exercise two exact hosts with equal grids but different
cell pixels, then a disconnect after a resize.

**Design hunt, terminal.**

*Admission should produce a value*

High confidence as a design gap. shepr-term/src/mouse.rs pixel_mouse_eligible and admit_pixel_report are already one policy. The client and server checking it at different times is appropriate. But shepr-server/src/server/pane_input.rs admit_pixel_reports mutates ineligible wire events to cells and leaves eligible ones in their original type. apply_mouse can construct Position::Pixels directly from any wire report. encode_pane_mouse_report trusts that form when 1016 is on. Make admission return a cell fallback or a checked pixel value with private construction. Resolve against the same pane modes used for encoding, keeping the original cell. I found no proof that the current live caller bypasses admission.

## SRV-004 - One workspace's action ends another's resize delay

**Defect hunt, server-core.**

*One workspace's discrete action ends another's resize delay*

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

**Hygiene hunt, server-core.**

* In server/headless/client_views.rs resize_shell_workspaces_sized_for
  checks whether a client sizes ANY workspace and then applies timing to
  ALL workspaces. claim_shell_workspace_geometry and
  reapply_controlled_shell_workspace_geometry also use global Immediate.
  app/pane_resize.rs apply_workspace_geometry immediately resizes and
  clears a pending wait even when previous == Some(geometry). Two
  clients viewing different workspaces suffice. Start a window drag on
  A, then zoom or swap on B before the 120 ms settle. The immediate
  sweep can resize A early and send the extra SIGWINCH that deferral
  exists to avoid. Derive timing per workspace from changed controller,
  geometry and local mutation. Preserve unchanged pending targets during
  unrelated immediate sweeps. Test that sequence with an injected clock
  and a resize recorder, beyond the existing PendingPaneResizes tests.

**Design hunt, server-core.**

*A discrete change can flush somebody else's resize*

High confidence. In app/pane_resize.rs, PendingPaneResizes very deliberately
keeps one target and deadline per workspace. App::apply_workspace_geometry
unconditionally runs resize_workspace_panes and clears that deadline on
Immediate, even for an identical recorded area and identical pending target.

In server/headless/client_views.rs, resize_shell_workspaces_sized_for asks
whether the client sizes *any* workspace, then calls apply_all_workspace_geometry
with one timing for *every* workspace. claim_shell_workspace_geometry,
claim_unowned_shell_workspace_geometry and reapply_controlled_shell_workspace_geometry
also apply Immediate globally. These routes cover claims, navigation,
topology edits, arrivals and departures. By contrast,
settle_workspace_geometry_before_plan can address a single screen flip.

Take two presenters controlling different workspaces. A drags a border.
Before A's deadline, B renames a workspace. WorkspaceRename claims geometry
in shepr-protocol/command.rs. Even if B already controls its workspace,
claim_client_geometry falls through to resize_shell_workspaces_sized_for
with Immediate. A's intermediate size reaches the PTY. Repeat B's action
during the drag and the settle guarantee is gone. A refusal can take this
path too since handle_client_shell_app_command uses the command traits even
on error.

Keep workspace_geometry_source as the authority on *whose* size wins. Have
settlement compute, per workspace, the previous and next source, desired
pane sizes including cell pixels, and reason for changing them. A discrete
change on B gives no authority to settle A's unchanged pending target.
Represent a claim, a gesture, a topology reconciliation and no geometry work
as alternatives in place of the four flags in GeometryClaimReason::Command.
Preserve immediate first layout, actual takeovers, flips and discrete local
edits. Test both the number of runtime resizes and the original deadline,
including a sole presenter sizing hidden workspaces.

## SRV-005 - Drive workspaces start at the headless size despite an attached client

**Defect hunt, server-core.**

*Drive-created workspaces skip the sole presenter's geometry*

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

## SRV-006 - Cursor reveal invents a cursor at the top left

**Defect hunt, server-core.**

*CJK cursor reveal invents a cursor at the top left when clipped*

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

## SRV-007 - Canvas overwrite can leave half a wide glyph

**Defect hunt, server-core.**

*Canvas overwrite leaves half a wide glyph at the right edge*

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

## SRV-008 - A client can be accepted before its connection is ready

**Hygiene hunt, server-core.**

* In server/client_transport.rs, handle_client_handshake writes Accepted
  before resetting the timeout, cloning two sockets and starting a writer
  with std::thread::spawn. File descriptor exhaustion gives the peer an
  unexplained disconnect after acceptance. Thread creation failure panics
  in the connection thread. I did not establish a process abort. The
  integration worker in server/headless/bootstrap.rs already handles
  Builder::spawn failure. Prepare resources before the positive response,
  make writer creation fallible, and have one guard close the socket on
  every exit including unwinding. Inject clone and spawn failures and
  assert no acceptance, no leaked slot and an identified connection error.
  A text rule can forbid bare thread::spawn outside tests.

## SRV-009 - Closing connections can linger past the shutdown flush

**Hygiene hunt, server-core.**

* The reader owns the API ConnectionSlot in ClientTransportHandler::serve.
  The independent writer owns an Arc to OutboxQueue. ClientRegistry in
  server/clients.rs knows this distinction in remove_client, which explicitly
  closes the outbox, but clear just drops senders. During shutdown
  server/headless/lifecycle.rs clears clients before awaiting barriers.
  A reader already blocked on the next frame still holds ControlSender.
  After flushing, OutboxQueue::recv in server/outbox.rs can wait for that
  sender while the reader waits for a peer that never closes. A queued
  render can even leave after the shutdown notice because a barrier only
  covers control. The one-second wait bounds the loop's wait, not connection
  lifetime during an arbitrarily long final save. The unregistered path
  in server/headless.rs also drops the outbox after retaining just the ack.
  Keep a closing connection with the shutdown handle and slot until flush
  or deadline, discard pending render on entry and shut down both directions
  on exit. Test a peer that reads the notice and keeps its write half open
  while retirement is held. Check EOF, both workers and slot return.

## SRV-010 - Shutdown refusals and flushes have several versions

**Hygiene hunt, server-core.**

* Shutdown has three versions of the same operation. Compare
  client_transport::send_shutdown_to_unregistered_client (try_recv, real
  sleeps, silent timeout), HeadlessServer::send_shutdown_to_unregistered_client
  and lifecycle::{queue_shutdown_flushes,await_shutdown_flushes} (async,
  shared deadline, warning without client id). limits.rs sets two distinct
  one-second flush values and a 5 ms poll. A late endpoint refusal in
  headless.rs or headless/endpoint_requests.rs can add a barrier per request
  before the final barrier, spending control slots. ReleaseMode::Shutdown
  changes held replies to fail-closed admission when the ordinary lane
  would wait. A full lane can erase earlier accepted replies and the
  notice on close. Use one identified terminal batch and one barrier per
  connection with a reserved shutdown budget, an explicit overflow outcome
  and sync/async wait adapters. Exercise both adapters with a tiny full
  queue and a supplied deadline, including cancelled acknowledgements.

**Design hunt, server-core.**

*Shutdown has three dispatchers for late client events*

High confidence in the duplication. server/headless.rs::run handles a stop
after next_loop_event by prechecking a dequeued endpoint request and
separately saving a late ShellConnected. handle_server_event does a similar
match when begin_request_dispatch refuses. reject_late_client_connections
matches both again during channel drain. Only the last path explicitly
routes a refusal to an unregistered outbox. The first two normally see
registered requests because a reader sends its connect first. I did not
find a reachable lost refusal from that difference.

Use one closing dispatcher with the registry and pending connections in
scope for both the selected event and the drain. Queue refusals in order,
then the notice and one control barrier per outbox. Currently
reject_endpoint_request_for_shutdown in server/headless/endpoint_requests.rs
releases replies for *every* client and queues a barrier for the one client
per refusal. reject_unregistered_endpoint_request_for_shutdown also queues
per refusal. complete_shutdown in server/headless/lifecycle.rs adds the
final barriers. Flushes themselves consume control items in send_flush.
Earlier barriers add queue pressure and cannot certify the final notice.
Keep the bounded transport-thread wait for a connection never handed to
the loop, and the one shared shutdown deadline. Test a partially occupied
lane with several late requests, including a connect still in the channel.

## SRV-011 - A closed client queue does not say why

**Hygiene hunt, server-core.**

* OutboxQueue::send_control, send_flush and try_send_control_within_budget
  close on different combinations of item and byte exhaustion without
  recording which budget was hit. ClientOutbox::admission does warn on
  held-reply overflow but lacks client id, as does encode_message_or_close.
  The writer records its actual write error only at debug. The loop
  reaping a closed queue cannot recover the reason. Pass ClientId at
  construction and require a typed first close cause with outstanding,
  attempted and permitted sizes. Log once there, distinguish ordinary
  departure from resource refusal, and test simultaneous close paths with
  captured structured fields. scripts/check_structured_logs.py enforces
  event spelling and error keys, not this information.

## SRV-012 - Client queue accounting is a convention

**Hygiene hunt, server-core.**

* Queue accounting is a convention. OutboxQueue::recv returns a bare
  control Vec or flush sender, then client_writer_loop must separately
  call finish_control_item with the right byte count, including zero for
  flush. Saturating subtraction also hides erroneous double completion.
  ClientOutbox and ControlSender manually balance add_sender/remove_sender.
  A writer unwind skips the final close and can leave writer_alive true.
  Return a charged item guard and give the receiving end a closing Drop.
  Model one sending handle whose clones share the lifetime. Test drop
  between dequeue and write, concurrent close and a waiting held reply.

**Design hunt, server-core.**

The delivery side has three easy-to-confuse units. server/client_commands.rs::
response_within measures encoded payload. limits.rs derives its maximum by
subtracting an estimate of frame prefixes from the control byte cap.
shepr-protocol/framing.rs::FramedPayloadBuffer adds the actual prefixes.
server/outbox.rs::hold_reply charges the framed bytes and the control
lane counts queued plus in-flight bytes. This works at current limits.
Give framing the calculation of framed length or largest fitting payload
and return an owned framed message type. A reply can then be measured,
refused if needed and handed to the outbox already framed. Preserve the
typed limit notice and test exact multiples of the frame size. Keep the
held and in-flight budgets separate.

OutboxQueue::recv returns a bare ClientWriteItem. client_writer_loop has to
reconstruct the charge as Some(data.len()), Some(0) for a flush or None
for a render and call finish_control_item. That function subtracts with
saturation, so a double release can hide an accounting mistake. Transfer
the charge in a dequeue guard, released once on completion or write error.
Keep control priority and the coalesced wake when room is requested.

## SRV-013 - Handshake time limits have several owners

**Hygiene hunt, server-core.**

* Handshake timing has several owners. shepr-server/limits.rs defines HANDSHAKE_TIMEOUT at four seconds and a private
  HANDSHAKE_CLOSE_BOUND at five used only in a const assertion. The
  absolute deadline from accept reaches read_client_handshake. Welcome
  and refusal writes get another five-second stall timeout, and registration
  uses blocking_send without the original deadline. shepr-client/limits.rs
  separately sets LOCAL_HANDSHAKE_READ_TIMEOUT to five seconds.
  The assertion proves an ordering of constants, not the advertised close
  bound. These small writes may ordinarily always fit. Specify exactly
  which phase ends at the bound, share the envelope with the local client
  and use a deadline writer for the response if included. Test with a
  stalled writer and saturated registration. Keep the deliberately shorter
  busy refusal budget in shepr-api separate.

## SRV-014 - Per-client frame memory has no aggregate budget

**Hygiene hunt, server-core.**

* A server control queue measures Vec length after encoding up to the
  protocol's 1 GiB message limit, even though the queue permits 16 MiB.
  See ClientOutbox::frame, ControlSender::send and protocol/framing.rs
  FramedPayloadBuffer. Endpoint replies have an earlier measure in
  server/client_commands.rs, snapshots have no equivalent preflight.
  Render memory is outside that budget. A writer can hold one render
  while another fills the slot, alongside a cloned committed grid per
  viewer (headless/render.rs render_client_full). The 64 active connections
  in shepr-api/limits.rs and 2^22 cells per surface are independent caps.
  This is a large bounded product, not a measured leak. Give the encoder
  the actual lane budget, reserve aggregate bytes before retaining frames,
  and share identical immutable grids until mutation. Test reduced budgets
  with two clients and an in-flight write. A slow client must never block
  the other's progress.

## SRV-015 - Held presses accumulate for the life of a connection

**Hygiene hunt, server-core.**

* server/clients.rs track_shell_input retains presses without generated
  text per public pane and key or button. There is no lifetime cap or
  pane removal cleanup. The whole map drains only on deactivation or
  removal. A peer missing releases can accumulate entries across closed
  panes and distinct character codes for the life of a connection. On
  departure headless.rs walks every stale entry. Prune with pane removal,
  bind to runtime generation, and cap live press identities per connection.
  Test repeated create, press, close without detaching and exercise the cap.

## SRV-016 - Release obligations ignore whether a press was delivered

**Hygiene hunt, server-core.**

* Both visible input and off-view releases in headless.rs apply_server_event
  update that map before PTY admission. A refused press can create a
  synthetic release, and a refused release forgets a successful press.
  The off-view filter checks event kind, not a matching held press.
  apply_key in server/pane_input.rs can even reset scroll before discovering
  a release has no encoding. release_client_shell_inputs discards the
  resulting SurfaceChange and omits the known public pane id from its
  warning. Have the input router return a per-event disposition and
  update the release obligation with actual admission. Require a matching
  obligation for off-view cleanup and propagate scroll changes. Test
  press and release failures separately, unmatched releases and a second
  viewer scrolled back on disconnect.

**Design hunt, server-core.**

The map of held presses keys by public pane and press identity and repeats
the target in ClientShellHeldInput. Its value admits any input event. Give
it a release-only value, a single target and the RuntimeGeneration observed
at acquisition. Drop a release for a different runtime. The non-viewer
branch in apply_server_event admits any release-shaped event according to
client_pane_input_releases_press, while track_shell_input independently
matches Key Release and Mouse Up to remove an entry. They agree on shape,
but removal need not find a press for forwarding to occur. One classifier
on the event should return the press identity and phase. Keep legitimate
late releases after navigation. I did not prove a normal user can replace a
running pane while holding a press.

There is a second observable distinction. Tracking runs before queueing.
A rejected Down can create a teardown Up, and a rejected Up erases the lease.
apply_key also resets scrollback before it discovers that an encoded release
is empty. If a client disconnects while another viewer has scrolled back,
the synthetic release can move that shared viewport. Teardown ignores the
returned SurfaceChange, unlike both normal input branches. Track actual
delivery per event and feed all changes, including partial failure, to one
viewer invalidation path. Check a full queue and a release with legacy key
encoding. Decide explicitly which releases should reset scrollback.

## SRV-017 - Scroll charging and its refusal are described wrongly

**Hygiene hunt, server-core.**

* The charge in shepr-protocol/limits.rs expanded_event_count says each
  vertical scroll line expands to an event. pane_input::apply_scroll
  actually sends one wheel report or one alternate-scroll encoding, or
  applies the line count once to local history. Charging conservatively
  may be intended. Document the distinction. On TooManyEvents the
  transport logs events.len(), which can be 1 for 4097 lines, without
  the expanded count or limit. Raw vector overflow instead reaches
  FramingError::Codec through the bounded serde field, generally debug.
  Preserve the typed charge and limit at refusal, and test one large
  scroll and many small events with captured diagnostics.

## SRV-018 - A failed input batch repeats one message thousands of times

**Hygiene hunt, server-core.**

* PaneInputFailures::fmt joins every individual failure. A batch of
  4096 dropped keys can repeat the same sentence 4096 times in one warn
  from report_client_shell_input_failures. Only backpressure reaches a
  shell notice. A closed actor or encoding failure is log-only. Count by
  operation and cause, report partial delivery with pane id and keep
  input out of the error type. Test a full batch against a closed and a
  saturated sender, with a bound on log length.

## SRV-019 - An unreadable pane is reported as unchanged

**Hygiene hunt, server-core.**

* observe_pane maps None from shepr-mux/pane/terminal/backend.rs
  observe_text to Unchanged. None covers equal revision, synchronization,
  poisoned lock and terminal_recent_text failure, even on read(None)
  for a first Follow. An unreadable pane can look current. Use
  Result<Changed | Unchanged | Deferred, ReadError> and return an
  explicit unavailable answer on failure. Test a first read during
  synchronization and a failed snapshot separately.

## SRV-020 - Who sizes a workspace is written through three setters

**Hygiene hunt, server-core.**

* Geometry ownership has three write APIs in server/clients.rs,
  set_geometry_controller, claim_geometry and claim_unowned_geometry,
  plus the live selection in workspace_geometry_source. The three
  setters check presentation but cannot enforce viewing. An absent
  previous controller and a refused setter both return None from set.
  The selector deliberately ignores a remembered nonviewer and permits
  a sole presenter to size hidden workspaces. Store the remembered
  preference as such and make one reducer return controller changes
  and the actual sizes owed. Test connect, navigation, deactivation and
  a returning viewer with a stale preference. I found no evidence of
  a resize alone taking foreground theme ownership.

**Design hunt, server-core.**

A related distinction matters here. App::apply_workspace_geometry returns
whether the recorded area/cell changed. The loop samples visible grid sizes
before and after to infer whether PTYs changed. resize_workspace_panes already
knows whether full PaneGeometry changed. Return both facts directly. A
pending cell-only resize flushed at identical recorded geometry can escape
both loop comparisons. I did not establish a stale mouse mode on screen.

## SRV-021 - A departing client reports ownership changes in two shapes

**Hygiene hunt, server-core.**

* Departure settlement is similarly split. ClientRegistry::set_surface_active
  puts foreground_changed at the top level on activation, but on
  deactivation sets that field false and carries the real change inside
  departure. headless/surface_interest.rs must know which to use.
  remove_client builds a different variant with identical fields, and
  apply_client_departures immediately merges them. The current paths
  handle that convention. Return an exhaustive transition enum carrying
  ownership change once and a must-use settlement for releases, focus,
  geometry and theme. Test a foreground departure with held buttons and
  two different host palettes, including bulk reaping.

## SRV-022 - Missing appearance evidence is handled two ways

**Hygiene hunt, server-core.**

* In clients.rs update_host_theme refuses to infer appearance over an
  explicit report and set_host_appearance checks it again. The latter
  can own precedence. In headless.rs sync_host_theme_from_foreground,
  empty theme plus Unknown leaves the previous appearance, but a
  palette-only report plus Unknown calls set_host_terminal_appearance_state
  and can clear it. This is a real distinction between two kinds of
  missing appearance evidence. I did not find a requirement choosing
  either fallback. Define it in one host observation merge operation
  and test palette-first, no reports, explicit then background, and
  foreground change. Keep theme persistence independent of appearance.

## SRV-023 - A released agent can leave a pending arrival label

**Hygiene hunt, server-core.**

* app/state/actions/events.rs update_terminal_state computes left as
  had_agent && !has_agent && terminal.set_agent_label(None). Removal
  from agent_arrivals therefore depends on whether clearing the label
  changed it. Arrival followed by release before labeling can leave a
  stale pending arrival. This is a conditional invariant, not a confirmed
  wrong label on screen. Split the transition from the label mutation,
  cancel pending arrivals on every departure and test two state updates
  before app/events.rs label_arrived_agents. Also keep pane removal
  cleanup in app/state/actions/workspace.rs forget_removed_panes tested
  against all auxiliary maps.

## SRV-024 - Exhausted counters wrap in some places and saturate in others

**Hygiene hunt, server-core.**

* The shared session generation and client location generation in
  clients.rs, ViewEpoch in render_stream.rs and activity stamps saturate.
  AppState::mark_shell_projection_dirty has a separate forced rebuild
  rule at exhaustion. Wire revisions disconnect on checked_next
  failure in headless/render.rs and surface_interest.rs. ClientIdAllocator
  and shepr-protocol/identity.rs RequestId::allocate instead wrap, the
  latter using ambient process-global state. These horizons are practically
  unreachable. Distinguish uniqueness, cache invalidation and ordering in
  the counter types, inject one allocator per required lifetime and test
  the last two values. A rule against raw counters in identity definitions
  is feasible. Do not make request ids unique only inside one view.

## SRV-025 - A refused Git refresh forgets that discovery is owed

**Hygiene hunt, server-core.**

* app/git_refresh.rs start_git_status_refresh_if_due consumes
  git_identity_refresh_requested and advances last_git_repo_discovery_refresh
  before worker.refresh accepts. A failed worker start schedules a normal
  retry at 1500 ms, but a cached cwd can keep its old key until the next
  five-minute discovery. A lost or abandoned discovery also uses finish
  without remembering its discovery intent. A changed cwd without a
  matching key still gets discovered. Move the discovery debt into the
  in-flight state, clear on successful reconciliation and retain on failed
  admission or loss. Test a cached cwd with a replaced checkout and one
  refused worker start. No live Git failure was induced.

## SRV-026 - Unreachable duplicate guards around workspaces

**Hygiene hunt, server-core.**

* The empty-target branch in that same function follows a nonempty
  workspace check. workspace_git_refresh_targets uses map, one target per
  workspace, without filtering or yielding. The second empty case cannot
  fire today. Similarly create_automatic_workspace checks emptiness before
  App::create_default_workspace checks it again and returns Exists without
  an intervening state mutation. The App method has direct test callers.
  Keep the guard at one owner, simplify the caller's outcome and test
  that existing workspaces survive an automatic creation request.
  Reachability here is source reasoning, not a compiler dead-code result.

## SRV-027 - The unchanged-surface plan can never succeed

**Hygiene hunt, server-core.**

* shepr-surface/delta.rs message calls unchanged_plan only if the
  baseline rejects the transition or dimensions differ. unchanged_plan
  first requires the same transition to be accepted, then equal frames,
  which include dimensions. Its success path cannot run. Return Full
  there and keep unchanged_message after the cell scan. Test equal cells
  with differing dimensions, bad revision and a real unchanged transition.
  This also removes a second definition of unchanged.

**Design hunt, server-core.**

There is also dead fallback logic. delta::message invokes unchanged_plan
only if the baseline rejects the transition or dimensions differ.
unchanged_plan requires the same transition to be accepted and same_topology,
which includes equal dimensions in shepr-protocol/surface.rs. It can only
return None. Return Full there and keep just the post-scan unchanged rule.

## SRV-028 - Surface metadata is optional but always present

**Hygiene hunt, server-core.**

* shepr-protocol/surface.rs SurfaceUpdate.meta is optional. Both production
  constructors, shepr-surface/decode.rs Baseline::update and
  server/render_stream.rs prepare_pane_surface_patch, always produce Some.
  None buys two ways to infer touched panes in admits_update and
  Decoder::decode and even permits reuse of old metadata at an advanced
  projection revision. The None examples I found are test constructions.
  The decoder also stores CellBaseline.meta as Option, initially None
  only while installing a full surface, always set before return. Drop
  both optional states, construct a complete baseline and remove
  MissingMetadata once unreachable. Convert the absence tests to actual
  Patch/Projection round trips. Decoder::current_surface silently maps
  reconstruction errors to absence and I found only test callers in
  the inspected crates. Keep a fallible inspection helper if still needed.

## SRV-029 - Encoder and decoder each decide what is a patch

**Hygiene hunt, server-core.**

* Baseline::update sends Patch whenever projection, topology and pane
  geometry are stable. The decoder independently recognizes that exact
  case inside the Projection branch and constructs another patch, down
  to the same zip/filter over changed or intersected panes. Neither
  normal producer needs that second representation. Choose a canonical
  update kind and have projection decoding install full metadata. If
  keeping the optimization, use one shared conversion. Compare complete
  results and affected pane sets after both a retained update and a
  full-render delta, including a span across a border.

**Design hunt, server-core.**

*Put the semantic transition between the two surface directions*

High confidence. shepr-surface/decode.rs owns Baseline::update, which is
actually the producer called from delta.rs::message. It picks compact patch
metadata for equal projection revision, same_topology and panes_keep_geometry.
Decoder::decode asks exactly that question again when handed projection
metadata, to decide if it can emit a local patch. Both independently select
changed panes by comparing metadata or testing whether any span touches
the pane. For absent metadata SurfaceBaseline::admits_update and the compact
decoder each derive the touched set from spans. They agree today. The
retained server instead includes all collected source panes present in the
recipient when it sends a change. That is a legal superset.

Move Baseline, SurfaceTransition, eligibility and changed-pane selection
into a shared surface transition module. Borrow old and new topology and
pane slices and return either replacement or an iterator over affected
panes. The absent-metadata case can use the old panes on both sides.
Keep the cheap compact decoder path that never compares hyperlink tables.
Keep SurfaceBaseline::check as independent validation of supplied spans,
ids and hyperlinks. Revalidating a patch against the client's own baseline
is necessary. The design problem is the independently derived answer about
what constitutes a patch, not the number of validation calls.

## SRV-030 - Decoded surfaces are not checked for duplicate panes

**Hygiene hunt, server-core.**

* The protocol bounds sequences and validates FrameData shape and
  hyperlink indices, but a full PaneSurfaceFrame can still contain
  duplicate pane ids, invalid hit rectangles or multiple focus flags.
  Decoder::decode validates the frame, not these relations. In
  SurfaceBaseline::check each listed patch pane only needs some match
  and apply_admitted_patch writes the first matching pane for each
  update. Duplicate patches can overwrite one another. Validate unique
  identities, focus and coordinate spaces on topology admission and
  unique patch membership before mutation. Account for pane-local restore
  buttons and intentionally clipped panes. Use malformed fixtures and
  assert that rejected updates preserve the last baseline. No claim
  that the current renderer emits these malformed values.

## SRV-031 - Render state pairs messages, panes and baselines by hand

**Hygiene hunt, server-core.**

* server/pane_surface.rs constructs parallel panes and pane_identities
  vectors. committed_baseline.rs new accepts any pair, surface_mut exposes
  one side and panes checks alignment later. render_stream.rs PreparedRender
  permits any ServerMessage with any optional baseline. commit_sent_frame
  recovers missing state by matching the message and relies on no yield
  between admission and commit. SemanticPatch even holds the same rows
  in two owned shapes. Make Full, Delta and Patch carry exactly their
  required data, construct identities and pane metadata together and
  commit through a successful slot reservation for that client. Test
  closed, occupied, discarded and accepted offers against a decoding
  peer. Existing revalidation is valuable until the types enforce this.

**Design hunt, server-core.**

*Prepare one render transaction per recipient*

High confidence. The current code preserves a valuable property. Only
SurfaceOffer::Queued advances that recipient's baseline. The data available
to commit is weaker than the property.

- server/headless/render.rs::render_client_full and
  server/headless/retained_surface.rs::render_patches mint wire values with
  SurfaceRevision::ZERO for server/render_stream.rs to overwrite.
  PreparedRender::Semantic takes any ServerMessage plus an optional surface.
  commit_sent_frame has an error branch for an impossible missing baseline.
  SemanticPatch carries both a message and a patch, duplicating rows and
  pane metadata and allowing the sent and applied changes to differ.
- server/pane_surface.rs::RenderedPaneSurface and
  server/committed_baseline.rs keep pane identities parallel to wire panes.
  CommittedBaseline::new accepts arbitrary vectors. panes() has to discover
  mismatched lengths and mixed workspaces later. Identity validation against
  a *new* layout is still necessary.
- Full delivery maps ClientPassOutcome to debt in render_full. The retained
  path directly changes debt, collects sent/promote/owed vectors, then
  render_pass_with_boundary settles sent ids. Both decide what a busy slot,
  a queued frame and a closure mean. They agree on slot behavior. Encoding
  failure legitimately differs because a retained update can fall back to
  full. Only the full path uses the injectable SurfaceBoundary.

Use unnumbered candidates, a single client revision allocator, and a private
prepared enum for full frame, compact replacement with its next baseline,
or retained update. Encode from that enum by borrowing the same fields
that commit will consume. Mint the identity sidecar from a single iteration
over paired panes, with one workspace id. Give ClientRenderState one
offer-and-settle operation and return one outcome per recipient, including
fallback before commitment. Retain the existing bounded slot, sharing by
workspace and size, and separate refused versus temporarily owed states.

Split render_patches at its actual phases. Select recipients with free
slots, collect a single maximum-sized dirty snapshot per source, produce
candidate changes per recipient, then deliver. Currently fallback macros
jump out of labeled loops in several phases, and a first fallback reason
is stored on HeadlessServer. Give each stage a typed error with source or
recipient and aggregate at the pass boundary. Tests should inject the same
encoding errors into both paths and compare the decoded client grid and
server baseline after each successful delivery.

## SRV-032 - Full and retained draws sample a pane at different moments

**Hygiene hunt, server-core.**

* Full and retained observations differ. ui/panes.rs draws cells and
  scrollbars separately, render_stream::render_surface_virtual then
  samples cursor, and pane_surface::from_runtime samples revision,
  scroll, mouse modes and screen individually. The final check compares
  synchronized-output epoch. An ordinary content change can invalidate
  the content certificate without deferring the whole draw. Retained
  rows carry snapshot metadata but retained_cursor and
  has_synchronized_pane in headless/retained_surface.rs read again.
  A sync interval starting and ending between those reads is no longer
  active at the final boolean check. Confidence medium on a visible
  mixed frame. Return cursor, modes, metrics and epoch with each draw
  or patch snapshot and check the same certificate at both boundaries.
  Inject redraw and a complete sync interval between collection and
  publication. Avoid extending core locks through serialization.

## SRV-033 - Changed rows are cut differently by two paths

**Hygiene hunt, server-core.**

* shepr-surface/delta.rs changed_rows cuts exactly the differing run
  and gives up past half the grid. retained_surface.rs append_changed_rows
  includes one extra following cell and uses only the span cap. The
  same dirty row can produce different boundaries, and retained dense
  updates do not use the size choice in delta::message. The half-grid
  threshold escapes the numeric-const rules in brokkr.toml. Another
  estimate, shepr-surface/limits.rs MIN_ENCODED_CELL_BYTES = 5, rests
  on the positional cell format in protocol/frame.rs and intentionally
  undercounts style. Share a row planner, name any path-specific density
  policy in limits and have the codec own or test the encoded lower
  bound. Differential tests should include wide glyph repairs, alternating
  changes around the cap and metadata-only updates. Different byte
  counts alone do not establish a display defect.

**Design hunt, server-core.**

A separate discrepancy concerns span ends. server/headless/retained_surface.rs::
append_changed_rows always sends one following cell after a changed run
for width transitions. shepr-surface/delta.rs::changed_rows ends at the last
difference. shepr-termio/blit.rs::paint_row_cells already uses previous and
next widths and can restore an omitted neighbor from the frame. The retained
path can therefore send more cells and mark more damage for the same grid.
I found no proof of a visible glyph error. Make the wire rule logical cell
differences in a shared row iterator, with any extra repaint owned by the
painter that knows host widths. Before removing padding, compare TUI and
native output for both width directions, clipped pairs, neighboring links
and column boundaries. Preserve pane_row normalization on a whole recut row.

## SRV-034 - Render fallbacks lose their reason and client

**Hygiene hunt, server-core.**

* headless/retained_surface.rs records only the first fallback reason
  with get_or_insert, then report_retained_surface_fallback logs that
  reason and a repeated flag without client or source. The set of
  reasons is bounded. Full render's result.ok() in headless/render.rs
  loses even the difference between normal synchronization, poisoned
  core and Unrepresentable. The latter would be owed again indefinitely
  if the grid guard regressed. Preserve typed deferral, park ordinary
  synchronization until a wake, attribute unexpected failure once with
  client and pane and refuse an impossible target. Use the existing
  SurfaceBoundary test seam to check retry and diagnostics.

## SRV-035 - Related surface limits are independent literals

**Hygiene hunt, server-core.**

* MAX_SURFACE_PANES, MAX_SURFACE_SPLITS and MAX_SURFACE_SPLIT_PATH
  in protocol/limits.rs are independent 4096 literals. The split
  comment says it matches the pane limit. delta::metadata_fits checks
  these lengths, but failure selects Full whose fields have the same
  bounded serializers in protocol/surface.rs. A collection refusal is
  CodecError::LimitExceeded inside FramingError::Codec, not the outer
  LimitExceeded handled as oversized in render_client_full. It closes
  the client. I found no shared admission proof from workspace splits
  to these bounds. I did not establish a practical layout reaching
  them. Derive related limits from the representable layout, check at
  mutation or projection, and test small substituted caps through the
  actual serializer. Keep the unrelated patch span cap separate.

## SRV-036 - Reply budgets rebuild the frame overhead

**Hygiene hunt, server-core.**

* shepr-server/limits.rs MAX_ENDPOINT_RESPONSE_ENCODED_BYTES reconstructs
  frame overhead with size_of::<u32>() and div_ceil. Protocol/framing.rs
  owns LENGTH_PREFIX_BYTES, continuation and frame packing. The numbers
  agree today. Export a const payload-for-budget calculation there and
  test exact frame multiples, prefix-only slack and one byte over against
  encode_message. protocol/limits.rs also says only an enormous selection
  could hit the message limit, while server/client_commands.rs refuses
  it near 16 MiB and render_client_full handles oversized grids. Describe
  transport ceilings separately from producer limits.

## SRV-037 - Unused protocol size constants

**Hygiene hunt, server-core.**

* MIN_SURFACE_DIMENSION in protocol/limits.rs is re-exported by lib.rs
  but has no other repository reference I found. shepr-core/geometry.rs
  GridSize uses nonzero axes and clamps to 1 directly. MAX_CELL_SIZE_PX
  already aliases CellPx::MAX_DIMENSION but the uses I found outside
  protocol are client tests. Remove the unused minimum and check public
  re-exports for production callers as scripts/check_dead_test_helpers.py
  does for test helpers. Keep deliberate test-only surface explicit.

## SRV-038 - Codec limit errors travel as text

**Hygiene hunt, server-core.**

* protocol/codec.rs converts a bounded collection error to a private
  control-character-prefixed string, then parses it back in both serde
  custom error implementations. A malformed spelling loses the type.
  Generic serde custom transports display text, so the adapter has a
  boundary reason. Keep the spelling private, test both directions and
  classify collection errors centrally at framing. Today transport
  oversized handling generally matches only the outer framing variant.

## SRV-039 - Command replies are declared apart from commands

**Hygiene hunt, server-core.**

* protocol/command.rs generates commands, kinds and traits in one
  declaration but separately maintains EndpointReply, conversion payloads
  and CommandKind::accepts_reply. Exhaustiveness catches missing arms,
  not a wrong Done versus PaneInfo choice. Put the reply kind in the
  command declaration and generate validation and responder types.
  Existing reply_contract_tests are examples, extend to every kind.
  In client_transport.rs the post-handshake wildcard currently covers
  only EndpointHello according to protocol/input.rs ClientMessage.
  Its comment about a direct terminal client is stale, and future
  commands would silently disappear. Match EndpointHello explicitly
  and let Rust require a decision on each new variant.

**Design hunt, server-core.**

*Finish the typed command contract and keep queue accounting local*

High confidence. The macro in shepr-protocol/command.rs generates command
kinds, names and routing. CommandKind::accepts_reply separately lists the
allowed reply for each kind. The app handlers under app/api.rs and app/api/
and the loop in server/headless/endpoint_requests.rs construct unrestricted
EndpointReply values. For example PaneZoom returns Done and PaneShow returns
PaneInfo. A swap compiles and is discovered only by the receiver. I found
no mismatch in those cases. Declare the reply payload alongside each
command and generate both accepts_reply and the typed server adapters.
Keep shepr-client/endpoint/hub.rs and shell/ledger.rs using that check.
Work::accepts_reply is a separate question about the continuation that
will consume a result.

## SRV-040 - The build id format is written in several scripts

**Hygiene hunt, server-core.**

* The fixed preamble must remain readable across builds. Root build.rs
  emits 16 hex digits or UNIDENTIFIABLE_BUILD_ID. protocol/build.rs
  repeats the marker in parsing and formatting and the lengths 8 and
  16. protocol/preamble.rs separately fixes BUILD_ID_BYTES and magic.
  The build script runs before the library and cannot depend on it.
  A dependency-free shared format module could still serve both.
  Keep an independent literal fixture for the entire historical byte
  record. build_identity_tests.rs checks marker length and construction,
  build.rs tests identity round trips and preamble.rs tests matching
  and refusal. Local round trips alone can move both sides together.

## SRV-041 - Bridged copies of external types need their parity tests

**Hygiene hunt, server-core.**

* Other duplication with an answer. protocol/input.rs WireModifiers
  copies crossterm's bit assignments and converts by retaining bits.
  modifiers_keep_named_and_unknown_bits_in_both_directions already
  checks this bridge. Derive the numbers from the named host flags or
  retain that test when bumping crossterm. shepr-surface/compose.rs
  implements style patching on wire cells, which must retain information
  ratatui does not represent. Its patch_matches_ratatui_cell_set_style_for_reset_and_overlapping_masks
  test is the right parity guard. DecodedWireServerMessage in
  shepr-surface/decode.rs repeats the post-handshake subset of
  protocol/message.rs ServerMessage to exclude welcome and undecoded
  updates. The exhaustive TryFrom currently enforces review. A shared
  post-handshake payload enum could eliminate the field copies.

## SRV-042 - Border titles are cut by character instead of grapheme

**Hygiene hunt, server-core.**

* ui/text.rs truncate_end measures the whole string with UnicodeWidthStr
  but cuts by UnicodeWidthChar. shepr-client/shell/presentation/text.rs
  truncate_end cuts graphemes. A joined emoji followed by enough text
  can be cut after the joiner in a border while remaining whole in the
  sidebar. ui/panes.rs then hands the result to ratatui. Move rendered
  width and grapheme clipping to a common terminal text owner, test
  identical output for sequences with joiners, variation selectors,
  combining marks and CJK at every narrow width. Current server tests
  cover CJK.

## SRV-043 - Logs record commands, session ids and personal paths

**Hygiene hunt, server-core.**

* app/agent_resume.rs logs the entire shell command at info.
  app/pane_launch.rs fail_agent_resume logs a reconstructed command
  and session_ref at warn. The reconstruction can differ from what
  was sent because Claude launch rewriting happens only on the start
  path. logging.rs workspace_created and workspace_renamed emit cwd
  and free-form names, bootstrap.rs seed_startup_workspace_if_empty even
  logs an ignored cwd and pane_launch.rs logs both fallback paths.
  These are private identifiers and project data, not proof of a leaked
  password. Prefer public pane/workspace id, agent, stage and result.
  Keep any essential path detail in deliberate operator diagnostics.
  Test log output with sentinel names, paths and session ids, and
  extend the structured log checker to restrict command/session fields.

**Hygiene hunt, panes-persist.**

33. **Resume diagnostics contain session data.** app/agent_resume.rs logs the full command at INFO before even attempting the shell. app/pane_launch.rs logs command and session_ref at WARN. mux/pane/detect/publish.rs logs the saved reference again on expiry. References can be paths or conversation ids. mux/pane/logging.rs, pane/launch_status.rs and app/pane_launch.rs repeat requested or actual personal directories on normal launches. Prefer public pane, generation, agent, reference kind and stage in ordinary logs. Restrict full paths to actionable failures and keep manual commands on the pane. Add sentinel log tests and extend the structured-log check for raw command and session fields. No real credentials inspected or established.

## SRV-044 - Panic and usage errors print unbounded private text

**Hygiene hunt, server-core.**

* bootstrap.rs log_panics records arbitrary panic Display text and
  calls the previous hook. shepr-daemon/main.rs usage_error joins all
  unexpected arguments verbatim. Neither has a size or sensitivity
  boundary. A mistyped invocation can echo personal arguments. Limit
  output to argument index or known flag and panic location, thread and
  bounded reviewed details. Capture a long sentinel argument and panic
  payload in isolated test processes. No actual secret was inspected.

## SRV-045 - Startup errors lose their stage

**Hygiene hunt, server-core.**

* server/headless/bootstrap.rs RunServerError::Display and
  shepr-daemon/main.rs report_server_error both collapse SessionTarget,
  PaneLaunch, Socket, Runtime, Lease, Logging and SignalInstall to the
  underlying IO display. A bare runtime construction error can lose
  its stage. Final save errors are also mapped to Runtime by headless.rs.
  DaemonExit classification belongs across this dependency boundary,
  but stage and cause should travel together. Keep the exhaustive
  mapping to launch vocabulary in the daemon and render a contextual
  server error once. Test identical synthetic IO causes at different
  stages and both already-running resource cases.

## SRV-046 - Pane and workspace creation share one event name

**Hygiene hunt, server-core.**

* app/state/actions/focus.rs logs refused splits and workspaces through
  logging::creation_refused, always event workspace.create, even though
  successful splits are pane.split. Startup creation failure is WARN
  in bootstrap.rs, automatic creation failure `ERROR` in app/mod.rs.
  Establish event names from an operation enum, and distinguish failed
  requested work, recoverable fallback and repeated retry. Test event
  key and level for each case. The correct operator severity needs a
  product choice.

## SRV-047 - The server takes its paths separately from its config

**Hygiene hunt, server-core.**

* run_server and start_server take ValidatedServerConfig and a separate
  AppPaths. The daemon already passes config.paths(). A different caller
  can pair settings with another socket, data directory and startup cwd.
  Derive paths from validated config at the entry point. Tests that need
  isolation should construct the matching config. This can be enforced
  by the signature.

## SRV-048 - Boot identity assumes pid and time never repeat

**Hygiene hunt, server-core.**

* bootstrap.rs mint_boot_id passes an injected wall sample but reads the
  process id itself. protocol/identity.rs BootId::from_process_clock
  distinguishes pre-epoch time, but uniqueness assumes PID and wall
  nanoseconds never repeat together. Clock rollback or an identically
  restored machine image with PID reuse can alias boots. Low practical
  likelihood, important because stop_if_boot uses it. Pass an explicit
  boot identity source, preserve the launcher's PID and the cross-build
  stop contract, and test two boots with identical PID and wall time.
  A deterministic test can demonstrate the assumption, not guarantee
  uniqueness on arbitrary hosts.

## SRV-049 - Readiness is announced before signals are handled

**Hygiene hunt, server-core.**

* start_server opens the client gate before run_server calls on_ready
  and before HeadlessServer::run installs its signal task. In foreground
  mode the daemon writes the ready text synchronously to stderr. Its
  local eprintln macro handles EPIPE but a full undrained pipe can block
  indefinitely with the protocol already open. Early SIGHUP handling
  does not close this SIGTERM/SIGINT window. Prepare signal handling
  before publishing ready and keep readiness output off the serving
  critical path. Test an injected blocking callback and stop after
  gate publication. Also move spawn_integration_install after successful
  bind if a refused launch should never update agent files. It currently
  starts before bind, on release only, and is detached. Those writes
  are authorized integration-owned writes, not server scratch.

**Design hunt, server-core.**

A distinct startup issue is that server/headless/bootstrap.rs::start_server
opens the client gate and run_server calls on_ready before HeadlessServer::
run installs SIGINT and SIGTERM handling. Signal registration can still
return RunServerError::SignalInstall after readiness. A foreground ready
write in shepr-daemon/main.rs can also delay entry into run. Move fallible
signal registration inside the runtime before opening the gate and ensure
a stop latched during startup receives an answer. Keep early SIGHUP handling
in the binary. I did not simulate signal delivery or registration failure.

## SRV-050 - Diagnostics have no sink when the log file fails

**Hygiene hunt, server-core.**

* start_file_logging installs a panic hook only on file success.
  shepr-platform/logging.rs init_file_logging_with_config returns
  unavailable before installing any subscriber when opening fails.
  The daemon keeps the boot log and caps panic count on that path,
  but ordinary structured warnings then have no subscriber in a normal
  fresh process. If redirect_stderr_to_null fails after file success,
  the boot log remains attached and the previous panic hook still
  writes without that cap. A count cap is also not a byte cap. Give
  the daemon an explicit bounded fallback sink for severe diagnostics,
  including redirect failure, and test both faults with repeated panics
  and ordinary warnings. The boot log belongs to the launch path.

## SRV-051 - The command table misstates which commands move focus

**Design hunt, server-core.**

*The command table already disagrees with the focus reducer*

High confidence. EndpointCommandTraits::changes_focus in
shepr-protocol/command.rs means the command can move the selected workspace
or pane. PaneZoom says false. app/state/actions/pane.rs::toggle_pane_zoom
focuses the requested pane in any multi-pane workspace. app/api/panes/geometry.rs::
handle_pane_zoom returns navigation to its workspace on change. PaneShow and
PaneSwap advertise the corresponding possibility. The consumer I found,
shepr-client/shell/ledger.rs::submit, clears pending_workspace_highlight
based on this flag. The discrepancy can leave an older optimistic highlight
in place on submission. I did not reproduce how long it remains visible.

Keep the exhaustive macro. Declare a focus capability there and generate
distinct handler result constructors for operations that can navigate or
focus and those that cannot. Alternatively give the client a narrower
explicit highlight policy if that really is the only desired question.
Correct Zoom and cover a nonfocused pane and a lone pane. Potential effects
and actual changes are different facts. Keep the no-op behavior.

The same table places server-only size policy on the wire vocabulary while
server/headless/endpoint_requests.rs separately picks out LayoutSetSplitRatio
and PaneResize as gestures. Those two agree with the current geometry code.
A single server-side exhaustive mapping from app command kind to geometry
intent would remove the possibility of a gesture without a claim, or a
topology flag silently ignored by an earlier boolean branch.

## SRV-052 - Consequences of a change are recomputed by each caller

**Design hunt, server-core.**

*App changes lose their scope on the way to the loop*

High confidence. Compare a pane closing by command and the same pane dying.

- app/api/panes.rs::handle_pane_close removes it, derives EndpointEffects
  and shuts down detached runtimes. app/api/endpoint.rs converts
  PaneRemovalOutcome to flags, dropping the workspace id. It derives
  Invalidation separately from those flags and a projection change.
  server/headless/endpoint_requests.rs handles navigation, automatic
  creation, reconciliation, PTY source dirtiness, geometry, focus and render.
- app/events.rs::apply_pane_removal also receives PaneRemovalOutcome and
  shuts down detached runtimes but returns a bool. After exit preparation,
  server/headless/internal_events.rs::handle_admitted_pane_death independently
  dirties immediate sources and host modes, reconciles locations, syncs
  focus and reapplies geometry. Its caller propagates a view-change bool.
  Automatic creation can come later in the loop.
- server/headless/client_views.rs::create_automatic_workspace performs its
  own reconciliation, geometry and focus work. Command and connection paths
  reconcile again. server/headless.rs::run also derives host mode dirtiness
  when it consumes immediate source dirtiness.

The two removal routes broadly agree about the work and differ in ordering
and when an empty session is filled. No demonstrated focus bug. The mutation
already has better evidence than any of these consumers. Preserve its
workspace and pane identities in a common committed change result, including
on refusal after mutation. Have one loop operation settle shared consequences
in order. Pass requester navigation and claim intent separately. Keep the
death checkpoint, shutdown suppression and generation admission before
removal. A pure reducer should never need a client registry.

A smaller instance is TerminalCwdReported in app/state/actions/events.rs.
It changes cwd, dirties persistence and projection and returns StateUpdate::
Unchanged because that enum describes effective agent state. app/events.rs::
apply_runtime_state_event recovers cwd movement from the event discriminant
and a before/after projection counter. app/pane_launch.rs also invokes the
reducer for a launch seed and requests a different Git refresh. Return an
explicit cwd change from a cwd reducer and leave the choice of launch refresh
versus identity refresh with the source. Avoid using cache invalidation as
evidence of a particular mutation.

## SRV-053 - Admitted events are classified again at every step

**Design hunt, server-core.**

*Make event routing exhaustive once, after producer admission*

High confidence. App::admit_event in app/events.rs checks the producer
against the live runtime. Keep that. After admission, AdmittedPane::
into_death separates death, server/headless/internal_events.rs handles
clipboard, App::apply_pane_event silently returns false for those two and
separates settlement from state events, and StateEvent::from_runtime in
app/state/actions/events.rs repeats which three runtime variants become
state events. The lists agree. A payload routed to the wrong consumer can
become a silent no-op. The forwarding path even describes a source lint to
keep calls on track.

Classify into an admitted enum with Git result, clipboard, death, launch
settlement, detector observation and cwd report. Keep the post-exit detector
guard on detector observations alone. Give pending_checkpointed_pane_exits
a held death plus checkpoint generation instead of a general AppEvent and
EventOrigin::Replay. Revalidate the runtime on replay. Today the loop
rebuilds an envelope and routes it through the entire classifier again.
The new form makes replaying a clipboard or Git completion as a held death
unrepresentable. Test stale producer, detector after child exit, clipboard
to a hidden workspace and replacement during a held death together at this
boundary.

## SRV-054 - Observer and interrupt requests allow invalid combinations

**Design hunt, server-core.**

*Observer and interrupt are weaker protocols inside a typed endpoint*

High confidence. shepr-protocol/command.rs has ObserverRequest with a u64
id, Option<u64> runtime and independent action. Read can supply a revision
without a runtime, Input can omit the runtime, Follow can have neither form
of evidence. Input accepts all ClientPaneInputEvent variants. In
server/headless/endpoint_requests.rs::observe_pane the runtime's typed
generation is stripped with get(). The handler rejects some combinations
and admits only paste, dictation and key press without generated text.
Read with a revision but no pin can return Unchanged without ever handing
the caller a generation. shepr-web/fleet.rs::View normally keeps these in
step. This is a representable error, not a claim of misdelivery by that UI.

Use Open, Follow(evidence), Read(pin, since) and Input(pin, observer input).
A pin carries pane and boot-scoped generation. Share the opaque generation
type below mux and protocol, leaving allocation with the producer. Keep
the envelope boot check. Give Follow evidence two cases, a nonempty start
submission or an existing agent with optional origin. Compare
shepr-client/master_pane.rs::probe, shepr-web/fleet.rs::link and the
server's Follow arm. All currently encode that distinction through the
presence of agent. Preserve fresh drive evidence at admission. Extract the
typed live observation behind App::drive_read so this arm need not stringify
a PublicPaneId and unpack a JSON API ResponseResult.

ObserverReply returns Result<Observation, String>. InterruptReply has sent
and an optional reason, allowing success with a failure reason.
interrupt_agent, check_interrupt and interrupt in server/pane_input.rs
collapse lost focus, changed work, already interrupted, absent evidence
and queue failure to prose. Use separate typed results with Display for
the existing notices. Keep observer and interrupt ids distinct from each
other and from the envelope RequestId. A read should only answer text or
unchanged. An input should only acknowledge queueing or explain refusal.
View::reply currently ignores unexpected successful read variants and
reports any successful pending input variant as success.

## SRV-055 - The shared projection reads live state once per client

**Design hunt, server-core.**

*A shared projection still reads live state once per client*

High confidence. app/api/session.rs::projection_input builds WorkspaceInfo,
SnapshotPane and SnapshotAgent. The latter two carry workspace ids already
encoded by PublicPaneId. server/headless/render.rs::snapshot_from_viewed_workspace
joins the results back to AppState for directory, new workspace cwd, branch,
counts, zoom and right-click policy. It can manufacture empty directory,
false zoom and default input policy on a missed join. app/creation.rs::
resolved_new_workspace_cwd can consult runtime cwd anew for every workspace
and every client. The timer path builds these projections until a difference
and stores a map of candidates. A cache hit therefore does not guarantee
that clients share one observation of the workspace fields.

Build the shared shell data once in an app projection module, including the
live fields above, from resolved workspace/pane references. Keep the timer
for changes without events. Compare shared data once, then attach the
client's location, focus and revision. Keep per-client generation and
control FIFO delivery. Check two clients with different locations, an
inactive client and a cwd change between timer ticks. I did not measure cost.

Three type losses along that route are worth fixing together.

- app/state.rs::shell_projection_revision and ShellSessionCache::revision
  use the same ProjectionRevision as ClientShellState::projection_revision.
  The first saturates and forces cache misses. The second starts on each
  connection, advances on activation or changed snapshot and disconnects on
  exhaustion. Use a private app revision distinct from the wire counter and
  the existing ShellSessionGeneration. shepr-protocol/projection.rs describes
  snapshot revision as monotonic within a boot, too wide a scope.
- Workspace::resolved_identity_cwd returns AbsolutePath. app/git_refresh.rs::
  workspace_git_refresh_targets and app/events.rs::live_workspace_identity_cwd
  erase it to PathBuf. shepr-git/refresh.rs::RefreshTarget, shepr-git/lib.rs::
  GitStatus, the tuple vector in AppState::apply_workspace_git_statuses and
  shepr-mux/workspace.rs::apply_git_status can preserve AbsolutePath. Git
  already depends on core. Resolve a live workspace once on completion and
  keep the exact cwd comparison. Separately, ClientShellWorkspace::directory
  uses lossy display text for identity comparison in shepr-gui/sidebar.rs::
  collision_names. Carry RemotePath like the adjacent cwd fields and convert
  for display at the end. Two different non-UTF-8 names can compare equal.
- shepr-git::AheadBehind becomes Option<(usize, usize)> at projection.
  shepr-client/shell/sidebar/mod.rs and token_definitions.rs and
  shepr-gui/sidebar.rs unpack it in the same order today. Move the named
  counts to core and carry them through. Likewise PaneRightClickTarget
  becomes a bool in app/api/panes.rs::handle_pane_input_set, through mux,
  projection and the client context menu, then back to an enum. Move the
  two-way choice below protocol and keep it intact.

# How each report spells its paths

**Hygiene hunt, panes-persist.**

Static source review. Paths below use PTY for crates/shepr-pty/src, mux for crates/shepr-mux/src, server for crates/shepr-server/src, app for server/app and headless for server/server/headless. Confidence is high for the code paths described unless marked conditional. Examples are deductions and proposed tests, not observed runs. I did not build, run tests, inspect live state, simulate resource exhaustion or measure scheduling, disk or kernel behavior. I followed the shutdown sequence into headless.rs and selected dependencies. I sampled tests and surrounding callers, without auditing every platform implementation, emulator behavior or client rendering path.

The useful existing controls are brokkr.toml's clock, limits, printing, path and dependency rules, clippy.toml's environment and filesystem seals, and scripts/check_structured_logs.py. The logs check covers vocabulary and routing, not attribution, sensitive values or factual outcomes. The three limits.rs files already give a useful inventory. Several remaining policies are implicit in control flow or library defaults.

**Defect hunt, server-core.**

Static review only. I read source, tests and the relevant contracts. I did
not build, run tests, start a server or observe live clients. Paths beginning
with server/, app/ or ui/ are under crates/shepr-server/src/. The examples
below are proposed reproductions. Confidence refers to the code path, not
how often the owner hits it.

**Hygiene hunt, server-core.**

This is a static reading. I followed the server loop to its clients, app,
mux and wire boundaries. I did not build, run tests, inspect a live host,
measure load, read saved data or check history. I followed adjacent features
only where a contract crosses the boundary. I did not audit Master, JSON
dispatch, usage, name correction or session storage. Paths starting with
server/, app/ or ui/ below are relative to crates/shepr-server/src/.
Other crate names stand for crates/<name>/src/. The shorthand protocol/
means shepr-protocol/src/ under crates/, and headless/ means server/headless/. Findings are independent
and unranked. Confidence is high in the source observations unless marked.
Race windows, host outcomes and resource estimates are predictions.

**Design hunt, server-core.**

I would change geometry settlement and input delivery first. Both can use a
decision after the facts behind it have changed. The largest structural win
would be to make an app mutation describe its consequences once and have the
loop settle those consequences for the affected workspaces and clients.

This is a static reading. I followed production paths and selected tests,
without building, running tests, connecting to a server or inspecting a live
terminal. The examples below are proposed regression cases. Confidence refers
to the code paths, with separate qualifications where the visible effect
depends on timing or client behavior. Paths starting with app/, server/ or ui/
are under crates/shepr-server/src. Other crate names refer to their src trees.

**Design hunt, terminal.**

I would start with three changes. Give the VT adapter its own bounded Kitty state, make the host keyboard writer account for partial transitions, and carry the screen that a row belongs to through copy requests. All three have concrete failure paths even when both ends run the same build. The next largest payoff is a single host input decoder that keeps enough information to interpret a report without rereading its bytes.

This is a source review. Paths below are relative to crates/ unless they name a registry dependency. I checked the relevant parser, handler, grid and stack code in vte 0.15.0 and alacritty_terminal 0.26.0. Examples are deductions from code. I did not build, run tests, start a terminal, or reproduce timing or performance results. CSI stands for ESC [ throughout.

# What the hunters would keep, and what they did not check

**Defect hunt, server-core.**

I found no separate concrete defect in the sampled Git refresh completion
and cwd checks, daemon argument handling, startup lease and socket order,
shutdown flush deadline, preamble or frame splitting. I did not simulate
host shutdown, backpressure or transport failures. I followed adjacent
client, mux, PTY and worker code where it determined the outcomes above.
I did not audit the internals of Master, JSON dispatch, usage, name
correction or session persistence.

**Hygiene hunt, server-core.**

The project already gives most knobs a home in each crate's limits.rs.
brokkr.toml covers literal bounds, clocks, protocol serde attributes,
event forwarding, diagnostics and dependency direction. clippy.toml
seals raw environment and path probes, and the server loop hands AppClock
to app state. I found no second server.toml loader, direct application
environment parser or competing PTY focus aggregation rule in the scoped
paths. I found no separate actionable issue in remote path byte preservation,
glyph repair, the drain-on-entry bound in internal_events.rs or the
intentional raw preamble ordering. Keep the existing parity and shutdown
tests. Most proposed checks above require exercising state transitions
or deliberately failing an IO boundary. A source grep cannot establish
those guarantees. The review sampled test code and adjacent consumers
and did not prove absence of other callers, platform behavior or timing
effects experimentally.

**Design hunt, server-core.**

- The raw preamble is isolated from positional decoding. TerminalGeometry
  preserves raw evidence and host_geometry performs the shared admission
  for handshake and resize. InputBatchCharge gives the client batcher and
  server transport one budget. Keep those checks at both ends.
- ClientRegistry owns foreground arbitration. OuterFocus distinguishes
  unreported from unfocused. HostAppearanceReport preserves explicit
  versus inferred evidence. sync_pane_focus computes a set over presenters,
  so two viewers do not generate two focus events. Keep resize independent
  of foreground activity.
- ui/pane_surface.rs settles gutter, track and cursor policy for full and
  retained rendering. app/pane_resize.rs uses the same pane description.
  Keep the geometry math and the hidden-pane early exits. The surface
  crate's row admission and content certificates are good patterns for
  other boundaries.
- server/headless/schedule.rs separates hidden render attempts from actual
  presentation cadence. GitRefreshScheduler distinguishes in-flight work
  from another refresh owed. The host shutdown monitor keys delay-lock
  release to the warning generation. Keep those independent clocks,
  the startup lease before bind, restore before gate and lease retirement
  before socket removal.

I did not audit Master, JSON dispatch, usage, name correction or session
saving internals. Cross-boundary observations above concern the server's
call sites. I did not benchmark fanout, exhaustively inspect every client
gesture, run a logind scenario or establish the frequency of the races.
