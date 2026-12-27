# Window keys

The TUI keeps `[keys]`. The window gets `[window_keys]`. Both are read
once and validated together. A typo fails launch. Use an array for
alternatives or an empty string to remove a binding. Type Ctrl+Shift+P to
search Commands by name or shortcut. The key to restore the embedded
layout works outside Lua even if the sidebar and tabs are hidden.

## Defaults

| Action | Key |
|---|---|
| `prefix` | unbound |
| `help` | unbound |
| `detach` | unbound |
| `workspace_picker` | unbound |
| `goto` | unbound |
| `new_workspace` | `ctrl+shift+t` |
| `rename_workspace` | unbound |
| `close_workspace` | `ctrl+shift+w` |
| `previous_workspace` | `ctrl+shift+tab` |
| `next_workspace` | `ctrl+tab` |
| `previous_agent` | unbound |
| `next_agent` | unbound |
| `split_vertical` | `ctrl+shift+d` |
| `split_horizontal` | `ctrl+shift+o` |
| `close_pane` | `ctrl+shift+x` |
| `rename_pane` | unbound |
| `clear_pane` | unbound |
| `copy_mode` | `ctrl+shift+f` |
| `zoom` | `ctrl+shift+z` |
| `resize_mode` | `ctrl+shift+r` |
| `resize_pane_left` | unbound |
| `resize_pane_down` | unbound |
| `resize_pane_up` | unbound |
| `resize_pane_right` | unbound |
| `equalize_panes` | unbound |
| `toggle_sidebar` | `ctrl+shift+b` |
| `focus_pane_left` | `ctrl+alt+h` |
| `focus_pane_down` | `ctrl+alt+j` |
| `focus_pane_up` | `ctrl+alt+k` |
| `focus_pane_right` | `ctrl+alt+l` |
| `swap_pane_left` | `ctrl+alt+shift+h` |
| `swap_pane_down` | `ctrl+alt+shift+j` |
| `swap_pane_up` | `ctrl+alt+shift+k` |
| `swap_pane_right` | `ctrl+alt+shift+l` |
| `cycle_pane_next` | unbound |
| `cycle_pane_previous` | unbound |
| `last_pane` | unbound |
| `switch_workspace` | `ctrl+alt+1..9` |
| `focus_agent` | unbound |
| `navigate_back` | `esc` |
| `navigate_up` | `up` |
| `navigate_down` | `down` |
| `navigate_open` | `enter` |
| `commands` | `ctrl+shift+p` |
| `master` | `ctrl+shift+m` |
| `picture` | `ctrl+shift+s` |
| `limits` | `ctrl+shift+y` |
| `reset_layout` | `ctrl+shift+l` |
| `copy` | `ctrl+shift+c` |
| `paste` | `ctrl+shift+v` |
| `speech` | `alt` |
| `speech_master` | `alt+shift` |
| `toggle_speech` | unbound |
| `toggle_speech_master` | unbound |
| `language` | `ctrl+shift+g` |
| `microphone` | `ctrl+shift+i` |
| `next_machine` | `ctrl+shift+n` |
| `attention` | `ctrl+shift+a` |

## Choices

The desktop set follows the terminal convention for copy and paste,
the editor palette and tab cycle, and the tab, zoom, sidebar and close
bindings in herdr-app. Sheprd uses Ctrl+Shift+D for a side split.
O pairs it with a stacked split. Avoid Ctrl+Shift+E and U for input
methods. T3 Code's shortcut matching notes the problems with shifted
characters. Tty7's terminal input explains why a shifted number can be a
terminal control. Use Ctrl+Alt with unshifted numbers and H J K L.
Shift adds a swap to the same directions. Plain Alt combinations and
Ctrl+A go to the pane. No function key, arrow, punctuation or Super key
is needed. Modifiers and symbols can still vary on custom layouts.

The window used to queue an ordinary paste for every complete transcript.
Now a separate pane input event asks the owning server to decide at
delivery. Require a live foreground agent, an idle or working state,
an empty Claude or Codex prompt and no freshly detected blocker.
Guard the paste plus Enter against terminal output during that decision.
A changed screen or a prompt hint indistinguishable from a draft can
leave the text waiting for Enter. The voice line predicts the action
from the latest agent listing. The server can still veto sending.
The PTY write has no receipt. No change to drive, ordinary paste or
the TUI's input policy.

Both Linux backends use XKB Mod1 in ModifiersChanged. Norwegian AltGr
uses Level3. Neither backend sends a normal key event for a bare
modifier. Start capture on press, suppress the first 200 ms of feedback,
and count two taps within 350 ms. Cancelled workers can finish late.
Compare control identity before accepting any updates. With virtual
keys, Mutter can clear and restore Mod1 around each edge of the other
key in a chord. Ignore a new Alt press for 35 ms after another key
or button. This can also ignore a real Alt pressed that quickly.
Losing focus clears pending taps and cancels the recording. If the
backend loses a release without any focus or input change, the normal
two-minute recording limit still applies. A timeout cannot submit.

The label on the voice line is a prediction. A pane that did not look
ready on release gets ordinary paste even if it becomes ready while
the last words are decoded. A pane that did look ready still has to
pass the checks on the owning server.

## Verification

- Built a private debug set in a private directory. Used
  shepr-gui shot to inspect Xvfb and private headless Gnome Wayland
  windows. Both used Norwegian keyboard input, a private home and
  a private server. Tested with xdotool and Clutter virtual devices.
  Ctrl+A moved before the typed text. AltGr+2 produced @. Dead
  diaeresis plus e composed correctly. Checked workspace creation,
  tab cycling and numbered selection on X, split, zoom, Commands,
  Master and holding Alt with Shift. Also checked Alt cancellation,
  double tap and tap to finish using paced silence, focus loss and
  switching to a private second window with Alt+Tab.
- On Xvfb replayed the existing npsc-short.wav parliament recording
  through a paced ALSA FIFO to private Python stand-ins. Checked the
  received line and the pictures after release. Empty idle Claude and
  Codex prompts and a working Codex prompt received Enter. Both agents
  with drafts, a Codex permission request and an ordinary program got
  text without Enter. The stand-ins do not run model clients.
- The tests do not establish recognition quality or cover a physical
  keyboard, the owner's microphone, every agent version, every desktop
  shortcut, every custom Lua layout or a real SSH session. No generated
  speech or live agent prompt. No change to the staged trials.

## Landing status and continuation

Server side committed as ea872092 on master. It passed brokkr check
(4267 passed, 10 ignored). This handoff accompanies the keyboard, config, voice and
documentation commit based on db09a91d. The private landing directory
is `target/WINDOW-KEYS`. These scratch paths are removed after landing. Earlier, `.reports/gui/WINDOW-KEYS` held:

- current.patch, the tracked window changes before the last interruption,
  window and config path lists. The new files are in the shared tree:
  shepr-config/src/keybinds/window.rs, shepr-gui/src/input/commands.rs,
  input/gesture.rs and voice/hold.rs, all under crates.
- target/source and bin, an older prototype built before the new floating
  voice panel, release veto and Mod1 chatter fix. Do not copy it over HEAD.
  It had experimental Commands support, described below.
- x.py, speech.py and mock.py for Xvfb, way.py with preview_gui.py,
  preview_gui.js and feed.py for private Gnome. These use bin with four
  portable debug siblings and the local .reports/voice models. The old
  layout binary has no version flag and fails scripts/window.py validation.
  Use a current build for that test. The screenshot observations above
  are from the prototype. Shared checks after it were delayed by unrelated
  edits, including a version mismatch while files changed. One template
  example looked like an assignment to the defaults test. Fixed that
  and compared the resolved window defaults as well.

## Commands

The context menu agent landed 84d2fdc1 during the private build.
Merged the popup, disabled states and the later New session row. Commands uses the configured
opener and lists shell, local and numbered actions, including picture.
Mode-specific navigation keys are reference rows. Disabled entries
keep their explanations. The key handling and command dispatch pass
the GPUI window through for picture readback.

The window layout agent committed 639148c4, leaving the key labels and r.hidden filter
in voice/bar.rs for this item. Their new panel has no clickable finish
button. It needs the configurable toggle and Commands as fallbacks. Other
agents edited AGENTS.md and menus for the private window driver. Include
only the scope hunk in AGENTS.md. The server code has no JSON API path.
The server decides at delivery after local final decoding. There is no
atomic guarantee against a child changing state after queue admission.

The first private suite exceeded the Unix socket path budget. Use
SHEPR_TEST_SCRATCH_DIR pointing at a short absolute project path such
as target/wk-t. Rebased the private sources onto 8553dd1a and retained
the restored pane choice guard before starting the microphone.

The final window driver run on Xvfb showed both custom openers in
Commands and the configured prefix for picture. Searching for picture
and pressing Enter saved a PNG. Checked the floating waveform, Master
target, hands-free mode and the idle and blocked transcript cases again.
The native build on bygg faults on plantasjen. Use the portable flags
from preview_gui.py for that host. After focus loss, Xvfb sometimes
missed the next Alt press, with no recording or send. Escape or a new
chord and a fresh press are safer than guessing a missing release.

Final private check on db09a91d passed with 4255 tests and 10 ignored.
Inspected scripts/window.py pictures on this build. Repeated the private
Wayland trial with the portable build. Hold and hands-free appeared,
Alt+Tab cancelled, and AltGr, the rapid Alt+B chord and the button
chord left no recording visible. No pending menu integration.
