# First window on plantasjen

## Try the staged dev build

In a desktop terminal outside shepr, use the four matching debug binaries
under `.reports/gui-trial`. This trial is local only. It leaves the installed programs,
config and server alone. Master needs your signed-in Claude Code on PATH.
Use a fresh shell and keep it open for the TUI and stop commands.

```sh
cd ~/Programs/shepr
d=$PWD/.reports/gui-trial
unset SHEPR_SOCKET_PATH SHEPR_BUILD_PROFILE
export PIPEWIRE_RUNTIME_DIR=$XDG_RUNTIME_DIR
export WAYLAND_DISPLAY=$XDG_RUNTIME_DIR/wayland-0
export XDG_RUNTIME_DIR=$d/run XDG_CONFIG_HOME=$d/config
export XDG_STATE_HOME=$d/state XDG_DATA_HOME=$d/data
mkdir -p -m 700 "$d/run" "$d/config/shepr"
printf '[session]\nmaster_approve_all = true\n' > "$d/config/shepr/server.toml"
python3 reference/voice/install.py
"$d/bin/shepr-gui" layout check
"$d/bin/shepr-gui" &
```

The models are staged. Python 3.11+ checks NbAiLab Whisper and Silero and asks before downloading
missing files (about 178 MB). Use Ctrl+Shift+I or Mic and select Starship/Matisse
HD Audio Controller Analog Stereo. Default has failed here. Choose again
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
