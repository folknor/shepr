# shepr on the phone

Open the owner's private shepr URL in a phone browser. Master is the
same conversation you see in a native window. It runs on speilegg even
when another machine is selected. The desktop window can be closed.
If the server is unavailable, the client shows a warning. No other
machine takes over the conversation. You can add the page to the home
screen on browsers that support it. A pending approval changes the tab
title. No push notification service or offline cache is used.

## Chat

Type a message and tap Send. Master shows replies as they arrive.
Tap a result to inspect the report. A launch attempt or queue entry
alone does not confirm delivery. Check the receipt for the submission.
See `shepr man drive` for the meaning of the results.

Ask Master to open an agent pane to switch to Fleet after the live
agent check. Only the page that sent the order can follow it. Reloading
or leaving chat cancels the switch.

Review the destination and task before tapping Approve or Deny. Scroll
to the end of a long proposal. Interrupt applies to the displayed turn.
Decisions and session choices made in another window can make yours
stale. When a session expires, Continue or New session releases a held
order once. Leave that order on the server. Do not send it again.

The browser keeps drafts in the open page. A reload discards them.
After shepr is updated, an open page stops and asks for a reload. Copy
your drafts first. A pane draft whose pane has since restarted moves to
the retained transcripts instead of the new pane's editor.
The page keeps 20 pane drafts in editors. Starting another moves the
oldest to the retained transcripts for copying or explicit discard.
Phone dictation waits up to one second for name corrections before
using the words as heard.
The message box is locked from Send until the server answers. After a
lost response, check the transcript before acknowledging the warning. Never repeat an order with unknown delivery.

## Dictation

Choose NO for Norwegian or EN for English in Master. The same language
applies to panes. Tap Record once, grant microphone access and wait for
Recording. Tap Stop to finish, or Cancel to discard. Keep the page in
the foreground. Leaving the page can interrupt recording. Once submitted,
an order continues even if you close the page.

From an empty draft, Stop can send immediately. With an existing draft
it adds the words for editing. A spoken yes, ja, no or nei can decide
a visible approval. Only the final words as heard can decide. Name
corrections cannot turn a project name into an approval. Use the displayed
buttons for deployment. Review any retained transcript before reusing it.
Interim text is tentative.

The phone streams microphone audio to shepr-web. Speech recognition
runs there using the small Norwegian Whisper model and Silero under
`$XDG_CONFIG_HOME/rost/models` (default `~/.config/rost/models`).
The limit is two minutes. Without the models, type instead.

## Fleet

Choose Fleet to browse panes by machine and workspace or filter to
blocked agents. A disconnected machine shows its status. Starting or
restarting a server and SSH login are unavailable here. Tap a pane to
watch its recent text. Scroll and select text in the browser. Viewing
and rotating the phone leave desktop pane sizes alone. The view shows up to 256 recent rows within a 65536-cell
budget. Colours and the terminal cursor are omitted.

Tap Take over to enable input. Other clients remain connected. Paste
sends the editor text without Enter. Use the extra key row to send Enter
or a control key. Enter waits for Paste to reach the input queue. After
a rejected Paste, edit the draft, retry Paste or release takeover before
using Enter again. With an empty editor, pane dictation goes to the
original pane. Only its server can append Enter, subject to the same
agent and prompt checks as desktop dictation. The server joins words
across whitespace and controls with one space and refuses an empty
result. Release ends input.
Reopen the pane after a disconnect. Check the pane before repeating
any input. If a recording was interrupted, you can select and copy
the retained pane transcript. Rejected or unconfirmed pane dictations
stay available for copying with their destination and delivery status.
They stay separate from your Master draft.

## Usage

Tap Usage to see subscription limits across connected machines. Each
verified account appears once with its reporting hosts. Each bar shows
the percentage left for that window. Amber means 10% or less remains.
The reporting machine supplies the reset countdown. A question mark
means the percentage is unknown, including after a reset. Usage includes
limits marked inactive, such as a Fable week, and accounts still waiting
for a Claude reply. Each reply figure ages and expires independently.

An upcoming reset announced on [Codex Resets](https://codex-resets.com)
appears above the accounts with a countdown when a time is available.
Speilegg checks the feed for all clients. The row says "Checking" until the
first result and "Check failed" after a failure. It disappears when
the feed clears the announcement or speilegg disconnects.
Forecasts and completed resets stay hidden. The notice never changes
an account's reported limits.

Usage shares the desktop readings and shows login problems by host.
Opening the tab makes no extra provider request. Switching tabs keeps
your draft, ends pane takeover and interrupts active dictation.

## Service declaration

The owner provisions speilegg, networking and access. Installing the
five binaries leaves the web service disabled on undeclared hosts.
Keep `~/.config/shepr-web/deploy.toml` local to speilegg, outside
cowbell's synced files. The path is relative to HOME even when the
model and client config directories use XDG settings. The declaration must
be a regular UTF-8 file of at most 16 KiB. Symlinks are refused.

Example values for the owner to replace:

```toml
listen = "127.0.0.1:9060"
origin = "https://speilegg.example.ts.net"
owner = "owner@example.org"
```

- `listen` is a loopback socket address with a fixed port.
- `origin` is the exact browser origin, including any nondefault port,
  without a path or trailing slash. Write the host name in lowercase. An
  address, an internationalized name (also in its `xn--` form) or port 443
  is refused. Serve the app at the root.
- `owner` is the exact Tailscale user login. The service expects the
  trusted Serve proxy to supply `Tailscale-User-Login`, preserve Host
  and forward WebSocket upgrades. The socket also checks Origin. Access
  grants control of panes and Master. Keep the service private.
- The isolated development harness uses an HTTP origin matching the
  loopback address and omits `owner`. Never publish this mode.

`shepr-web serve` reads the declaration and client.toml at startup.
It needs a separately running, matching shepr-server on speilegg.
The owner can use the user unit template in `desktop/shepr-web.service`.
The template assumes the default install directory. The owner manages
startup after boot, user services, the proxy and live connectivity tests.

`shepr-web deploy` skips a missing declaration. A malformed or unreadable
one fails the command. It restarts only the web user unit and checks
the build ID at the loopback `/health` endpoint within 30 seconds.
That check says nothing about Master, SSH or the external proxy.
A build mismatch with a running pane server needs operator attention.
The web deploy command leaves that server and its panes alone.
