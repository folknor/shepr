# Which agent owns a pane

A pane id reaches every descendant through the environment. It selects
a runtime to inspect. Only process evidence can identify the reporter.
A nested Claude can inherit even the Stop command of a drive launch.
Connecting to its offer could hold its turn open for hours and deliver
the next prompt to the wrong process.

## Process evidence

The detector, report probes and usage discovery use the same resolver in
`shepr_detect::pane_owner`. A process line includes both the process and
the pane root. An agent identity includes pid, start ticks and agent kind.

- Map each recognised foreground group member to the outermost recognised
  agent on its line, even across process groups and unrecognised wrappers.
  A qualifying incumbent among those candidates wins. Otherwise prefer a
  candidate reached through the group leader, then stronger recognition
  of the outer agent, then lower outer pid. A decisive recognised leader
  lets the resolver skip tree discovery.
- A partial scan can confirm the incumbent. Only a recognised group
  leader with a resolved line can establish a new owner on a partial scan.
  A reaped leader has no subtree left to scan. Its absence alone must not
  prevent a surviving pipeline member from becoming owner.
- With no foreground agent, retain a live, recognised owner that still
  qualifies. Uncertainty alone does not end a tenure. Proven reparenting
  outside the pane, exit, a different identity or exec into a recognised
  non-agent program ends it. This includes a pane root returning to a shell.
- Independently inspect the socket peer's line. It must contain exactly
  one recognised agent, with no gaps that could hide another. There is
  no depth limit or launcher exception. A background sibling can have a
  sole agent on its line without owning the pane.

Usage discovery samples the incumbent from the runtime and requires a
fresh foreground line to the selected agent. A retained background owner
alone supplies no directory. After reading the allowlisted environment,
discovery checks the shell incarnation and the selected process's identity,
name, argv and recognition again. An exec can preserve all of these facts.

Interruption and automatic submission of dictation require recognition of
the group leader itself. They never borrow an ancestor or sibling's identity.

## Publication and admission

Each runtime has an `OwnerWatch`. The probe lock serialises detector and
report scans and their commits. Usage discovery never publishes.
A separate short lock publishes the current observation and latest
positive change. Readers never wait on process I/O. Every
commit advances the revision. Every change of identity, including loss
of the owner, advances the tenure. If A returns after B, a consumer that
missed B must still discard A's old authority.

Detector ticks try the probe lock and defer on contention. A socket
report releases ingress and has an app slot before waiting. The budget
is 300 ms from accept, including queue time. Acquire the per-pane lock
before trying one of 16 shared report permits. Release both before
sleeping, dispatching events or writing a reply. A blocked read can
outlive the deadline and retains both guards until it returns. Check
runtime liveness, deadline and peer identity around process reads.
Teardown never waits for the probe lock. Applying owner observations
and reports in the app requires no process I/O.

A session report from a sole agent can race foreground handover. Retry
within the original budget even without a start source. Undecided peer
evidence gets at most three attempts. Never park a start for a future
process of the same kind.

Reconcile ownership from the original watch by runtime and revision,
even on a rejected report or timeout. State and session reports require
the sole agent to match the source and the owner in the observed,
applied and published tenure. A newer revision of that tenure is fine.
Unattributable reports return an error. Hook kits must not remember a
refusal as a delivered update. Success means delivery to arbitration,
where sequence, session and state authority still apply. Pending state
and screen evidence belong to one tenure.

Only the first matching owner may inherit a restore seed. A known first
start can supersede an unconfirmed seed. Once confirmed, ordinary
session replacement rules apply. Expiry of the resume hold alone proves
nothing about success. Before checkpointing, reconcile the latest
positive change so a successor displaces the old recovery candidate
even if it has already exited. Absence alone preserves recovery after
a group kill.

## Claude reply limits

The release status line sends `pane.claude_limits` with pane, source and
only numeric five-hour and seven-day usage and reset pairs. Claude can
strip OAuth from the command environment. Under the report probe lock,
require a sole owning Claude, check the reporter's CLAUDE_PID against
it, read the owner's exec environment and recheck the process. Refuse
workers, background sessions, conflicting authentication or configuration
directories and any inconsistent peer token. Recheck the applied and
published tenure as for state reports. No token or generation travels
in the request or the client reading.

The command checks for settings overrides and a saved login touched
since launch because /login can change authentication in memory. This
assumes an ordinary local Claude launch with stable settings and login
files. A switch invisible to both process and file evidence cannot be
identified. Restart Claude after changing authentication.

Master's private launcher and the owner probe supply the same local
generation key. Project cached windows only on an exact external match.
Never merge those accounts between hosts or replace saved-login HTTP
readings. Each period expires independently. With no reply ordering
across panes, keep the greatest use per reset and ignore older resets.
Equal redraws preserve age. A fresh Master reply can confirm the same
level again. The cache is bounded and memory only.

## Drive

| Record | Binding |
|---|---|
| Live offer | Runtime, tenure, conversation and completion |
| Latest submission | Runtime, recipient process and agent kind, conversation and exact tagged text |
| Launch | Runtime, original child, process instance once known, original conversation, origin and profile |

Check the published tenure when exposing an offer and again at the
commit point of a send. Consume the offer once. Keep completion order
across tenures because an older hook can connect after the owner returns.
Only the latest submission can be acknowledged. Its attributed recipient
can prove receipt after losing ownership, without replacing the live reply
or offer. Exact text alone proves nothing. Status reports
`submission_agent` separately from the live agent.

Release Claude can establish the conversation from an owning Stop when
SessionStart was missed. A confirmed different session vetoes it.
Development Claude needs the original process and session. After
`/clear` its old offer can survive until the new session's first Stop.
That Stop retires the offer and cannot create one.

Only the original drive-launched Codex process and thread can offer.
Release also requires a matching session report. Development can keep
the original offer until a different thread notifies. Queue insertion
does not prove receipt.

## Limits

Recognition can miss or misclassify an agent. A daemon outside the pane,
an inner multiplexer, an orphaned hook or a terminal handover after the
deadline can leave no usable evidence. Drive launchers must exec through
to the agent. A wrapper that spawns children can have several sole-agent
descendants and the first reporter need not be the launch. This includes
the npm Codex fallback on Node without `execve`.
