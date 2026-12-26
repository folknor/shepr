# Third window trial on plantasjen

## Try the staged dev build

The stage in the plantasjen shepr checkout is from `2ae74210`, build
`b088d725fd5bc6fd`. From any pane, run the desired command in that folder.
The wrapper always uses the desktop runtime directory for desktop services.

```sh
cd ~/Programs/shepr/.reports/gui-trial-3
sh trial.sh start
sh trial.sh status
sh trial.sh tui
sh trial.sh stop
```

Use stop when finished with trial panes. Window handling, Master and
dictation have worked for the owner. No dictation failure appeared in
the log. The cause of the earlier ALSA errors remains unknown.

## Things to try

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
   Ctrl+Shift+L resets.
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
   Open pane and take over. Run `sh trial.sh tui` in the trial folder to
   visit that pane. Ctrl+A then q detaches.

Close the window and run `sh trial.sh stop` to end trial panes. Dev restores shells without agent resume.
No remote machines are configured here. Recognition and intent need your
judgment. History is plaintext and closing loses drafts.

## Install for real

Once each checkout has the tested changes, in a fresh shell run
`cd ~/Programs/shepr && brokkr install` on each host from the same revision.
On plantasjen run `python3 reference/voice/install.py` for the normal config.
Set `master_approve_all = true` under `[session]` in server.toml if desired.
Run `shepr-gui` or use the menu. Defer any restart until old panes can end.
Release installs hooks. Remote starts can trigger advisory fleet fetches.
To go back to the TUI, close the window and run `shepr`. To revert a build,
reinstall the previous revision on each host when safe to restart.
