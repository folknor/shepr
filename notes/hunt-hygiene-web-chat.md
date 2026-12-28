# Hygiene hunt - web and chat

Static review of both crates, all embedded assets and docs/web.md. Paths below
are relative to crates/shepr-web/src unless qualified. JS, HTML, CSS and the
manifest live under assets. Chat means crates/shepr-chat/src/lib.rs. Other
crate references start at their src directory. I followed relevant shared
client, model, API, server boundary, unit, harness, documentation and build
rules. I did not run programs, tests, browsers or deployment, inspect real
declarations or logs, or check live devices, hosts or proxies. I did not audit
server execution of orders or decoder internals. Confidence is high for the
source paths and differences below. Timing scenarios are deductions from
those paths. Host and device effects and resource exhaustion are conditional,
not measured incidents. Each item includes a way to enforce the change.

## Master and the browser protocol

- app.js uses one untagged reply stream for a read and a mutation. locked()
  omits reading, so a poll or Earlier can be outstanding when act() installs
  pending. main.rs serializes those requests but master.rs returns the same
  offline envelope for either. If the read fails first, unavailable() clears
  pending, flags unknown and can unlock a later poll. A successful Say behind
  it now has no submitted text or navigation to match. The draft stays and the
  jump is lost. A read error can also classify a definitively refused command
  as uncertain. Give every request a socket-local serial echoed on all paths,
  keep read and send outcomes separate and test offline-read followed by
  accepted, refused and dropped Say. Serial execution alone does not solve it.
- app.js keeps only the editable draft and pending.text. Type over a submitted
  order before a refusal, offline reply or socket close and pending is then
  cleared without keeping that order. On success, equality alone clears even
  an independently retyped identical draft. Compare shepr-gui master/mod.rs
  Chat::recover and refused_and_ambiguous_messages_keep_subsequent_typing.
  Keep an immutable submitted copy with the edit generation until resolved,
  separately retrievable on uncertainty. Exercise typing during all outcomes,
  including identical edits. Never replay automatically.
- The Earlier handler clears the poll timer before checking send success.
  With an open but backed up socket, send() returns false, reading becomes
  false and no poll is scheduled. A schema error on a read goes through the
  generic error arm of receive(), which leaves reading true, also stopping
  polling. schedule() itself closes on send failure. Route both reads through
  one completion and recovery function. Test a full browser buffer and bad
  read reply without a close.
- app.js ignores pong. Neither reading nor pending has a reply deadline.
  The server's 45 s idle deadline measures inbound traffic, including pings.
  A connection that stays open but stops delivering results can leave the
  page locked indefinitely. In main.rs a failed blocking Master task simply
  breaks its worker loop without resolving the current command or closing
  the socket. A lost audio worker is similarly detached. Supervise workers
  and use a browser watchdog with a monotonic clock, turning a lost mutation
  into unknown once. scripts/web/browser.cjs simulate closes the socket on
  drop, so add a distinct silent-drop test.
- main.rs uses no browser build handshake. no-store protects new fetches.
  A page open through a deploy reconnects its old JS directly to the new
  /ws, and separate module or worklet fetches can cross a restart. The ping
  check in master.rs covers only web binary to pane server. Bind the embedded
  page and module set to BUILD_ID and refuse a stale socket before commands,
  offering reload with draft recovery. Test two fixture build IDs. No legacy
  decoding is needed.
- master.rs Input is a closed enum, but main.rs Browser::receive, fleet.rs
  Browser::command, link and input, and all JS dispatchers each infer their
  own message shapes. Missing language silently means Norwegian, malformed
  modifiers mean false, missing view can select host names, missing op can
  disappear, and an unknown top-level reply in app.js falls through to
  clearing pending and online. draft is either an empty string or a document.
  Use closed request and reply variants with explicit optional fields and
  localized errors. Generate the JS contract or check round trips for each
  variant, absence, wrong type and unknown tag. Limit the stringly typed
  boundary to the codec. The positional pane codec is a different boundary.
- The order limit has diverged. index.html maxlength=16384 counts UTF-16
  units, shepr-server app/master/mod.rs Command::Say, shepr-gui master/mod.rs
  send_at and shepr-client shell/master/input.rs count 16384 UTF-8 bytes.
  9000 Norwegian non-ASCII two-byte letters pass the editor and fail as
  "invalid order". Dictation and Keep assign value directly, bypassing HTML
  maxlength. Put the byte rule and refusal in shepr-api schema/master.rs,
  export the limit for TextEncoder checks and test typed, pasted and dictated
  text either side of the byte boundary in all clients.
- app.js duplicates schema/master.rs decision in the record handler, including
  trimming, punctuation and four answers. JS lowercases Unicode and trims
  different whitespace from Rust's ASCII case conversion and Rust trim.
  For example a leading U+FEFF is trimmed by JS. The deployment exception is
  a negative string test against 'publish', so an unrecognized future action
  qualifies. Return typed voice eligibility from the action owner and use
  decision on the corrected or fallback words in Rust. Test all action kinds,
  punctuation, whitespace and unknowns against the shared decision fixtures.
- Review is inferred in position() from latest() (within 48 px), blocked
  state and end, with no requirement for an actual visible proposal element
  or positive history height. update() scrolls to the bottom first and only
  rewinds if the article itself exceeds the client height. A short viewport,
  a keyboard or overlays can leave zero usable height or the bottom tolerance
  can cover unseen lines. Buttons remember reviewed across scrolling, voice
  checks latest at start and finish. Use a revision-bound rendered proposal
  and visible end marker with nonzero viewport, separate from sticky scrolling.
  Test on short viewports, resize, tab changes and revision replacement.
- onTurn captures a target at pointerdown for Send, Interrupt and session
  choices. Record captures at click. A turn changing under a sustained press
  can start recording against the replacement. Approval buttons are rebuilt
  for each revision, but onTurn also accepts a click with no captured start
  or detail zero. Distinguish accessible activation from a canceled pointer
  sequence. Exercise down, update, up for every persistent control, including
  Record. Confirm device event ordering in a browser fixture.

## Open pane and observer state

- Three clients infer Held, choice, Owner by adding two in master.rs handle,
  shepr-gui master/mod.rs poll and shepr-client shell/master/follow.rs held.
  The actual sequence belongs to shepr-server app/master/mod.rs Session.
  Return an order identity from the accepted submission and carry it through
  release. At minimum share the index derivation and pin both choices against
  server events, including another client choosing.
- shepr-client master_pane.rs MasterPane::report and probe already own the
  evidence test for native clients. master.rs render prunes Action by string
  keys, app.js followRequest reinterprets adjacent events, fleet.js open
  converts evidence and fleet.rs link reconstructs ObserverAction. Differences
  include testing error truthiness versus field presence, selecting an
  existing agent by truthy boot_id versus action kind, and exact machine
  lookup versus the TUI's ASCII-insensitive endpoint lookup. Missing boot on
  a Show with a submission could take the start branch. This is a shape
  difference, not a demonstrated server output. Preserve the live observer
  check in shepr-server server/headless/endpoint_requests.rs. Produce a typed
  candidate from MasterPane in Rust, including across page boundaries, and
  share probe construction. Compare all clients on malformed, failed, stale
  and valid start/show pairs.
- app.js followRequest starts a probe while iterating a page. current() checks
  navigation, visibility and scroll, but no turn identity, completeness of
  the page, pending new order, active recording or outstanding correction.
  act() and starting Record do not advance navigation. An old opening that
  succeeds while another Send waits or a new recording starts can select Fleet
  and abort the recording. A later Owner on the next page may already exist
  (end below summary.revision). fleet.js only captures boot and connection
  when open() starts, missing a reconnect between submission and report.
  Compare shepr-gui master/jump.rs requested, check_jump_connection and
  jump_obstructed, and shepr-client shell/master/follow.rs. Bind one ticket
  at submission to targets and activity, invalidate on new work and check
  the current turn before switching. Keep receipt waits independent. Test
  delayed text, reconnect before report, multi-page catch-up, voice and a
  new Send during verification.
- fleet.js uses take.disabled as evidence that the first verified frame has
  arrived. displayText can defer rendering during selection, and opening
  success, view.verified and select('fleet') are distinct steps. Use an
  explicit opening state resolved by a matching text response, with a final
  view identity check. Test selection and manual navigation during opening.
- fleet.rs run can exit on next_update error or end after sending only empty
  usage. main.rs keeps serving Master and pong. Old machines, pane text and
  takeover can look live indefinitely. Initialization failure sends error
  view 0 and empty usage, which reads like a successful empty survey.
  tx.send failure returns before the explicit session.detach() at loop end.
  I did not establish a leaked connection on drop. Give observer termination
  one cleanup path that clears readings and invalidates views, then reconnect
  or report a terminal failure. Test worker exit with an active view and
  closed/full outbox. Preserve the reason separately from empty accounts.
- Browser::poll keeps one read outstanding indefinitely. A silent endpoint
  leaves Loading or stale text and live controls. Take has no timeout either.
  View::reply discards any non-Text read success (Unchanged is expected only
  with a baseline) and treats any successful input observation as queued.
  Require the correct reply per pending operation and expire reads and take
  requests. Test missing and mismatched replies with an injected clock.
- fleet.js release posts off then clears local active. receive('take') accepts
  any on reply for the view, even one sent before a release. Multiple taps
  while waiting are possible. An old off reply can likewise release a newer
  takeover. The view.take counter advances on acknowledgement only. Rust
  close clears any view without comparing its id. Send an intent generation
  with take and close, disable duplicate requests and accept replies only
  for the latest intent. Test delayed on/on/off and off/on sequences.
- fleet.js pending survives release and some error paths. On input timeout it
  sets view.failed without removing pending. receive then ignores all replies
  for that view. An earlier definite error can be overwritten by later timer
  callbacks. A final dictated text is restored only on explicit input error
  with an empty editor. If the owner has typed, closes, loses the socket or
  times out after submission, pending.clear or deletion loses those words.
  Keep uncertain input separate for manual copying with its target, resolve
  each timer exactly once and preserve the warning. Test the timeout, error,
  close and typing permutations without replay.
- Draft keys in fleet.js inspect are [machine, boot, pane_id]. The server
  additionally checks runtime generation, which fleet.rs learns on first
  text but omits from the browser response. Reopening the same pane after a
  runtime change can offer the old draft to the replacement. Keep that text
  as a labeled old draft and associate editable drafts with the verified
  runtime. Test a changed generation on one boot. No automatic paste on open
  was found.
- fleet.js drafts has no size or lifetime bound beyond the page. pending and
  its timers have a 10 s lifetime but no admission count. fleet.rs caps
  pending at 20 after transport. The browser can enqueue many keys before
  refusals arrive. Add client admission tied to the advertised capacity and
  a bounded draft policy with explicit recovery before eviction. Test a long
  sequence of removed panes and delayed input replies.
- The pane editor has no payload check. app.js send compares the existing
  bufferedAmount to 128 KiB, ignoring the new serialized frame. main.rs
  caps incoming frames and messages at 128 KiB. fleet.rs input checks
  MAX_INPUT_PAYLOAD (1 MiB in shepr-protocol limits.rs), unreachable for
  this transport. Even a shorter string can exceed the frame cap after JSON
  escaping. Oversize paste can drop the whole socket and create unrelated
  delivery uncertainty. Publish separate payload, frame and backlog limits,
  check encoded sizes before sending and test escaping and non-ASCII edges.
- main.rs uses OUTBOX for both outgoing messages and inbound fleet actions,
  a literal 1 for Master commands, and different overload responses for each
  queue. A full Master or ping queue closes the connection, a fleet overflow
  reports an error for the whole view (including name lookups), and audio
  overload disconnects everything. A full queue on pane names can therefore
  end takeover instead of using the words as heard. Split admission and
  response budgets by operation, reserve control capacity and test each
  saturation case. Keep incomplete recordings ineligible for finalization.
- fleet.rs names and Browser::command share a single lookup slot for pane
  and host. An invalid id is checked after dispatch, failed sends and
  non-Match results produce no reply. Both app.js and fleet.js implement
  their own correction token, timeout of 1000 ms and fallback. GUI NAME_WAIT
  is 400 ms. Centralize the browser state machine, explicitly settle misses,
  keep late replies harmless, document the separate phone budget and test
  replacement, navigation, timeout and negative replies.
- fleet.rs list exposes local status with Debug and remote status with
  MachineState action labels from shepr-client shell/endpoints.rs
  (for example Restart (other build)). The phone offers no such action.
  fleet.js filters on literal 'blocked', styles literal states and guesses
  workspace from p.id.split(':'). Pass presentation labels and stable state
  kinds from the shared client, provide the fallback workspace there and
  test disconnected, unavailable-login, mismatched-build and unknown states.
- fleet.js screen.onkeydown consumes nearly every key before fleet.rs input
  decides what it supports. Unsupported named keys turn into "Input not
  queued". The soft Ctrl path tests one UTF-16 unit while Rust accepts one
  scalar and the key row calls Backspace "Del". Share a supported-key table
  with browser prevention logic and test unsupported, supplementary and
  editing keys. Keep ordinary Paste and Dictation separate as they are now.

## Phone audio through the model boundary

- pcm.js Capture.process returns true on missing input and resumes at the
  next sample. Packet numbers are minted later in audio.js block. The Rust
  sequence and Stop count only prove continuity after that point. Missing
  input between two good blocks can be spliced into a perfectly numbered
  recording. audio.js installs interruption callbacks after several awaits,
  does not check already-muted/ended tracks or already-suspended contexts,
  and suppresses interrupted() once stopping, even before the final flush.
  A mute racing Stop could therefore leave an eligible partial recording.
  Actual device signaling varies. Explicitly invalidate missing input after
  capture starts, check track/context state at acquisition and through the
  flush acknowledgement, and carry a capture discontinuity result through
  Stop. Test missing input in the middle, pre-muted tracks and delayed mute
  during Stop with no send, decision or paste. Silent samples themselves
  cannot prove loss.
- pcm.js accepts any port message as Stop. It emits 800-sample blocks with
  an accumulator that produces at most one sample per source sample. Below
  16000 Hz it will label slower audio as 16 kHz. The last fractional interval
  is discarded. audio.js expects signed 16-bit mono, writes two little-endian
  u32 fields followed by i16 data. audio.rs decode independently spells
  offsets, minimum 10, divisibility, denominator 32768 versus the encoder's
  32767, and limits.rs CHUNK 8192. The scale asymmetry is small. Define a
  single PCM contract, reject unsupported rates or resample both ways,
  require the explicit stop token and run worklet-to-Rust byte fixtures
  including short tails, extrema, 44.1/48 kHz, low rates and wrong sequence.
  The two implementations run in different runtimes, so keep a golden frame
  even if constants are generated.
- audio.js limits samples at 120 * 16000 and recording time at 121000 ms,
  pcm.js repeats 16000 and shepr-voice limits.rs owns MAX_SAMPLES = 120 *
  SAMPLE_RATE enforced by Session::push. docs/web.md says two minutes. One
  is a sample limit and one a watchdog. Expose the model rate and budget
  through the browser settings, derive the watchdog with named slack and
  test exact-limit Stop and one extra sample. The model does bound the
  stream, despite the lack of a cumulative byte limit in Recording.
- audio.rs Recording::start calls blocking_send(ready) after starting the
  model. app.js routes ready to audio.js receive, which has no ready branch.
  Recording is shown and packets are sent before readiness. A cold load can
  fill AUDIO=64 (about 3.2 s of full blocks) long before the 30 s startup
  timer, which has already switched to the recording timer. That closes the
  socket. Either make ready gate capture and the Recording indication with
  a cancelable setup phase, or remove the message and explicitly budget
  cold buffering. Test a delayed fake loader. The ready message currently
  has no behavior beyond validation and consuming queue capacity.
- audio.rs Models::load holds a std mutex across environment resolution,
  verification and model load. Failure leaves None, so concurrent callers
  can repeat expensive failures serially. Every record spawns a blocking task
  even when replacing another. Drop cancels Control but a worker waiting to
  load can still start a session, send ready and drain buffered PCM before
  noticing cancellation. push does not consult Control. The blocking task
  pool and model memory are shared with Master requests. Use a supervised
  single load per attempt with bounded admission, cancellation before setup
  and between blocks, and explicit per-service recording concurrency.
  Exercise repeated record/cancel and load failure with a held fake loader.
  Keep retry on a later deliberate recording.
- Model roots are rediscovered on a cache miss in Models::load and separately
  in shepr-gui voice/worker.rs root. Both use shepr_core::env's XDG helper
  and append rost/models. main.rs already resolves config paths on startup.
  reference/voice/install.py main uses Python's XDG_CONFIG_HOME or
  Path.home()/.config and checks absolute paths. Path.home can use account
  lookup without HOME and the installer lacks the Rust surrounding-space
  rule. The harness scripts/web.py browser_mounts spells the root again.
  Share a resolved root through the path layer, inject it into the model
  cache and check Python/Rust fixtures for missing, empty, padded and
  relative values. Keep model availability optional and lazy for typing.
- audio.rs collapses all errors to one voice_error. A worker that exits on
  load failure drops the receiver, so a following packet may instead cause
  "audio stalled" and a socket close before that message reaches the page.
  audio.js catches context, worklet, device and setup exceptions as a
  permission problem. release ignores close rejection. Distinguish setup,
  stream gap, overload, decoder and teardown failures by safe codes and
  recording id, let a failed recording drain or reject just its own packets
  and test each code. Preview loss on a full outbox is explicitly acceptable
  for tentative text. Final delivery failures need a terminal outcome.
- Both audio.js and fleet.js write the pane microphone's disabled state.
  release() can re-enable it while correction is being abandoned. Master
  and pane have separate correction holders sharing a single review field.
  In particular app.js abort calls voice.cancel before panes.hide and the
  visibility handlers are installed in separate modules. Make a recording
  own setup, capture, flushing, correction and review transitions through
  one terminal result. Test cancel, switch, page hide, close and late
  responses at each step. I found identity checks on current and correction
  and no direct send from a canceled preview.

## Service, deployment and diagnostics

- main.rs runs a current-thread runtime. fleet.rs run constructs
  WindowSession::observer synchronously per socket. Follow shepr-client
  client_loop/window.rs, preflight.rs admitted_connectors and endpoint/
  supervisor.rs fresh_connectors into shepr-remote machine_ssh.rs
  prepare_for_launch and ssh.rs RemoteSsh::new. They prepare a runtime
  directory and write managed SSH config for each machine. A slow filesystem
  can stall all sockets, health and timers. Deterministic setup failures
  are deferred to a browser connection. Separate launch admission and
  blocking setup from the event loop. Test with a blocking fake connector
  and concurrent health and audio. Preserve independent observer views.
- No service-level admission bound surrounds upgrades in main.rs. Each tab
  creates another whole observer, fleet supervisors, queues, polling worker
  and potential model session. IDLE is refreshed by heartbeat alone.
  A stalled socket.send also suspends reads in that connection up to WRITE.
  Bound aggregate live sessions and expensive operations and keep reads
  responsive under backpressure. Test many tabs, slow consumers and cleanup.
  This is resource accounting on trusted hosts.
- main.rs and desktop/shepr-web.service each specify the HOME-relative
  .config/shepr-web/deploy.toml, also in docs/web.md and scripts/web/
  web_worker.py. HOME in the deploy process and systemd %h must agree.
  Different homes can mean skip, restart of a unit reading another file or
  a probe against a different address. The unit assumes %h/.cargo/bin,
  a fixed PATH, systemd user services and a five second restart interval.
  An alternate installation can fail or keep restarting the wrong build.
  Document the whole service environment and check the shipped unit against
  a shared declaration suffix, binary list and unit name in a build check.
  Keep the deliberate HOME versus XDG distinction.
- deploy.rs deploy sets XDG_RUNTIME_DIR unconditionally to /run/user/<euid>
  for systemctl, even when a valid nondefault runtime was provided, and
  inherits any session bus override. shepr-paths app_paths.rs respects an
  explicit root and validates the logind fallback. A missing manager or
  alternate bus layout can fail restart or direct it differently. Factor a
  user-manager address policy with explicit bus precedence and no-login
  fallback. Test environment construction with injected uid, runtime and
  bus. Include systemctl availability and user manager reachability in
  diagnostics. The harness fake checks argv only.
- deploy.rs Declaration::read uses symlink_metadata and refuses symlinks
  and nonregular files, while ConditionPathExists only tests presence.
  docs/web.md does not mention the regular-file restriction. read_to_string
  has no size ceiling and runs before the deploy timeout. A giant file can
  exhaust memory, slow storage can hold startup. State the file contract,
  use a bounded read of the opened file and test missing, symlink, directory,
  oversized and unreadable declarations. Keep missing distinct from invalid.
- Declaration::parse validates URI syntax and string reconstruction, not
  browser serialization. HTTPS uppercase host spelling or explicit :443 can
  survive parsing but disagree with canonical Host/Origin in accepts.
  owner permits internal ASCII control characters that HeaderValue::to_str
  cannot yield. A seemingly successful deployment then refuses the browser.
  Require canonical browser origin and a representable login at parse time,
  store the authority once instead of split_once per request, and test
  canonical, default and nondefault ports, IPv6 and control characters.
  I did not test any particular proxy's rewriting.
- docs/web.md describes HTTP without owner as isolated development.
  Declaration::parse accepts the exact loopback HTTP origin in either build,
  and the declaration selects the host without a speilegg hostname check.
  On a misplaced declaration health can succeed with a local fleet and no
  working Master. Main uses ApiClient::local while fleet.rs names searches
  by master::HOST. The server's own host rule remains authoritative. Make
  the supported deployment modes explicit, validate production host and
  harness selection or document the reliance on provisioning, and test the
  mode/host matrix. No additional hostile-local-user protection is implied.
- deploy.rs probe and main.rs route duplicate /health. matching assumes
  HTTP/1.1 200, CRLF delimiter and an exact unframed body at EOF within 4096
  bytes. A different response framing can fail even with a matching build.
  scripts/web/web_worker.py healthy only checks status and repeats host,
  port 9060, origin and declaration text, also used in the docs example and
  Rust fixture. Port 9060 is an example and harness choice, no production
  default. Derive harness fields once, share the route and test a real
  in-process router response against the probe, including truncation,
  mismatch and the intentionally identity-only health semantics.
- deploy discards every probe error and false result, sleeps 250 ms after
  each attempt with 2 s probes, and times the whole restart plus loop at
  30 s. A hanging systemctl and a stale build produce the same deadline
  message. Spawn errors and main.rs bind errors lack unit or address
  context. Keep stage, address, expected and observed safe build identities
  and last failure classification. Inject restart, probe and time for
  deterministic tests. A timed-out systemctl client does not prove the
  manager canceled the job. Do not retry a restart as a probe.
- main.rs collects std::env::args into Strings. Non-UTF-8 argv panics before
  the usage refusal. The same usage string is written in two branches.
  Use args_os and a single parse error, tested with invalid Linux argv.
  --version uses fallible stdout explicitly exempted by brokkr.toml. I found
  no stray library printing in chat.
- The web binary does not install a logging subscriber or emit structured
  lifecycle events. main.rs returns anyhow errors to stderr. Existing
  shepr-client attach.rs startup logging would describe the same process
  as starting once per browser if enabled unchanged. main.rs connection
  silently breaks on receive, decoding, send timeout and idle, fleet.rs
  drops next_update causes, master.rs flattens ping, starting, stopping,
  build, status and page failures into offline, and audio.rs discards the
  cause. Install the shared structured channel at process entry with a
  service-owned sink, separate service and observer lifetimes, classify
  expected closure separately and rate-limit repeated offline failures.
  Use shepr_platform::structured_log! and scripts/check_structured_logs.py
  vocabulary. Capture a subscriber in tests and require operation, safe
  connection/request id, stage and outcome. Avoid logging raw input or
  error objects carrying command payloads.
- Declaration::parse propagates toml::from_str errors through main's error
  chain. TOML diagnostics can quote the offending source line, potentially
  including the owner's login or private origin on stderr and in the user
  journal. This is a conditional disclosure, not an observed log. Map to
  field, position and reason without raw values. Test a malformed declaration
  with a sentinel login and check the full formatted chain. I found no direct
  logging of audio, transcript, pane text or account identity in these crates.

## Shared chat, usage and browser presentation

- Chat Text exposes mutable body, links and strikes, while runs is private.
  spans assumes sorted, nonoverlapping, aligned ranges. plain, browser_spans,
  shepr-client shell/master/transcript.rs rich and shepr-gui master/markdown.rs
  render_text rely on the same UTF-8 boundaries. Changing body or links after
  parse can cause invalid string slicing. No current caller doing this was
  found. Seal construction, expose borrowed text and checked span/link
  iterators and property-test arbitrary Unicode Markdown for valid coverage,
  plain copy and JSON rendering.
- parse stores emphasis and strong as booleans, strike as one start and
  marker, and link as one pending destination. Ending an inner same-style
  span clears the outer style for later text. For example nested strong
  with different delimiters can produce that event sequence. Strike ranges
  for GUI selection have the same single-slot assumption. Use a style stack
  and explicit nesting policy, checking parser event fixtures for nested
  delimiters, tables, code and links. Exact delimiter acceptance depends
  on pulldown-cmark and was not executed.
- Chat web tests lowercase prefixes and absence of controls/whitespace only.
  It accepts a bare scheme with no host and misses uppercase schemes.
  target strips file: before browser_spans tests web again. An explicit
  destination such as file:https://example.org becomes a web href after
  normalization. GUI reexports the same predicate. bare and target also
  implement separate decimal line suffix checks for :N and #LN. prose
  strips every trailing ')' including balanced URL parentheses and handles
  only trailing punctuation. For example a bare https://example.org/a(b)
  loses its closing parenthesis in the link. Classify original destinations
  once into web, file and literal with independent display/copy text.
  Test schemes, balanced punctuation, grouped prose, fragments and Unicode
  paths across GUI and browser. Existing browser_never_activates_non_web_links
  covers conventional local and javascript destinations.
- Chat Text::plain and shepr-client shell/master/transcript.rs rich both
  walk links and append differing destinations in parentheses. The TUI's
  table widths are based on cell.body and omit the extra displayed target,
  so later columns can drift. Give both consumers a shared iterator over
  visible text and destination suffixes and calculate widths from it. Test
  table cells with styled labels shorter than their URLs. GUI selection
  preserves strike markers separately, while Answer::plain omits them,
  quote markers and rules. Define these distinctions in copy fixtures for
  native selection, whole answer, TUI F7 and browser Copy reply.
- Chat render repeats full href per styled run and Answer::plain expands
  every link. A long reference definition reused many times can multiply
  a small Markdown input into a very large JSON document and clipboard
  string. master.rs poll renders every working draft including unused plain
  copy, then serializes documents into Values. main.rs limits inbound bytes
  and outbound item count, not rendered output bytes. Serialization runs
  on the single runtime thread. Server history.rs page and recent bound
  source bytes by MASTER_CONTEXT with whole-event exceptions, which does
  not bound expansion. Intern link targets, omit copy material for drafts,
  bound rendering and serialized bytes with visible fallback, and stress
  repeated references, long styled labels and large tables. Do not truncate
  approval evidence silently.
- app.js update appends all new events and Earlier prepends indefinitely.
  Only reset clears events. chat.js buttons retain doc.plain through the
  document closure, and hidden stream retains the last rendered draft.
  controls scans every decision button on frequent updates. Unlike the
  GUI MASTER_CACHE_PAGES limit the phone has no retained-page budget.
  Keep a bounded window with cursors, live approval and scroll anchor,
  clear the finished stream and test thousands of pages in both directions.
- app.js entry and shepr-client shell/master/transcript.rs event independently
  title the same event vocabulary. Compacted is "Conversation compacted"
  versus "Context compacted", Recovered is "Recovered" versus "Session
  recovered". New variants fall back to raw kind on the phone. master.rs
  already uses Action::description. Give event presentation an exhaustive
  Rust mapping alongside it and test every variant. app.js also formats
  report titles from truthy output fields and pretty-prints arbitrary JSON
  directly. Provide a typed report summary and keep the inspectable body.
- master.rs offline, app.js status and reconnect, index.html startup and
  docs/web.md repeat speilegg while fleet.rs names uses the API HOST constant.
  Delivery-unknown wording also has two owners. master.rs sends error text
  that app.js ignores for unknown in favor of index.html #uncertain.
  Supply the host and safe status codes once, choose operator wording in
  one presentation layer, and check the startup page and all error states.
  Test that a fresh poll does not erase a still-actionable warning.
- usage.rs correctly reuses shepr-client usage::limit, reply_age and
  reset_notice and excludes raw identity. But app.js showUsage interprets
  '?' and 'due' display text as protocol states. It repeats <= 10 from
  shepr-gui usage.rs details and shepr-client limits.rs USAGE_LOW_PERCENT
  used by usage/summary.rs Figure::low. shepr-server app/master/readings.rs
  also uses 10 for low readings. docs/web.md promises that threshold.
  Return typed reset state and low from the shared usage owner. Decide
  explicitly if Master advice tracks the same threshold. Test null, 0,
  10, 11 and elapsed readings across clients.
- index.html duplicates shepr-client usage.rs CODEX_RESETS_URL and the
  codex-resets.com label in GUI usage.rs, TUI shell/sidebar/usage.rs and
  docs/web.md. usage.rs snapshot already supplies the notice. Include its
  destination and label there or validate all static copies in the build.
  scripts/web/test.py checks link text, not the target.
- main.rs asset and router, index.html, app.webmanifest, JS imports,
  app.js connect and audio.js addModule repeat asset names, root paths,
  /ws and /pcm.js. style.css, manifest, icon.svg and index.html repeat
  #101518. icon.svg repeats the accent. Root deployment is documented and
  static files require some duplication. Build-check every reference,
  response MIME, manifest start URL and theme against one asset inventory.
  The [hidden] rule in fleet.css is redundant under style.css's global
  [hidden] with !important. #fleet min-height is duplicated. Remove the
  copies after checking hidden controls in both orientations.
- The phone has no single policy inventory equivalent to limits.rs. In
  app.js look for 450/1500 ms working/idle polling, 2000 offline, 1500
  reconnect, 12000 ping and 48 px tail. fleet.js uses 24 px tail, 5000/50
  verification, 10000 input and 1000 correction. chat.js caps indent at
  6 em and resets copy after 1800 ms (GUI MASTER_COPY_NOTICE is 1400).
  audio.js uses 30000 setup, 121000 capture, 3000 flush and 60000 final.
  main.rs uses IDLE 45 s and WRITE 10 s, master.rs reuses WRITE for each
  API call after a separately bounded ping. A poll can spend two WRITE
  windows plus ping. retry on revision drift is immediate, even repeatedly.
  Specify independent operation deadlines and cadence in one browser
  settings module, derive heartbeat slack and separate API and socket
  budgets. Inject now, sleep and scheduling at the adapters. Pin retry
  sequences with virtual time and extend brokkr.toml's Rust clock and
  numeric-limits checks to cover web policy and JS timer literals. Different
  presentation delays can remain distinct when named.
- app.js uses the device locale and time zone for Unix seconds without date,
  and treats zero as missing though the API uses Option. Multi-day history
  can show indistinguishable times. Supply a formatter and explicit null
  check with cross-day, epoch and timezone tests. fleet.js constructs
  ResizeObserver unconditionally before connect. On a browser without it
  all tabs fail to initialize. style.css assumes dvh and safe-area support.
  chat.js omits Copy if clipboard is absent, and audio.js requires secure
  media access, AudioContext and worklets. Document the supported baseline,
  feature-check optional capabilities and test the typed chat path with
  each missing. Actual mobile suspension and permissions remain device checks.

## Harness and documentation boundaries

- scripts/web.py configure selects a sibling checkout named
  r\u00f8st (Unicode escape) for scenario audio, including brokkr.d/speech/npsc-short.wav
  and models/{stt,vad}. A normal shepr model installation alone does not
  satisfy scripts/web/test.py --audio. browser_mounts selects Playwright
  through .links by newest mtime, depends on its private cache naming and
  assumes /usr/bin/{dirname,readlink,uname} for WebKit. Missing paths fail
  setup, equal mtimes have no explicit tie break. Accept explicit fixture
  and package roots, check prerequisites with path diagnostics and test
  selection against fake directories. The README already names the browser
  cache and namespace requirements.
- scripts/window.py entry(web) and scripts/web/test.py independently choose
  target/dev-web for private homes, control state, scenario files and
  pictures. scripts/web/README.md advertises it. target may be a shared
  symlink and belongs to the build. Move all harness writes to a checkout
  local .local/dev-web owned by the browser harness, derive test and cleanup
  paths from its one helper and test two checkouts with a shared target.
  The harness mounts browser packages and model files read-only. I found
  no comparable stray production write in the two crates. The declaration
  tests use ScratchDir.
- docs/web.md duplicates 256 rows and 65536 cells from shepr-mux limits.rs
  OBSERVER_ROWS and OBSERVER_CELLS, used together by pane/terminal/backend.rs
  observe_text. It also repeats DEPLOY 30 s, model location, audio duration
  and usage threshold. These are useful independent manual copies. Add
  contract tests comparing the bundled text and example declaration to
  owning constants and parser. Avoid a production dependency on mux.
- docs/web.md describes interrupted pane transcripts as available. audio.js
  review only displays nonempty heard, updated by delivered previews, and
  previews may be dropped. Explain that a partial transcript may be absent.
  Document the live single-pane jump and cancellation conditions after
  pinning them in tests. Nearby docs/clipboard.md says successful native
  pane dictation never presses Enter, conflicting with docs/drive.md and
  docs/web.md's conditional server Enter. docs/config.md lists toggle_speech
  and toggle_speech_master twice in adjacent rows. Use one canonical
  delivery paragraph with links and a duplicate-key table check. The
  accuracy of explanatory prose still needs review.

The existing Rust tests exercise declaration parsing, build matching,
revision requirements, sequence checks, evidence, distinct input kinds,
usage and Markdown parity. scripts/web/test.py adds valuable browser paths
including dropped accepted/final, stale approval and reload after follow.
I found no raw transcript HTML insertion, automatic microphone start,
phone wake path, out-of-scope server launch on a fleet observer, or separate
phone usage-provider query. I found no basis for deleting either crate or
the browser harness. Suggested tests above are prospective, not reported
as executed.
