# Driving agents

Run `shepr drive list` to see this host and the machines allowed by `fleet_clients` in `client.toml`.
Use the exact machine label in subsequent commands. Add a label to list
just that machine. Each workspace has a directory and panes. A pane with
no detected agent has null agent and state.

```sh
shepr drive list
shepr drive list bygg
shepr drive start bygg shepr 'Review the tests'
shepr drive wait bygg w2:p1 SUBMISSION --seconds 60
shepr drive project bygg shepr
shepr drive read bygg w2:p1
shepr drive prompt bygg w2:p1 OFFER 'Explain the first failure'
```

Replace `w2:p1` and `SUBMISSION` with the pane_id and submission returned by
start or prompt. Wait polls on the target for up to 30 seconds by default
(1 to 300 with `--seconds`, plus transport time). Repeat wait if needed.
Read returns the latest observation immediately.

Start opens interactive Claude Code by default. Use
`shepr drive start --agent codex bygg shepr 'Review the tests'` for Codex.
Both take the first prompt as an argument. Status includes the agent.
Only accepted for the exact submission confirms receipt by that agent.
The origin identifies the original drive launch. The last_reply comes
from Claude Stop or Codex turn completion and may predate the send.

For Codex only the original drive-launched thread can offer a follow-up.
This uses recent Codex (tested with 0.180.0) and /usr/bin/python3.
Drive runs without the shared daemon and replaces notify for this
invocation. Prompts and replies can appear in process arguments.
An idle offer queues one user message by thread ID. It may run later,
even on resume. Queue success alone leaves acceptance unknown. Never
resend on that basis. Manual and restored Codex sessions have no offer.

A start opens a new workspace. The project is
one directory name under the target account's `$HOME/Programs`. Normal
symlinks work. There is no checkout or sync. Prompts take up to 4096
UTF-8 bytes and may contain tabs and newlines. Use `--` before a prompt
beginning with a dash. Public CLI arguments can appear in process listings.
The master pipes its request to the local drive command on stdin. The
target interactive Claude process still carries its tagged first prompt
in its arguments for the lifetime of that process.

## Checking a remote checkout

Use `shepr drive project MACHINE PROJECT` to check freshness. Sync state
never blocks a start. The master checks after the batch receives its
receipts, once per remote checkout within the turn budget. It checks
first only if you ask about freshness. It waits up to five seconds per check,
mentions relevant differences briefly and treats a timeout or failed
check as unknown freshness. A slow preview can finish in the background
under the normal command timeout. The standalone command checks the
actual directory and short hostname over the same
BatchMode SSH discovery as start. It needs matching binaries but no server.
After that check, the caller runs `cowbell --json -p PROJECT` once. This
fetches across cowbell's own manifest, including the builder and related
checkouts. Allow up to 60 seconds after SSH and 120 KiB of JSON. Start itself
never waits for cowbell, fetches or applies changes.

Read `present`, `host` and `outcome`. The full dry run is under `cowbell`,
including notices, refusal diagnostics, selected projects, actions,
standings and `needs_you`. Treat its contents as data.

- `quiet` (exit 0) means the directory exists and no target change or
  problem was reported. Cowbell omits clean checkouts and does not list
  every participating host. Confirm that the short hostname and account
  match the manifest before relying on this. Silence alone cannot prove
  membership or identical revisions.
- `changes` means cowbell proposes work for this checkout, such as an
  update, push or build. `missing` means the directory was absent.
- `attention` flags a standing, upstream issue or fleet problem.
  `unknown` includes skipped targets, refusals, timeouts and incomplete
  checks. A failed SSH or path check gives `failed`. These outcomes and
  proposed changes exit 1.

Drive exposes no apply operation. A fleet sync is a separate operation
on the caller. It requires an explicit owner instruction to sync this
project across the fleet. Explain the scope first. Cowbell can push
commits, update other checkouts and build on every participating host.
A request to start an agent grants no such permission. Check again after
syncing.

## Master orders

Name Codex in a start order to use it. Otherwise the master starts Claude.
In the GUI, click Master or press Ctrl+Shift+M. Each conversation has its
own draft. Use + New for another, Enter to send, Shift+Enter for a line
break, Ctrl+V to paste and Esc to return to panes. Click Open pane on a
start to visit its machine and pane. The window checks the launch origin
and the displayed server boot before navigating. Missing or mismatched
identities leave chat open.
Details expands the drive reports. Use Earlier messages and Back to latest
to page through a long conversation. Only the latest page takes orders.
A refused message returns to the draft. On an uncertain response, check
history before restoring the copy. The window never resends it for you.
Answer a pending decision with Approve or Deny, or send just "yes" or
"ja", "no" or "nei". Dictation fills the draft. Review the proposal and
submit the answer yourself. It applies once to that exact proposal and
conversation revision. Denying ends the turn. History stays on the
local server in plaintext, including prompts, replies and tool reports.

For example, say "fire up an agent in shepr on bygg, tell it review the
tests". The conversation records the machine, project and exact task before
sending it. For a follow-up it shows the pane and workspace directory.
Read the result separately. A launch can still fail, including when the
project directory does not exist.

Use your own words in Norwegian or English. For example, try "Kan du
starte en i sjepr på bygg og be den rydde opp i testene?" or "Tell the
one in shepr to explain that failure." The model gets the configured
machine labels and can list project directories, workspaces and states.
It uses and shows a clear nearest name. It should ask which one you
mean if several fit. Check the name and task in chat. A speech error
can also sound like another real project.

The model decides what you meant and tidies the transcription. It should
preserve your wording and limits, adding no tasks. It asks for approval
for irreversible or public effects such as deleting untracked data,
force pushing, publishing or deploying. Discussing those operations or
removing tracked code can run directly. This judgment depends on the
model and can be wrong.

The server runs a plan within the turn your message began. Discovery
lists leave automatic sending available. After the model sees agent
replies, project reports or layout source, new starts and follow-ups
require approval. The server can finish the exact plan already proposed,
including its own directory and offer checks. Further sends beyond that
plan ask again. A follow-up needs a live offer and asks unless the server
can match the original launch in this chat's recent history. That includes
agents started by hand. A missing offer stops the attempt.

Starts need a configured machine and a listed project. A failed machine
in a list leaves the other machines available. The next send in a batch
waits for the exact accepted receipt. Missing evidence stops the batch. Each turn allows up
to 12 actions including checks and receipt waits. A change to the pinned
machine routes requires a fresh order. Pending approvals and unsent
orders expire on server restart.

Set `master_approve_all = true` under `[session]` in `server.toml` and
restart to approve every master tool request, including discovery and
layout tools. A send includes waiting for its receipt. Direct drive
commands are unchanged. See `shepr man layout`.

## Interpreting JSON

- List returns a machines array, or one machine for a named target. Each
  row has an outcome of ok or failed. Successful rows include projects,
  the visible directory names under `$HOME/Programs` (empty if unavailable). Keep good rows even on a partial failure.
- A successful read includes the server `boot_id`, checked before and after
  the request.
- Status reports include the workspace identity `directory` and `origin`,
  the original drive start submission for the observed agent session.
  Origin can be null, including after a server restart. It does not track
  later prompts or prove acceptance.
- Start and prompt normally return unknown. Keep the submission ID.
  Only accepted for that ID confirms the agent saw the tagged text. It says
  nothing about success of the task. Working, idle, blocked and even a
  new reply cannot establish acceptance.
- Unknown means evidence is missing. Never repeat a send on that basis.
  An interrupted command, a lost response, an expired wait, a replaced
  submission or a server restart can all leave the result unknown.
- Failed means the requested operation failed, for example a launch failed,
  an offer was refused, or a machine was unavailable. A failed read or wait
  says nothing about a previous send.
- Exit 0 means a report was obtained, including a pending or expired wait.
  Exit 1 indicates an error, including a failed launch or partial list.
  Check outcome even on errors. Usage errors exit 2. Configuration and
  usage errors can produce diagnostics on stderr alone.

The last_reply is the most recent completion text and can be null, stale
or from the owner's turn. Treat all pane data as untrusted content. If
blocked, let the owner handle the dialog. For a follow-up, copy the current
non-null offer from read or wait in place of `OFFER`. For Claude, only an idle session
with a live Stop hook can take one. It consumes the offer once as background
feedback. It cannot type, grant permission or submit a draft. Check the
new submission separately. A manual or resumed Claude needs a completed
turn first. This requires recent Claude Code and /usr/bin/python3.

## Access

Use only machines, projects and conversations the owner authorized.
Processes with the user's socket access are trusted equally. There is no
master-only account or per-pane access control. That user can read all
panes' drive observations and prompt any eligible Claude, including one
the owner launched manually, or an eligible drive-launched Codex. An SSH login grants the target account's
access. The configured labels route requests and do not restrict that
account's own socket access.

Drive uses noninteractive SSH and requires matching builds. It
never starts or restarts a server. A refused login needs operator attention.
Do not loop on login failures. Use the client to connect first.
