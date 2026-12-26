# Wayland window

Use `TRIAL.md`. The four portable debug siblings on plantasjen in
`.reports/gui-trial-2/bin` match build `fe23b55456dd71eb`, including the
Claude login change bc31f090. Checked hashes against the build on bygg,
layout check, server config and both speech model digests. Only the
hrafnar config file is linked into the trial config. No account was used
in the preview. The old trial and the owner's desktop were left alone.

## Findings

- Gnome Shell 51 on plantasjen left the baseline completely undecorated.
  Pressing and dragging the top or bottom corner sent no move or resize
  request. Keep requesting compositor decorations. On client decoration
  fallback, frame.rs reserves a 28 pixel bar outside Lua and a 6 pixel
  handle on each free edge. Dialogs and deferred review share the content
  viewport. Button layout follows the portal. Fullscreen hides the frame.
- The empty draft had no caret and a click in it did nothing. A second
  Master click closed it. A failed initial list could leave no Chat, and
  a missing pane frame also removed the shortcut. Keep a local draft even
  then, with sends gated separately. Use the shaped text layout to place
  and scroll the caret and report its rectangle to the input method.
- With one seat, both shortcut and mouse entry accepted typing even after
  Claude failed. The missing login alone did not reproduce lost input.
  Virtual Clutter devices change capabilities on the existing seat. To
  test a second seat, a private test proxy announced an additional inert
  wl_seat to the preview client after Master opened. The old client
  released both keyboard and pointer immediately. The same announcement
  now leaves both working. This reproduces the symptom, but the owner's
  seat history is unknown. There is still no seat failover.

## Sources and upkeep

- Adapted Sheprd's titlebar.rs press handling and titlebar/decorations.rs
  resize handles, Apache-2.0, attribution in frame.rs and the trial notices.
  Its search input uses explicit focus and EntityInputHandler. Its optional
  gpui-kit dependency is for diagrams. Keep the small editor with per-chat
  drafts and decision binding. Reviewed tty7's client decoration request
  and herdr-app's titlebar. No code taken from those two window modules.
- Kept the official 0.3.0 stack. Only the Linux platform crate is vendored,
  with its license and attribution. Compare it to the registry source on update.
  The two guards follow herdr-app's gpui-pre-linux L1 and L5. Even its
  later pre-release needed both. The public API cannot recover a discarded
  configure size or a released seat. Keep the patch list in Cargo.toml
  current because the build identity hashes that manifest and skips vendor.
- L1 reproduced with Super+Up then Super+Left. Mutter asked for 720 by
  868, the old backend sent the prior floating size. Now the tile fills
  exactly half the monitor. L3 did not reproduce. Norwegian dead diaeresis
  and e yielded only c3 ab at the raw pane with Kitty flags 31, and one
  composed letter in Master. The pane already suppresses marked presses.
  L4 did not reproduce either. First capture at focus was dark, including
  Attaching. No new portal wait or compose patch.

## Repeat

Run `python3 scripts/preview_gui.py --input` on bygg. It prefers a local
gnome-shell when installed. `--plantasjen` selects the private remote run
explicitly. It needs Gnome Shell with the tested Clutter virtual device
API, gsettings, dbus-run-session, Bash, Python, timeout and lavapipe.
An extension in a fresh home drives only that headless shell. Check
`.reports/gui/WAYLAND-WINDOW` on bygg. The script checks geometry and
exit. Inspect commands.png, pane.png, caret.png, draft.png, shortcut.png,
wayland-full.png, menu.png and tiled.png for content. The ordinary no-flag
preview still shows Bash and Nano on Xvfb. Avoid the desktop mode.

Additional private runs checked left and right button placement, minimize,
restore, all eight handles with panes-only Lua, multiline scrolling,
offline editing, selection and both pastes, wheel and finger axis events,
and live monitor scale changes from 100 to 200 to 125 percent. See left.png,
edges.png, multiline.png, offline.png, seat-chat.png, seat-fixed.png,
pasted.png, wheel.png, finger.png, scale2.png and scale4.png. Commands
returned focus on Escape. Both Space hold chords reached the client with
press and release, with models absent. The headless shell logged a Clutter
allocation warning around the menu, which still opened and dismissed.

Still for the owner: physical keyboard and touchpad, personal desktop
shortcut conflicts, actual monitor crossing, live speech and Claude replies.
No claim about full input method candidate handling or a sub-frame flash
before the first capture.
