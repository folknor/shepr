# Finding your way through Master

## How t3code does it

In t3code's web chat (MIT), the ticks down the left are a list of your
questions. Each covers everything from one of your messages to just
before your next one. Tool activity and even a book-length answer belong
to that same tick. Neither time nor word count affects its position or
length. Oldest at the top, newest at the bottom, equally spaced.

With two or more questions it centres the scale vertically. It starts
with 8 pixels between ticks and squeezes them together as the list grows.
The ticks are 2 pixels thick. To keep at least 5 pixels between centres,
neighbours eventually share the nearest tick. The pointer still picks
the nearest question on the original scale. The keys can reach even
questions that fall on the same pixel.

Most ticks are faint, about 8 pixels long. Under the pointer one grows
to 24, its neighbours to 16 and the next pair to 10. The hovered tick
gets a stronger tint. A brighter layer marks every turn touching the
window, even halfway through a reply or when several turns share a tick.
The rail stays visible with 48 pixels of side space. With less space
it can appear on hover with a precise pointer. It uses the gutter and
lets text selections that started elsewhere pass through.

Hover shows one line of the question and up to three of the last
nonblank assistant reply before the next question. No date. The preview
reads Markdown as text, including checkbox states and chip labels.
Moving with the button held changes the preview. Only a click jumps,
placing the question 24 pixels below the top when possible. There is no
continuous drag scrolling on this rail. The ordinary scrollbar does that.
Previous and next use the first visible question below that inset, or
the question behind the reply you are reading. With focus on the rail,
arrows, Home and End pick a preview, Enter activates and Escape dismisses.

LegendList reuses rows. Once per animation frame the chat checks the
positions of nearby rows against the actual window, then scans the turn
list and updates only ticks entering or leaving view. It finds the
current question by binary search. The rail owns its hover state and
animates opacity and scale. Only the selected preview needs Markdown
conversion, capped at 1,500 UTF-16 units per input. Moving away releases
automatic following. A transient change of height during streaming does
not count as leaving and coming back to the end.

Read TimelineMinimap.tsx, timelineMinimapItems.ts and its tests,
timelineViewport.ts, MessagesTimeline.tsx and MessagesTimeline.logic.ts
in research/t3code/apps/web/src/components/chat. Design credit to t3code.

## Master implementation and trial

The native list has one slot per durable event, including session
markers, plus a streaming row. The server keeps the row numbers of
owner events alongside the offsets it already has. Turns reads a bounded
range of those numbers without text. A fresh window gets the index for
the whole conversation and one live page. Subsequent polls extend it.
History requests use Recent with a second, tighter end if the byte
budget or a split group excluded the target. Keep the cache separate
from the live page. A late read can fill it but cannot select a row,
replace a draft or change the revision used for a decision.

The overlay uses the existing gutter from 920 logical pixels of chat
width. The ticks expand on hover and preview local time, question and
available reply text. A continuous drag jumps to questions. The right
thumb tracks estimated pixel height, including progress through a long
answer. Both read the same list after layout. Heights converge as you
read. Resizing invalidates estimates in GPUI, so restore them while
preserving the row and offset. The Latest button and Ctrl+End resume
following. Ctrl+Home goes to the start. Ctrl+Up and Ctrl+Down step by
owner message. These shortcuts currently live in Master key handling.

Only painted rows register selection targets. The list measures a small
margin as well as visible rows. Large code blocks and tables have fixed
height groups, with horizontal scrolling for width. They keep logical
text for copying and shape groups intersecting the viewport. A mounted
message still needs its Markdown parsed and its elements constructed.
Selection across unloaded pages was not tested.

### Measurements

Private debug build, 3,000 synthetic question and answer pairs. Every
37th reply has 350 code lines, every 41st has a 250-row table. Sent 80
pointer moves or wheel inputs per run, about 17 ms apart. Timed GPUI
Window::draw in a disposable instrumented copy. These are milliseconds
for layout and scene generation, excluding presentation. Intervals are
between draw completions. They include redraws for arriving pages.

| Display and gesture | Frames | Median draw | p95 draw | Worst draw | Median interval |
|---|---:|---:|---:|---:|---:|
| Xvfb left | 83 | 2.14 | 11.92 | 18.79 | 15.99 |
| Xvfb thumb | 86 | 1.25 | 11.17 | 13.62 | 15.96 |
| Xvfb wheel | 80 | 3.55 | 6.01 | 11.68 | 16.02 |
| Wayland left | 79 | 3.90 | 8.30 | 42.12 | 16.61 |
| Wayland thumb | 80 | 3.22 | 13.54 | 27.57 | 16.66 |
| Wayland wheel | 76 | 8.06 | 13.92 | 18.54 | 16.77 |

Used xdotool in private Xvfb on bygg and Clutter virtual devices in
a private headless Gnome shell on plantasjen. Inspected shepr-gui shot
pictures of preview, jump, both drags and wheel on both. Also checked
Bash, Nano, all four keys, Latest and narrow layout in Xvfb. The first
Wayland shortcut trial stayed in the pane. Replaced that setup with a
click on Master and discarded the pane measurements. The first list
prototype could spend over 100 ms drawing long messages. There are
still occasional missed frames. No physical desktop, actual transcript,
live provider, dictation, production deployment or fleet operations.

## Landing status

The isolated landing copy under `target/MASTER-SCROLL/clean` is based on
43353dd0. It has only this work. The earlier private trial, under
`target/MASTER-SCROLL/src`, included pending session and key patches.
The timings and screenshots above are from that trial. Both copies
are temporary and can go after landing. Source copies under .reports
interfered with tree scans. Keep them under target.

The implementation is in `crates/shepr-gui/src/master/navigation`.
mod.rs handles keys, list and paging. rail.rs owns drawing and pointer
tracking. The adjacent view.rs builds one row, selection.rs registers
painted text, and markdown.rs groups tall blocks. The server maintains
the index in app/master/history.rs and serves it through the Master
request handler and shepr-api schema. Keep Turns in the id check.

The first clean check passed 4243 tests with 10 ignored. Inspected
scripts/window.py long scenario shots after Ctrl+Home and Ctrl+End.
That fixture displayed a single turn and Latest, so use the earlier
synthetic trial for the dense rail. The session commit then landed.
Merged its session rows with absolute timestamps, kept held and
continued events hidden and moved the turn index update into the
owner branch of Thread::push. For a nested checkout set
`SHEPR_TEST_SCRATCH_DIR` to a short private directory under target.
The default socket names are too long there.

## Left

The separate `WINDOW-KEYS` work had no committed key table at this base.
Move the four Ctrl shortcuts from Master to window_keys when it lands.
Use master_previous, master_next, master_start and master_end. Check
these bindings only in Master, before prefix fallthrough. Update the
client template and docs/config.md at the same time. The private trial used configurable
keys. Retest with the final combined tree.
