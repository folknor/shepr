# Which agent owns a pane: agreed design

For shepr 17. Agreed in a spar with codex on 2026-12-29.

## Problem

Hooks report with the pane id they inherit. An agent started below the agent of
a pane inherits it too, and a nested `--resume` can replace the session of the
pane. The pane then saves the wrong conversation, the Stop reports of its own
agent are refused, and drive loses a pending submission or offers the nested
agent for the next prompt. hrafnar workers are excluded by
`HRAFNAR_WORKER_RUN`. Every other nested agent is not.

## Rules

1. The line of a process is its path up to the pane root, both included. Only
   the outermost recognised agent on a line can own the pane. A report counts
   only if exactly one recognised agent is on the line of its peer and that
   agent is the owner. This holds at any depth. There is no launcher exception.
2. The detector and the reports share one resolver. It maps each recognised
   member of the foreground job to the outermost agent on its line. An
   established owner that still qualifies stays. Otherwise the ranking picks.
   With no agent in the foreground, a held owner stays while it lives and is
   still recognised as that agent. A partial scan can confirm an owner. It can
   install one only for a recognised group leader whose own line is complete.
   A reaped group leader has no subtree to scan. Its absence alone does
   not make the scan partial, or a surviving pipeline member could never
   take ownership. A held process proven reparented outside the pane loses
   ownership even if still live, since no report can reach the pane root
   through it. An unreadable link is not proof of reparenting.
   A root seen running a program that is no agent ends the tenure.
3. A per-runtime `OwnerWatch` holds owner, tenure and revision behind a probe
   lock. Every change of owner starts a tenure there, not in the app. Results
   are self-contained and carry runtime, revision, tenure and owner. The current
   tenure is also published where the app can read it without the lock.
4. A probe gives two independent results: the ownership observation, which
   always counts, and the admission of the report. The app applies ownership by
   revision. It applies a report if its tenure is the current one, then by the
   existing session and sequence rules.
5. A start whose line is good but whose agent is not in the foreground yet is
   probed again within the budget. Nothing is parked by agent kind.
6. An unattributable report gets an error. `tui_kit.js` and `extension_kit.ts`
   treat it as not delivered.

## Lock

The detector tick only tries the lock and defers its process observation. A
report waits within a budget of about 300 ms from accept, after it has its app
slot and has dropped ingress. Report probes have their own global limit, taken
without an unbounded wait. The lock is never held during dispatch, publication,
sleep or a socket write, and removing a runtime does not wait for it. The
budget cannot interrupt a blocked read, so deadline, runtime and peer are
checked again when one returns. The app never reads the filesystem.

## Drive

| Part | Bound to |
|---|---|
| Offer | runtime, tenure, conversation, completion |
| Latest submission | runtime, process instance, agent kind, conversation, exact text |
| Launch record | runtime, process instance once seen, original thread or session, origin, profile |

Publishing or using an offer requires the published tenure to match. That check
is the commit point of a send. An attributed receipt for the process that got
the submission counts after its tenure ended too, but changes nothing live. An
unattributed one never counts, even with the exact text. For Codex only the
original process and thread can offer. There is no submission history.
Status names the latest submission_agent separately from the current agent.
A release Claude Stop from the proven owner names its conversation when
SessionStart was missed. A confirmed different session vetoes it. Dev has
only the process-local Stop and requires the original process and session.
Keep completion ordering across tenures: a delayed older hook can connect
only after the same owner returns.

## Deleted

`ReplacementStart`, `advance_replacement_start`, their windows and asserts,
promotion of a parked start by agent kind, and the launch id fallback in
`drive_observe`.

## Accepted losses

- An agent the classifier cannot name or misnames.
- A Codex daemon outside the pane.
- A multiplexer inside the pane.
- A hook orphaned before the probe.
- A shell that hands over the terminal later than the probe budget.
- Drive launchers that spawn instead of exec, including the npm codex
  fallback on Node without `execve`. An unrecognised wrapper can have
  several sole-agent children. The first to report need not be the launch.
  Pin the launch to the runtime's original child.
- In dev Claude, the old offer can survive `/clear` until the first Stop
  from the new session. That session cannot offer a follow-up.

## Build order

1. Process lines and the pure resolver, with tests. No behaviour change.
2. `OwnerWatch`, and the detector on it. `CheckpointCandidate` is dropped once a
   successor is established. The restore seed is separate from the live owner.
3. Bounded report probes in the API connection service.
4. State and session reports on the new evidence, the hook answers, and the
   deletions.
5. Drive attribution and the three-part split.
6. Contract text in `AGENTS.md` and `reference/`, and whole-path tests.

Tests include at least four levels with mixed agents and an unrecognised one
between them, a background sibling, A then B then A with B's observation lost,
a stalled probe that leaves other panes working, and the original incident
without the hrafnar marker.
