# Findings: the phone client, its service and shared chat text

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

## WEB-001 - Lost audio can still produce an order or decision

**Defect hunt, web-chat.**

*Capture loss can still produce an order or decision*

High confidence in the missing checks. Device event ordering is untested.

AGENTS.md rules out submission after a lost recording. In assets/pcm.js,
Capture.process returns true on missing input. It emits no indication of a
gap. A run of audio, missing input, then more audio is indistinguishable
downstream from one continuous recording. In assets/audio.js, block numbers
only the buffers it receives. audio.rs Recording::push and stop therefore
see a complete sequence and matching count, even if words disappeared.

There is a second path even when the browser reports the loss. The Stop tap
sets r.stopping before the worklet flushes. The interrupted handler ignores
mute, ended and context interruptions from that point on, including an
already queued loss notification delivered between Stop and the worklet's
null sentinel. There is no track state check at Stop. If the port drains,
the earlier audio can produce a final. With an empty editor that can send a
partial order, paste into a pane or decide an approval. A timeout protects
against a missing sentinel, not a successfully drained partial recording.

Latch unexpected capture loss through the drain. Distinguish intentional
track/context teardown in release from an earlier interruption. Have the
worklet explicitly invalidate discontinuous capture and check the actual
source at Stop. Exercise both missing input mid-utterance and a mute event
delivered just after Stop with a valid final still coming.

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

*Completeness begins before packet numbering*

Medium confidence on device behaviour, high on the code. pcm.js Capture.process silently skips a missing input channel. audio.js installs mute, ended and context state handlers only after awaiting getUserMedia, with no initial state check. interrupted ignores all interruptions once stopping is set, even before the worklet flush reaches block. The count and sequence checks in audio.rs correctly detect missing transmitted packets. They cannot see lost source intervals that never acquired a sequence number. A normal flush after a gap could finalize partial words. I did not establish which phones deliver such gaps or the relative order of device events.

Make capture report discontinuity after input starts, check track and context state when attaching and before committing Stop, and distinguish waiting for flush from deliberate track shutdown. Treat evidence of a gap as cancellation. Test an already muted track, loss between two valid blocks and interruption during flush. Keep the explicit worklet end marker, sequence checks, id checks and cancellation on drop. The current audio.rs test covers packet completeness, and scripts/web/test.py covers cancellation, disconnect and a dropped final.

## WEB-002 - A delayed pane jump can cancel new work

**Defect hunt, web-chat.**

*A delayed pane jump can cancel new work*

High confidence. AGENTS.md says never to interrupt new work for a follow.

assets/app.js followRequest captures navigation and checks visibility and
latest(). assets/fleet.js open can wait five seconds for a snapshot and
first verified frame. Suppose the start report arrives, Master finishes
quickly, and the pane's first frame is slow. The owner taps Record for the
next order while chat is idle. Starting that recording does not advance
navigation. When the frame arrives, current() can still succeed. Calling
select('fleet') runs abort, cancels the new recording or discards its pending
name correction into review, and moves the owner away from chat.

New session, Interrupt and a later Held event also leave an in-flight open
alive. Clearing follow on idle cannot revoke the ticket already held by
open. Even a later Owner on the server can be missed if the report is in an
intermediate Read page and the next page has not arrived yet. The browser
already knows end is below summary.revision in that case.

Give the outstanding check a revocable identity through the actual switch.
Revoke on new work, including microphone start for a new order, and on new
session or order boundaries. Preserve the originating approval or held
choice. Start verification immediately but require a caught-up transcript
and unobstructed view before switching. The terminal's shell/master/follow.rs
and the window's master/jump.rs already distinguish these cases.

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

*A page boundary and a new recording both expose the split*

High confidence in the missing guards. app.js update processes each event immediately. It can call panes.open while end is below summary.revision. shepr-server/src/app/master/history.rs page stops at a byte budget. A later Owner already present on the server may therefore be on the next page. The microtask in fleet.js open only waits for the current batch. current checks navigation, visibility and scroll position, so a fast first frame can switch tabs before the next poll reveals the newer turn. A later Owner in the same batch does invalidate the ticket. GUI checks the latest turn index and TUI checks readiness and newer events, including on probe completion.

Even with a complete page, a slow open can outlive the work it was intended to accompany. After the turn goes idle, Record does not advance navigation. A live frame arriving during a new recording can pass current and call select, which calls abort and cancels that recording. A pending new Say also does not itself invalidate the ticket until an event arrives. Scrolling away and back between checks is invisible. GUI jump_obstructed and owner_input guard against more of these cases.

Give the submitting view a consumable follow ticket. Invalidate it on new work, including starting dictation, changing the draft, leaving the tail and submitting another order. Preserve the intended approval and held-choice path. Check the whole known tail or the turn index before committing navigation and recheck at frame arrival. A probe can start early. Use a delayed first frame, a split page with a later Owner, and a report split from its Running as distinct tests. scripts/web/test.py follow currently exercises success and reload.

## WEB-003 - A submitted order stays editable and can be sent again

**Defect hunt, web-chat.**

*A submitted order can remain in the editable draft and be sent again*

High confidence. docs/web.md says a held order stays on the server and must
not be sent twice. docs/drive.md distinguishes unsent typing from that order.

In assets/app.js, act snapshots the text but leaves it in an enabled
textarea. Type A, send it at expiry, then type B at the end before accepted
arrives. receive clears the editor only on string equality. The server holds
A, while the page still holds AB. After the choice releases A and the turn
finishes, Send offers AB. Conversely, replacing the editor with identical
text during the wait discards that new draft. The pane paste acknowledgement
in assets/fleet.js has the same equality problem.

Separate the in-flight text from subsequent edits at submission. Keep an
explicit recovery copy on uncertain delivery and restore definite refusals
without losing new text. A simpler alternative is to freeze that particular
editor until its acknowledgement.

**Hygiene hunt, web-chat.**

- app.js keeps only the editable draft and pending.text. Type over a submitted
  order before a refusal, offline reply or socket close and pending is then
  cleared without keeping that order. On success, equality alone clears even
  an independently retyped identical draft. Compare shepr-gui master/mod.rs
  Chat::recover and refused_and_ambiguous_messages_keep_subsequent_typing.
  Keep an immutable submitted copy with the edit generation until resolved,
  separately retrievable on uncertainty. Exercise typing during all outcomes,
  including identical edits. Never replay automatically.

## WEB-004 - A failed read can consume a send's receipt

**Defect hunt, web-chat.**

*A read failure can consume a mutation's pending state*

High confidence. The failure requires overlapping requests and a transient
failure of the first one.

In assets/app.js, locked excludes reading. Send can run while Poll or Earlier
is outstanding. main.rs serializes the two requests. If the read returns
offline, unavailable clears pending and puts up the unknown-delivery warning.
The worker can then successfully process Say. Its accepted reply finds no
pending Say, so it neither clears the submitted draft nor arms the requested
follow. This occurs even with both replies delivered in order. A definite
preflight ping failure on the mutation itself also reports unknown despite
master.rs returning before issuing the command.

Correlate replies with request identity and operation. A failed read should
invalidate freshness while leaving the mutation to resolve independently.
Distinguish pre-dispatch refusal from a lost mutation response. Preserve the
existing no-retry behavior.

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

*A failed read can consume a send's receipt*

High confidence. In app.js, schedule and the Earlier button set reading. Neither locked nor act excludes reading. That is reasonable for responsiveness. main.rs connection serializes the requests through one worker, but master.rs handle and poll return the same uncorrelated offline object for failed reads and preflight failures on changes.

Consider a poll in flight, then Send. The poll fails and app.js receive calls unavailable. It marks the send uncertain and deletes pending. The queued Say can still succeed. Its accepted reply now finds no pending say, so it cannot clear the submitted draft or arm the requested follow. Even a perfectly received acceptance leaves the owner checking for a duplicate. Conversely a failed ping for Say itself sets uncertainty even though handle never issued the command. request also collapses ApiClientDeadlineError::Connect into unknown despite shepr-api/src/client.rs explicitly distinguishing failure to connect from failure after connecting.

Give each read and mutation a request id and preserve the operation through the reply. Separate read availability from delivery. Model mutation outcomes as accepted, rejected, definitely not sent, and unknown after possible dispatch. Preserve the invalid-request explanation and distinguish a request that never connected. Only the corresponding receipt or loss of the transport should settle a pending mutation. Keep unknown delivery latched for manual checking. A read failure should schedule another read. Put scheduling, cursor advancement and pending changes in a small state machine independent of DOM rendering. Exercise both read failures followed by acceptance and the definitely-unsent cases alongside the existing dropped-acceptance scenario.

## WEB-005 - A rejected pane dictation can disappear

**Defect hunt, web-chat.**

*A rejected pane dictation can disappear*

High confidence. This breaks the direction to keep uncertain text for review
and the phone's separate pane transcript workflow.

assets/audio.js clears the microphone and preview on final. assets/fleet.js
input then keeps the final only in pending. Type something in the editor
while the dictation is in flight and let the server return Input not queued.
receive deletes the pending entry and restores sent.text only if the editor
is empty. The new typing survives and the whole rejected transcript is gone.
A timeout, view error or disconnect also fails to retain that final for
copying. close clears pending, and a failed view ignores further replies.

Retain failed or unconfirmed dictations in pane-only review with their
delivery status. Never overwrite a new draft or offer an automatic resend.
The existing review callback already keeps this text out of Master.

**Hygiene hunt, web-chat.**

- fleet.js pending survives release and some error paths. On input timeout it
  sets view.failed without removing pending. receive then ignores all replies
  for that view. An earlier definite error can be overwritten by later timer
  callbacks. A final dictated text is restored only on explicit input error
  with an empty editor. If the owner has typed, closes, loses the socket or
  times out after submission, pending.clear or deletion loses those words.
  Keep uncertain input separate for manual copying with its target, resolve
  each timer exactly once and preserve the warning. Test the timeout, error,
  close and typing permutations without replay.

**Design hunt, web-chat.**

- After input('dictation'), pending is the only holder of the final words. close warns and clears pending on navigation or disconnect. Timeouts set view.failed and subsequently ignore replies. An input error restores text only if the editor is empty. In that branch a new draft means the old transcript disappears. Paste starts with a saved draft, so it behaves differently. Preserve uncertain dictation separately for manual review without enabling replay or promoting pane words into Master.

## WEB-006 - A failed Paste can still be followed by Enter

**Defect hunt, web-chat.**

*A failed Paste can still be followed by Enter*

High confidence in the sequence. This concerns the phone's separate input
controls, independent of the conditional Enter for dictation.

assets/fleet.js disables only Paste while its acknowledgement is outstanding.
Tap Paste then Enter, as scripts/web/test.py does. fleet.rs Browser::command
can reject the paste at the pending input limit or on dispatch backpressure.
If a slot opens before the key is processed, Enter goes to the old prompt.
The same sequence is possible with the server's PTY queue. The user can
submit unrelated existing text while the requested paste remains in the
editor. The later success of the key says nothing about the paste.

Gate a following submit key on successful queueing of the paste for that
view and runtime. Drop the dependent key on failure or unknown delivery.
Preserve the distinction between queueing and an agent receipt.

## WEB-007 - A large paste disconnects the whole page

**Defect hunt, web-chat.**

*A large paste disconnects the entire page*

High confidence. The limits disagree before any pane code runs.

The Fleet textarea has no size limit. assets/app.js send checks only the
existing bufferedAmount. main.rs caps incoming WebSocket frames and messages
at 128 KiB and terminates the connection on a receive error. A 130 KiB ASCII
paste, or a smaller string expanded by JSON escaping, disconnects Master,
Fleet and audio and produces an unknown input warning. fleet.rs accepts up
to MAX_INPUT_PAYLOAD, currently 1 MiB, but cannot see this paste. The same
editor contents can reproduce the disconnect on every attempt.

Check encoded message size before sending, explain the effective limit and
retain the draft. Separately, index.html counts 16384 UTF-16 units for
Master whereas the server counts UTF-8 bytes. For example 9000 Norwegian
letter a characters with a ring fit the browser and exceed the server limit.
That case gets an invalid order response, not a disconnect.

**Hygiene hunt, web-chat.**

- The pane editor has no payload check. app.js send compares the existing
  bufferedAmount to 128 KiB, ignoring the new serialized frame. main.rs
  caps incoming frames and messages at 128 KiB. fleet.rs input checks
  MAX_INPUT_PAYLOAD (1 MiB in shepr-protocol limits.rs), unreachable for
  this transport. Even a shorter string can exceed the frame cap after JSON
  escaping. Oversize paste can drop the whole socket and create unrelated
  delivery uncertainty. Publish separate payload, frame and backlog limits,
  check encoded sizes before sending and test escaping and non-ASCII edges.

**Design hunt, web-chat.**

- The decoded pane payload limit is 1 MiB in shepr-protocol/src/limits.rs. The web socket accepts 128 KiB in limits.rs MESSAGE. app.js send measures already buffered bytes only. A single 150 KiB paste from the unbounded pane editor can therefore take down the socket before fleet.rs input evaluates it. JSON escaping can do this with smaller text. These limits measure different things. Advertise the web frame budget and check actual encoded size before enqueue, preserving the draft with a local error. Do not silently split a logical paste or dictation.

## WEB-008 - The fleet task can die while the page looks live

**Defect hunt, web-chat.**

*The fleet task can die while the page still shows a live takeover*

High confidence in the exit path. I did not induce a fatal WindowSession
error. Ordinary endpoint reconnection is a separate path.

In fleet.rs run, an error or None from next_update sends an empty usage
snapshot and exits. It sends no fleet invalidation. The Master worker and
socket continue, so assets/fleet.js offline never runs. Last machines, text
and Take over or Release state remain on screen. Even a user following the
instruction to reopen the pane cannot recover the dead receiver on this
socket. main.rs maps a closed action channel to a generic fleet error.
Setup failure similarly leaves the browser without a working observer.

Make observer termination an explicit connection state. Clear live views,
cancel pane capture, preserve unknown input and recreate the observer or
close the socket so the existing reconnect path does it.

**Hygiene hunt, web-chat.**

- fleet.rs run can exit on next_update error or end after sending only empty
  usage. main.rs keeps serving Master and pong. Old machines, pane text and
  takeover can look live indefinitely. Initialization failure sends error
  view 0 and empty usage, which reads like a successful empty survey.
  tx.send failure returns before the explicit session.detach() at loop end.
  I did not establish a leaked connection on drop. Give observer termination
  one cleanup path that clears readings and invalidates views, then reconnect
  or report a terminal failure. Test worker exit with an active view and
  closed/full outbox. Preserve the reason separately from empty accounts.

**Design hunt, web-chat.**

- A dropped or unavailable take has no response deadline. A manual open can remain at Loading pane with an outstanding read forever if the observer stops producing replies. In run, next_update ending sends empty usage then exits without retiring the browser's listed machines or active pane. The socket and Master worker can remain healthy. The initial setup error uses view zero and subsequent failed try_send in main.rs uses a possibly absent view. Neither is a durable fleet status. Send an explicit fleet-unavailable transition that releases control, marks pending inputs uncertain, clears stale listings and says whether a reconnect is needed. Reserve request-specific rejection for failures of individual operations. Distinguish an unavailable names lookup from a failed pane. Today a full actions queue while sending pane names can turn into a fatal view error instead of the usual words-as-heard fallback.

## WEB-009 - Loading earlier messages can stop all updates

**Defect hunt, web-chat.**

*Earlier messages can stop Master updates indefinitely*

High confidence, conditional on local socket backpressure.

assets/app.js older.onclick cancels the poll timer and assigns reading from
master('earlier', ...). If bufferedAmount exceeds 128 KiB, send returns
false without sending a request. No reply will reschedule polling. Unlike
the normal poll path this branch neither closes the socket nor schedules
another read. Pings can keep the page connected with stale status, transcript
and approval title until another action such as hiding and restoring the
page. This can follow a burst of input on a slow connection. Use a common
read dispatcher that always leaves either a pending read or a retry.

**Hygiene hunt, web-chat.**

- The Earlier handler clears the poll timer before checking send success.
  With an open but backed up socket, send() returns false, reading becomes
  false and no poll is scheduled. A schema error on a read goes through the
  generic error arm of receive(), which leaves reading true, also stopping
  polling. schedule() itself closes on send failure. Route both reads through
  one completion and recovery function. Test a full browser buffer and bad
  read reply without a close.

**Design hunt, web-chat.**

There is a second scheduling hole. Earlier clears the timer and assigns reading from send. If the open socket is over the bufferedAmount threshold, send returns false, nothing schedules a replacement poll, and the periodic ping can keep the socket alive.

## WEB-010 - Nested emphasis loses the outer style

**Defect hunt, web-chat.**

*Shared Markdown loses outer emphasis*

High confidence in the state transition. I did not run the parser.

crates/shepr-chat/src/lib.rs parse represents nested Strong and Emphasis
with one boolean each. In **outer __inner__ tail**, the inner Strong end
clears bold for the tail while the outer Strong remains open. The same
applies to *outer _inner_ tail*. Both assets/chat.js and the GPUI Markdown
adapter consume the damaged spans. The single strike start slot also cannot
represent nested strike events if emitted. Restore the enclosing style on
end and track open strike ranges separately.

**Hygiene hunt, web-chat.**

- parse stores emphasis and strong as booleans, strike as one start and
  marker, and link as one pending destination. Ending an inner same-style
  span clears the outer style for later text. For example nested strong
  with different delimiters can produce that event sequence. Strike ranges
  for GUI selection have the same single-slot assumption. Use a style stack
  and explicit nesting policy, checking parser event fixtures for nested
  delimiters, tables, code and links. Exact delimiter acceptance depends
  on pulldown-cmark and was not executed.

**Design hunt, web-chat.**

Parser state also forgets nesting. Start Strong and Emphasis set booleans and their ends unconditionally clear them. An outer strong containing inner strong with different delimiters loses weight after the inner end. Strikethrough holds only one start and marker. Restore the enclosing inline state on end and test nested formatting across a link. I did not run pulldown-cmark to verify which nested strikes it emits.

## WEB-011 - Link recognition changes and misclassifies destinations

**Defect hunt, web-chat.**

*Bare link recognition changes valid destinations*

High confidence for the trailing parenthesis. Parser chunk boundaries are
an additional risk I did not exercise.

In crates/shepr-chat/src/lib.rs prose unconditionally strips all trailing
right parentheses. The bare URL https://example.org/wiki/Foo_(bar) displays
intact, but the closing parenthesis is outside the link. Both clients get
the truncated target. Copy reply can look correct because the excluded
punctuation remains literal. Conversely, (https://example.org/page) fails
the prefix check. Balance delimiters around candidate links and use the
same logical text for display and activation. prose also runs separately on
each Text event, so a word split by an entity can produce a link to only
the prefix. Check an ampersand entity inside a query.

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

*Destination classification changes after normalization*

bare recognizes paths, file targets and web words. target strips file prefixes and rewrites a numeric #L suffix for non-web inputs. Text::browser_spans and shepr-gui/src/master/selection.rs Document::text then call the same web predicate on the transformed string. That is a shared predicate applied to two different values. For example a Markdown destination file:https://example.org becomes https://example.org and is now eligible for navigation in both viewers. The existing browser_never_activates_non_web_links test covers ordinary paths and a non-web scheme, but misses this conversion. web itself checks prefix and whitespace only, so even https:// passes its test.

Classify the original once into a web destination or copy-only destination. Normalize paths only in the latter. Preserve the display/copy spelling separately from an optional navigable URL. GUI and web should consume that capability directly. Test scheme-like path contents, numeric line suffixes, punctuation and styled labels. In prose the unconditional trailing ')' trim also removes a balanced closing parenthesis from a bare URL such as https://example.org/a(b). That changes the destination while leaving the visible punctuation intact.

## WEB-012 - The deployment declaration accepts origins a browser never sends

**Defect hunt, web-chat.**

*The isolated deployment declaration accepts an unusable origin*

High confidence from the string comparisons. No live proxy checks.

deploy.rs Declaration::parse requires the development origin to equal
http:// followed by the SocketAddr. A fixed loopback port of 80 is allowed.
The required spelling then includes :80, which a browser omits from its
serialized HTTP origin. The browser spelling without the port fails parse.
The analogous explicit :443 on an HTTPS origin passes the URI shape check
but cannot match the browser's normalized origin. A matching /health build
can therefore accompany a page that fails to open. Validate the canonical
browser spelling at declaration load, including default ports. Keep exact
comparison at request time.

**Hygiene hunt, web-chat.**

- Declaration::parse validates URI syntax and string reconstruction, not
  browser serialization. HTTPS uppercase host spelling or explicit :443 can
  survive parsing but disagree with canonical Host/Origin in accepts.
  owner permits internal ASCII control characters that HeaderValue::to_str
  cannot yield. A seemingly successful deployment then refuses the browser.
  Require canonical browser origin and a representable login at parse time,
  store the authority once instead of split_once per request, and test
  canonical, default and nondefault ports, IPv6 and control characters.
  I did not test any particular proxy's rewriting.

## WEB-013 - Every socket creates a full fleet observer

**Defect hunt, web-chat.**

- A maintenance and responsiveness concern is that every WebSocket creates
  a full WindowSession observer. fleet.rs rebuilds the full machine and pane
  JSON on every redraw before comparing with previous. main.rs serializes
  outgoing JSON on the single Tokio runtime thread. The per-page input and
  runtime pins should remain independent, but a shared immutable fleet and
  usage projection could avoid repeated work. I did not measure a slowdown.

**Hygiene hunt, web-chat.**

- No service-level admission bound surrounds upgrades in main.rs. Each tab
  creates another whole observer, fleet supervisors, queues, polling worker
  and potential model session. IDLE is refreshed by heartbeat alone.
  A stalled socket.send also suspends reads in that connection up to WRITE.
  Bound aggregate live sessions and expensive operations and keep reads
  responsive under backpressure. Test many tabs, slow consumers and cleanup.
  This is resource accounting on trusted hosts.

## WEB-014 - Shared browser flags tie unrelated operations together

**Defect hunt, web-chat.**

- The most useful structural change would be to separate the browser's
  transcript cursor, pending mutation, editable draft, follow request and
  recording lifetime. Each should have explicit completion and cancellation
  events. Today losing one read can clear an unrelated write, and completing
  an old navigation can cancel a new recording. These are observable
  consequences of the shared flags.

## WEB-015 - Lost replies and dead workers leave the page locked

**Hygiene hunt, web-chat.**

- app.js ignores pong. Neither reading nor pending has a reply deadline.
  The server's 45 s idle deadline measures inbound traffic, including pings.
  A connection that stays open but stops delivering results can leave the
  page locked indefinitely. In main.rs a failed blocking Master task simply
  breaks its worker loop without resolving the current command or closing
  the socket. A lost audio worker is similarly detached. Supervise workers
  and use a browser watchdog with a monotonic clock, turning a lost mutation
  into unknown once. scripts/web/browser.cjs simulate closes the socket on
  drop, so add a distinct silent-drop test.

## WEB-016 - An old page can reconnect to a new build

**Hygiene hunt, web-chat.**

- main.rs uses no browser build handshake. no-store protects new fetches.
  A page open through a deploy reconnects its old JS directly to the new
  /ws, and separate module or worklet fetches can cross a restart. The ping
  check in master.rs covers only web binary to pane server. Bind the embedded
  page and module set to BUILD_ID and refuse a stale socket before commands,
  offering reload with draft recovery. Test two fixture build IDs. No legacy
  decoding is needed.

## WEB-017 - Browser messages are untyped on both sides

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

*A socket boundary is missing between JSON and application code*

High confidence. main.rs Browser::receive removes type by mutating a Value. master.rs then deserializes a strict Input, but fleet.rs carries Value through command, input, link and names. A missing view means a host lookup, malformed modifier fields become false and a missing takeover flag becomes release. On output master.rs render serializes a complete event then removes action keys by spelling, fleet.rs run reads back its own serialized op to decide to discard the view, and poll alternates between a string and an object for draft.

Use a web-only, tagged inbound enum with strict per-operation payloads and explicit host and pane destinations. Make outbound events typed projections, including optional rendered draft, routing evidence and causes. Build the limited action view directly from Action::description and the candidate policy. Keep the narrow API allowlist and do not expose private deployment output. Serialize once at the socket edge. In JS, dispatch by subsystem to a Master controller, a pane controller and a recording controller. app.js currently owns reconnect, read scheduling, receipt knowledge, transcript DOM, approval review, navigation, dictation and usage cards. Put DOM and scroll measurements at the edges of those controllers. Test message ordering using fake timers and a scripted transport, retaining scripts/web for actual rendering and device integration.

## WEB-018 - Approval review is inferred from scrolling

**Hygiene hunt, web-chat.**

- Review is inferred in position() from latest() (within 48 px), blocked
  state and end, with no requirement for an actual visible proposal element
  or positive history height. update() scrolls to the bottom first and only
  rewinds if the article itself exceeds the client height. A short viewport,
  a keyboard or overlays can leave zero usable height or the bottom tolerance
  can cover unseen lines. Buttons remember reviewed across scrolling, voice
  checks latest at start and finish. Use a revision-bound rendered proposal
  and visible end marker with nonzero viewport, separate from sticky scrolling.
  Test on short viewports, resize, tab changes and revision replacement.

## WEB-019 - Presses can act on a turn that replaced the one pressed

**Hygiene hunt, web-chat.**

- onTurn captures a target at pointerdown for Send, Interrupt and session
  choices. Record captures at click. A turn changing under a sustained press
  can start recording against the replacement. Approval buttons are rebuilt
  for each revision, but onTurn also accepts a click with no captured start
  or detail zero. Distinguish accessible activation from a canceled pointer
  sequence. Exercise down, update, up for every persistent control, including
  Record. Confirm device event ordering in a browser fixture.

## WEB-020 - A disabled button stands in for a verified frame

**Hygiene hunt, web-chat.**

- fleet.js uses take.disabled as evidence that the first verified frame has
  arrived. displayText can defer rendering during selection, and opening
  success, view.verified and select('fleet') are distinct steps. Use an
  explicit opening state resolved by a matching text response, with a final
  view identity check. Test selection and manual navigation during opening.

## WEB-021 - Pane reads and takeovers have no deadline or reply check

**Hygiene hunt, web-chat.**

- Browser::poll keeps one read outstanding indefinitely. A silent endpoint
  leaves Loading or stale text and live controls. Take has no timeout either.
  View::reply discards any non-Text read success (Unchanged is expected only
  with a baseline) and treats any successful input observation as queued.
  Require the correct reply per pending operation and expire reads and take
  requests. Test missing and mismatched replies with an injected clock.

## WEB-022 - Takeover and release replies are not matched to intent

**Hygiene hunt, web-chat.**

- fleet.js release posts off then clears local active. receive('take') accepts
  any on reply for the view, even one sent before a release. Multiple taps
  while waiting are possible. An old off reply can likewise release a newer
  takeover. The view.take counter advances on acknowledgement only. Rust
  close clears any view without comparing its id. Send an intent generation
  with take and close, disable duplicate requests and accept replies only
  for the latest intent. Test delayed on/on/off and off/on sequences.

**Design hunt, web-chat.**

- The phone can press Take over repeatedly before the first reply. Each positive reply increments view.take, even if control is already active. If the owner releases after the first acknowledgment, the second positive acknowledgment can briefly reactivate control before the release reply arrives. Model requesting, active and releasing with a correlated acknowledgment. Do not use take.disabled as proof that the first frame was verified.

## WEB-023 - An old pane draft can be offered to a new runtime

**Hygiene hunt, web-chat.**

- Draft keys in fleet.js inspect are [machine, boot, pane_id]. The server
  additionally checks runtime generation, which fleet.rs learns on first
  text but omits from the browser response. Reopening the same pane after a
  runtime change can offer the old draft to the replacement. Keep that text
  as a labeled old draft and associate editable drafts with the verified
  runtime. Test a changed generation on one boot. No automatic paste on open
  was found.

## WEB-024 - Browser drafts and pending input have no limit

**Hygiene hunt, web-chat.**

- fleet.js drafts has no size or lifetime bound beyond the page. pending and
  its timers have a 10 s lifetime but no admission count. fleet.rs caps
  pending at 20 after transport. The browser can enqueue many keys before
  refusals arrive. Add client admission tied to the advertised capacity and
  a bounded draft policy with explicit recovery before eviction. Test a long
  sequence of removed panes and delayed input replies.

## WEB-025 - One queue size and overload answer serves unrelated work

**Hygiene hunt, web-chat.**

- main.rs uses OUTBOX for both outgoing messages and inbound fleet actions,
  a literal 1 for Master commands, and different overload responses for each
  queue. A full Master or ping queue closes the connection, a fleet overflow
  reports an error for the whole view (including name lookups), and audio
  overload disconnects everything. A full queue on pane names can therefore
  end takeover instead of using the words as heard. Split admission and
  response budgets by operation, reserve control capacity and test each
  saturation case. Keep incomplete recordings ineligible for finalization.

## WEB-026 - Phone name lookups share one slot and drop misses

**Hygiene hunt, web-chat.**

- fleet.rs names and Browser::command share a single lookup slot for pane
  and host. An invalid id is checked after dispatch, failed sends and
  non-Match results produce no reply. Both app.js and fleet.js implement
  their own correction token, timeout of 1000 ms and fallback. GUI NAME_WAIT
  is 400 ms. Centralize the browser state machine, explicitly settle misses,
  keep late replies harmless, document the separate phone budget and test
  replacement, navigation, timeout and negative replies.

## WEB-027 - The phone shows machine labels meant for other clients

**Hygiene hunt, web-chat.**

- fleet.rs list exposes local status with Debug and remote status with
  MachineState action labels from shepr-client shell/endpoints.rs
  (for example Restart (other build)). The phone offers no such action.
  fleet.js filters on literal 'blocked', styles literal states and guesses
  workspace from p.id.split(':'). Pass presentation labels and stable state
  kinds from the shared client, provide the fallback workspace there and
  test disconnected, unavailable-login, mismatched-build and unknown states.

## WEB-028 - The phone and server disagree on supported keys

**Hygiene hunt, web-chat.**

- fleet.js screen.onkeydown consumes nearly every key before fleet.rs input
  decides what it supports. Unsupported named keys turn into "Input not
  queued". The soft Ctrl path tests one UTF-16 unit while Rust accepts one
  scalar and the key row calls Backspace "Del". Share a supported-key table
  with browser prevention logic and test unsupported, supplementary and
  editing keys. Keep ordinary Paste and Dictation separate as they are now.

## WEB-029 - The audio packet format is defined twice and assumes the rate

**Hygiene hunt, web-chat.**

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

## WEB-030 - Recording length limits are repeated

**Hygiene hunt, web-chat.**

- audio.js limits samples at 120 * 16000 and recording time at 121000 ms,
  pcm.js repeats 16000 and shepr-voice limits.rs owns MAX_SAMPLES = 120 *
  SAMPLE_RATE enforced by Session::push. docs/web.md says two minutes. One
  is a sample limit and one a watchdog. Expose the model rate and budget
  through the browser settings, derive the watchdog with named slack and
  test exact-limit Stop and one extra sample. The model does bound the
  stream, despite the lack of a cumulative byte limit in Recording.

**Design hunt, web-chat.**

*A small audio contract would remove several independent decisions*

High confidence. pcm.js integrates at 16000, audio.js budgets 120 * 16000 and separately uses a 121000 ms timer. shepr-voice/src/limits.rs derives MAX_SAMPLES from roest's SAMPLE_RATE and 120 seconds, enforced by Session::push in lib.rs. The sample limits agree now. Keep the independent model check and the wall clock watchdog. Export the format and sample budget from voice through web bootstrap to the worklet and recorder. Name the packet fields on decode instead of returning (u32, u32, Vec<f32>). RecordingId and PacketSequence can be swapped today. The Stop count is u64 against a u32 sequence.

## WEB-031 - Recording starts before the model is ready

**Hygiene hunt, web-chat.**

- audio.rs Recording::start calls blocking_send(ready) after starting the
  model. app.js routes ready to audio.js receive, which has no ready branch.
  Recording is shown and packets are sent before readiness. A cold load can
  fill AUDIO=64 (about 3.2 s of full blocks) long before the 30 s startup
  timer, which has already switched to the recording timer. That closes the
  socket. Either make ready gate capture and the Recording indication with
  a cancelable setup phase, or remove the message and explicitly budget
  cold buffering. Test a delayed fake loader. The ready message currently
  has no behavior beyond validation and consuming queue capacity.

## WEB-032 - Model loads repeat and ignore cancellation

**Hygiene hunt, web-chat.**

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

## WEB-033 - The model folder is resolved by several programs

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

Language travels from a button's display text through a string comparison in main.rs to an english bool in Recording::start. Missing or misspelled language silently selects Norwegian. Use a two-case wire language mapped once to shepr_voice::Language. Keep the label separate from the selection. audio.rs Models::load and shepr-gui/src/voice/worker.rs also independently select rost/models under the config home. Put the default model location next to Voice::load while keeping caching and microphone policy per host.

## WEB-034 - Phone audio failures share one message

**Hygiene hunt, web-chat.**

- audio.rs collapses all errors to one voice_error. A worker that exits on
  load failure drops the receiver, so a following packet may instead cause
  "audio stalled" and a socket close before that message reaches the page.
  audio.js catches context, worklet, device and setup exceptions as a
  permission problem. release ignores close rejection. Distinguish setup,
  stream gap, overload, decoder and teardown failures by safe codes and
  recording id, let a failed recording drain or reject just its own packets
  and test each code. Preview loss on a full outbox is explicitly acceptable
  for tentative text. Final delivery failures need a terminal outcome.

## WEB-035 - Dictation ends at three different points

**Hygiene hunt, web-chat.**

- Both audio.js and fleet.js write the pane microphone's disabled state.
  release() can re-enable it while correction is being abandoned. Master
  and pane have separate correction holders sharing a single review field.
  In particular app.js abort calls voice.cancel before panes.hide and the
  visibility handlers are installed in separate modules. Make a recording
  own setup, capture, flushing, correction and review transitions through
  one terminal result. Test cancel, switch, page hide, close and late
  responses at each step. I found identity checks on current and correction
  and no direct send from a canceled preview.

**Design hunt, web-chat.**

*Dictation has three different end points*

High confidence. audio.js receive calls clear before r.finish. That ends microphone ownership, clears the busy signal and hides Cancel. app.js and fleet.js then start separate correction operations. Each has its own serial, pinned target, timeout of one second, late-result suppression, fallback and review path. fleet.rs Browser::lookup has one anonymous (sequence, id, optional view) tuple for both. The JS sides agree on the timeout and fallback today. They disagree on what a changed draft means.

- Master draft.oninput advances navigation and checks the recording. Pane editor.oninput only updates the draft map and button. fleet.js target embeds the current editor string and takeover count. Editing and clearing the pane draft between checks, especially during the correction wait, recreates the original token. deliver can now send dictation directly instead of holding it for review. A changed and restored Master draft invalidates the operation.

- audio.js review uses a single textarea and a boolean master. The distinction matters because only a Master transcript can be added to its draft. Carry a destination through capture, final, correction, dispatch and review. A recording id, a monotonically changing draft generation, and either a displayed conversation revision or a pane view and takeover generation should identify one delivery. Share the correction and timeout transition. Let the destination decide append, submit, decide or review. End microphone capture promptly on Stop. Keep cancellation and busy state explicit through the last cancellable stage, and separate unknown delivery after dispatch.

## WEB-036 - Observer setup blocks the service's only thread

**Hygiene hunt, web-chat.**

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

## WEB-037 - The service unit and program share unchecked paths

**Hygiene hunt, web-chat.**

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

## WEB-038 - Deploying overrides the user manager's address

**Hygiene hunt, web-chat.**

- deploy.rs deploy sets XDG_RUNTIME_DIR unconditionally to /run/user/<euid>
  for systemctl, even when a valid nondefault runtime was provided, and
  inherits any session bus override. shepr-paths app_paths.rs respects an
  explicit root and validates the logind fallback. A missing manager or
  alternate bus layout can fail restart or direct it differently. Factor a
  user-manager address policy with explicit bus precedence and no-login
  fallback. Test environment construction with injected uid, runtime and
  bus. Include systemctl availability and user manager reachability in
  diagnostics. The harness fake checks argv only.

## WEB-039 - The declaration file has an unstated type and no size limit

**Hygiene hunt, web-chat.**

- deploy.rs Declaration::read uses symlink_metadata and refuses symlinks
  and nonregular files, while ConditionPathExists only tests presence.
  docs/web.md does not mention the regular-file restriction. read_to_string
  has no size ceiling and runs before the deploy timeout. A giant file can
  exhaust memory, slow storage can hold startup. State the file contract,
  use a bounded read of the opened file and test missing, symlink, directory,
  oversized and unreadable declarations. Keep missing distinct from invalid.

## WEB-040 - A plain HTTP declaration is accepted outside development

**Hygiene hunt, web-chat.**

- docs/web.md describes HTTP without owner as isolated development.
  Declaration::parse accepts the exact loopback HTTP origin in either build,
  and the declaration selects the host without a speilegg hostname check.
  On a misplaced declaration health can succeed with a local fleet and no
  working Master. Main uses ApiClient::local while fleet.rs names searches
  by master::HOST. The server's own host rule remains authoritative. Make
  the supported deployment modes explicit, validate production host and
  harness selection or document the reliance on provisioning, and test the
  mode/host matrix. No additional hostile-local-user protection is implied.

## WEB-041 - The health check is implemented and probed separately

**Hygiene hunt, web-chat.**

- deploy.rs probe and main.rs route duplicate /health. matching assumes
  HTTP/1.1 200, CRLF delimiter and an exact unframed body at EOF within 4096
  bytes. A different response framing can fail even with a matching build.
  scripts/web/web_worker.py healthy only checks status and repeats host,
  port 9060, origin and declaration text, also used in the docs example and
  Rust fixture. Port 9060 is an example and harness choice, no production
  default. Derive harness fields once, share the route and test a real
  in-process router response against the probe, including truncation,
  mismatch and the intentionally identity-only health semantics.

## WEB-042 - A failed web deploy hides what went wrong

**Hygiene hunt, web-chat.**

- deploy discards every probe error and false result, sleeps 250 ms after
  each attempt with 2 s probes, and times the whole restart plus loop at
  30 s. A hanging systemctl and a stale build produce the same deadline
  message. Spawn errors and main.rs bind errors lack unit or address
  context. Keep stage, address, expected and observed safe build identities
  and last failure classification. Inject restart, probe and time for
  deterministic tests. A timed-out systemctl client does not prove the
  manager canceled the job. Do not retry a restart as a probe.

**Design hunt, web-chat.**

*Deployment has a sound boundary with a small type opportunity*

High confidence. shepr-web/src/deploy.rs is the web service restart and matching-build probe. Master deployment requests travel through the limited Master adapter. These are different operations and should remain separate. Declaration::read distinguishes a missing file from invalid setup, parse validates a fixed loopback listener, and matching uses the shared build comparison. The health check and authenticated browser routes have different jobs.

Declaration stores validated origin as String, reparses authority with split_once on every accepts call and infers the deployment mode again from optional owner. main.rs asset and upgrade choose the origin-check policy with false and true. Deserialize a raw declaration into a local or proxied browser policy with stored authority and required login for the latter. Give it named checks for asset and upgrade. This is a small improvement because parse is already a single private construction path. More useful operationally, deploy currently discards every probe error, wrong HTTP response and mismatched build until the same deadline explanation. Preserve the last typed observation for the final diagnostic while keeping the bounded restart and retry behaviour. No service changes are needed to make that distinction.

## WEB-043 - The web binary can panic on its arguments

**Hygiene hunt, web-chat.**

- main.rs collects std::env::args into Strings. Non-UTF-8 argv panics before
  the usage refusal. The same usage string is written in two branches.
  Use args_os and a single parse error, tested with invalid Linux argv.
  --version uses fallible stdout explicitly exempted by brokkr.toml. I found
  no stray library printing in chat.

## WEB-044 - The web service keeps no structured log

**Hygiene hunt, web-chat.**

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

## WEB-045 - Declaration errors can print the login

**Hygiene hunt, web-chat.**

- Declaration::parse propagates toml::from_str errors through main's error
  chain. TOML diagnostics can quote the offending source line, potentially
  including the owner's login or private origin on stderr and in the user
  journal. This is a conditional disclosure, not an observed log. Map to
  field, position and reason without raw values. Test a malformed declaration
  with a sentinel login and check the full formatted chain. I found no direct
  logging of audio, transcript, pane text or account identity in these crates.

## WEB-046 - Chat text ranges can be invalidated by any consumer

**Hygiene hunt, web-chat.**

- Chat Text exposes mutable body, links and strikes, while runs is private.
  spans assumes sorted, nonoverlapping, aligned ranges. plain, browser_spans,
  shepr-client shell/master/transcript.rs rich and shepr-gui master/markdown.rs
  render_text rely on the same UTF-8 boundaries. Changing body or links after
  parse can cause invalid string slicing. No current caller doing this was
  found. Seal construction, expose borrowed text and checked span/link
  iterators and property-test arbitrary Unicode Markdown for valid coverage,
  plain copy and JSON rendering.

**Design hunt, web-chat.**

*Chat should own semantic text and link provenance*

High confidence. shepr-chat/src/lib.rs has a useful common parse, spans, preview and whole-answer plain path used by three presentations. Keep it. Its public model and browser adapter lose important information.

*Make an impossible document hard to describe*

Text exposes mutable body, links and strikes while runs is private. Text::spans assumes ordered nonoverlapping link ranges aligned to runs. Text::plain and browser_spans index UTF-8 directly. A consumer can invalidate all those ranges by changing just body. The GUI then translates ranges into its display coordinates around inserted slots. Give Text a private builder and read-only access to validated logical spans and annotations. Distinguish logical byte ranges from display ranges at the GUI conversion. Keep the distinction between copying a complete reply and selection-specific strike delimiters in GUI Selection::set.

Block currently combines optional heading number, code and rule flags, text and a possibly empty table. chat.js render selects rule, code, heading then default and appends a table independently. shepr-gui/src/master/markdown.rs answer gives rule and table precedence. shepr-client/src/shell/master/transcript.rs markdown handles rule first and otherwise draws text and table. They agree for ordinary parser output but would interpret mixed cases differently. Use a block kind with paragraph, heading, code, rule and table payloads, keeping nesting information outside it. Give tables a header and rows. All three viewers independently infer the header from position zero today.

## WEB-047 - Link destinations are added to copied text in two places

**Hygiene hunt, web-chat.**

- Chat Text::plain and shepr-client shell/master/transcript.rs rich both
  walk links and append differing destinations in parentheses. The TUI's
  table widths are based on cell.body and omit the extra displayed target,
  so later columns can drift. Give both consumers a shared iterator over
  visible text and destination suffixes and calculate widths from it. Test
  table cells with styled labels shorter than their URLs. GUI selection
  preserves strike markers separately, while Answer::plain omits them,
  quote markers and rules. Define these distinctions in copy fixtures for
  native selection, whole answer, TUI F7 and browser Copy reply.

**Design hunt, web-chat.**

*One copy rule and a separate browser projection*

Text::plain and the TUI transcript's rich both append a parenthesized destination when a complete link label differs from its target. They agree today. Expose the optional suffix at the final run of a link from chat, so the TUI can style it and plain can include it. Keep Answer::plain as the single owner for whole-reply copy. Move Text::browser_spans and render to a typed document adapter in shepr-web. Only this consumer needs JSON flags, and serde_json is the chat crate's only dependency besides pulldown-cmark. Move the browser projection assertions with the adapter and keep semantic text tests by the parser.

## WEB-048 - Repeated links can expand a small message greatly

**Hygiene hunt, web-chat.**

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

## WEB-049 - The phone keeps and redraws the whole transcript

**Hygiene hunt, web-chat.**

- app.js update appends all new events and Earlier prepends indefinitely.
  Only reset clears events. chat.js buttons retain doc.plain through the
  document closure, and hidden stream retains the last rendered draft.
  controls scans every decision button on frequent updates. Unlike the
  GUI MASTER_CACHE_PAGES limit the phone has no retained-page budget.
  Keep a bounded window with cursors, live approval and scroll anchor,
  clear the finished stream and test thousands of pages in both directions.

**Design hunt, web-chat.**

Two scale issues are visible without measurements.

- main.rs uses a current-thread runtime. master.rs does render on a blocking worker, but connection calls Value::to_string on that one runtime thread. fleet.rs builds, compares and deep-clones the full JSON list on changed redraws. app.js replaces the streaming DOM on each draft poll and retains every appended event and every older page until reset. Bound the live DOM around a scroll anchor, preserve selections and the displayed approval, and skip unchanged drafts. Compare typed projections and move large encodes off the socket loop if profiling confirms contention. The server's bounded pages do not bound browser retention.

## WEB-050 - Clients title the same events differently

**Hygiene hunt, web-chat.**

- app.js entry and shepr-client shell/master/transcript.rs event independently
  title the same event vocabulary. Compacted is "Conversation compacted"
  versus "Context compacted", Recovered is "Recovered" versus "Session
  recovered". New variants fall back to raw kind on the phone. master.rs
  already uses Action::description. Give event presentation an exhaustive
  Rust mapping alongside it and test every variant. app.js also formats
  report titles from truthy output fields and pretty-prints arbitrary JSON
  directly. Provide a typed report summary and keep the inspectable body.

## WEB-051 - Host and delivery wording has several owners

**Hygiene hunt, web-chat.**

- master.rs offline, app.js status and reconnect, index.html startup and
  docs/web.md repeat speilegg while fleet.rs names uses the API HOST constant.
  Delivery-unknown wording also has two owners. master.rs sends error text
  that app.js ignores for unknown in favor of index.html #uncertain.
  Supply the host and safe status codes once, choose operator wording in
  one presentation layer, and check the startup page and all error states.
  Test that a fresh poll does not erase a still-actionable warning.

## WEB-052 - Asset names and theme colours are repeated

**Hygiene hunt, web-chat.**

- main.rs asset and router, index.html, app.webmanifest, JS imports,
  app.js connect and audio.js addModule repeat asset names, root paths,
  /ws and /pcm.js. style.css, manifest, icon.svg and index.html repeat
  #101518. icon.svg repeats the accent. Root deployment is documented and
  static files require some duplication. Build-check every reference,
  response MIME, manifest start URL and theme against one asset inventory.
  The [hidden] rule in fleet.css is redundant under style.css's global
  [hidden] with !important. #fleet min-height is duplicated. Remove the
  copies after checking hidden controls in both orientations.

## WEB-053 - Browser timing has no inventory or test clock

**Hygiene hunt, web-chat.**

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

## WEB-054 - The phone assumes browser features and hides dates

**Hygiene hunt, web-chat.**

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

## WEB-055 - The browser harness depends on a sibling checkout

**Hygiene hunt, web-chat.**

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

## WEB-056 - The browser harness writes into the build directory

**Hygiene hunt, web-chat.**

- scripts/window.py entry(web) and scripts/web/test.py independently choose
  target/dev-web for private homes, control state, scenario files and
  pictures. scripts/web/README.md advertises it. target may be a shared
  symlink and belongs to the build. Move all harness writes to a checkout
  local .local/dev-web owned by the browser harness, derive test and cleanup
  paths from its one helper and test two checkouts with a shared target.
  The harness mounts browser packages and model files read-only. I found
  no comparable stray production write in the two crates. The declaration
  tests use ScratchDir.

## WEB-057 - The phone guide copies limits without a check

**Hygiene hunt, web-chat.**

- docs/web.md duplicates 256 rows and 65536 cells from shepr-mux limits.rs
  OBSERVER_ROWS and OBSERVER_CELLS, used together by pane/terminal/backend.rs
  observe_text. It also repeats DEPLOY 30 s, model location, audio duration
  and usage threshold. These are useful independent manual copies. Add
  contract tests comparing the bundled text and example declaration to
  owning constants and parser. Avoid a production dependency on mux.

## WEB-058 - The phone guide overpromises interrupted transcripts

**Hygiene hunt, web-chat.**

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

## WEB-059 - Pane view state is several independent fields

**Design hunt, web-chat.**

*Fleet needs one view lifecycle and explicit failures*

High confidence. In fleet.rs View, runtime, revision, evidence, control and an outstanding read can vary independently. The first successful Text actually establishes both runtime and revision and consumes any evidence. Browser::command uses a chain of Option filters. None can mean a valid command sent, a stale view, no first frame, an unavailable names service or an ignored command. close does not match the view id at all. Browser::poll and View::reply recover some failures. The resulting policy crosses into fleet.js via button.disabled, view.failed, view.verified, active and pending.

Concrete consequences follow.

- In View::reply a read returning Queued is silently consumed. For pending input any Ok, even Unchanged or Text, counts as success and can clear the editor. Today's observe_pane returns Queued on input, so this is a contract weakness. shepr-protocol/src/command.rs ObserverRequest also admits input with no runtime and arbitrary Follow option combinations, and ObserverReply erases every failure into String. Move the runtime into a pinned request variant, give first read and refresh different inputs, and distinguish queued, refused, lost and unexpected replies. Carry causes such as changed runtime, awaiting resume and offline from observe_pane. A mismatched success must never confirm an input.

Use ViewId, BrowserInputId, ObserverRequestId and a named pending lookup carrying its destination instead of (u64,u64), (u64,u64,Option<u64>) and zero sentinels. Keep WindowTarget and PublicPaneId through the adapter, and keep the lossless string representation of connection generation on the JS boundary. Separate list projection, observer state transitions and the async session driver. A reducer can test read and input interleavings without starting a fleet. Retain the one-read cap and per-view pending input budget.

## WEB-060 - Displayed revisions are rebuilt from loose values

**Design hunt, web-chat.**

The conversation id and revision repeat as String and usize in web Input and API Command, alongside usize before, after and event offsets. app.js bound reconstructs a pair, onTurn compares a JSON array, and approval callbacks capture only revision then rebind the current id through act. Reset currently removes the old cards. Give a displayed conversation revision its own value, separate from an event index or page cursor. Use it for every change, extending Conversation::decide. Name session choice and decision variants in place of new and approve booleans. A browser request should still have no field for account readings. main.rs currently guesses which requests need them by looking at raw op before handle deserializes Input. Match once on typed Input and read the watch snapshot only while constructing Say or Session.

# How each report spells its paths

**Defect hunt, web-chat.**

Static review only. I read the web service and embedded client, shared chat
parser, relevant user and implementation contracts, and the browser scenarios.
I followed the wire types into the client observer, pane input, drive reports,
Master page and command handling, native renderer and voice session boundary.
I did not run a build, test, browser, service, microphone or model, or contact
another host. The sequences below are deductions from the code. Paths like
assets/app.js and fleet.rs are relative to crates/shepr-web/src.

**Hygiene hunt, web-chat.**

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

**Design hunt, web-chat.**

I would change three boundaries first. Give Master requests and their outcomes identities, move the proof for opening a pane into shepr-client, and keep a recording alive as a delivery operation through name correction and dispatch. There are observable failures at all three boundaries. The largest opportunity in chat is to preserve what the parser knows about a link all the way to the viewer.

This is a static review. I read the Rust and browser sources in both crates, followed relevant contracts into the other clients, protocol, API, voice and server, and inspected the browser scenarios in scripts/web/test.py. I did not run them, simulate browsers, inspect live reports, or test model, proxy or service behaviour. Examples below are traces through the code. Paths below use crate names relative to crates/ and assets relative to shepr-web/src/assets/. Confidence refers to the code path, not the frequency in use.

# What the hunters would keep, and what they did not check

**Defect hunt, web-chat.**

I found no separate defect in the usage percentage and reset projection,
the loopback health build comparison for the service's own response, the
server-side PCM sequence and count checks for packets actually emitted, or
the live pane runtime check on observer input. I did not assess model
accuracy, real device scheduling, SSH or proxy behavior, or execution of
Master orders after the handoff.

**Hygiene hunt, web-chat.**

The existing Rust tests exercise declaration parsing, build matching,
revision requirements, sequence checks, evidence, distinct input kinds,
usage and Markdown parity. scripts/web/test.py adds valuable browser paths
including dropped accepted/final, stale approval and reload after follow.
I found no raw transcript HTML insertion, automatic microphone start,
phone wake path, out-of-scope server launch on a fleet observer, or separate
phone usage-provider query. I found no basis for deleting either crate or
the browser harness. Suggested tests above are prospective, not reported
as executed.
