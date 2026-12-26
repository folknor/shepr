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
