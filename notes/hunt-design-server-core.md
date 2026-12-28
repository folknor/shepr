# Server core design hunt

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

## 1. A discrete change can flush somebody else's resize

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

A related distinction matters here. App::apply_workspace_geometry returns
whether the recorded area/cell changed. The loop samples visible grid sizes
before and after to infer whether PTYs changed. resize_workspace_panes already
knows whether full PaneGeometry changed. Return both facts directly. A
pending cell-only resize flushed at identical recorded geometry can escape
both loop comparisons. I did not establish a stale mouse mode on screen.

## 2. Validate mouse coordinates at encoding and bind held input to its runtime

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

## 3. The command table already disagrees with the focus reducer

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

## 4. App changes lose their scope on the way to the loop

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

## 5. Make event routing exhaustive once, after producer admission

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

## 6. Observer and interrupt are weaker protocols inside a typed endpoint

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

One concrete false acknowledgement is whitespace or control-only dictation.
shepr-web/fleet.rs::input accepts nonempty text within budget. dictate
strips controls and returns Ok with no change on a blank result.
observe_pane turns that into Queued. Distinguish ignored from queued.
The shell path also recognizes dictation only in a singleton slice.
apply_client_pane_input_event errors on it inside a batch while attempting
the other events. Make final dictation an alternative to a batch at the
protocol boundary and route both clients to the same owner-side decision.
Keep ordinary paste separate and retain all foreground and screen checks.

## 7. A shared projection still reads live state once per client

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

## 8. A restore card and a launching shell need distinct input policies

High confidence in the server-side gap, medium confidence in practical
reachability. shepr-mux/terminal/state/mod.rs::waiting_agent covers planned
and unknown sessions. is_pending also covers Launching. In app/agent_resume.rs
a planned resume installs a live runtime and holds the command. In
app/pane_launch.rs it only queues that command on the later successful
settlement. In between, ui/restore_card.rs::new no longer produces buttons,
shepr-client/shell/restore_choice.rs::route_restore_choices has no card to
guard, and server/headless.rs::apply_server_event accepts shell input on the
strength of runtime presence and visibility. The observer and interrupt
paths in server/headless/endpoint_requests.rs both refuse pending resume.

That is a window in which typed input or paste can precede the resume
command on its own shell. Hold settlement in a fixture, project the
launching pane to another viewer, send an ordinary key and inspect the
queue before releasing settlement. I did not verify every client-side input
gate. Give App a single interactive-runtime lookup that distinguishes
awaiting choice, launching, offline and ready. Use it for external input
and keep the launcher's own command separate. Surface the refusal so words
are recoverable. A plain new shell need not wait on an agent command.

Two related representation problems:

- ui/restore_card.rs associates labels and rectangles by index.
  server/pane_surface.rs re-creates the card to publish
  Option<[SurfaceRect; 2]> and sets mouse_reporting even with no child.
  shepr-client/shell/restore_choice.rs independently maps 0 to restore and
  1 to discard. They agree. These two rects are content-relative whereas
  neighboring fields in shepr-protocol/surface.rs are surface-relative.
  Use named primary and close targets with a content-relative hit method.
  Settle them once on the pane description used to draw and emit metadata.
  Represent the card separately from child mouse demand. Cover a nonzero
  pane origin and clipped buttons where confusing the two actions matters.
- shepr-agent/resume.rs::AgentResumePlan already owns argv. The server
  calls to_shell_command, strips a literal "claude " prefix and splices
  in its launcher. app/drive.rs inserts the launch argument before
  serialization and refuses a missing launcher. app/mod.rs converts a
  failed lookup or non-UTF-8 path to None. Resume then silently uses the
  plain command. app/pane_launch.rs::fail_agent_resume reconstructs the
  original command for diagnostics, which can differ from the attempted
  one. Plain claude currently survives shepr-core/shell_quote.rs unquoted.
  Expose argv from the plan, choose the executable and arguments in one
  server launch policy and quote once at the shell boundary. Make any
  intended difference in fallback between starting and resuming explicit.
  I did not exercise the helper or inspect login data.

## 9. Put the semantic transition between the two surface directions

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

There is also dead fallback logic. delta::message invokes unchanged_plan
only if the baseline rejects the transition or dimensions differ.
unchanged_plan requires the same transition to be accepted and same_topology,
which includes equal dimensions in shepr-protocol/surface.rs. It can only
return None. Return Full there and keep just the post-scan unchanged rule.

## 10. Prepare one render transaction per recipient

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

## 11. Finish the typed command contract and keep queue accounting local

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

## 12. Shutdown has three dispatchers for late client events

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

A distinct startup issue is that server/headless/bootstrap.rs::start_server
opens the client gate and run_server calls on_ready before HeadlessServer::
run installs SIGINT and SIGTERM handling. Signal registration can still
return RunServerError::SignalInstall after readiness. A foreground ready
write in shepr-daemon/main.rs can also delay entry into run. Move fallible
signal registration inside the runtime before opening the gate and ensure
a stop latched during startup receives an answer. Keep early SIGHUP handling
in the binary. I did not simulate signal delivery or registration failure.

## Boundaries I would retain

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
