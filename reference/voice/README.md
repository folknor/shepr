# Window dictation

The desktop needs Python 3.11 or newer for
`python3 reference/voice/install.py`. It verifies existing files before
asking for downloads, then checks size and SHA-256 before linking each
new file under `$XDG_CONFIG_HOME/rost/models` (default
`~/.config/rost/models`). Move a conflicting file aside yourself.
The no-argument installation covers small and vad. Arguments select
exactly those pins from rost models.tsv. Use `medium` or `large` for
another decoder, and `mel embedding wake` for the two shared networks
and Hey Jarvis. Additional local classifiers belong in wake_word.
The engine checks model pins and parses local classifiers. Only the
installer checks the digest of the bundled selection of classifier.

The window worker loads Silero VAD and NbAiLab Whisper locally and retries
on the next press after a load failure. It keeps a successful load until a replacement succeeds or the window exits. No models ship in the executable.

The private client in `shepr-voice/src/pulse` comes from rost's
`roest-dictation`, including the fake server and recorded source lists.
`NOTICE-roest.txt` covers both the MIT client and the protocol code
adapted from the pulseaudio crate. Ship both voice notices with the GUI.

Use the PulseAudio protocol over a local Unix socket. An explicit
`PULSE_SERVER` restricts discovery to its absolute Unix addresses
(`unix:/path` or `/path`, optionally tagged with the machine ID).
An explicit server skips runtime directory validation.
Otherwise try `$PULSE_RUNTIME_PATH/native`, `$XDG_RUNTIME_DIR/pulse/native`,
`/run/user/<uid>/pulse/native` and `/run/pulse/native`, in order.
For a private runtime set `PULSE_SERVER=unix:$runtime/pulse/native`
where `runtime` is the desktop runtime directory.
`PULSE_COOKIE` must name an absolute 256-byte cookie file if set.
An explicit cookie skips validation of the fallback cookie directories.
Otherwise try `$XDG_CONFIG_HOME/pulse/cookie`, `~/.config/pulse/cookie`
and `~/.pulse-cookie`, then allow local peer authentication.

With listening off, only a dictation gesture or an explicit trial opens a recording. Match the saved name against live
sources, excluding monitors. Verify even the default route while corked.
Request 16 kHz mono float and feed the waveform and recogniser in 20 ms
blocks. Release interrupts setup and capture polls at most 20 ms at a
time. Three seconds without a full block, a gap, disconnect, move,
suspension or killed stream invalidates the press. A new gesture or enabling listening again reopens the stream. The protocol cannot reveal a silent drop without a gap marker.
Log the error chain before adding advice. Keep
audio, transcript, decoder data and drafts out of diagnostics.

The window captures the displayed destination at a press or a wake event. Recheck
the pane, boot and connection at delivery. Preserve Master drafts and
bind decisions to the displayed proposal revision. Escape cancels through
decoder join. A capture error, lost audio or failed piece invalidates
the result. A partial preview can survive in a draft but cannot send or
paste. Keep refused or uncertain results available for Copy text.
Release the local copy once the pane queue accepts the words or the
active Master draft takes them on a clean completion. See
`shepr man drive` for shortcuts and send rules.

## Optional continuous engine

Listening defaults off and is remembered across launches. A background
window keeps monitoring. Losing keyboard focus cancels key recordings
and private trials while wake recordings retain their pinned targets.
The window supplies a cached prompt of up to 160 bytes per server connection
and pane, or speilegg for Master. It refreshes asynchronously.
An Alt press starts with the prompt of the destination it was pressed on. If
Shift then redirects it, the recording starts over with the new prompt.
Phrase trials and phrase checks receive no prompt. A name trial uses the
prompt for Master. Only complete dictation and name trials go to
the owning server for name matching. The window bounds that wait at 400 ms
and keeps the original on timeout. Normal release and approval checks still apply.
An exclusive file lock beside speech.json
keeps a second window from opening the microphone. Every capture holds it:
continuous listening, a single press and a private trial. Changing the word,
microphone, language, model or phrases prepares a replacement. The listening
window retains its lease during the handover. The GUI checks the setup id,
recording control and busy context again before handling an action. The alternative
Listening worker owns one Pulse recording. Use Hold or Try on its command
channel instead of opening another recording for a key. A trial returns
only to its private reply channel. A name trial then queries the server under
its own request id, outside the queue of finals awaiting delivery. Controls identify recordings, and each
run owns its event callback. Replace a setup by preparing the candidate
and switching callbacks at Ready. Retire queued events and cancel the
previous lifetime. A failed candidate must leave the previous run intact.

Voice::load_paths checks the Silero pin and one of three NbAiLab q5_0
digests. The default installer still provides only small. File lists are
candidates. Wake::load needs both openWakeWord front end networks in the
classifier directory and a JSON parser for an optional sidecar cutoff.
The sidecar takes precedence over a configured cutoff and then 0.5.

Keep the wake detector warm through holds and dictations. Start Whole at
the exclusive end of the rising embedding and use Silero to end on
silence. The score is not a phonetic boundary. Never strip a guessed word
from the transcript. No submit classifier runs.

Phrase recognition uses bounded Silero speech segments. The rolling room
power estimate and the filtered pass for a prominent stopp syllable come
from the owner's fylgja voice segment and monitor. A match reports only
an opaque id. The window must recheck scope, recording identity and target
before acting. The decoder can mishear a word or miss speech in noise.
No match, preview or trial implies consent to send.

A release frees capture immediately. Accept up to three outstanding
recordings including the active one. Keep their controls distinct and
deliver accepted finals in order. A wake without qualifying speech ends
with NoSpeech. Close that recording quietly. A failed dictation discards
only its own result. One phrase check runs at a time. Behind it waits the
newest check of the room, and a short queue of checks for recordings. A
final waits for the checks of its own recording. A check lost to overload
or failure, or a match for work that has since changed, marks its recording
as unchecked. Never deliver an unchecked recording. The owner may have said
Cancel, so keep its words for review. Report skipped checks once per run
and keep listening. Bind a late match to the recording that supplied its
audio.
