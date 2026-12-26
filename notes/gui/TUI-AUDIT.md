# Terminal client audit

Compared the manuals, bindings and code at a96ba851 with 26f7ccf7. Used
plain archived trees and private debug servers. All 94 PTY text frames
matched after normalizing the workspace directory name. The OSC 52 copies
matched too. No functional regression found. As in the old code, middle
click can paste primary despite the old clipboard manual.

- Replayed locally and over SSH to plantasjen. Covered help, navigate,
  Go to, filters, workspaces and panes, name editing, focus, cycle, swap,
  resize, zoom, close, menus, selection, copy motions, search and history,
  paste, tiny grids down to 1x1, detach and reattach.
- Also checked custom keys, agent jumps with fixture processes, sidebar
  order and persistence, split drags, clipboard helper doubles, application
  mouse and focus reporting, Linux and kitty TERM with synthetic replies,
  pixel geometry, colour, wide text, signal cleanup, bad config, live local
  usage, status, stop and restore. SSH used the user config explicitly
  and a wrapper for private roots. Checked refusal with a dummy prompt,
  strict unknown key, install mismatch, restart choices, local loss,
  notices, Connect, server wait and fleet status and stop. No real password,
  desktop clipboard, physical emulator, release hooks or agent resume trial.

## Window input and usage

Both startup paths call admitted_connectors. The TUI retains the
connectors with preflight probes after checking admission. The GUI
attaches directly. Both check the same validated machine list.
Window input now uses the shared target and committed text routing.
Paste remains distinct, including dictation. Only Drawn carries paint
receipts. Removed local, drawn, window_drawn, Input and SelectMachine.

The fleet test uses an isolated PATH with no ssh binary and a local
protocol peer. It changes mouse capture over the socket, disconnects
after a painted frame, reattaches to the same boot and acknowledges
activation. The old destination refuses key, commit and paste. The
fresh one reports an oversized commit and sends a key and paste.
The master already uses the terminal editor's grapheme boundaries.

Account merging, provider names, scope labels and reset arithmetic live in shepr-client.
The terminal keeps compact labels and the GUI shows full durations.

The drive start parser accepts --agent claude or --agent codex. Omitting
it selects Claude. The CLI help and manual index describe both choices.

## Repeat after native input changes

Replayed with portable debug siblings from the Q3 tree on top of
37058ef9 and the previous audit's a96ba851 binaries. On bygg and again
over SSH to plantasjen, compared 94 PTY frames per build and route.
After normalizing private directories, the only changes were new
usage rows in formerly blank sidebar cells. The OSC 52 sequences
matched exactly. No TUI regression found.

Repeated the modes, menus, agent fixtures, alternate bindings, split
and sidebar drag, scrolling, bad configs and signal checks above.
Used private homes, clipboard doubles and synthetic terminal replies.
In Xvfb saw Bash, Nano and a delayed shell result on return from Master.

On SSH exercised a different build, cancelling then accepting Restart,
fleet status including JSON, remote input after local loss, Connect,
external restart while waiting and stop --all. A fixed two second check
caught Stopping on the second stop. Repeating with a bounded wait saw
Connect and the saved workspace after restart. Stopped the dev servers
and removed the remote test directories. No release clients, real
credentials, provider calls, hardware keyboard or desktop clipboard
checks in this repeat.

## Duplicate usage checks

Reproduced two Codex checks on bygg in Bash and Nano under Xvfb with
the default directory and an empty CODEX_HOME override. The server
projects one reading per unidentified source. Once discovery finishes
it omits missing sources and reports Missing once if none remain.

Both clients rebuild the list from each snapshot. They now show one
unidentified pending check per host and provider. Tests cover separate
hosts, distinct failures after discovery and two identified accounts.
