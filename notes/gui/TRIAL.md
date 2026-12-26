# Second window trial on plantasjen

## Try the staged dev build

In a desktop terminal outside shepr, use the four matching debug binaries
under `.reports/gui-trial-2` (build `fe23b55456dd71eb`). This trial is local only. It leaves the installed programs,
config and server alone. This build includes the Claude login change.
The staged hrafnar config is a link to your usual global config so the
server can use the same token helper. No token is staged. Leave the link
alone when editing trial settings.
Use a fresh desktop shell and keep it open for the TUI and stop commands.
Starting trial.sh from a trial pane can point PipeWire at the trial run
directory. The desktop socket normally lives in /run/user/$(id -u).

```sh
cd ~/Programs/shepr
d=$PWD/.reports/gui-trial-2
unset SHEPR_SOCKET_PATH SHEPR_BUILD_PROFILE
export PIPEWIRE_RUNTIME_DIR=${PIPEWIRE_RUNTIME_DIR:-$XDG_RUNTIME_DIR}
case ${WAYLAND_DISPLAY:-wayland-0} in
  /*) ;;
  *) export WAYLAND_DISPLAY="$XDG_RUNTIME_DIR/${WAYLAND_DISPLAY:-wayland-0}" ;;
esac
export XDG_RUNTIME_DIR=$d/run XDG_CONFIG_HOME=$d/config
export XDG_STATE_HOME=$d/state XDG_DATA_HOME=$d/data
python3 reference/voice/install.py
"$d/bin/shepr-gui" layout check
"$d/bin/shepr-gui" &
```

Drag the title bar, double-click to maximize, right-click for the menu,
and drag a corner to resize. Buttons follow desktop settings. Click
Master, then try Tab, a click in the draft and Ctrl+Shift+M from a pane.
The blue caret should appear even before typing. Check that a Norwegian
dead key composes once. Esc returns to panes. Every action needs approval.

The models are staged. Python 3.11+ checks NbAiLab Whisper and Silero and asks before downloading
missing files (about 178 MB). Use Ctrl+Shift+I or Mic and select MXL AC-44
Mono. Both this input and default have worked in a separate probe. Choose again
in each window. Escape dismisses the panel. Ctrl+Shift+G switches Norsk and English.

1. Type in the shell. Click Master and type "List projects on plantasjen".
   Deny once, ask again and approve. Try "Move the sidebar to the right",
   then "Undo that change". Approve inspection and edit separately.
   Check `"$d/bin/shepr-gui" layout status`. Ctrl+Shift+L resets.
2. Escape back to a shell pane. Hold Ctrl+Shift+Space and speak. Release pastes without Enter.
   Clear with Ctrl+U. Try Ctrl+Shift+D to toggle and Escape to cancel.
3. Hold Ctrl+Alt+Space from a pane to speak to Master. In chat you can
   also hold Ctrl+Shift+Space. **Release sends.** Ctrl+Alt+M toggles.
   Ask to list projects. Compare the voice panel with your message and
   the proposed action. With the card visible, say just "ja" or "nei".
   Type a draft before recording to review instead of sending.
4. Ask Master to start Claude in shepr on plantasjen to summarize README
   without edits. Review every action. Check Details for the exact accepted
   submission, then ask for a follow-up. Never resend on unknown. Use
   Open pane and take over. Run `"$d/bin/shepr"` in the same shell to
   visit that pane. Ctrl+A then q detaches.

Close the window and run `"$d/bin/shepr" stop` to end trial panes. Exit
this shell to return to normal. Dev restores shells without agent resume.
No remote machines are configured here. Recognition and intent need your
judgment. History is plaintext and closing loses drafts.

## Install for real

The plantasjen checkout was behind at handoff. Once it has the tested
changes, in a fresh shell run
`cd ~/Programs/shepr && brokkr install` on each host from the same revision.
On plantasjen run `python3 reference/voice/install.py` for the normal config.
Set `master_approve_all = true` under `[session]` in server.toml if desired.
Run `shepr-gui` or use the menu. Defer any restart until old panes can end.
Release installs hooks. Remote starts can trigger advisory fleet fetches.
To go back to the TUI, close the window and run `shepr`. To revert a build,
reinstall the previous revision on each host when safe to restart.
