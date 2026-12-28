# Hygiene hunt - server core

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

## Transport lifetime and scheduling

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

* Queue accounting is a convention. OutboxQueue::recv returns a bare
  control Vec or flush sender, then client_writer_loop must separately
  call finish_control_item with the right byte count, including zero for
  flush. Saturating subtraction also hides erroneous double completion.
  ClientOutbox and ControlSender manually balance add_sender/remove_sender.
  A writer unwind skips the final close and can leave writer_alive true.
  Return a charged item guard and give the receiving end a closing Drop.
  Model one sending handle whose clones share the lifetime. Test drop
  between dequeue and write, concurrent close and a waiting held reply.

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

## Pane delivery and evidence

* server/clients.rs track_shell_input retains presses without generated
  text per public pane and key or button. There is no lifetime cap or
  pane removal cleanup. The whole map drains only on deactivation or
  removal. A peer missing releases can accumulate entries across closed
  panes and distinct character codes for the life of a connection. On
  departure headless.rs walks every stale entry. Prune with pane removal,
  bind to runtime generation, and cap live press identities per connection.
  Test repeated create, press, close without detaching and exercise the cap.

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

* app/agent_resume.rs installs a runtime and holds a command until
  app/pane_launch.rs sees Launched. During this interval the mux
  AgentResumeState is Launching, is_pending is true and waiting_agent
  returns None. The restore buttons therefore disappear. In
  headless/endpoint_requests.rs observe_pane and interrupt_agent refuse
  pending resume. The ShellPaneInput arm of headless.rs requires a runtime
  and visibility but has no pending check. Text or a dictation paste can
  enter the fresh shell queue ahead of the deferred resume command.
  Client restore_choice.rs only protects a painted card. Confidence high
  in inconsistent admission, medium in timing on a normal client. Make
  user-input access a ready-runtime capability shared by shell, observer
  and teardown, with a separate launch-only sender. Hold settlement in
  a test, attempt input from both viewers and check the first queued bytes.

* The two input doors also disagree on dictation shape and success.
  ShellPaneInput special-cases exactly one Dictation in headless.rs.
  Otherwise apply_client_pane_input_events applies neighboring events
  around an Other error, reported only to logs. observe_pane checks
  individual text lengths itself and calls dictate directly. dictate
  removes controls and returns success for blank text, which the observer
  calls Observation::Queued even if no bytes went to the PTY. Make a
  validated input sum type with standalone dictation, reject malformed
  batches before side effects and distinguish ignored from queued.
  Exercise mixed batches, blank input and boundary lengths on both doors.

* docs/clipboard.md says successful native pane dictation never presses
  Enter. docs/drive.md, docs/web.md and pane_input::dictate allow a
  conditional Enter, implemented by shepr-mux/pane/runtime/input.rs
  try_send_dictation. Correct the clipboard page and point to one
  delivery contract. Test ordinary paste and each dictation disposition
  against identical prompts. A documentation check can flag the old
  absolute claim, but prose still needs review.

* The server protects Enter against a redraw with unchanged_prompt under
  the mux core lock. It checks content revision and synchronized buffering,
  not user input already queued since the prompt was drawn. A key or
  earlier dictation from either viewer followed by dictation before echo
  can reuse the same visibly blank prompt. Also, the stored state must be
  Idle or Working, but screen_state only has to differ from Blocked, so
  Unknown passes that particular check. The prompt and foreground checks
  still apply. Treat unacknowledged edits as uncertainty, consume prompt
  evidence on admission and require fresh evidence to restore submission.
  Test two admissions before any PTY output and Unknown with plausible
  prompt geometry. I did not reproduce the race or establish which agent
  versions can produce that last combination.

* Interrupt relies on last_agent_state_change_seq, which
  app/state/actions/events.rs record_agent_state_change_seq advances only
  on a change in presented state for sorting. A replaced job or new turn
  observed as Working throughout is indistinguishable if pane and agent
  kind stay the same. The interrupted map in headless/endpoint_requests.rs
  also suppresses a later operation under that sequence. In pane_input.rs
  interrupt checks the content revision then separately calls apply_key,
  which samples modes and resets scroll before enqueue. A PTY redraw can
  intervene, unlike the Enter path. Carry a runtime and work identity
  independent of presentation order, refuse uncertain identity and make
  the final revision check and key admission one mux operation. Test a
  same-kind replacement without an idle tick and a redraw at admission.
  Confidence medium on actual replacement timing. No screen-only check
  can prove process identity through PTY consumption.

* Agent UI knowledge crosses the detection boundary. pane_input.rs
  empty_agent_prompt fixes column 2 alongside shepr-detect/manifest.rs
  agent_prompt_row. interrupt independently searches the last 12 nonblank
  rows for the first substring " to interrupt" from the bottom and tests
  its preceding token. This can pick prose or a queued-message hint,
  separately from the Working evidence. Compare the structured patterns
  in shepr-detect/manifests/{claude,codex}.toml. The server also owns a
  second screen-only blocker pass when OSC is present. Return typed
  prompt, blocker and interrupt evidence from detection with the matched
  row and expected cursor position. Test captured controls, remapped
  keys, contradictory OSC and lookalike text. The actual installed UI
  was not inspected.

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

* PaneInputFailures::fmt joins every individual failure. A batch of
  4096 dropped keys can repeat the same sentence 4096 times in one warn
  from report_client_shell_input_failures. Only backpressure reaches a
  shell notice. A closed actor or encoding failure is log-only. Count by
  operation and cause, report partial delivery with pane id and keep
  input out of the error type. Test a full batch against a closed and a
  saturated sender, with a bound on log length.

* observe_pane maps None from shepr-mux/pane/terminal/backend.rs
  observe_text to Unchanged. None covers equal revision, synchronization,
  poisoned lock and terminal_recent_text failure, even on read(None)
  for a first Follow. An unreadable pane can look current. Use
  Result<Changed | Unchanged | Deferred, ReadError> and return an
  explicit unavailable answer on failure. Test a first read during
  synchronization and a failed snapshot separately.

## Geometry, presentation and state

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

* The empty-target branch in that same function follows a nonempty
  workspace check. workspace_git_refresh_targets uses map, one target per
  workspace, without filtering or yielding. The second empty case cannot
  fire today. Similarly create_automatic_workspace checks emptiness before
  App::create_default_workspace checks it again and returns Exists without
  an intervening state mutation. The App method has direct test callers.
  Keep the guard at one owner, simplify the caller's outcome and test
  that existing workspaces survive an automatic creation request.
  Reachability here is source reasoning, not a compiler dead-code result.

## Surfaces and protocol

* shepr-surface/delta.rs message calls unchanged_plan only if the
  baseline rejects the transition or dimensions differ. unchanged_plan
  first requires the same transition to be accepted, then equal frames,
  which include dimensions. Its success path cannot run. Return Full
  there and keep unchanged_message after the cell scan. Test equal cells
  with differing dimensions, bad revision and a real unchanged transition.
  This also removes a second definition of unchanged.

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

* Baseline::update sends Patch whenever projection, topology and pane
  geometry are stable. The decoder independently recognizes that exact
  case inside the Projection branch and constructs another patch, down
  to the same zip/filter over changed or intersected panes. Neither
  normal producer needs that second representation. Choose a canonical
  update kind and have projection decoding install full metadata. If
  keeping the optimization, use one shared conversion. Compare complete
  results and affected pane sets after both a retained update and a
  full-render delta, including a span across a border.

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

* shepr-server/limits.rs MAX_ENDPOINT_RESPONSE_ENCODED_BYTES reconstructs
  frame overhead with size_of::<u32>() and div_ceil. Protocol/framing.rs
  owns LENGTH_PREFIX_BYTES, continuation and frame packing. The numbers
  agree today. Export a const payload-for-budget calculation there and
  test exact frame multiples, prefix-only slack and one byte over against
  encode_message. protocol/limits.rs also says only an enormous selection
  could hit the message limit, while server/client_commands.rs refuses
  it near 16 MiB and render_client_full handles oversized grids. Describe
  transport ceilings separately from producer limits.

* MIN_SURFACE_DIMENSION in protocol/limits.rs is re-exported by lib.rs
  but has no other repository reference I found. shepr-core/geometry.rs
  GridSize uses nonzero axes and clamps to 1 directly. MAX_CELL_SIZE_PX
  already aliases CellPx::MAX_DIMENSION but the uses I found outside
  protocol are client tests. Remove the unused minimum and check public
  re-exports for production callers as scripts/check_dead_test_helpers.py
  does for test helpers. Keep deliberate test-only surface explicit.

* protocol/codec.rs converts a bounded collection error to a private
  control-character-prefixed string, then parses it back in both serde
  custom error implementations. A malformed spelling loses the type.
  Generic serde custom transports display text, so the adapter has a
  boundary reason. Keep the spelling private, test both directions and
  classify collection errors centrally at framing. Today transport
  oversized handling generally matches only the outer framing variant.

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

## Presentation text and diagnostics

* ui/text.rs truncate_end measures the whole string with UnicodeWidthStr
  but cuts by UnicodeWidthChar. shepr-client/shell/presentation/text.rs
  truncate_end cuts graphemes. A joined emoji followed by enough text
  can be cut after the joiner in a border while remaining whole in the
  sidebar. ui/panes.rs then hands the result to ratatui. Move rendered
  width and grapheme clipping to a common terminal text owner, test
  identical output for sequences with joiners, variation selectors,
  combining marks and CJK at every narrow width. Current server tests
  cover CJK.

* ui/restore_card.rs hardcodes Enter and Ctrl+Del and positional button
  order. shepr-client/shell/restore_choice.rs route_restore_choices
  independently maps those keys, modifiers and indices 0 and 1. The
  spellings agree today. Compact labels use byte length as cell width,
  safe only for current ASCII labels. Share an ordered restore action
  description with shortcut and label, serialize named hit targets and
  test a drawn card through the actual input router. The tiny-pane
  geometry test alone cannot detect swapped meanings.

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

* bootstrap.rs log_panics records arbitrary panic Display text and
  calls the previous hook. shepr-daemon/main.rs usage_error joins all
  unexpected arguments verbatim. Neither has a size or sensitivity
  boundary. A mistyped invocation can echo personal arguments. Limit
  output to argument index or known flag and panic location, thread and
  bounded reviewed details. Capture a long sentinel argument and panic
  payload in isolated test processes. No actual secret was inspected.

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

* app/state/actions/focus.rs logs refused splits and workspaces through
  logging::creation_refused, always event workspace.create, even though
  successful splits are pane.split. Startup creation failure is WARN
  in bootstrap.rs, automatic creation failure ERROR in app/mod.rs.
  Establish event names from an operation enum, and distinguish failed
  requested work, recoverable fallback and repeated retry. Test event
  key and level for each case. The correct operator severity needs a
  product choice.

## Host, startup and shutdown

* app/mod.rs App::open turns launch_executable IO errors and non-UTF-8
  paths into the same None. app/drive.rs refuses Claude later with
  "cannot locate Claude launcher". app/agent_resume.rs silently keeps
  the shell's bare claude command instead. Even on success it recognizes
  the command by stripping a literal "claude " from an already rendered
  plan. This changes the executable and login selection on a host with
  an unrepresentable install path. Resolve a typed launcher result once,
  compose program and arguments before quoting and make both paths
  explain an unavailable launcher. Test non-UTF-8, a failed stat and a
  replacement install. The child-side exec in shepr-server/claude.rs
  separately ignores invalid PATH/HOME reads, searches absolute PATH
  entries plus .local/bin, and discards child.exec()'s OS error. Keep
  child-side lookup off the event loop but preserve a safe stage and
  errno. No credentials are needed to test this.

* run_server and start_server take ValidatedServerConfig and a separate
  AppPaths. The daemon already passes config.paths(). A different caller
  can pair settings with another socket, data directory and startup cwd.
  Derive paths from validated config at the entry point. Tests that need
  isolation should construct the matching config. This can be enforced
  by the signature.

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

* server/headless/lifecycle/host_shutdown.rs assumes a working system
  bus, login1 manager, readable PreparingForShutdown, and permission
  to take a delay inhibitor. A general Inhibit error propagates from
  take_inhibitor_if_idle out of watch_connection, dropping even a usable
  signal subscription. Only OperationInProgress gets the special case.
  Without a pending warning this is debug only. A restricted service
  can lose all early shutdown checkpoints despite readable signals.
  Separate watch availability from delay availability, keep watching
  when denied and report a change of capability once. Test denial
  followed by a warning and cancellation on the private bus. The
  independent manager delay ceiling and unbounded save IO are already
  documented in reference/session-save-shutdown.md.

* A reconnect while frozen is more consequential. watch_connection
  reads preparing=false but attempts Inhibit before shared.cancel().
  If that call fails repeatedly after a missed cancellation, requested
  can remain true and saves frozen despite a successful property read.
  Publish the observed cancellation before attempting reacquisition,
  then handle an OperationInProgress race as a fresh warning. Test
  warning, freeze, disconnect, reconnect idle with persistent denial.
  Confidence high in ordering, medium on host occurrence.

* The monitor publishes generation and requested in separate atomics.
  lifecycle.rs sync_host_shutdown_freeze reads warning_generation and
  separately calls host_shutdown_requested. A warning between reads
  can start a checkpoint with generation None. Subsequent wakes can
  repair that mismatch by cancelling and resubmitting. This is not
  evidence of releasing a newer inhibitor. Publish one versioned
  Option<WarningGeneration> through watch or a single protected snapshot
  and use that same observation for the transition. Test an interleaved
  cancel, new warning and old acknowledgement.

* The ignored private-bus delay_lock_is_held_until_checkpoint_and_retaken_after_cancellation
  test invokes dbus-daemon --session --nofork --print-address=1 via
  command_in_scratch. That helper sets cwd only. The bus config chooses
  its listening address, which can be an external filesystem socket
  or an abstract address, and read_line on startup has no deadline.
  Supply an explicit Unix address under the test's ScratchDir::socket_root,
  isolate environment, bound startup and finish the child before return.
  Assert the reported address and test early exit and no address.
  This is a possible out-of-tree write, not an observed one. The test
  already documents the binary prerequisite. app/git_refresh.rs
  server_refreshes_branch_and_ahead_behind_without_client_settings
  likewise needs host Git supporting init --initial-branch and local
  branch tracking. It already uses IsolatedEnv and ScratchDir. Make
  the required Git capability explicit in fixture preflight and name
  missing support in failures. I found no confirmed production scratch
  write into another tool's cache in the surveyed code.

## Existing checks and limits of the reading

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
