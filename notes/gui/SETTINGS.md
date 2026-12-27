# Window settings

Settings sits below the scrolling sidebar list, above the limits.
Commands (Open settings) and the configurable Ctrl+Shift+E also work
in Master or when the layout omits the sidebar.
The right panel previews edits in the running window. Each setting has
its own atomic file beside the dictation choices. Other windows retain
their in-memory snapshot. Last save per value wins on the next launch.

- Title covers the client frame caption, machine and Master names, empty
  chat heading, Markdown headings, approval heading, SSH and menu dialog
  titles, Commands, limits card title and Settings headings.
- Body covers workspace and agent rows, status, tabs, limits data, menus,
  actions, hints, notices, dictation, chat prose, code, tables, draft,
  review text, controls and family names. Only the short sample beside each
  name uses the candidate face. GPUI's uniform list draws visible rows.
  The terminal list checks up to seven families per frame.
- Terminal covers pane cells including borders, and the pane preedit.
  All geometry follows one snapped grid. Resizes use the existing PTY
  settle path. The focused geometry source still determines shared PTY
  dimensions. No server or TUI setting was added.

Layout records which chrome sizes Lua supplied before applying window
defaults. Custom fixed slots can still clip oversized text. Recovery
stays outside Lua. A font change invalidates Master row measurements
and restarts review pagination. The pane grid stays independent of Body.

Design references were t3code's grouped settings and resets, tty7's
shared picker query and retained missing choice, and rex-rune's bounded
previews. No code was copied. GPUI enumerates families and measures
advances. No vendor changes or new dependencies.

Other candidates left out include copy on select, window shortcuts,
machine colours, layout editing, line spacing and symbol fallbacks.

## Checks

- Ran `brokkr fmt`. On a private copy of HEAD with just these changes,
  `brokkr check` passed with 4313 tests passed and 11 ignored.
  The shared checkout also had unrelated changes in flight.
- `python3 -B scripts/window/settings.py` asserts size, picker selection,
  dismissal and the destination of subsequent typing after shortcut,
  Commands and sidebar entry from a workspace and from a Master draft.
  It also checks arrows, paging, reopening, filtering, mouse sizing,
  language, restart, unavailable fonts and damaged files.
- Use X11 keysyms with `scripts/window.py`. The original lowercase
  `key:right`, `key:enter` and `key:escape` produced identical pictures.
  xdotool logged unknown key names and the run still exited successfully.
  Use `key:Right`, `key:Return`, `key:Escape` and wait for `until:Body font`
  since Settings is now always visible with the sidebar.
- Inspected private X11 pictures of many, approval and long in both
  views at 960x600 with DejaVu Serif 26, Sans 22 and Sans Mono 35 px.
  Also checked Commands, new workspace, the sidebar scrolled to agents,
  wheel and page navigation, a symbol sample and a 470x410 panel.
  At that small size Master asks for a larger window before review.
- Earlier passes checked default rendering before adding the permanent
  sidebar button, small sizes, audio, Noto Sans Mono, shortcut remapping,
  Lua overrides and recovery. Long labels may still ellipsize.
- Still untested on a real compositor, with a live IME, on a shared
  multi-window profile and with real audio hardware.

## Speech controls and continuous listening

Suggested AGENTS.md wording for the owner

> Dictation stays local and pins its target at press or when the wake
> word is heard. Listening defaults off, is remembered and works in
> the background without activating the window. Only the owning server
> corrects final names before delivery. Master uses the local host.
> Interrupt only the observed Master revision or working agent state.
> Never retry an interrupt or switch targets. One window per client state directory
> can hold the continuous microphone. Wake dictation uses the same delivery
> checks as release. A spoken action needs the current setup, scope and
> recording identity. Cancellation never sends or pastes. Private trials
> never become drafts, history, commands, logs or delivery.

Press D in Settings or choose Speech and phrases under Dictation. The page
shares microphone and language with the original controls. Model and
listener preparation run off the UI thread. The old setup stays live until
Ready. One file lease covers replacement. The speech.json snapshot contains
model, word, threshold, destination and phrase rows. The listening switch
and names.json are separate. A failed launch leaves the switch on with a
visible error. Turn off and on to retry. Other windows keep their snapshots.

Desktop::complete_voice queues complete results in arrival order. Match
has a 400 ms deadline, and the server answers it from an index of up to ten
minutes that each press refreshes. Index has three seconds and never holds up recording.
Cache eight prompts of 160 bytes. Use Ctrl+Z in a Master draft to recover
the original. Already delivered pane input cannot safely be retracted. Keep incomplete previews and trials out of that step.
The listener follows recording identity through delayed final results.
A busy target change invalidates outstanding checks and the window waits
for acknowledgement before accepting a busy match.

The local and transcript command tables require explicit spoken eligibility.
The three interrupt commands have no default key. Use Master Interrupt
with conversation and revision, or the session's interrupt with the focused
snapshot. Only the server can issue the actual interruption. Excluded shell actions, clipboard paste, screenshots, layout
reset and recursive dictation shortcuts. Stop and send can include the
spoken phrase in the transcript. No word alignment is available.

Use `python3 -B scripts/window/settings.py` for keyboard and mouse checks
and append `--audio` for the local rost models and NPSC stand-in. The
latter forces an extremely low threshold in the private model directory.
It proves the event path, not the wake word's detection rate.
`brokkr test --release -p shepr-voice replay_` covers the engine on real
recordings. The installer pins were verified against existing local files
without network access. Still needed on the desktop are device routing,
live fallback and loss, first-word clipping, accuracy in noise, TV false
starts, pronunciation and power consumption. A trial checks wording only.

### Previous voice verification

The separate checkout with these changes passed `brokkr check` (4323
passed, 18 ignored). The shared checkout stopped at five text lint
reports in the concurrent server names matcher and names note. Both
settings scripts, the release replays and the release models:: survey
passed. All seven installer files matched local lengths and SHA-256.

Inspected the X11 stand-in at default and large sizes, including a failed
model replacement while listening, a successful medium switch, missing
networks, lost microphone, filter, threshold override, actions, scopes,
trial, held cancellation, both wake destinations and an empty wake.
A separate recording replay used the room-tone slice from the engine
tests before the first 30000 samples of npsc-short-east. The recognized
phrase opened Settings. Configured for cancellation it ended a held
recording before release and left the pane empty. The lease test used two
lock attempts, not two simultaneous physical microphone clients.

### Names, interrupts and background listening

The display label is not a host identity. Route queries with the pinned
WindowTarget (including generation and boot), pane id or local Host, and
a unique request id. Accept a match only for the same original and exact
span reconstruction. Ties remain unchanged. No candidate chooser yet.
There is no prompt on the first key press with a cold cache. An armed wake
word also primes the cache when its target becomes available. An ordinary
hold and a wake both refresh it without blocking capture. Private trials,
phrase recognition and partial results stay out of name matching.

The switch starts off on a new profile. Only an explicit change writes
it. Losing X focus cancels keyboard dictation and trials. A wake can
continue to Master behind a login prompt. Do not use a covered approval.
A blocked pane wake has a brief explanation. Settings pauses wake and
ordinary phrase actions. A voice command does not activate the window.

The private X11 test uses an extra X client with its own focus check
through pane delivery, opening Settings by phrase and queuing a spoken
interrupt to a working Codex stand-in. It uses local NPSC speech, existing
models, a test-only threshold and a fixture project IKKE-NOK. The trigger
er is confined to the fixture. Separate manual window drives checked the
same change in a Master order and the original wording after Ctrl+Z in a
large Master draft, a delayed Master stand-in interrupted by Commands,
and refusal without working targets. Queued does not prove that a real
agent stopped. No physical microphone, remote SSH server, real agent,
suspended compositor or second desktop workspace was used.

Both settings.py runs passed on window build 621867eb0fcd7946. The
non-audio run holds the real lease from the test process for a busy
launch and also exercises missing models. A large-font manual drive
opened Commands before a pane wake and showed the reason for refusal.
The mock Claude working screen can settle to Idle even while its title
still says Working. The Codex fixture provided the required working
sequence and interrupt hint. Only queued admission is asserted.
