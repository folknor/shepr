# Controls review

Reviewed a96ba851 through 26f7ccf7970fefdbde996088ba0987287f43d134.
The review excludes concurrent working changes, including master layout
actions, Codex drive and the voice UI. See .reports/audit-security.md for
the evidence by guarantee and the edits waiting on other owners.

PtyCommand debug output now shows only launch flags. Keep arguments and
environment values out of diagnostics, including the prepared launch and
its directory candidates. The literal argv and environment used at exec
are unchanged. The interactive Claude start still takes the prompt in
argv. The separate master to drive hop can use stdin.

Keep the distinction between a frozen order and proof of intent. Model
classification and word matching cannot prove an order. Preserve the
stored action and revision check for decisions. The pending approval
needs readable native space independent of the Lua pane allocation.
A hook wake is a delivery attempt. Only the exact receipt confirms it.

## Hook follow-up from 87d4b507

Both commands embed drive_common.py before the agent-specific code.
Only a complete matching drive.observe success permits the Claude hook
to enter its feedback loop. Codex notifications end silently on failure
and never retry. The acknowledgment concerns the observation alone.

Keep submission() aligned with Submission::new, including the canonical
version 4 tag and the byte limit. A Codex thread or turn has a version 7
id, distinct from the submission. A normal owner message carries no
receipt. Preserve the session observation in that case. The server still
compares the entire tagged text with its pending submission.

The integration test runs the generated commands with a local socket and
synthetic turns, including a wrapped Claude follow-up and cumulative Codex
inputs. No live account or model needed.
