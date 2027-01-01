"""Exercise window-local choices across private launches. Optional --bin DIR."""

import fcntl
import json
import shutil
import subprocess
import sys
import tempfile
import time
import wave
from contextlib import ExitStack
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import window


def wait_saved(path, matches):
    # A settled frame can precede the atomic replacement on disk.
    deadline = time.monotonic() + 5
    while True:
        try:
            value = path.read_text()
        except FileNotFoundError:
            value = None
        if value is not None and matches(value):
            return
        if time.monotonic() >= deadline:
            raise AssertionError(f"Save did not arrive at {path}, last value {value!r}")
        time.sleep(.02)


def exercise():
    window.BASE.mkdir(parents=True, exist_ok=True)
    args = sys.argv[1:]
    binaries = window.binaries
    with tempfile.TemporaryDirectory(dir=window.BASE) as folder:
        saved = Path(folder)

        def seed(source, destination):
            binaries(source, destination)
            shutil.copytree(saved, destination.parent / "state/shepr-dev-client/gui")

        def run(*steps, busy=False):
            def launch(source, destination):
                seed(source, destination)
                if busy:
                    lock = destination.parent / "state/shepr-dev-client/gui/listener.lock"
                    lease = files.enter_context(lock.open("w"))
                    fcntl.flock(lease, fcntl.LOCK_EX)

            with (
                ExitStack() as files,
                patch.object(window, "binaries", launch),
                patch.object(sys, "argv", ["window.py", "run", *args, *steps]),
            ):
                window.main()

        # Carry only preferences between private instances.
        command = window.__file__
        name = subprocess.check_output([command, "start", *args], text=True).strip()

        def tree(*steps):
            rows = subprocess.check_output(
                [command, "do", name, *steps, "still", "tree"], text=True
            )
            return {n["name"]: n for n in map(json.loads, rows.splitlines())}

        # Whatever interface font this host has is the default. Ask the window.
        FACE = tree("key:ctrl+shift+e", "until:Body font", "still")["Body font"]["value"]
        tree("key:Escape")

        def keyboard(*opening):
            # X11 keysyms are case sensitive. xdotool silently ignores key:right.
            rows = tree(*opening, "until:Body font", "key:Right")
            assert rows["Body size"]["value"] == "15 px"
            rows = tree("key:Return")
            assert "Filter fonts" in rows and selected_font(rows) == FACE
            rows = tree("key:Escape")
            assert "Filter fonts" not in rows and "Body font" in rows
            rows = tree("key:Left", "key:Escape")
            assert "Body font" not in rows

        def selected_font(rows):
            left, _, _, bottom = rows["Filter fonts"]["bounds"]
            [selected] = [
                n for n in rows.values()
                if n["role"] == "ListBoxOption" and n["selected"]
                and n["bounds"][0] >= left and n["bounds"][1] >= bottom
            ]
            return selected["name"]

        try:
            rows = tree("key:ctrl+shift+e", "until:Toggle Vector text")
            assert rows["Toggle Vector text"]["value"] == "Off"
            assert rows["Toggle Performance meters"]["value"] == "Off"
            rows = tree("click:Toggle Vector text")
            assert rows["Toggle Vector text"]["value"] == "On"
            assert tree("click:Toggle Vector text")["Toggle Vector text"]["value"] == "Off"
            tree("click:Toggle Vector text", "click:Toggle Performance meters", "key:Escape")
            rows = tree("key:ctrl+shift+e")
            assert rows["Toggle Performance meters"]["value"] == "On"
            assert tree("key:ctrl+shift+k")["Toggle Performance meters"]["value"] == "Off"
            tree("key:Escape")
            keyboard("key:ctrl+shift+e")
            assert "paneone" in tree("type:paneone")["Terminal"]["value"]
            keyboard("key:ctrl+shift+p", "type:settings", "key:Return")
            assert "paneonetwo" in tree("type:two")["Terminal"]["value"]
            keyboard("click:Settings")
            assert "paneonetwothree" in tree("type:three")["Terminal"]["value"]
            keyboard("key:ctrl+shift+m", "type:draft", "key:ctrl+shift+e")
            tree("type:one", "text:draftone")
            keyboard("key:ctrl+shift+p", "type:settings", "key:Return")
            tree("type:two", "text:draftonetwo")
            keyboard("click:Settings")
            tree("type:three", "text:draftonetwothree", "key:ctrl+shift+m")
            rows = tree("key:ctrl+shift+e", "until:Body font", "key:Up", "key:Return")
            assert selected_font(rows) == FACE
            assert selected_font(tree("key:Down")) != FACE
            assert selected_font(tree("key:Up")) == FACE
            chosen = selected_font(tree("key:Page_Down"))
            assert chosen != FACE
            tree("key:Return", "until:Title font")
            assert selected_font(tree("key:Return")) == chosen
            assert selected_font(tree("key:Page_Up")) == FACE
            tree("key:Return", "key:Escape")
            # No model or microphone is required to edit and validate rules.
            rows = tree("key:ctrl+shift+e", "until:Body font", "key:d")
            assert "Listen all the time" in rows and "Stop listening" not in rows
            assert "Add stopp" in rows and "Wake destination" not in rows
            assert "Raise threshold" not in rows and "Lower threshold" not in rows
            gui = window.BASE / ("w-" + name) / "state/shepr-dev-client/gui"
            rows = tree("key:Down", "key:Down", "key:Down", "key:Return")
            assert "Correct names" in rows
            tree("key:Return", "text:Off", "click:File triggers", "type: testword", "key:Return")

            def edited(value):
                enabled, words = json.loads(value)
                return not enabled and ["testword", "File"] in words

            def restored(value):
                enabled, words = json.loads(value)
                return enabled and ["testword", "File"] not in words and ["fil", "File"] in words

            wait_saved(gui / "names.json", edited)
            tree("click:Restore default triggers", "click:Correct names", "key:Escape")
            wait_saved(gui / "names.json", restored)
            rows = tree("key:Up", "key:Up", "key:Return")
            wait_saved(gui / "speech.json", lambda v: json.loads(v)[4] == [[1, "stopp", 1, "interrupt"]])
            assert "Remove stopp" in rows and "Try stopp" in rows
            rows = tree("key:Up", "key:Up", "key:Up", "key:Return")
            assert rows["Interrupt what is working"]["selected"]
            assert "Interrupt Master" in rows and "Interrupt the focused agent" in rows
            assert "Cancel this dictation" in rows and "Paste clipboard" not in rows
            tree("click:Stop and send this dictation", "key:Up", "key:Up", "key:Up", "key:Up", "key:Return", "click:Always")
            speech = window.BASE / ("w-" + name) / "state/shepr-dev-client/gui/speech.json"
            wait_saved(speech, lambda v: json.loads(v)[4] == [[1, "stopp", 0, "send"]])
            tree("click:Add phrase", "type:STOPP", "key:Return", "text:already in use")
            tree("key:Escape", "key:Up", "key:Return")
            wait_saved(speech, lambda v: json.loads(v)[4] == [])
            tree("key:Escape", "key:Escape")
            tree("key:ctrl+shift+p", "type:interrupt master", "key:Return", "text:No interruptible")
            tree("key:ctrl+shift+p", "type:interrupt the focused", "key:Return", "text:No working agent")
            subprocess.run(
                [
                    command, "do", name, "until:Settings",
                    "click:Settings", "until:Body font", "click:Body font",
                    "type:jetbrains", "key:Return", "click:Increase Body size", "key:Right",
                    "move:Body font", "wheel:down,8", "still",
                    "click:Speech and phrases", "click:Change language", "still", "shot:saved",
                    "key:Escape", "key:ctrl+shift+k", "key:Escape", "text:FPS",
                ],
                check=True,
            )
            gui = window.BASE / ("w-" + name) / "state/shepr-dev-client/gui"
            for key, value in [
                ("body-font", "JetBrains Mono"), ("body-size", "16"),
                ("dictation-language", "English"), ("vector-text", "true"), ("meters", "true"),
            ]:
                wait_saved(gui / key, lambda v, expected=value: v == expected)
                shutil.copy(gui / key, saved)
        finally:
            subprocess.run([command, "stop", name], check=True)
        run(
            "text:Vector", "text:FPS", "key:ctrl+shift+k", "key:ctrl+shift+e",
            "until:Toggle Vector text", "text:16 px", "still", "shot:restart",
        )
        (saved / "meters").write_text("false")
        (saved / "listening").write_text("true")
        (saved / "speech.json").write_text(json.dumps([
            "nb-whisper-small-q5_0.bin", "absent.onnx", 50, False, [],
        ]))
        run("text:Listening unavailable", "text:Silero is missing", "shot:unavailable", "click:Stop listening")
        run("text:Another window is listening", "shot:busy", "click:Stop listening", busy=True)
        (saved / "listening").write_text("false")
        (saved / "body-size").write_text("0")
        (saved / "title-font").write_text("Missing Example Family")
        (saved / "microphone.json").write_text("{")
        run(
            "key:ctrl+shift+p", "type:settings", "key:Return", "text:Cannot read body-size",
            "text:Cannot read microphone", "text:Unavailable", "still", "shot:damage",
        )


# Run as a second X client from a private pane. Keep checking keyboard
# focus through recognition, delivery and any resulting UI changes.
OTHER = """
import ctypes as c
import time
from pathlib import Path
x = c.CDLL("libX11.so.6")
x.XOpenDisplay.restype = c.c_void_p
d = c.c_void_p(x.XOpenDisplay(None))
assert d.value
w = x.XCreateSimpleWindow(d, x.XDefaultRootWindow(d), 0, 0, 60, 60, 0, 0, 0)
x.XMapWindow(d, w)
x.XSetInputFocus(d, w, 2, 0)
x.XSync(d, 0)
print("Second window focused", flush=True)
focus, revert = c.c_ulong(), c.c_int()
while True:
    x.XGetInputFocus(d, c.byref(focus), c.byref(revert))
    assert focus.value == w
    if Path("/work/check-focus").exists():
        Path("/work/kept-focus").touch()
        break
    time.sleep(.02)
"""


def audio():
    """Use the existing Pulse stand-in, recorded NPSC speech and local pins."""
    root = Path(__file__).resolve().parents[2]
    models = root.parent / "røst/models"
    binaries = window.binaries
    window.BASE.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=window.BASE) as folder:
        scenario = Path(folder) / "voice.toml"
        clip = root.parent / "røst/brokkr.d/speech/npsc-short-east.wav"
        scenario.write_text(f'wav = "{clip}"\n')

        def seed(source, destination):
            binaries(source, destination)
            home = destination.parent
            target = home / "config/rost/models"
            for part in ("vad", "stt", "wake_word"):
                shutil.copytree(models / part, target / part)
            (target / "stt/bad.bin").write_bytes(b"damaged")
            # Force a rise on recorded speech. This tests routing, not accuracy.
            (target / "wake_word/hey_jarvis_v0.1.json").write_text(
                '{"probability_cutoff":1.18e-38}'
            )

        def background(action=None):
            # Save On before launch. Hold room tone before the phrase so
            # the room detector can arm after setup.
            request = window.request

            def listen(source, dest):
                seed(source, dest)
                home = dest.parent
                (home / "other.py").write_text(OTHER)
                gui = home / "state/shepr-dev-client/gui"
                gui.mkdir(parents=True, exist_ok=True)
                (gui / "listening").write_text("true")
                (gui / "names.json").write_text('[true,[["er","Project"]]]')
                scope = 1 if action == "interrupt" else 0
                rows = [[1, "Dette er bra, dette er viktig.", scope, action]] if action else []
                word = "" if action else "hey_jarvis_v0.1.onnx"
                (gui / "speech.json").write_text(json.dumps([
                    "nb-whisper-small-q5_0.bin", word, 50, True, rows,
                ]))

            def verify(home, steps):
                request(home, ["do", *steps[1:]])
                (home / "check-focus").touch()
                request(home, ["do", "wait:0.3"])
                assert (home / "kept-focus").exists()
                request(home, ["do", "click:Stop listening", "still"])
                wait_saved(home / "state/shepr-dev-client/gui/listening", lambda v: v == "false")

            steps = ["type:python3 /work/other.py", "key:Return", "text:Second window focused", "text:Listening /"]
            if action:
                room = Path(folder) / "phrase.wav"
                with wave.open(str(clip.with_name("npsc-window.wav"))) as wav:
                    wav.setpos(47680)
                    tone = wav.readframes(8000)
                with wave.open(str(clip)) as src, wave.open(str(room), "wb") as dst:
                    dst.setparams(src.getparams())
                    dst.writeframes(tone * 4 + src.readframes(30000) + tone * 8)
                scenario.write_text(f'wav = "{room}"\n')
                if action == "interrupt":
                    steps = [
                        "type:python3 /work/other.py & codex working", "key:Return",
                        "text:OpenAI Codex", "text:Agent interrupt queued", "shot:background-interrupt",
                    ]
                else:
                    steps += ["until:Body font", "shot:background-phrase"]
            else:
                scenario.write_text(f'projects = ["fern", "IKKE-NOK"]\nwav = "{clip}"\n')
                steps += [
                    "text:Wake word /", "shot:background-wake",
                    "text:Men det IKKE-NOK", "text:er ikke nok -> IKKE-NOK", "shot:background-pane",
                ]
            with (
                patch.object(window, "binaries", listen),
                patch.object(window, "request", verify),
                patch.object(sys, "argv", ["window.py", "run", "--scenario", str(scenario), *sys.argv[2:], *steps]),
            ):
                window.main()

        steps = [
            "key:ctrl+shift+e", "until:Body font", "key:d", "click:Speech model",
            "click:bad.bin", "text:Check bad.bin", "still", "shot:rejected",
            "click:Wake word", "type:jarvis", "key:Return", "click:Wake destination",
            "click:Listen all the time", "text:Listening / Turn off",
            "key:Escape", "key:Escape", "text:Wake word /", "shot:wake",
            "text:ikke nok", "still", "shot:paste", "click:Stop listening",
            "key:ctrl+shift+e", "key:d", "key:Up", "key:Return", "type:stopp",
            "key:Return", "key:Up", "key:Up", "key:Return", "key:Return",
            "wait:4", "key:Return", "text:Heard", "still", "shot:private",
            "key:Escape", "key:Escape", "key:Escape", "still",
        ]
        with (
            patch.object(window, "binaries", seed),
            patch.object(sys, "argv", [
                "window.py", "run", "--scenario", str(scenario), *sys.argv[2:], *steps,
            ]),
        ):
            window.main()

        def names(source, dest):
            seed(source, dest)
            gui = dest.parent / "state/shepr-dev-client/gui"
            gui.mkdir(parents=True, exist_ok=True)
            (gui / "names.json").write_text('[true,[["er","Project"]]]')

        scenario.write_text(f'projects = ["fern", "IKKE-NOK"]\nwav = "{clip}"\n')
        with (
            patch.object(window, "binaries", names),
            patch.object(sys, "argv", [
                "window.py", "run", "--scenario", str(scenario), *sys.argv[2:],
                "key:ctrl+shift+e", "until:Body font", "key:d", "click:Names",
                "click:Try names", "key:Return", "text:Listening privately", "wait:4",
                "key:Return", "text:er ikke nok -> IKKE-NOK", "still", "shot:names",
                "key:Escape", "until:Correct names",
            ]),
        ):
            window.main()
        background()
        background("settings")
        background("interrupt")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--audio"]:
        audio()
    else:
        exercise()
