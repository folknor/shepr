# Choosing whether to resume an agent

The server restores ordinary shells immediately. Agent panes wait without
a PTY. Both clients draw the same server cells. Button rectangles travel
with that surface so a click uses the layout the client saw. Enter starts
the saved conversation or a fresh shell for an unknown session. Ctrl+Delete
closes through normal pane removal. F8 reached the private window as Alt+F8,
so I chose the modified Delete key instead.

The two typed commands require an outstanding choice. A stale click cannot
close a shell that another client just started. The resume command still
waits for the child to enter its saved directory and launch. A second boot
asks again, even during a launch. No timer, bulk command or config switch.

The optional agent name covers detection without hooks. Old snapshots
without either identity cannot distinguish an agent from a shell. Duplicate
sessions only offer Resume once. Drive refuses prompts. Window dictation
checks the displayed pane before recording and the client also refuses input
addressed to a card.

Use scripts/window.py with the restore scenario. It writes the saved layout
before boot, with a stand-in Codex, a Claude without a session and a shell.
Checked pictures and terminal input in private dev instances. Two TUIs
raced to resume one pane. Only one stand-in launched. Also checked a stray
key, mouse actions, repeated restart with nine panes, a refused drive
prompt, a stop during shell startup and a missing binary. In the last case
the selected shell reports command not found. No preflight of the user's
PATH. Tests exercise two restores of 30 zoomed workspaces, tiny panes and
launch failures. No real agents, release hooks, remote machines, physical
microphone or owner desktop tested.

## Landing

The clean copy in `target/RESUME-CHOICE` starts at 29de8555. It contains
only this item, including the config removal, drive refusal, recording
guard, docs and window scenario. The earlier prototype in target/rc/src
included unrelated concurrent work. It passed brokkr check with 4242
tests after setting SHEPR_TEST_SCRATCH_DIR to the shorter absolute
target/rc/t. A long scratch base exceeds the Unix socket budget.
The initial checks also caught an unused test helper from the scheduler
and two window test destinations needing the new flag. Both are fixed.

Until committed, target/rc/in lists the paths already in the shared tree.
The scheduler file was deleted there. The remaining hunks are saved in
target/rc/later.patch and apply independently of the open edits. Use a
private index with the full diff from the clean copy. After commit the
shared master commit is authoritative and the two copies are disposable.

## Left

No additional feature work. The TUI passed Ctrl+Delete. The GUI sent the
expected Ctrl+Delete bytes to a test shell, but the window pictures used
the prior shortcut. No physical keyboard or microphone test.
