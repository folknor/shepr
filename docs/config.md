# Configuration

shepr reads two TOML files.

| File | Read by | Holds |
|---|---|---|
| `client.toml` | the TUI, GUI, web client and fleet commands | keys, the sidebar, mouse and copy behaviour, prompts, the machines shown, machine hues and TUI styling |
| `server.toml` | `shepr-server` | the pane shell and working directory, session restore, scrollbars and split divider drawing, scrollback |

Every setting is optional. An empty or missing file means that program's
defaults. Each file must resolve to a regular file of at most 1 MiB.
A dangling file symlink fails the launch.

## Where the files live

Both files live in shepr's directory under the XDG config directory:
`$XDG_CONFIG_HOME/shepr/`, which is `~/.config/shepr/` when
`XDG_CONFIG_HOME` is unset or empty. `XDG_CONFIG_HOME` must be an absolute
path; a relative one fails the launch.

Release and dev builds read the same two files. (They keep separate sockets,
saved layouts and server logs, but not separate config.)

## When the files are read

Each file is read and validated once, when its program starts. There is no
reload and no option to point at another file.

- To apply a change to `client.toml`, quit the TUI (`detach`, `prefix+q` by
  default) and run `shepr` again. Restart an open GUI or web service separately.
- To apply a change to `server.toml`, the server has to restart. `shepr stop`
  stops the local server, ending every pane process in it; the next `shepr`
  starts a new server, which restores the saved layout with fresh shells and
  asks about each agent (see `[session]`). For a machine reached over SSH, run
  `shepr stop` on that machine, or `shepr stop --all` to stop every host's
  server at once. Run it outside panes of the same build profile, since
  stopping that server would end the command. A stopped machine stays stopped.
  Choose Connect in the client or run `shepr` on that machine to start its
  server again.

The TUI, GUI and `shepr stop --all` check pane markers before reading
config. Unset or empty `SHEPR_ENV` means outside a pane. In a pane,
`SHEPR_ENV=1` and `SHEPR_BUILD_PROFILE` names the owning build (`release` or
`dev`). A missing profile counts as the same build profile. A different
profile can run and ignores the inherited socket override. Invalid markers
fail the command.

`shepr drive` reads the caller's `client.toml` for machine labels and SSH
targets. Remote drive needs matching builds. Except for `drive project`, it also
needs running servers (see `shepr man drive`).
Other CLI subcommands read neither file, except that `shepr status --all` and `shepr stop --all` read
`client.toml` for its `[[machines]]`. They reach each allowed machine over SSH
without prompting, use whatever build of `shepr` is installed there, and
report a machine that needs a login or does not answer instead of waiting on
it.

## Server OSC diagnostics

Set `SHEPR_DEBUG_OSC_EVIDENCE=1` when starting the server to log pane IDs
and OSC command numbers (0, 2 and 9) at the info level. Capture defaults off. The
server samples at most one sequence every 100 ms across all panes and
skips bodies over 4096 bytes. A busy pane can crowd out other panes.

With capture on, any filter enabling the trace level for `shepr_mux::pane::osc_debug`
also logs up to 512 non-control characters of child text per sample.
Titles and notifications can reveal paths, prompts and other private data.
For deliberate local capture use
`SHEPR_LOG=shepr=info,shepr_mux::pane::osc_debug=trace` with the flag.
Keep those logs private and unset the flag for the next server start.

## Sharing client.toml with the window

Both clients use the machine list, fleet policy, mouse capture and
copy-on-select settings. Use Lua for window sizes, positions and styles
(see `shepr man layout`). The terminal sidebar has its own column widths
and row templates. A bad setting in either key table fails the whole file.

## Window settings

Choose the Settings button at the foot of the sidebar, search Commands for
Open settings or press Ctrl+Shift+E. Changes take effect immediately. Esc backs
out of a picker or closes Settings. The Master draft stays in place. The panes
move aside for Settings, or stay behind it in a narrow window.

Scale resizes everything in the window, from 50 to 200 percent in steps of
10. It multiplies the desktop's own scale, and the sizes below still apply on
top. The open window keeps its size, and the next one opens at the scale. It
is remembered on this host.

Titles (16 px) sets the scale for headings, Interface (14 px) for interface
text including chat and Terminal (15 px) for pane cells. The ranges in
logical pixels are 11 to 26, 10 to 22 and 9 to 36 respectively. Choose a
family to open the list at the current choice. Type to filter. Scroll with
the mouse wheel, or use Up, Down, Page Up and Page Down. Press Enter or
click a row to choose. Names use Interface and each sample uses its own face.
Terminal offers only fixed-width families and starts with the bundled JetBrains
Mono. Titles and Interface start with the first installed of Adwaita Sans, Inter,
Cantarell and Noto Sans, or else the same bundled face. An arrow appears beside
a row that differs from its defaults, and restores both family and size.
Use Up and Down to select Scale or a role, Left and Right to resize and 0 to
reset it. Lua may set chrome sizes explicitly. See `shepr man layout`.

Below the fonts, Vector text switches the whole window from sprites to
unhinted, grayscale vector outlines. It starts off. GPUI still uses sprites
for emoji and glyphs without usable outlines, and for all text where the
graphics adapter cannot draw outlines. It does not report which, so the
meters say Vector requested. Commands has Toggle vector text as well.

Under Debug, Performance meters toggles the top right overlay. It starts
off. Use Ctrl+Shift+K or Toggle performance meters in Commands. Both
switches are remembered. For a text report choose Copy performance figures
after the first sample. With meters on, `shepr-gui meters` prints the latest
sample once. Add `--window PID` to select one of several windows.

- FPS counts GPUI draws, including the overlay. Draw covers CPU work to
  build the scene. Submit measures the platform submission call. Each
  shows the last time and the worst over five seconds, in milliseconds.
  Neither measures GPU completion or monitor refresh.
- CPU uses 100% per core. RSS is resident memory. Server always means the
  local server. The layout helper exits after each evaluation.
- GPU and VRAM each identify the window or the whole card. Nvidia uses
  the installed NVML library when the adapter name matches exactly one
  card. DRM requires a single PCI device across the window process's
  DRM descriptors with client IDs. It reports the busiest
  engine class and resident video memory when exposed by the driver.
  GPUI does not expose the renderer's PCI address, so neither check
  proves which physical device drew the window. A failed DRM scan
  leaves a gap. The next rate spans the gap for matching counters.
  Missing figures show as unavailable or n/a. The overlay reports
  missing NVML symbols and oversized process or sample lists even
  when fallback figures are available.
- While enabled, one background thread samples about once a second.
  GPUI collects timing events and the overlay can add one draw per second
  to an idle window. The figures include this work. The overlay moves
  to the left beside Settings, and yields to voice feedback and short
  Master windows.

Microphone and dictation language are under Speech and phrases and use the
same choices as the dictation shortcuts. System default and Norwegian are the initial values.

These choices live in the GUI directory under the host's client state
directory (`$XDG_STATE_HOME/shepr-client/gui`, normally
`~/.local/state/shepr-client/gui`, or `shepr-dev-client/gui` in development).
Each window reads them on launch and saves only the changed value.
Saves run in order in the background. Normal exit waits a few seconds for
pending saves. If the disk does not answer by then, the window says so and
exits, and the last changes may be lost.
Each preference must be a regular file of at most 1 MiB. Larger files
are left in place and treated as unreadable.
Open windows keep their own choices. For the same value, the last save
wins for future windows. A missing family stays selected, with JetBrains
Mono used until it is available on launch. Settings reports missing fonts
and unreadable values. An invalid value falls back independently.
If a window cannot parse a preference file, it saves the original beside
it with a suffix such as `.damaged-1`. If reading or copying fails, the
window blocks saves for that file.

### Speech and phrases

Press D in Settings or choose Speech and phrases under Dictation. Use
Up and Down or Tab to move, Enter to choose, Esc to go back. The speech
model list shows installed files and sizes. A new model has to load
before it replaces the current one. The default is NbAiLab small.

Listening defaults to off. Each launch uses the last saved choice, even
after a failed start. If the microphone or models are unavailable the
indicator explains why. Turn off and back on to retry. One window per client state directory
can listen at a time. Select a word or add a phrase, then turn on Listen
all the time. With no word selected only phrases are active. Click the
microphone indicator to stop immediately and discard the current recording.
This also saves Off for the next launch. Hold to talk still works on
the same stream. Wake words and phrases work in the background without
raising the window. Settings pauses them. Close dialogs before dictating
to a pane. A wake word can still target Master during a machine dialog.
Close Settings, menus, the usage card and login or restart prompts before
starting a hold with Alt or Alt+Shift.

Type part of a word in the picker to filter it. Choosing a wake word
reveals Sensitivity and Send speech to. Lowering the threshold
below 0.50 can catch quieter calls and cause more false starts. Raising
it can miss calls. A file's own probability cutoff takes precedence.
Allow about two seconds for warmup. Say the word, pause briefly, then
speak. Silence ends dictation. A call without speech closes quietly.
Choose Master (default) or the focused pane. The window pins that
destination when it hears the word. The same draft, approval and pane
checks as releasing a dictation key apply. Escape cancels.

In Names, Correct names starts on. Edit the trigger words for files,
folders, projects, programs, machines and profiles, or restore the defaults.
Use up to 64 single words in total. Case, hyphens and underscores do not
distinguish triggers. The letters æ, ø and å count as ae, oe and aa.
A saved word that breaks these rules is ignored. Settings names it, and
the next change to Names saves the list without it.
Master keeps spoken profile names for the profile check.
Try names records a private sample between Start trial and Finish trial. It
shows what was heard, what Master would get and each corrected name. Only
speilegg's server sees the words, to look up names. Nothing reaches Master
or a pane, and going back discards the sample.
The owning server supplies vocabulary and checks final words. Master uses
speilegg and panes use their own working directory. The window
waits up to 400 ms for corrections before normal delivery. Ties keep the
spoken wording. So do file and folder names while some of the project's
files cannot be listed. Ctrl+Z in a corrected Master draft restores that wording.

No phrase is preset. The Add stopp button selects While something can be
stopped and Interrupt what is working. This interrupts Master in Master
view or the focused agent in workspace view. A refusal never switches
targets. Only Claude Code and Codex can receive an agent interrupt.
The Escape hint must appear in the Claude status control or the Codex
activity timer. The owning server rechecks the focused
agent and its working state. It refuses the interrupt if the foreground
job leader's process name alone cannot identify that agent.
Queued means delivery is unconfirmed.
An already detached deploy continues independently. Other phrases
start as Cancel this dictation while dictating. Choose the action and when it applies. Busy means
Master or the agent in the focused pane is working. Always also listens
outside dictation. There is no speaker identification. Background speech
can trigger a command or start an ordinary dictation. Use the keys if
that is a risk. Stop and send follows the normal release checks.
If a phrase from a recording is recognized after release, only Cancel
still applies. It cancels that recording even if another has started.
A command can remain in the transcript. The engine does not cut it out.
If the machine is too busy to check part of a dictation for phrases, the
window keeps the words for review instead of sending them.
Try it records a private sample between Start trial and Finish trial.
It shows the recognized wording and match without running any action.
Going back discards it. This checks wording, not automatic segmentation.
No two phrases may match the same words, counting up to four repetitions of
each. A saved phrase that breaks this is ignored. Settings names it, and the
next change to the speech choices saves the list without it.

The listening switch and Names use `listening` and `names.json`. Other
speech choices and phrases live together in `speech.json` beside the
microphone choice. The microphone and language keep their separate files.
From the checkout run `python3 reference/voice/install.py` for the
default models. Request extras explicitly, for example
`python3 reference/voice/install.py medium mel embedding wake`.
The shared networks are mel and embedding. The supplied word is Hey Jarvis.
The installer checks existing files and asks before downloading.

## [window_keys]

Only the window uses these shortcuts. Ctrl+A reaches the pane by default.
Choose Commands or press Ctrl+Shift+P to search the list by action or key.
The keybinding help lists only bound window shortcuts, including speech
gestures. Press / there to filter by command or shortcut.
Go to searches machines, workspaces and panes. Toggle sidebar hides the
machine, workspace, agent, Master and usage widgets together.

| Setting | Default | Action |
|---|---|---|
| `prefix` | Unbound | Start a two-key shortcut |
| `help`, `detach` | Unbound | Show keybinding help or detach |
| `workspace_picker`, `goto` | Unbound | Navigate workspaces or open Go to |
| `rename_workspace`, `rename_pane` | Unbound | Rename workspace or pane |
| `previous_agent`, `next_agent`, `focus_agent` | Unbound | Focus previous, next or numbered agent |
| `clear_pane`, `equalize_panes` | Unbound | Clear pane or equalize pane sizes |
| `resize_pane_left`, `resize_pane_down`, `resize_pane_up`, `resize_pane_right` | Unbound | Resize in one direction |
| `cycle_pane_next`, `cycle_pane_previous`, `last_pane` | Unbound | Focus next, previous or last focused pane |
| `navigate_back`, `navigate_up`, `navigate_down`, `navigate_open` | Esc, Up, Down, Enter | Navigate mode only |
| `commands` | Ctrl+Shift+P | Show Commands and shortcuts |
| `settings` | Ctrl+Shift+E | Open window settings |
| `master` | Ctrl+Shift+M | Show or hide Master |
| `master_previous`, `master_next` | Ctrl+Up, Ctrl+Down | Previous or next question in Master |
| `master_start`, `master_end` | Ctrl+Home, Ctrl+End | First or latest message in Master |
| `new_workspace`, `close_workspace` | Ctrl+Shift+T, Ctrl+Shift+W | Create or close a workspace |
| `next_workspace`, `previous_workspace` | Ctrl+Tab, Ctrl+Shift+Tab | Change workspace |
| `switch_workspace` | Ctrl+Alt+1..9 | Select workspace by number |
| `next_machine` | Ctrl+Shift+N | Cycle connected machines |
| `interrupt` | Unbound | Interrupt what is working in the current view |
| `interrupt_master` | Unbound | Interrupt the observed Master turn |
| `interrupt_agent` | Unbound | Interrupt the working agent in the focused pane |
| `attention` | Ctrl+Shift+A | Go to the next blocked agent |
| `split_vertical`, `split_horizontal` | Ctrl+Shift+D, Ctrl+Shift+O | Split side by side or stacked |
| `close_pane`, `zoom`, `resize_mode` | Ctrl+Shift+X, Ctrl+Shift+Z, Ctrl+Shift+R | Close, zoom or resize a pane |
| `focus_pane_left`, `focus_pane_down`, `focus_pane_up`, `focus_pane_right` | Ctrl+Alt+H, Ctrl+Alt+J, Ctrl+Alt+K, Ctrl+Alt+L | Move focus |
| `swap_pane_left`, `swap_pane_down`, `swap_pane_up`, `swap_pane_right` | Ctrl+Alt+Shift+H, Ctrl+Alt+Shift+J, Ctrl+Alt+Shift+K, Ctrl+Alt+Shift+L | Swap with a neighbour |
| `copy`, `paste`, `copy_mode` | Ctrl+Shift+C, Ctrl+Shift+V, Ctrl+Shift+F | Copy selection, paste clipboard or enter copy mode |
| `toggle_sidebar` | Ctrl+Shift+B | Show or hide sidebar |
| `picture` | Ctrl+Shift+S | Save a window picture |
| `builds` | Ctrl+Shift+J | Show or hide the build queue |
| `meters` | Ctrl+Shift+K | Toggle performance meters |
| `copy_meters` | Unbound | Copy performance figures |
| `vector_text` | Unbound | Toggle vector text |
| `limits` | Ctrl+Shift+Y | Show account limits |
| `reset_layout` | Ctrl+Shift+L | Restore the embedded layout |
| `speech`, `speech_master` | Alt, Alt+Shift | Speak here or to Master |
| `toggle_speech`, `toggle_speech_master` | Unbound | Start or finish hands-free dictation here or in Master |
| `language`, `microphone` | Ctrl+Shift+G, Ctrl+Shift+I | Switch language or choose input |

Each table is independent. The
syntax, indexed ranges and conflict checks below apply to both. The window
starts with no prefix. Set one before using `prefix+`. Use a modified
key or a special key for it. For example,

```toml
[window_keys]
prefix = "ctrl+a"
zoom = ["prefix+z", "ctrl+shift+z"]
swap_pane_left = ""
speech = "f8"
```

Only the two hold actions accept `alt` and `alt+shift` alone. Hold Alt
to speak, or double tap to start and tap once to finish. Escape cancels.
Read `shepr man drive` before speaking. A release can submit a prompt.
Login dialogs own input. Escape there refuses the login and also stops any
dictation still on its way. A desktop shortcut can intercept a key before
it reaches the window.

## Errors fail the launch

Any problem in a file stops its program from starting. There are no
fallbacks and no partially applied files. The reason goes to stderr. A window
started without a terminal, as from the desktop menu, also shows it in a small
window of its own, without starting a session. Problems include:

- TOML syntax errors and values of the wrong type,
- values outside what a setting allows (an unknown palette name, a colour that
  does not parse, a keybinding conflict, a shell that does not exist),
- unknown keys and unknown sections, including misspellings.

The error names the file and the key, for example
`unknown config key ui.mouse_captur`, and never prints a value that failed to
parse. Where it can, shepr reports every
problem in the file at once; a syntax error, or a value that cannot be read
as its type at all, is reported alone.

A setting placed in the other program's file is an unknown key there. For
example, `[terminal]` in `client.toml` fails the TUI's launch, and `[keys]` in
`server.toml` fails the server's. Both files have a `[ui]` table, but each
accepts only its own `[ui]` settings. When the other program would accept the
setting as written, the error says so and names that program's file, as in
`unknown config section [terminal] in .../client.toml; it belongs in
.../server.toml`. A section is sent on only when every key in it belongs to
the other program.

## Which program owns a setting

A setting belongs to whoever draws or interprets it.

The client draws the sidebar, overlays, prompts and copy mode, and it
interprets your keys and mouse. Those settings live in `client.toml` and
apply the same way whichever machine you are looking at. The client also
owns the title of the terminal it runs in (what window managers show in
title, tab and group bars): it sets it to `shepr: <label>`, where the label is
the local server's (`[local] label`, or this host's short hostname), and
keeps it whichever machine you are looking at. On exit it restores the
terminal's previous title where the terminal keeps a title stack, and leaves
`shepr` elsewhere. There is no setting for it.

Each server runs the panes and renders what goes inside the pane area: the
pane contents, borders and scrollbars. Its `server.toml` controls the pane
processes, scrollbars and whether neighbouring panes share one divider or draw
their own adjacent borders. Pane borders are always drawn. Every colour is the
client's, the pane chrome included: a server draws the borders and scrollbars,
and your client colours them, on every machine it shows (see
[Colours](#colours)).

Config never crosses hosts. When the client shows a machine over SSH, that
machine's server uses its own `server.toml`, on that machine, and nothing from
your local files. So a remote machine's panes use the shell, scrollbar and
divider settings from that machine. Nothing is sent from one host's config to
another. (The client does tell each server whether it captures the mouse, from
its own `ui.mouse_capture`.)

# client.toml

## [ui]

| Setting | Type | Default | What it does |
|---|---|---|---|
| `sidebar_width` | integer (columns) | 26 | Width of the expanded sidebar. Must lie between `sidebar_min_width` and `sidebar_max_width`. |
| `sidebar_min_width` | integer (columns) | 18 | Narrowest expanded sidebar. Dragging the sidebar edge below it collapses the sidebar; dragging back past it expands it again. |
| `sidebar_max_width` | integer (columns) | 36 | Widest expanded sidebar. Must not be less than `sidebar_min_width`. |
| `sidebar_start_collapsed` | boolean | `false` | Start with the sidebar collapsed. |
| `mouse_capture` | boolean | `true` | Capture the mouse for shepr's own mouse UI (selection, sidebar, menus). Set `false` to let the terminal handle normal clicks, such as clicking URLs. Programs in panes that ask for the mouse still get it. |
| `copy_on_select` | boolean | `true` | Copy mouse selections as soon as the button is released. With `false` the selection stays until `ctrl+c` copies and clears it. See [Clipboard](clipboard.md). |

The default `sidebar_width` also has to fit the bounds: if you raise
`sidebar_min_width` above 26 or lower `sidebar_max_width` below it, set
`sidebar_width` too.

**Remembered sidebar state.** While `sidebar_width` or
`sidebar_start_collapsed` is absent from the file, a change you make by hand
(dragging the sidebar edge, collapsing it) is remembered by the client and
used at the next launch. Once the key is set in the file, the file wins at
every launch; changes made by hand then last only until you quit. The agent
panel's order (grouped by workspace, or as a priority queue) is toggled by
clicking the sort label in the panel header; the client always remembers it.
The client also remembers where you drag the divider between the two panels.
These choices are shared by TUIs using the same local server socket and state directory.

**Account limits.** The foot of the expanded sidebar lists each verified
account once: the percentage left, and at the right the time until it
resets. A shared account heading counts distinct hosts. Limits marked
inactive appear only in details. With several windows a tag such as `5h` or `week` tells them apart.
Red means 10 percent or less. A question mark means the percentage or the
reset time is unknown. A verified account without current figures shows a
short reason. A figure from a Claude reply also shows its age and can repeat
an account, since a token does not say whose it is. A red row names a login
to fix, such as `Claude bygg: sign in`. A machine with no login file, no agy
or a token that cannot report limits is left out here. The native window's
details and the web client give the reason. In a short sidebar a count such as
`+2` stands for what did not fit.

## Sidebar layouts: [ui.sidebar.agents] and [ui.sidebar.spaces]

The expanded sidebar has two lists: workspaces ("spaces") and agents. You
choose what each entry shows, line by line.

With several machines the first list has one row per machine: the most
urgent state among its agents and its name. A machine with one workspace is
just that row. With more, its workspaces are listed below it, and `spaces.rows`
applies to those. The list takes only the rows it needs, up to the divider
you can drag, and leaves the rest to the agents.

| Setting | Type | Default |
|---|---|---|
| `ui.sidebar.spaces.rows` | rows of space tokens | `[["state_icon", "workspace"], []]` |
| `ui.sidebar.spaces.row_gap` | integer | 0 |
| `ui.sidebar.agents.rows` | rows of agent tokens | `[["state_icon", "cwd", "agent"], ["terminal_title_stripped"]]` |
| `ui.sidebar.agents.row_gap` | integer | 0 |
| `ui.sidebar.agents.rows_by_agent` | table of agent name to rows | empty |

`rows` is an array of lines, and each line is an array of tokens. A token
with nothing to show is left out (an unnamed pane, a workspace outside a Git
checkout). Empty lines disappear. If every line disappears, the entry keeps
one row so you can still select it. An agent shows its state icon and a
workspace keeps a blank row. `row_gap` is the number of blank lines between
entries.

A layout may have at most 16 lines, a line at most 16 tokens, and a styled
token at most 16 rules.

### Tokens

Space tokens:

| Token | Shows |
|---|---|
| `state_icon` | the workspace's state indicator |
| `state_text` | the workspace's state as a word: `working`, `blocked` or `idle` |
| `workspace` | the workspace name |
| `branch` | the Git branch of the workspace's directory |
| `git_status` | commits ahead of and behind upstream; left out when both are zero |

Agent tokens:

| Token | Shows |
|---|---|
| `state_icon` | the agent's state indicator |
| `state_text` | the agent's state as a word: `working`, `blocked` or `idle` |
| `machine` | the name of the machine the agent runs on; shown only when the client shows more than one server. Without this token, the name still ends the first line when another machine has the same hue |
| `workspace` | the name of the agent's workspace |
| `pane` | the pane's name, if it has been given one |
| `cwd` | the last folder of the foreground directory or pane directory (`~` for home itself) |
| `agent` | the agent's name, such as `claude` or `codex` |
| `terminal_title` | the title the program in the pane set |
| `terminal_title_stripped` | the same title with spinner frames removed |

An unknown token name fails the launch.

### Per-agent layouts

`rows_by_agent` replaces `rows` for a particular agent. Keys are canonical
agent names, written exactly as shepr names the agent (lowercase, such as
`claude`, `codex`, `pi`, `gemini` or `opencode`). Aliases and other spellings
are refused.

```toml
[ui.sidebar.agents]
rows = [["state_icon", "machine", "workspace"], ["agent"]]

[ui.sidebar.agents.rows_by_agent]
claude = [["state_icon", "machine", "workspace"], ["terminal_title_stripped"], ["agent"]]
```

### Token styles

Any token can be written as an inline table instead of a string, to style
that one occurrence:

```toml
{ token = "workspace", fg = "#89b4fa", bold = true, dim = false }
```

- `fg` is a foreground colour, strictly `#rgb` or `#rrggbb`. Colour names and
  `rgb(...)` are not accepted here.
- `bold` and `dim` turn those attributes on or off. `false` removes the
  attribute even where the sidebar would add it.
- A field you leave out keeps the look the sidebar would otherwise give the
  token, including a machine's palette colours.

### Rules

A styled text token can carry `rules`, which restyle or hide it depending on
its value. Rules work on every token except `state_icon` and `git_status`.

Each rule has exactly one condition:

| Condition | Matches when the value |
|---|---|
| `equals = "text"` | is exactly the text |
| `contains = "text"` | contains the text |
| `starts_with = "text"` | starts with the text |
| `gt = number` | is a number greater than this one |
| `lt = number` | is a number less than this one |

and any of:

| Field | Effect |
|---|---|
| `ignore_case = true` | compare text ignoring ASCII case (text conditions only) |
| `fg`, `bold`, `dim` | the style to use when the rule matches, as for a token |
| `hide = true` | leave the token out when the rule matches |

The rules are tried in order and the first match wins: its `fg`, `bold` and
`dim` override the token's own, and anything it leaves out comes from the
token. When no rule matches, the token keeps its own style. A numeric
condition matches only a value that is wholly a finite number (`90`, not
`90%`).

```toml
[ui.sidebar.agents]
rows = [
  ["state_icon", { token = "machine", bold = true, rules = [{ equals = "build", fg = "#a6e3a1" }] }, "workspace"],
  [{ token = "agent", rules = [{ starts_with = "cl", ignore_case = true, fg = "#fab387" }] }, { token = "pane", rules = [{ equals = "scratch", hide = true }] }],
]

[ui.sidebar.spaces]
row_gap = 1
rows = [["state_icon", "workspace"], [{ token = "branch", dim = true, rules = [{ equals = "main", hide = true }] }, "git_status"]]
```

Inline tables must stay on one line in TOML; the outer arrays may span lines.

## [keys]

These bindings belong to the TUI alone.

### Key syntax

A key is written as modifiers and one key joined by `+`, such as `ctrl+b`,
`alt+shift+left` or `f12`. Names are case-insensitive.

- Modifiers: `ctrl` (or `control`), `alt` (or `option`; `meta` is also alt),
  `shift`, `super` (or `cmd`, `command`), and `hyper` (only in `[keys]`).
- Named keys: `enter` (or `return`), `esc` (or `escape`), `tab`, `space`,
  `backspace` (or `bs`), `left`, `right`, `up`, `down`, `home`, `end`,
  `pageup` (or `pgup`), `pagedown` (or `pgdn`), `delete` (or `del`), `insert`
  (or `ins`), and `f1` through `f35`.
- Named punctuation: `minus`, `plus`, `comma`, `period`, `slash`,
  `backslash`, `quote`, `double_quote`, `semicolon`, `colon`, `percent`,
  `ampersand`, `backtick`.
- Any other single character stands for itself, including non-ASCII ones. An
  uppercase ASCII letter means shift with that letter: `prefix+N` is
  `prefix+shift+n`.

The most dependable direct shortcuts are ctrl with a letter, function keys,
and explicit modified chords. Whether `alt`, `super` and modified punctuation
reach shepr can depend on your terminal and on tmux.

### The prefix

`prefix` (default `ctrl+a`) is the key that enters prefix mode. A binding
written `prefix+<key>` fires when you press the prefix and then the key. A
binding without `prefix+` is a direct shortcut that fires in normal use.

Pressing the prefix twice sends the prefix key itself to the pane, so
`prefix+<the prefix>` cannot be bound.

### Binding values

- A string binds one key: `zoom = "prefix+z"`.
- An array binds several: `zoom = ["prefix+z", "f11"]`.
- `""` leaves the action unbound.

Validation refuses:

- the same key for two actions;
- a direct shortcut on a plain character key (no modifier, or only shift),
  since it would swallow typing; write it as `prefix+<key>` instead;
- a binding that collides with a default you have not changed. If you bind
  `prefix+t` and a default already uses it, or set a prefix that a default
  uses, the error names the default's setting: set that one too, to another
  key or to `""`. For example `prefix = "esc"` needs `navigate_back` set,
  because `esc` is its default, and `prefix = "-"` needs `split_horizontal`
  set, because its default `prefix+minus` would then be the prefix twice.

### Actions

| Setting | Default | Action |
|---|---|---|
| `prefix` | `ctrl+a` | enter prefix mode |
| `help` | `prefix+?` | open keybinding help |
| `master` | `prefix+m` | open Master on speilegg |
| `detach` | `prefix+q` | detach this client from its server |
| `workspace_picker` | `prefix+w` | enter navigate mode |
| `goto` | `prefix+g` | open the session navigator |
| `new_workspace` | `prefix+shift+n` | create a workspace |
| `rename_workspace` | `prefix+shift+w` | rename the selected workspace |
| `close_workspace` | `prefix+shift+d` | close the selected workspace |
| `previous_workspace` | `prefix+p` | select the previous workspace |
| `next_workspace` | `prefix+n` | select the next workspace |
| `switch_workspace` | `prefix+1..9` | switch to workspace 1 to 9 (indexed, see below) |
| `previous_agent` | unbound | focus the previous agent in the sidebar |
| `next_agent` | unbound | focus the next agent in the sidebar |
| `focus_agent` | unbound | focus sidebar agent 1 to 9 (indexed, see below) |
| `split_vertical` | `prefix+v` | split the focused pane side by side |
| `split_horizontal` | `prefix+minus` | split the focused pane into stacked panes |
| `close_pane` | `prefix+x` | close the focused pane |
| `rename_pane` | `prefix+shift+p` | rename the focused pane |
| `clear_pane` | unbound | clear the focused pane |
| `copy_mode` | `prefix+[` | enter keyboard copy mode |
| `zoom` | `prefix+z` | toggle zoom of the focused pane |
| `resize_mode` | `prefix+r` | enter pane resize mode |
| `resize_pane_left`, `resize_pane_down`, `resize_pane_up`, `resize_pane_right` | unbound | resize the focused pane without entering resize mode, for example `ctrl+shift+alt+left` |
| `equalize_panes` | unbound | give every pane of the workspace an equal share of the space, once per press (never automatically); a line of more than ten panes cannot be exactly equal, as split ratios stay between 0.1 and 0.9 |
| `toggle_sidebar` | `prefix+b` | collapse or expand the sidebar |
| `focus_pane_left`, `focus_pane_down`, `focus_pane_up`, `focus_pane_right` | `prefix+h`, `prefix+j`, `prefix+k`, `prefix+l` | focus the neighbouring pane |
| `swap_pane_left`, `swap_pane_down`, `swap_pane_up`, `swap_pane_right` | `prefix+shift+h`, `prefix+shift+j`, `prefix+shift+k`, `prefix+shift+l` | swap the focused pane with its neighbour |
| `cycle_pane_next` | `prefix+tab` | cycle to the next pane |
| `cycle_pane_previous` | `prefix+shift+tab` | cycle to the previous pane |
| `last_pane` | unbound | go back to the last focused pane, across workspaces |

### Indexed bindings

`switch_workspace` and `focus_agent` take digit keys, `1` for the first
entry through `9` for the ninth. Write a whole range as `1..9` with the
modifiers to use, such as `"prefix+1..9"` or `"prefix+alt+1..9"`, or list
single keys: `["prefix+1", "prefix+2"]`. Every key must be a digit from 1 to
9, and the range form is accepted only for these two actions.

### Navigate mode

`workspace_picker` opens navigate mode. While it is open only these keys do
anything; every other key, the prefix included, is ignored. They are plain
keys and must not include `prefix+`.

| Setting | Default | Action |
|---|---|---|
| `navigate_back` | `esc` | leave navigate mode |
| `navigate_up` | `up` | move the selection up through the agents, then the workspaces above them |
| `navigate_down` | `down` | move the selection down the workspaces, then the agents below them; a machine's actionable entry (see the machine table below) is a stop in place of its workspaces |
| `navigate_open` | `enter` | open the selected workspace, focus the selected agent's pane, or choose the selected machine entry |

Navigate keys may reuse keys that actions use, but not each other's keys or
the prefix.

Keys inside copy mode, resize mode, Master and prompts are fixed.
See `shepr man drive` for the Master controls. Esc closes Master.
A direct shortcut for `master` also closes it.

### Example

```toml
[keys]
prefix = "f12"
split_vertical = ["prefix+v", "prefix+|"]
split_horizontal = "prefix+minus"
focus_agent = "prefix+alt+1..9"
next_agent = "ctrl+alt+n"
previous_agent = "ctrl+alt+p"
last_pane = "prefix+space"
clear_pane = "prefix+ctrl+k"
```

## Machines: [local] and [[machines]]

The client shows the local server and, next to it, the servers of every
machine listed as a `[[machines]]` entry. Machines are read once at launch;
there are no commands to add or remove them. shepr has to be installed on
each machine.

### Which hosts may connect

Set `fleet_clients` at the top of the shared file, before any table, to
allow only specific local labels to initiate fleet connections.

```toml
fleet_clients = ["desk", "build"]
```

The comparison uses the resolved local label (normally the short hostname)
and ignores ASCII case. Omit the key to allow every host. An empty list
makes every host local only. On other hosts like `gpu`, both clients,
`status --all`, `stop --all` and `drive` see only the local server. There
are no remote checks, prompts or retries. All entries are still validated,
and the local hue still applies. Allowed clients can still reach `gpu`.
This setting governs shepr clients only. It does not restrict SSH access.

### [[machines]]

| Field | Required | What it is |
|---|---|---|
| `label` | yes | the name shepr shows for the machine |
| `ssh` | yes | how to reach it: an ssh host alias, `user@host`, or an `ssh://` URL |
| `palette` | yes | the machine's hue (see [Host colours](#host-colours)) |

Rules:

- A label must not be blank, contain control characters, or start or end with
  whitespace. Inner spaces and non-ASCII characters are fine.
- Labels must be unique ignoring ASCII case (`Build` and `build` count as
  duplicates).
- An ssh target must not be blank, have surrounding whitespace, start with `-`, contain control
  characters, include a password (`user:password@host`), or be longer than
  1024 bytes. Use `ssh://[user@]host[:port]` for URLs. Paths are unsupported.
  shepr treats any colon before the last `@` after removing `ssh://` as a
  password separator, so it rejects `ssh://host:22/x@y`. It passes the
  destination as one argument to ssh, preserving internal spaces in aliases.
- Any other field in an entry is an unknown key.

shepr runs ssh through a generated config that includes your `~/.ssh/config`
first, so your host aliases, users, keys and jump hosts apply. It adds
keepalive settings (`ServerAliveInterval` and `ServerAliveCountMax`) only as
fallbacks; values you set yourself win. The first authenticated connection to
a machine is reused through a private OpenSSH control socket. Machines that
need you to authenticate are prompted for at startup, one at a time, before
the TUI takes the terminal; host keys are never accepted automatically. A
machine that cannot be reached does not stop the client.

For startup login and local restart prompts, run shepr in the foreground
with stdin and stderr both on its terminal. Otherwise it skips the prompts,
leaves the server running and says how to be asked. To approve a local
restart, type `y` or `yes` and press Enter. An incomplete answer, a line
longer than 64 bytes before Enter or a prompt error leaves the server running.

The window tries without prompting. Choose Log in to open
a dialog. Check an unfamiliar host key independently before accepting.
A changed key requires attention outside shepr. After a refusal, retry
explicitly. Master and drive cannot answer login questions.

The client never starts a server on a machine by itself: it attaches to a
server that is running there, at startup and whenever the connection drops,
and leaves a machine with no server as it is. While a machine is not
connected, its row in the sidebar says why at the right, and none of its
workspaces or agents are listed:

| Entry | Action |
|---|---|
| Connecting... | None |
| Connect | Connect |
| Starting... | None |
| Stopping... | None |
| Restart (other build) | Restart |
| Restarting... | None |
| Offline | None |
| Needs SSH login | Retry |
| Verify host key | Retry |
| Unavailable | None |

Connect starts a missing server and attaches. Until then the client waits over
SSH for a server to appear and attaches when one does. Restart asks first.
Stopping the other build ends every pane process there. The saved layout is
restored with fresh shells and a choice for each agent.

For Needs SSH login, check access with ssh yourself. Repeated refused logins
can get your address banned, so the client waits for you to select the entry
to retry. You can also run `shepr` again to be prompted. For Verify host key,
check the fingerprint with the operator before trusting the key, update
known_hosts externally, then select the entry to retry.

Offline means the machine did not answer. The client keeps trying. Check the
badge before the name for details. For Unavailable, repair the reported cause.
If the connection worker stopped unexpectedly, relaunch the client.

Closing the client cancels pending steps of Connect and Restart. A command
already being sent can still take effect. If you close during Restart after
the stop goes out but before the start, the machine can stay stopped. Choose
Connect when you return to start it.

Choose an entry with a click, or in navigate mode (`prefix+w`) by moving onto
it and pressing Enter. In the expanded sidebar the badge before the name
appears when there is a reason to show, and clicking it opens that. In the
collapsed sidebar, which has no room for words, a glyph on the machine's row
shows its state, and clicking the row acts the same way.

In the terminal, a notice with more text below shows `v more` on its bottom
border. Use the mouse wheel over the card to page through the text. Click
the card to dismiss it. A notice that would cover a name prompt or a
confirmation waits until you have answered. The machine badge reopens the
last diagnostic while the failure persists.

The private control socket has to fit Linux's limit on Unix socket path
length. If `XDG_RUNTIME_DIR` is so long that it leaves no room for shepr's
runtime directory and OpenSSH's own suffix, that machine's setup fails.

### [local]

| Field | Default | What it is |
|---|---|---|
| `label` | this host's short hostname | the name shepr shows for the local server, and in the terminal's title (`shepr: <label>`) |

The short hostname is the part of the hostname before the first dot. A
`label` follows the same rules as a machine label. If the hostname cannot be
read, or is not a valid label, the launch fails until `label` is set.

### One file for every host

An entry whose label is the local server's label, ignoring ASCII case, is
this host's own entry: the client skips it rather than connecting to itself.
That lets one `client.toml` that lists every host be copied unchanged to all
of them. The skipped entry's `palette` is the local server's hue. A host
with no entry of its own gets `blue`.

```toml
# The same client.toml on desk, build and gpu. Each host's short hostname
# matches one label, and that entry is skipped on that host.

[[machines]]
label = "desk"
ssh = "me@desk.lan"
palette = "blue"

[[machines]]
label = "build"
ssh = "dev@build"
palette = "green"

[[machines]]
label = "gpu"
ssh = "ssh://gpu.example.com"
palette = "purple"
```

On `build`, this shows `build` (the local server, in green) with `desk` and
`gpu` next to it. If a host's hostname differs from the label you want, set
`[local] label` on that host, which then means keeping a slightly different
file there.

## Host colours

`palette` takes one of `red`, `orange`, `yellow`, `green`, `cyan`, `blue`,
`purple` or `magenta`, written in lowercase. A missing or unknown value fails
the launch.

The expanded TUI sidebar draws each machine's workspace and agent entries in its
hue. The colours are derived from the background and foreground your terminal
reports, so they fit whatever theme your terminal uses:

- the entry gets a tinted background, stronger on the focused entry;
- the first line is drawn in a main text colour and later lines in a dimmer
  one, each kept readable against the tint;
- an accent colour marks the machine name in its own row and in agent entries,
  and every host's accent is equally bright.

Where your terminal reports its own colour of that name, its hue is used.
If the terminal reports no background, there is no tint: the accent is the
terminal's own ANSI colour and later lines are drawn dim. The local server's
entries lose the colour while it reconnects. Token styles from
[`[ui.sidebar]`](#token-styles) still win over the palette.

## Colours

The window reports its own dark terminal palette. The selected machine
supplies the focused border colour and default native accent. Lua can
override native chrome colours (see `shepr man layout`).

The TUI derives every colour it
draws (the sidebar, overlays, menus, prompts, navigate mode and copy mode,
and the pane borders and scrollbars each server draws, on every machine
shown) from the background, foreground and ANSI colours your terminal
reports, so shepr matches the terminal's own theme and follows it when the
terminal switches between light and dark:

- surfaces (panels, the active and selected rows, separators) sit a little
  off the terminal's background, toward its foreground;
- text and muted text keep a readable contrast against every surface;
- the accent (highlights, navigation) is the local server's hue, and the
  agent state colours (green for Idle, yellow for Working, red for Blocked)
  and branch names share its brightness. Where your terminal reports its own
  colour of a hue, that hue is used;
- the focused pane's border is in the shown machine's own accent, the colour
  its sidebar entries carry, so the border tells you which machine you are
  looking at.

Until the terminal reports a background, and on a terminal that never does,
shepr draws with the terminal's own default and ANSI colours.

# server.toml

## Claude login

Master uses Claude Code on speilegg. Drive starts and restored
Claude panes use the server on the target host. Each looks for `claude`
on the absolute entries of PATH, then in `~/.local/bin`. A command you type
yourself in a shell still uses that shell's setup.

The server checks its own launcher at startup. If it is missing, cannot
execute or has a non-UTF-8 path or control characters in its path, Drive
and restore refuse to start Claude. Restore keeps the pane waiting and
reports the manual resume command. Restart the server after fixing the
install. The launcher also refuses an invalid HOME, such as a relative
path, and an invalid `CLAUDE_CONFIG_DIR`. It expands a leading `~` or
`~/` against HOME before handing the directory to Claude. Unset
`CLAUDE_CONFIG_DIR` to use `~/.claude`. An empty value stops the launch.

If you already use hrafnar's global `claude_token_command`, there is nothing
to add to either shepr file. On each host shepr reads
`$XDG_CONFIG_HOME/hrafnar/config.toml` (normally
`~/.config/hrafnar/config.toml`). The key in `[_hosts.HOST]` overrides
`[_defaults]`. HOST is the short hostname, compared without case. An empty
string in the host table disables the command. Project files never count.
The hrafnar executable is optional. A missing, unreadable or syntactically
broken global file supplies no login override. A malformed helper setting
in a readable table still fails validation.

An inherited `CLAUDE_CODE_OAUTH_TOKEN` or `ANTHROPIC_API_KEY` keeps control.
Otherwise shepr prefers the saved Claude login, including one whose access
token has expired but that Claude can still renew. Only when the login is
missing or can no longer be renewed does it run the configured helper before
launching Claude. Without a helper Claude handles its own login. A refusal
after launch never triggers a second send.

Use a noninteractive command that works from the application menu. It runs
under `/bin/sh -c` in HOME with closed input and four seconds to finish.
Use absolute paths for tools outside the desktop PATH. Keep the secret out
of TOML. The command must print just one OAuth token. Only the launched
Claude gets the result in its environment. A failed command stops that
launch. Check the global file and helper on the named host.

The limits meter checks the same source on credential reads while attached.
For a saved login with profile access it asks Anthropic for usage and backs
off on a temporary rate limit. Verified accounts appear once across hosts.

With an inherited OAuth token or the hrafnar helper, this login does not
report limits by itself. The meter skips the profile and usage requests.
A release server adds a silent Claude status line command alongside
the hooks if the user settings have no `statusLine`. It leaves an existing
entry alone. A different status line, a missing Python 3 or timeout command,
or uncertain login evidence can leave you without figures. The command
reports only numeric five-hour and weekly limits from normal replies in
a Claude pane to that pane's server. Master replies also supply figures
on speilegg. No extra prompt is sent.

The pane must run Claude with the same external token and configuration
directory as the local meter. Start a fresh Claude after changing login.
A change to the saved login file since launch stops reports from the old
pane, even if another process made the change.
Until a matching reply supplies figures, check the account details.
"token command failed" means the helper failed.

Each reported window shows how long ago shepr saw it. Windows in one
report appear together. A later reply may update just one window. For
the same reset, shepr keeps the highest reported usage. A pane figure ages from the first observation of that
level. A Master reply confirming it renews the age. Redrawing the status
line does not. A credit may take until reset to show. Other windows
keep their own ages until reset. Each server keeps figures for up to
eight tokens. If a ninth needs space, both windows of the least recently
updated token go together.

An absent window is unknown. Restarting the server clears reply figures. A token
has no verified account identity, so each host has its own entry and
a different token cannot inherit the previous token's figures.

## [terminal]

| Setting | Type | Default | What it does |
|---|---|---|---|
| `default_shell` | string | `$SHELL`, or `/bin/sh` | The shell new interactive panes run. |
| `login_shell` | boolean | `false` | Start pane shells as login shells. |
| `new_cwd` | string | `"follow"` | Where new panes and workspaces start. |

**`default_shell`** is a path or a bare name looked up on `PATH`. It must
resolve to an executable that is a POSIX shell by its file name: `sh`, `bash`,
`dash`, `zsh`, `ksh` or `mksh`. Agent resume types the agent's command into the
pane's shell quoted for POSIX shells, so fish, csh, tcsh, elvish, xonsh and nu
are refused (you can still start them inside a pane). A value with leading or
trailing whitespace is refused.

When it is unset, the server uses `SHELL` from its environment, held to the
same rules: a `SHELL` that does not exist, is not executable or is not a
POSIX shell fails the launch rather than falling back. Only an unset or
empty `SHELL` means `/bin/sh`.

**`new_cwd`** takes:

- `"follow"`: the directory of the pane or workspace the new one is made
  from;
- `"home"`: your home directory;
- `"current"`: the directory shepr was launched from;
- any other string: a fixed path, such as `"~/Projects"`. `~` expands to your
  home directory, and a relative path is taken from the directory shepr was
  launched from.

The directory is resolved when the server starts and must exist then. An
empty string is an error; write `"follow"` for the default.

A new pane or workspace whose directory cannot be entered (a followed
directory that has been removed since, say) still opens: its shell starts in
your home directory, or `/` if that fails too. A new workspace keeps the name
it was given in the prompt. Panes restored from a saved layout are the
exception: they start in their own directory or not at all, and the pane
says why.

## [session]

The server opens Master when its short hostname matches `speilegg`
regardless of ASCII case. Clients route by machine label. Use `speilegg`
as the local label there and as the fleet entry elsewhere. See
`shepr man drive` for connection requirements.

| Setting | Type | Default | What it does |
|---|---|---|---|
| `master_session_ttl_minutes` | integer | 55 | After this many minutes since the last Claude reply, ask whether to continue or start fresh when idle. Zero disables the question. |
| `master_approve_all` | boolean | false | Ask before every master tool request, including observations, layout changes and deploy surveys. A real deploy always asks. A send includes its receipt check. See `shepr man drive`. |
| `master_model` | string | unset | Claude Code model alias or ID for Master, e.g. `"opus"`. Use printable ASCII without spaces or a leading dash. |
| `master_effort` | string | unset | Master effort, one of `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` or `"ultracode"`. |

Restart the server on speilegg to change these Master options. Each omitted value leaves
Claude Code's own settings in effect. Only Master receives these flags.
Support depends on the installed Claude Code and model. The native window shows
the reported model and known effort. Hover over the line for the source.
When Claude omits effort, a window running on speilegg checks the
server environment, Master launch flag and Claude Code user settings.
A remote window shows the requested launch level if set. A policy override or
model fallback may change the effective level. Click the model line to see the fixed working folder, `master`
under the server data directory.

After a restart, plain terminals open fresh shells. Each saved agent pane
shows the agent and its directory. Click **Resume** or press Enter in the
focused pane to open its conversation. **Close pane** (Ctrl+Del) closes the pane
and leaves the conversation on disk. If the session is unknown, Enter
opens a **New shell** instead. No program starts in a waiting pane until you
choose. The choice is shared by all clients and can wait across restarts.
While it waits, the pane refuses prompts and dictation.

If the saved agent and the session source disagree, the pane shows the saved
agent and offers **New shell**. If a damaged session has neither a saved
agent nor a single recognised source, the pane opens a fresh shell automatically.
In both cases the server reports the dropped session and backs up the original
layout before the first save.

Release servers learn session IDs from agent hooks. The server accepts state
and session reports only when it can identify the pane owner as the only
recognised agent on the reporting process's line back to the pane root.
A nested agent cannot select its session this way.
If the server cannot confirm ownership in time, the report is lost unless
the hook retries. Dev servers do not install hooks.

At startup a release server checks for each supported agent's config
directory (the parent of the extension directory for extension loaders).
A leftover directory still counts. The server skips absent directories
until its next launch, leaves current integrations alone and attempts to
repair missing or outdated ones. Installation failures go to the server log.

The installer replaces the hook commands of earlier shepr builds, including
those under an old script name. It leaves every other command in shared
hook lists alone, including a shepr command you have extended. Such a
command still runs alongside the current one. Installation fails and
leaves the agent's config file unchanged if it cannot be parsed, or if the
Kimi or Antigravity hook block or Grok's `hooks/shepr.json` holds a command
that is not shepr's. Move that command out before restarting the server.

Drive uses inline Python for Claude Stop feedback (registered in release,
process-local for dev starts) and Codex completion (process-local in both).
These need /usr/bin/python3 on the agent host.

File-based command hooks in a shared agent config resolve their script under the host's
`HOME`, `XDG_CONFIG_HOME` or agent-specific config directory variable when
the agent runs them. Each host therefore uses its own installed hook file even
when the registration is shared with other machines that have different home
paths. Export overrides on each host where both the server at launch (including
non-interactive SSH startup) and the agent running the hook see the same value.
Use absolute paths. Agent-specific command overrides also accept `~` and `~/...`.
Other relative directories stop the command before it runs the script.
For `CLAUDE_CONFIG_DIR` and `CODEX_HOME`, shepr also refuses surrounding
ASCII whitespace. Empty `CODEX_HOME` uses `~/.codex`. Empty
`CLAUDE_CONFIG_DIR` stops installation and hook execution for Claude.
The usage meter still checks both default directories independently of
any overrides. Only the selected Claude directory can use the server's
inherited token or helper.

## [server]

| Setting | Type | Default | What it does |
|---|---|---|---|
| `headless_cols` | integer | 120 | Width of the virtual terminal used while no client is attached. A drive start uses it too, unless exactly one client is showing this server. |
| `headless_rows` | integer | 40 | Height of the virtual terminal used while no client is attached. |

Attached clients always use their own terminal size. Both values must be
greater than zero and within the terminal grid's per-axis and total cell limits.

## [ui] in server.toml

| Setting | Type | Default | What it does |
|---|---|---|---|
| `pane_scrollbars` | boolean | `true` | Draw interactive scrollbars beside panes. Turn off to reclaim the column and keep it out of selections the terminal makes itself. |
| `pane_gaps` | boolean | `true` | Draw each pane's own border beside its neighbour instead of sharing one divider. |

## [experimental]

| Setting | Type | Default | What it does |
|---|---|---|---|
| `reveal_hidden_cursor_for_cjk_ime` | boolean | `false` | Show the focused pane's cursor position to your terminal even when the program hid its cursor, so an input method (fcitx5, ibus) keeps its candidate window at the input position in programs that paint their own cursor, such as Claude Code, pi or codex. Trade-off: an extra cursor shows in programs that hide the cursor without painting one, such as vim in normal mode. |
| `cjk_ime_agents` | array of agent names | `[]` | Limit `reveal_hidden_cursor_for_cjk_ime` to focused panes running one of these agents. Empty means every focused pane. Agent names and their aliases are accepted in any case (`claude`, `claude-code`); an unknown name fails the launch. |
| `cjk_ime_cursor_shape` | string | `"steady_block"` | The cursor shape shown when `reveal_hidden_cursor_for_cjk_ime` is on: `block`, `steady_block`, `underline`, `steady_underline`, `bar` or `steady_bar`. |

## [advanced]

| Setting | Type | Default | What it does |
|---|---|---|---|
| `scrollback_limit_bytes` | integer | 10000000 | Approximate scrollback budget per pane, in bytes, turned into a line count for the pane's width. `0` turns scrollback off. |

The budget is not a hard cap: any nonzero value keeps at least the minimum
history length, and a pane that is widened keeps the history it already has
rather than dropping it.

## Project discovery

There is no shepr project setting. Each drive target reads its own
hrafnar global file (same location and short host as Claude login),
`~/Programs/cowbell/cowbell.toml` and `~/Programs/deploy/deploy.toml`.
These optional catalogs are independent of shepr configuration validation.
The Claude login helper still has its own validation. See `shepr man drive`.

## Web service

The web client reads client.toml for its fleet. See `shepr man web` for
the separate host-local declaration, model paths and recording controls.
