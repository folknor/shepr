# shepr on the phone

Reach the same Master conversation and fleet from **Firefox on Android**
over the tailnet. The desktop window can be closed. Speech input starts
with Record and ends with Stop or Cancel. No wake word or hold gesture.

## Status on 2026-12-28

**Implemented locally. No rollout.** The browser is a client of
`shepr-web`, with no phone entry in `client.toml`. The harness uses a
private network namespace and mock agents. Its simulated speilegg is a
local test instance.

| Area | Implemented | Verified locally | Still to verify |
| --- | --- | --- | --- |
| Master | Only speilegg owns the conversation. GPUI and the TUI use their fleet connections and web uses the local socket on speilegg. All retain drafts when disconnected. | Server ownership, routing and stale replies in Rust tests. GPUI and TUI checks of a working Master and a desktop without speilegg, including an unsent draft after Enter. | One live thread across physical hosts, SSH loss and recovery with a matching server. |
| Chat | Streaming replies, older messages, decisions, attempts and results, held orders, session choices and interrupt. Shared Markdown, links and copy text in `shepr-chat`, shared account limits in `shepr-client`. | Inspected the same list, table, code and emphasis in GPUI, the TUI, Chromium, Firefox and WebKitGTK. Checked approvals, a decision by another client and a lost submission reply with one mock call. | Live session expiry, long histories and interruptions with real agents. |
| Speech | Numbered PCM, local Silero and Whisper, Norwegian and English, preview, name correction, review and cancellation. | A recorded Norwegian clip through the browser audio worklet and real local models produced a preview, one order and a reply. Checked denied access, Cancel and lost connections. | Android microphone, English audio, name correction with live vocabulary, spoken approvals, lock and resume, and inference latency on speilegg. |
| Fleet | Blocked filter, read-only pane view, explicit takeover, paste, extra keys, pane dictation and following an explicit open request. | Tested passive geometry and stale runtime checks. Browser tests exercised rotation, shell input, release and opening an agent without following again on reload. | Live remote panes, Android text selection and keyboard resize alongside a working desktop. |
| Usage | Shared account readings, reporting hosts, remaining percentages, reset times and login status. No extra provider requests when opening the tab. | Checked mock five-hour and weekly windows, low limits, expired logins, narrow screens and clearing readings on disconnect. | Compare live accounts and limits in Firefox on Android with the desktop window. |
| Codex resets | Speilegg shares one public status check across clients. Usage shows only pending announcements and their countdown, separate from account limits. | Checked simulated announcements in Firefox, Chromium, GPUI and the TUI. The live status request succeeded with no pending announcement. | A real pending announcement and its removal on the live service. |
| Deployment | Embedded assets, fifth install binary, user unit template, declaration, owner and origin checks, bounded restart and build probe. | Declaration and stale build tests. Isolated hook with a fake service manager and real local health endpoint. | Owner rollout, actual user unit, boot without login, proxy identity, access rules and live matching builds. |

### Limits and work left

- **No history migration or fallback.** Old per-host transcripts stay on
  those hosts. Master tools, including layout edits, run on speilegg.
  Only a native window on speilegg can open private deploy output.
- The browser's pane view shows selectable plain text, up to 256 recent rows within
  65536 cells. Full terminal colours, cursor and unbounded scrollback are
  outside this implementation.
- The app ships a manifest and marks pending approvals in the tab title.
  No push notifications, offline cache or background recording. Drafts
  survive reconnection in the open page. Reloading discards them.
- No host setup, live deployment or cowbell automation change. The owner
  decides when to coordinate installs and restart existing pane servers.

### Local checks and how to repeat them

`brokkr check` passed. The suite ran 4,389 tests successfully and ignored
18. Clippy and release checks for all five binaries passed. No install
or deployment was run against a live service.

Run `brokkr check` and the isolated browser tests below, one at a time.
See [the browser harness](../scripts/web/README.md) for dependencies and
[the user guide](../docs/web.md) for the service declaration.

```sh
python3 scripts/web/test.py --audio --firefox-dir ~/.local/bin/firefox
python3 scripts/web/test.py --audio
```

Both browser suites passed with audio. Desktop Firefox 162.0.2 used a
phone-sized viewport and clicks through Playwright BiDi. The top bar
contains just Master, Fleet and Usage. Checked the three buttons at
320 and 412 pixels wide and in landscape in Firefox. Chromium used
touch events. Switching from a recording pane to Master kept the pane
transcript separate from the draft. The WebKitGTK check was a separate
chat smoke test. Playwright WebKit and a physical Android phone have not
been tested. The owner's phone checks at the end are still open.

The reset fixture showed a 90-minute countdown in the browser and both
native clients. A timed Firefox run at 320 pixels showed "Still pending"
at the projected time, then cleared the notice on the next feed update
with 78% still left on the account. Also checked a missing time and a
banked credit, including the GPUI strip layout. Two TUI clients shared
one status request. A desktop without speilegg made none. For the feed
and timer tests, run `brokkr test -p shepr-usage codex_resets` and
`brokkr test -p shepr-server codex_reset`.

The native window suite passed with private Xvfb, a local libxdo
adapter for the missing xdotool executable and the sibling rost audio
fixtures. It covered opening a running agent, starting one, a missing
pane, and typing during a spoken order. A regression test covers a
report arriving between the Master status and transcript reads. The
window waits for a consistent page before following the order once.

Two private TUI processes shared one local test server and mock Claude.
Checked multiline editing and paste, separate drafts, streamed replies,
scrolling, tool reports, approval and denial from the second terminal,
interrupt and returning to the panes. Only the sender followed a request
to open a new or existing agent. Typing cancelled the jump. A separate
desktop simulation kept an offline draft with a custom shortcut.
In a shared GPUI and TUI run, the terminal picked up the window's message.
The window approved a start requested in the terminal and stayed in chat
while the terminal opened the new pane. Rust tests cover the remote route,
stale revisions, lost replies, session choices, long proposals and pane
checks across page boundaries. Run `brokkr test -p shepr-client master`.

## First milestone and acceptance criteria

Start with the local browser harness below. Use it to inspect the first
screen and each new interaction as the interface takes shape.

Open one private URL on the phone. Land in Master with the transcript,
current activity, a multiline draft and a large microphone button. Keep
typing available even when microphone access or model loading fails.

1. Tap Record. Pin the displayed conversation, revision, draft and any
   visible decision. Show when the microphone is actually live.
2. Speak. Show interim text separately from the draft and make Stop and
   Cancel easy to distinguish.
3. Tap Stop. Close the microphone, flush the last audio and show progress
   until the final text arrives. Treat Stop like desktop release. A clean
   result from an empty draft can submit once. With an existing draft,
   leave the combined text for editing. Keep uncertain text for review.
4. Tap Cancel instead to discard the recording. Leave the original draft
   alone. Ignore late previews and final results.

Show Master's reply as it arrives. Show actual attempts and receipts
separately from model prose. Present the complete proposed action and
target for a decision. Apply the desktop rules for a spoken answer to a
visible approval. Keep deploy behind its explicit displayed decision.
Handle Continue and New session against the displayed revision, with the
held order staying on the server.

Include a compact fleet list with machine, workspace, pane and agent state.
Make blocked agents easy to find. Full terminal rendering can wait.

## Local browser harness

The Python and Playwright driver in `scripts/web.py` shares the window
harness's isolated server, mock agents and conversation scenarios. Each
run gets a private home, browser profile and loopback network.

One-shot runs and an interactive session:

```sh
scripts/web.py run --scenario approval --firefox-dir ~/.local/bin/firefox
scripts/web.py run --scenario many --device android tap:Fleet
scripts/web.py run --scenario long --landscape

w=$(scripts/web.py start --scenario approval --firefox-dir ~/.local/bin/firefox)
scripts/web.py tree "$w"
scripts/web.py do "$w" tap:Deny still shot:denied
scripts/web.py shot "$w"
scripts/web.py logs "$w"
scripts/web.py stop "$w"
```

- Exercise Firefox, Chromium and WebKit with phone presets, custom viewport sizes,
  portrait and landscape. Drive taps and scrolling. Find controls by
  accessible role and name, and wait for visible states.
- Save labelled screenshots, a settled final view and a failure screenshot
  under `target/dev-web/NAME`. Print paths for visual inspection. Capture
  browser console errors, network failures, server logs and mock calls.
  Inspect the images before committing UI changes. Keep reports out of git.
- Support concurrent private runs, idle expiry and cleanup on exit.
  Keep an interactive instance available for diagnosis after a failed step.
- Add a simulated microphone with the recording controls. Feed a recorded
  Norwegian fixture through browser capture into the real local STT pipeline
  when models are available. Tap Record, inspect the live preview, tap Stop
  and verify exactly one order reaches the mock Master and its reply appears.
  Repeat with Cancel and verify no order arrives.
- Interrupt the connection during recording, finalization and submission.
  Check the recovered draft, transcript and mock call count after reconnect.

Use the owner's real phone checks below for microphone permissions, the
on-screen keyboard and OS suspension. Browser emulation only approximates
those behaviours.

## Architecture

Run `shepr-web` on speilegg. Use its fleet configuration and SSH
connections. The phone needs only a browser and tailnet access.

    Phone browser
        HTTPS and WebSocket over the tailnet
    Tailscale Serve
        loopback
    shepr-web
        Master API -> local speilegg server
        shepr-client -> local and remote shepr servers
        shepr-voice -> local rost models

- Serve a small mobile HTML, CSS and JavaScript interface. Bind the Rust
  service to loopback. Restrict Serve access to the owner, check browser
  origins and authorize each connection. Keep the raw sockets and SSH on
  the host. Expose only the operations the phone uses.
- Use the same-build Master API. Serialize reads, catch up from the last
  event and refresh tentative replies even at an unchanged revision.
  Keep unsent drafts in the browser. After a lost response, refresh state
  and show unknown delivery where necessary. Never replay a submission.
- Use `shepr_client::WindowSession::observer` for the fleet and pane
  interaction. The phone never claims a desktop surface, resizes the PTY
  or changes pane focus.

## Deployment on speilegg

**Owner responsibility.** Configuring speilegg and setting up networking
are outside the shepr developer's job. The owner provisions the host,
installs the local declaration, enables the systemd user service and
handles Tailscale Serve, DNS, certificates, firewall rules and tailnet access.
The owner also performs live rollout and connectivity checks.

Shepr developers provide the binary, service unit template, deployment
command, documentation and isolated tests. The host setup and live checks
below describe the owner's rollout.

Speilegg is already a shepr machine and a cowbell host, and its services
are private to the tailnet. It also runs bz and the brokkr results server.
Brunost would add a separate rollout through deploy on a public VM. Its
availability during a home outage would help little with machines at home.

Following the `brokkr-results-server deploy` pattern, `shepr-web` embeds
the frontend and ships with the four existing binaries in `brokkr.toml`.
Only speilegg gets the following local setup.

- Keep `~/.config/shepr-web/deploy.toml` outside cowbell's synced files.
  Its presence selects the serving host. The shared shepr configuration
  stays the same across machines.
- Run `shepr-web serve` under a systemd user unit, `shepr-web.service`.
  Check that it starts after boot without an interactive login.
- `shepr-web deploy` skips an absent declaration and fails on an unreadable
  or invalid one. Otherwise it restarts the web unit and waits up to 30
  seconds for the declared endpoint to report the newly installed build ID.

Cowbell currently syncs the shepr checkout but omits it from the automatic
install list. Test the hook manually first. Before automating, decide how
to coordinate matching builds across the fleet. Installing new binaries
leaves running servers on their old builds. Report a mismatch to the
operator and leave pane servers running. A successful web restart alone
does not establish that Master or the fleet is reachable.

Once that rollout is agreed, add `shepr` to cowbell's install list and
this entry to its existing `[after]` table.

```toml
"shepr" = ["shepr-web deploy"]
```

Verify the hook skips an undeclared host, fails on a bad declaration or
stale endpoint, and updates speilegg without interrupting a running pane.

## Shared Master

Only speilegg runs Master. The phone uses its local API through shepr-web.
The native window and TUI route to speilegg over their existing fleet
connections. Open Master in the TUI with Ctrl+A then m or the sidebar
menu. The TUI accepts typing and paste only. Speech stays in the native
window and browser.
When unavailable, show a warning and retain the draft. Never start or
resume a substitute Master. Previous histories on other hosts stay there.
The speilegg account owns Claude, drive, deploy, layout and other tools.

## Audio path

Inference runs with `shepr-web`. Measure time to first preview and final
text on speilegg with real phone audio before considering another host.

Capture the phone microphone with getUserMedia and an AudioWorklet over
a secure connection. Stream numbered chunks over WebSocket. Start with mono 16 kHz
signed 16-bit PCM (32 KB/s), resampling from the actual capture rate.
Convert to floating-point samples on the host.

The web worker uses the streaming start, push and finish interface in
`shepr-voice`. Desktop capture still uses PulseAudio. Both paths share
Silero VAD, the Whisper decoder, Norwegian and English settings, previews
and the two-minute limit. The owning server corrects names before delivery.
Without an answer, keep the words as heard.

Bind audio, previews, Stop and Cancel to one recording. Bound the audio
queue and check completeness before finalizing. Only an explicit Stop can
request delivery. On suspension, disconnect, missing audio or target
change, abandon pending delivery and keep available text for review.
Never redirect it to a newly selected target. Release the microphone and
discard audio. If submission already started, reconcile from server state.

## Owner's first checks in Firefox on Android

- Try home screen installation and decide whether tab title changes are
  enough for approvals.
- With the GUI closed, dictate a Norwegian order containing machine and
  project names. Check previews, final wording, one submission and reply.
- Try denied microphone access, silence, double Stop, Cancel and a late
  result from a previous recording. Verify the draft and transcript.
- Lock the phone or drop the network during speech, during finalization
  and just after submission. Reconnect without duplicate orders.
- Change the pending approval on the desktop while the phone displays it.
  Verify a stale decision cannot affect the next action.
- Confirm the private URL works for the owner and is unavailable outside
  the allowed tailnet access. Rotate the phone, select and scroll pane text
  and open the keyboard. Check that desktop terminal dimensions stay fixed.
- Check pane dictation, takeover and extra keys. Ask Master to open an
  agent from the phone and confirm only the submitting view follows it.
