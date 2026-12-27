# Window trials on plantasjen

Each trial is a set of dev programs with its own settings, models and saved
state in `.reports/gui-trial-N` of the shepr checkout on plantasjen. It never
touches the installed shepr. The newest folder is the one to use:

```sh
sh ~/Programs/shepr/.reports/gui-trial-N/trial.sh          # open the window
sh ~/Programs/shepr/.reports/gui-trial-N/trial.sh tui      # the same panes in the TUI
sh ~/Programs/shepr/.reports/gui-trial-N/trial.sh status
sh ~/Programs/shepr/.reports/gui-trial-N/trial.sh stop     # ends the trial's panes
```

Closing the window leaves its panes running until stop.

## Worth trying

1. Hold Alt over an agent pane and speak. Release sends to an idle or working
   Claude or Codex with an empty prompt. With a draft, a question or a plain
   shell the text is only pasted. Alt+Shift speaks to Master from anywhere.
   Double tap for hands-free, Escape cancels.
2. Ctrl+Shift+M for Master, Ctrl+Shift+P for Commands with every shortcut.
   The line under the message box shows the model, how full the context is
   and Show folder.
3. Leave Master for the time in `master_session_ttl_minutes` (55 by default),
   then write. It asks to continue or start a new session.
4. In a long talk: the lines at the left edge, Ctrl+Up and Ctrl+Down,
   Ctrl+Home and Ctrl+End, and the scroll bar.
5. Drag the window by any empty part of the title bar. Double-click the empty
   part of the tab row for a new workspace. Right-click a pane, a tab and a
   workspace.
6. Agent panes ask Resume or Close pane after a server restart. A dev server
   installs no hooks and knows no session ids, so in a trial these offer
   New shell instead.

## Install for real

Once each checkout has the tested changes, run `brokkr install` in a fresh
shell on each host, from the same revision. On plantasjen run
`python3 reference/voice/install.py` for the normal config. First look for
removed settings in server.toml on every host (`resume_agents_on_restore` and
`agent_resume_spacing_ms`): shepr refuses to start with unknown keys. Restart
each server when its panes can end. To go back, close the window and run
`shepr`, or reinstall the previous revision.
