# Voice choices for the window

Engine only. The current GUI can keep calling Voice::load and Voice::record.
The window owns destinations, actions and persistent settings. No part of
recognition authorizes sending or cancelling anything.

## Suggested controls

- **Listen continuously**. Off by default for privacy and power. Off means
  keep the existing press-only worker. Model loading opens no microphone.
- **Microphone**. Keep the existing default and source picker. Show the
  actual fallback warning even before a dictation. On loss invalidate
  the recording and offer retry. Never submit a preview.
- **Speech model**. List stt_files(models). Start with nb-whisper-small-q5_0.bin
  for response time and memory. Medium and large use more of both. List
  candidates by suffix, validate on selection. Voice::load_paths takes
  (stt, vad). Keep vad/silero_vad.onnx fixed. The engine accepts renamed
  copies by size and SHA-256, with the three q5_0 pins from rost models.tsv.
  Reject unknown exports because the parser alone cannot detect every
  changed weight and the existing installation promises integrity checks.
- **Wake word**. None by default. List wake_files(models). This excludes
  melspectrogram.onnx and embedding_model.onnx, which must be beside the
  chosen classifier. Both shared networks must match openWakeWord v0.5.1
  by SHA-256. The current installer supplies neither. Selecting a
  word starts a dictation on a rising score, with about two seconds of
  detector warmup after loading. Say the word and pause briefly.
- **Wake threshold**. Default 0.5. Higher reduces false starts and can miss
  more calls. Pass None for automatic or Some(Probability) to Wake::load.
  Read back Wake.threshold and show a manifest override as read-only.
  Use a serde_json parser callback for the optional sibling .json file.
  Use a value above zero and at most one. Return the top-level
  `probability_cutoff` as `Option<Probability>`, None when absent, error
  on malformed or out of range values. Ignore nested
  microWakeWord data. ThresholdSource::load handles I/O and precedence.
  The window already has JSON and the voice dependency list excludes it.
- **Spoken phrases**. Empty initially. Each row has **Phrase**, **When**,
  **Action**, **Try it** and **Remove**. Keep the action mapping in the
  window. Use Phrase::new(id, scope, text) for validation. Keep the u64 id
  stable. Reject duplicates, including ambiguous repetitions. Use a
  distinctive two or three word phrase. One stressed syllable such as
  stopp is a reasonable lower bound to try. One letter is legal but
  unreliable. The detector needs at least three speech frames (96 ms).
- **When**. Offer Always, While something can be stopped, During dictation.
  Default to Busy for a stop action and Dictating for dictation controls.
  Make Always explicit because background speech may activate it. Send
  Command::Busy on changes, including during dictation if applicable.
  Busy and Dictating are independent. Avoid irreversible actions on a
  match. There is no speaker identification.
- **Try it**. Hold and release with Command::Try and a fresh channel.
  Show the single Outcome privately, clear on dismissal, and never add it
  to history, diagnostics or delivery. Phrase::matches compares that text.
  The trial uses the held dictation decoder, so it tests wording but not
  automatic segmentation, room gating or the special syllable pass. A
  different spelling is a miss. Let the owner decide whether to add it.

## Worker contract

Prepare Voice, optional Wake and Listening::new on a worker. Pass the
chosen Language to both listening and held use. Run Listening::run with a
fresh lifetime Control, command receiver and nonblocking callback for each
setup. Bind the channel and callback to that setup. Keep the previous run
until the candidate reports Ready. On failure keep the old settings. On
success retire the old callback and queued events, cancel its lifetime,
and adopt the candidate. During replacement two Pulse streams may briefly
overlap. Reject stale setup revisions also on the GUI thread. Disabling
listening cancels the lifetime and joins the worker before press-only use.

Use Command::Hold with a fresh Arc<Control> on key down on this same
stream. Call finish on release, cancel on Escape. A wake supplies its
own Arc in Wake.
Pin the displayed target at press or wake and associate events by
Arc::ptr_eq. Progress, Finished and Phrase carry that identity (None for
a phrase outside dictation). Level is stream-wide. Phrase carries just
the id and identity. Process in order. If the window chooses cancellation
also discard a queued Finished for that identity. MicrophoneLost carries
the failed step. A run error invalidates all pending work even without a
Finished. Keep a separate busy revision in the window when stop targets
change. Revalidate actions at delivery.

### Back-to-back recordings

Capture can start on the very next block after release, even if key up
and key down arrive between the same two blocks. A wake can start then
too. A new recording gets its own decoder and previews. Allow progress
from it before the previous Finished. Keep the previous destination and
its control until its own result arrives. Accepted recordings deliver
final outcomes in start order, including trials. Do not erase the new
draft or close its microphone indicator when an older result arrives.

Up to three recordings can be outstanding, including the active capture.
This bounds decoder memory and the number of simultaneous finals. While
one is still capturing or all three slots are occupied, a hold is refused
immediately with Finished(Cancelled) for its own control, a trial gets
Cancelled privately, and wake rises are ignored. These refusals do not
wait behind accepted results. A failed dictation emits DictationFailed
for that control in delivery order. Discard its draft for delivery. A
failed private trial disconnects its reply channel. Neither failure
invalidates other recordings.

Phrase checks have one running slot and one waiting slot across all
recordings. A newer utterance replaces the waiting one. A check that
fails to start or decode is lost. Show a quiet status once on
PhraseCheckSkipped, for example "Some phrase checks were skipped".
The engine emits this at most once per listener run. It contains no
speech. Keep listening. Outstanding matches carry the original control
even after another press. A recording waits only for its own checks and
earlier final results. A busy transition drops obsolete checks.

### Wake with no follow-up

When Silero finds no qualifying speech, expect Finished(NoSpeech) after
about five seconds of audio, subject to delivery order. No Finalizing
indicator is needed. Clear that recording's temporary draft and close
its indicator quietly, without a toast, send or paste. Remain listening.
A false wake followed by sound that Silero classifies as speech takes
the ordinary dictation path. The engine cannot identify that as noise.

## Recognition limits

The published roest 0.1.0 has standalone WakeWords, Endpointer and the
live Whole driver. No submit or cancel classifier is used. We keep the
detector warm and slice at the exclusive sample of the rising score,
including the remainder of that same microphone block. There is no word
alignment in this API. A late score can clip immediate speech and an
early one can leave a tail. Exact separation for joined words is
unproven. No filename-based stripping. Silence ends after about two
seconds, no speech after about five. The existing two minute cap applies.

Match a whole VAD utterance only. Ignore case and punctuation, preserve
Norwegian letters, and accept two through four exact copies as in
fylgja orders.rs. No fuzzy matching. The roest filter actually compares
specific punctuation variants, so validation conservatively refuses
normalized variants too. Speech recognition can omit words, and a pause
inside a sentence can sound like a boundary. The rolling history holds
130 frames, including eight for onset and twelve for trailing quiet.
Overlong speech is discarded through the next pause. Idle checks use
fylgja's room power estimate after about five seconds. Busy permits a
second, filtered reading only for isolated stopp over background sound.
Other phrases can be masked by the TV. Even stopp needs a VAD pause,
so speech over uninterrupted TV can be missed. Unlike fylgja's interrupt scan,
there is no search for a word inside a longer transcript.

## Measurements

Release build, Ryzen 9 9950X3D2, default engine threads, small q5_0,
hey_jarvis_v0.1 at 0.5, one configured stopp. Aggregate Linux process
user plus system ticks at 100 Hz, divided by elapsed seconds. 100% means
one logical CPU. Each row used 425 blocks paced 20 ms apart (8.48 s),
including front end warmup, excluding load, Pulse and GUI. A tick is about
0.12 percentage points here. Short, single runs on a shared host.

| Scope and state | Quiet | Short speech | Continuous speech |
| --- | ---: | ---: | ---: |
| Busy, idle | 0.7% | 0.9% | |
| Dictating, idle | | 0.7% | |
| Always, idle | 0.9% | 10.3% | 0.9% |
| Busy, busy | 1.1% | 18.5% | 0.8% |

Quiet is the quietest half second of npsc-window (samples 47680..55680)
looped, a proxy for a quiet room. Short speech repeats npsc-short-east
with that half second on each side. Continuous is the beginning of
npsc-window. Sustained speech with no eligible short utterance is cheap.
Short isolated bursts are the expensive case. The room gate also learns
the repeated speaker. With no eligible scope the phrase monitor sleeps.
With no wake selected either, only capture, levels and control remain.

During a held dictation of the same short-speech sequence, including
previews and a final decode, the process used 86.66 CPU seconds over
8.56 seconds with no active phrase (10.12 logical cores) and 87.71 over
8.57 with Dictating enabled (10.23 cores). A single pair cannot resolve
a small incremental cost reliably. Live decoding itself is expensive.
These are process totals from temporary test instrumentation, not a
measure of whole desktop power use.

On released roest-whisper 0.1.0 a short Cleaner check of npsc-short-east
took 56, 37, 38 ms alone. Starting it 100 ms into a concurrent npsc-window
decode took 227, 141, 211 ms (long jobs 475, 475, 471 ms). Median paired
penalty about 171 ms. This excludes the 384 ms pause and capture polling.
The checkout's Run::urgent is absent. This measures contention, not the
speedup a release would provide. Compare on the intended desktop before
depending on fast interruption. Results from the recording's phrase jobs
precede Finished. Finals run off the capture thread. Levels, wake scores
and eligible phrase checks continue. The measurements above cover a
single dictation. Overlapping recordings can cost more.

## Evidence and follow-up

Checked NPSC.md, npsc.sh and the committed audio.sha256 digests. Only
NPSC Norwegian parliamentary recordings were used. The previous English
short.wav replay was flite speech and was removed. No fylgja fixtures
were used. All 104 classifier files in the owner's rost wake_word directory
passed Word::from_bytes on 0.1.0. None refused. This checks parsing, not
word accuracy. Both shared networks were exercised with hey_jarvis_v0.1.
All three STT files loaded with the installed Silero model. Unknown
classifier weights do not have pinned hashes. Structural parsing cannot
detect every plausible weight change.

The replay with a deliberately low threshold forces a score rise on
NPSC speech and checks the 160 samples left in the block. It tests
timing only. Other replays exercise silence ending, held trial privacy,
a matching id followed by caller cancellation, and invalidating an
outstanding phrase check on a change to idle. Additional replays cover
a wake followed by recorded room tone, a deliberately delayed first
final, successive holds and the outstanding recording limit. Run them with
`brokkr test --release -p shepr-voice replay_`. The local model survey
uses `brokkr test --release -p shepr-voice models::`.

There is no microphone on the test host. Live device routing, false wakes,
first-word accuracy, TV rejection, the isolated stopp filter and sensitivity
to the owner's pronunciation need real desktop trials. The current
settings and action handling are outside this change.
