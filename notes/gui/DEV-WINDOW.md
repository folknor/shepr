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

Only some controls have roles. Pending shared files include sidebar.rs
(machine, workspace and agent rows), usage.rs (account and login controls),
main.rs (startup and restart buttons) and menus/popup.rs (entries). Use
their displayed strings with role, ID, selected and disabled as applicable.
The tab and frame annotations and the short build section in AGENTS.md
share files with other work. The former use the workspace name, close
and plus buttons and title control IDs. Check the diff before landing.
