# Context menus

## Terminal symbols

The Claude fixtures in shepr-detect identify the two characters before
"don't ask on" as U+23F5, black medium right-pointing triangle. The
bundled JetBrains Mono has U+25B6 but lacks U+23F5. The old paint path
substituted U+FFFD when the platform shaper returned a missing glyph.
I reproduced that exact pair on bygg. Fontconfig lists Iosevka on
plantasjen, but a system listing alone cannot tell us which faces the
original window saw or why automatic fallback missed them.

Give GPUI's Cosmic shaper explicit monospace and symbol fallbacks for
non-ASCII text. Keep the bundled emoji path. With a missing character
even then, use the matching triangle or another close shape in the
shipped font for common terminal indicators. This is a paint substitution
only. The PTY text, copy, cursor, cell span, fitting and clipping stay
with the existing terminal grid. No new font or notice.

Checked Bash and Nano via shepr-gui shot on private Xvfb. The sample
included the Claude footer, Codex prompt and status marks, spinner dots,
Powerline, blocks, CJK and emoji. The two replacement diamonds became
two triangles with no shift in the following text. This used sample
text from fixtures and ordinary terminal output. No live agent or
owner session was used.

## Popup design

Sheprd's menu/chrome.rs and herdr-app's position_popup both anchor
children on the current surface. tty7 uses PopupMenu with the action
for its shortcut and the tab identity for execution. Follow those ideas
with GPUI anchored and the existing shepr shell buttons. No code was
copied. GPUI does support WindowKind::AnchoredPopup on Wayland, including
a seat grab. A compositor popup has its own surface, can extend beyond
the window and would be missing from shepr-gui shot.

The press position stays in logical window coordinates while the shell
decides whether to open anything. A pane with mouse reporting and
right-click passthrough still owns an unmodified right click. The window
never guesses the pane from the pointer. It uses the same shell targets,
button validation and connection generations as before. Selection and
first-letter cycling are local to the popup. An opening release within
the pointer jitter threshold does nothing. Commands stays centered.

The selected machine supplies the tab and pane menus. A live agent on
that machine gets its pane menu even if the pane owns right clicks.
Other hosts offer navigation or their current machine action. Do not
send a hidden host's pane number to the displayed server. Restart still
goes through the existing confirmation path.

## Verification

Ran private dev builds with Xvfb and xdotool on bygg, and with a
Clutter pointer in a private gnome-shell Wayland session on plantasjen. Inspected
shepr-gui shot output at the four pane corners, each edge and in a
380 by 250 window. Checked the tab, workspace, machine and pane menus,
drag to rename, ordinary click, Escape, outside dismissal, first
letters, edge rename and small workspace close confirmation. The menu
opens in one frame once its shell model arrives. There is no timer.
The invisible cover intercepts the next outside press over window
controls too. Close is last and separated from adjacent actions.

On Xvfb I also tried an agent row with a stand-in process, remapped
Split right to Alt+F9 and Rename workspace to Ctrl+Shift+F10, and
checked the labels. A raw mouse reader received both SGR button events
with passthrough on. Shift-right-click still gave a menu. Zoom in a
single pane showed the reason on hover, skipped selection and ignored
clicks. Filtering Commands to just that item and pressing Enter left
the palette open. Availability uses the displayed snapshot.

On plantasjen the private home lacked both Braille and CJK coverage.
The cell painter now draws the eight Braille positions directly. I
checked the spinner and Claude triangles there. The CJK sample still
requires an installed font and rendered correctly on bygg. Did not
test a live Claude or Codex session, an actual remote login, a server
restart or an owner desktop. No changes to the TUI menu.

Ran scripts/window.py on the isolated menu build. Checked the opening
click, Down selection and the lower right of the small window. Then
merged restore choice state and accessible control names from master.

## Integration

Terminal rendering landed as be26fc3b after a green shared check.
The isolated menu revision under `target/CONTEXT-MENUS/head` is based
on 451c76f0. It contains the shell window projection, GUI main, tabs,
sidebar and menus. The private index keeps open accessibility and
key binding edits out of the menu commit. The server swaps only within one
workspace, so the window filters out cross-workspace swaps while
retaining the indices used by the shell.

Drawing in the pane clipped the popup. Capture the pointer in the
frame and draw above its controls. Suppress tab and sidebar tooltips
while open because they covered the entries. The first private build
after a tar refresh reused stale dependencies due to file timestamps.
The shared checks previously failed in input, config, voice and other
handoffs before passing. No changes to those files for the failures.

## Left

The remapping test used a combined private build with the pending window
keys work. The new local and indexed Commands were absent at 451c76f0.
When merging those actions, skip Copy without selection, Paste without
text, unavailable account limits, navigation without a matching target
and out-of-range workspace or agent indices. In the combined prototype,
I sampled clipboard text availability on palette open and exposed
selection presence from the client window projection. The row action
identified the relevant check. Those changes need the new action types.
