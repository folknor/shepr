# Development windows

Use scripts/window.py and scripts/window/README.md. Each instance runs in
Bubblewrap with an allowlist of executables, a separate loopback interface,
abstract socket namespace, PID tree, home and display. The control socket
is a filesystem socket under target. The namespace ends with the worker.
The host supervisor owns the lease. In a container that reaps background
jobs at the end of each exec, keep start --hold running in a yielded exec.
This worked across calls on bygg. The viewer can use a finished build
without waiting on another workspace's brokkr lock.

GPUI has roles and IDs but only gathers nodes while active. Its debug JSON
omitted positions. The vendor change requests a single accessibility
prepaint, leaves the platform activation flag alone and includes physical
bounds and disabled state. Plain strings and StyledText lack stable IDs,
so inspection collects their painted boxes separately. The terminal value
comes from the last painted grid. The tree socket uses the shot design
separately so the existing capture path does no extra work. Treat a tree
as private. Mouse actions still hit the real window. Check the next frame,
especially with overlays or a scrolling list.

The test uses a barrier to drive four windows together. Checked the approval
buttons, long chat, nine tabs with seven agents, a working Claude and a
blocked Codex in pictures from finished siblings. Checked typed Norwegian,
separate invocations, idle expiry, killed client cleanup and isolation with
missing stand-ins and an unreachable host loopback listener. A direct ALSA
probe inside a pane got EBUSY (-16) from the exclusive PTY and ENOENT (-2)
from the absent file. It read one second of the NPSC clip in 0.98 seconds.
No speech model, owner desktop, remote, live agent, deploy or sync used.

The existing Wayland preview is still separate. Interactive Wayland and
multiple machines need the adapters described in the script documentation.
Usage ages advance in real time. The fixtures don't emulate a real keyring,
agent persistence or drive receipts. A mock command exit is not proof
of acceptance. The older staged build cannot answer tree or use the
loopback quota port. Keep the registry spelling in mind when reviewing
release builds. Only development servers read it.

The first four live brokkr builds returned four distinct IDs. The tool
checks --version on all siblings (including the layout worker), retries
only outliers against the newest result and offers the last verified
directory if the tree keeps moving. The normal cache uses hard links to
brokkr artifacts, grouped by flags and ID. The folder option verifies
copies before launch. Preview delegates its local samples to this worker.
A failed startup returns diagnostics from the tree before taking any
picture. Ordinary failures still try to capture the window.

Verified again on fixed source copied under target/dev-window, built by
two brokkr run --debug --with pairs (c6f73fb57c09c9b7). All four passed,
including named Deny, the invalid config test and text in the terminal.
Inspected Bash and Nano, and saw the expected 37, 78 and 78 percent
remaining in the mixed case. Rejected mixed target/debug binaries.
Convergence and exhaustion have synthetic tests. A successful cache fill
on a quiet checkout remains to check.

The tab and frame annotations use the workspace name, close and plus
buttons and title control IDs. The private index separates the window
paragraph in AGENTS.md from other pending edits.

## Landing record

Commit 29de8555 on master owns the driver, scenarios, tests, documentation,
preview integration, version probes, GPUI inspection and quota seam. Its
shared check passed with 4267 tests and 10 ignored. No push. In the shared
tree the remaining edits are the window paragraph in AGENTS.md and role,
label, value and state metadata in crates/shepr-gui/src/frame.rs, tabs.rs,
login.rs, master/review.rs, master/view.rs and menus/mod.rs. The login
and extra Master links were added after the picture run. The private check uses
`target/DEV-WINDOW/src` with just those edits on 29de8555. The earlier
test checkout at target/dev-window/fixed is a snapshot of the whole busy
tree, for pictures only. No unique edits there. The verified binaries
are in its target/debug. Test with python3 scripts/window/test.py --bin
followed by that directory. Both private copies are removed after landing.

Shared checks for the labels stopped on textlint in the resume handoff.
One live build retry was interrupted waiting for the global lock. A cache
test with real binaries and simulated builds confirmed reuse and the last
matching set hint. Looking up the desktop as the window root failed because
the voice overlay owns the root. The listener uses the weak Desktop entity
instead. Cached GPUI views need a forced fresh draw to visit controls.

## Left

Leave open files to their owners. Check sidebar.rs, usage.rs, main.rs,
voice/bar.rs, master/markdown.rs and master/navigation for missing metadata
on clickable rows, picker, copy, history and restart buttons. The popup
agent already has MenuItem roles in the open popup.rs. Painted labels can
still be found. Interactive Wayland, multiple hosts and synthetic ages
remain as above. No end to end test of every login error, mock deploy,
external token command or release binary. The local preview scenario was
tested directly. The preview wrapper's remote modes were not exercised.

For checks in nested checkouts, set `SHEPR_TEST_SCRATCH_DIR` to an absolute
short directory from mktemp -d "$PWD/target/dw.XXXX" at the original root.
The default under the private clone exhausted the Unix socket path budget
in shepr-test-support before any affected test could run.
