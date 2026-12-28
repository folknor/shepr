# Phone and shared chat defect hunt

Static review only. I read the web service and embedded client, shared chat
parser, relevant user and implementation contracts, and the browser scenarios.
I followed the wire types into the client observer, pane input, drive reports,
Master page and command handling, native renderer and voice session boundary.
I did not run a build, test, browser, service, microphone or model, or contact
another host. The sequences below are deductions from the code. Paths like
assets/app.js and fleet.rs are relative to crates/shepr-web/src.

## 1. Capture loss can still produce an order or decision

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

## 2. A delayed pane jump can cancel new work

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

## 3. The approval can identify a different-looking destination from Fleet

High confidence. The source is across the boundary in
crates/shepr-api/src/schema/master.rs, Action::description.

The API requires the exact target to be displayed. Fleet and drive use the
canonical PublicPaneId. The shared description prints workspace_id().number()
and number().get() in decimal. crates/shepr-protocol/src/ids.rs uses
bijective base 32. For example wB:p1 is described as workspace 11, pane 1,
while w11:p1 is another valid destination, workspace 33. The phone has the
canonical pane_id on the action but entry renders only description and task
for approval. This affects follow-ups and also show, read and wait. Routing
still uses the original ID. The problem is what the owner is asked to verify.

Display the canonical ID in the shared description. Check both IDs together
in the approval and attempt views.

## 4. A submitted order can remain in the editable draft and be sent again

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

## 5. A read failure can consume a mutation's pending state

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

## 6. A rejected pane dictation can disappear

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

## 7. A failed Paste can still be followed by Enter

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

## 8. A large paste disconnects the entire page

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

## 9. The fleet task can die while the page still shows a live takeover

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

## 10. Earlier messages can stop Master updates indefinitely

High confidence, conditional on local socket backpressure.

assets/app.js older.onclick cancels the poll timer and assigns reading from
master('earlier', ...). If bufferedAmount exceeds 128 KiB, send returns
false without sending a request. No reply will reschedule polling. Unlike
the normal poll path this branch neither closes the socket nor schedules
another read. Pings can keep the page connected with stale status, transcript
and approval title until another action such as hiding and restoring the
page. This can follow a burst of input on a slow connection. Use a common
read dispatcher that always leaves either a pending read or a retry.

## 11. Shared Markdown loses outer emphasis

High confidence in the state transition. I did not run the parser.

crates/shepr-chat/src/lib.rs parse represents nested Strong and Emphasis
with one boolean each. In **outer __inner__ tail**, the inner Strong end
clears bold for the tail while the outer Strong remains open. The same
applies to *outer _inner_ tail*. Both assets/chat.js and the GPUI Markdown
adapter consume the damaged spans. The single strike start slot also cannot
represent nested strike events if emitted. Restore the enclosing style on
end and track open strike ranges separately.

## 12. Bare link recognition changes valid destinations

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

## 13. The isolated deployment declaration accepts an unusable origin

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

## Other observations

- docs/clipboard.md says successful native pane dictation never presses
  Enter. docs/drive.md and docs/web.md describe conditional submission, and
  shepr-server/src/server/pane_input.rs dictate plus shepr-mux/src/pane/runtime/input.rs
  try_send_dictation implement it. High confidence that the clipboard
  guidance is stale. Ordinary Paste adds no Enter. Embedded newlines still
  go through in unbracketed mode.
- docs/config.md lists toggle_speech and toggle_speech_master twice in the
  window bindings table. High confidence, documentation only.
- A maintenance and responsiveness concern is that every WebSocket creates
  a full WindowSession observer. fleet.rs rebuilds the full machine and pane
  JSON on every redraw before comparing with previous. main.rs serializes
  outgoing JSON on the single Tokio runtime thread. The per-page input and
  runtime pins should remain independent, but a shared immutable fleet and
  usage projection could avoid repeated work. I did not measure a slowdown.
- The most useful structural change would be to separate the browser's
  transcript cursor, pending mutation, editable draft, follow request and
  recording lifetime. Each should have explicit completion and cancellation
  events. Today losing one read can clear an unrelated write, and completing
  an old navigation can cancel a new recording. These are observable
  consequences of the shared flags.

I found no separate defect in the usage percentage and reset projection,
the loopback health build comparison for the service's own response, the
server-side PCM sequence and count checks for packets actually emitted, or
the live pane runtime check on observer input. I did not assess model
accuracy, real device scheduling, SSH or proxy behavior, or execution of
Master orders after the handoff.
