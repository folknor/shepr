# Driving Codex

- JSON drive.start takes agent "claude" (default) or "codex". Status has
  agent as well. Prompt and wait keep the same arguments. Never resend
  on unknown. The target of a Codex offer is the original thread, even
  if the owner switches away. No manual or restored Codex offers.
- Codex CLI 0.180.0 on bygg. Interactive argv with --no-daemon keeps
  the pane environment. Process-local -c notify replaces any configured
  notifier for this invocation. New hooks gated startup on explicit trust.
  No bypass. Session JSONL had item_completed and task_complete records,
  but finding the right file would involve unrelated sessions. The app
  server supports a separate stdio or socket service. The ordinary
  interactive test had no running daemon control socket.
- Completion notifications include auxiliary title threads and cumulative
  input-messages. Only the exact tagged last input binds a thread and
  confirms a send. UUIDv7 turn time orders reports. Unknown formats,
  oversized notifications and missing Python can leave no observation.
  Queue by UUID only, never --resume. Codex can persist a queued message
  for later pickup. No new offer during uncertain delivery.
- Private dev shepr-server, isolated HOME and Codex config, loopback
  Responses SSE. Via JSON saw initial unknown, accepted quoted multiline
  launch, idle Codex listing, reply, consumed offer, replay refusal and
  accepted follow-up about ten seconds later with the same origin and a
  new submission. Two concurrent panes kept distinct replies and refused
  a cross-pane offer. With hook trust pending, even an idle reading had
  no offer and acceptance stayed unknown. No live model, release, SSH,
  GUI or resume trial.

## Wiring for the other owners

- `TUI-AUDIT` owns src/cli/spec.rs. On drive start add
  `.arg(option("agent", "AGENT").value_parser(["claude", "codex"]).default_value("claude"))`.
  Update group and start help and src/cli/man.rs to say Claude or Codex.
  Prompt help should say single-use idle offer. src/cli/drive.rs reads
  this argument and forwards it locally and over SSH.
- `MASTER-UI` should add a defaulted DriveAgent to Action::Start, including
  history, model instructions, batch examples and tests. Pass --agent
  before positional args. Show the agent on running and approval cards.
  Require explicit Codex intent for automatic Codex orders and reject
  mismatched choices. Preserve the agent through frozen checks. Prompt
  uses the original launch and current offer. Keep the master itself Claude.

## Text for docs/drive.md (`MASTER-UI`)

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
Claude uses Stop feedback as described below.

In Access, include drive-launched Codex alongside eligible Claude.
