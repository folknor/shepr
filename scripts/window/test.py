"""Run with python3 scripts/window/test.py [--bin DIR]."""

import concurrent.futures
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from unittest.mock import patch

command = Path(__file__).resolve().parents[1] / "window.py"
base = command.parents[1] / "target/dev-window"
base.mkdir(parents=True, exist_ok=True)


def call(*args, **kwargs):
    return subprocess.check_output([command, *args], text=True, **kwargs).strip()


def races():
    sys.path.insert(0, str(command.parent))
    import window

    output = b"".join(os.fsencode(Path("snapshots") / name) + b"\0" for name in window.BINS)
    env = {"RUSTFLAGS": "-Ctarget-cpu=x86-64-v3"}
    failure = subprocess.CalledProcessError(1, "brokkr")
    with (
        patch.object(window, "fingerprint", return_value="edited"),
        patch.object(subprocess, "check_output", side_effect=failure) as build,
    ):
        try:
            window.reconcile(env, "original")
        except subprocess.CalledProcessError:
            assert build.call_count == 2
        else:
            raise AssertionError("ignored a build failure")
    with (
        patch.object(window, "fingerprint", return_value="edited"),
        patch.object(subprocess, "check_output", return_value=output) as build,
        patch.object(window, "identity", side_effect="abbbbbbb") as probe,
    ):
        stamp, paths = window.reconcile(env, "original")
        assert stamp == "b" and probe.call_count == 8 and build.call_count == 2
        build.assert_called_with(["brokkr", "run", "window-build"], cwd=window.ROOT, env=env)
        assert paths == {name: Path("snapshots") / name for name in window.BINS}
    with (
        patch.object(window, "fingerprint", return_value="edited"),
        patch.object(subprocess, "check_output", return_value=output) as build,
        patch.object(window, "identity", side_effect=map(str, range(16))),
    ):
        try:
            window.reconcile(env, "original")
        except ValueError as e:
            assert "tree is changing" in str(e) and build.call_count == 4
        else:
            raise AssertionError("published a mixed set")


def startup_error():
    with tempfile.TemporaryDirectory(dir=base) as directory:
        scene = Path(directory) / "error.toml"
        scene.write_text('client="unknown_window_key=true"')
        result = subprocess.run(
            [command, "start", "--scenario", scene, *sys.argv[1:]],
            text=True,
            check=False,
            capture_output=True,
        )
        assert result.returncode and "unknown_window_key" in result.stderr, result
        assert not result.stdout


def key_names():
    name = call("start", *sys.argv[1:])
    try:
        for op in ("key", "keydown", "keyup"):
            result = subprocess.run(
                [command, "do", name, f"{op}:Ctrl+UnknownKeyFoo"],
                text=True, capture_output=True, check=False,
            )
            assert result.returncode and "unknown key 'UnknownKeyFoo'" in result.stderr, result
        output = call(
            "do", name, "type:echo ac", "key:left", "key:RiGhT", "key:left",
            "type:b", "key:EnTeR", "still", "tree",
        )
        terminal = next(row["value"] for row in map(json.loads, output.splitlines())
                        if row["role"] == "Terminal")
        assert "echo abc" in terminal and terminal.count("speilegg $") >= 2, terminal
    finally:
        call("stop", name)


def isolation():
    with tempfile.TemporaryDirectory(dir=base) as directory, socket.socket() as host:
        # If inherited, any of these would report a false success.
        for name in ["claude", "codex", "agy", "deploy", "gh", "cowbell", "ssh"]:
            (Path(directory) / name).symlink_to("/usr/bin/true")
        host.bind(("127.0.0.1", 0))
        host.listen()
        env = dict(
            os.environ,
            PATH=directory + ":" + os.environ["PATH"],
            SSH_AUTH_SOCK=directory,
            DBUS_SESSION_BUS_ADDRESS=directory,
            SHEPR_SOCKET_PATH=directory,
            CLAUDE_CONFIG_DIR=directory,
        )
        scene = Path(directory) / "probe.toml"
        scene.write_text(f'probe_port={host.getsockname()[1]}\ncanary="{directory}"\n')
        print(
            call(
                "run",
                "--scenario",
                scene,
                *sys.argv[1:],
                "isolation",
                "type:echo blåbær",
                "key:Return",
                "text:blåbær",
                env=env,
            )
        )


def names(output):
    return [json.loads(row)["name"] for row in output.splitlines() if row.startswith("{")]


def scenes():
    import mocks
    import window

    assert window.machines({"panes": []}) == {"speilegg": {"panes": []}}
    rows = [dict(name="one", agy={}), dict(name="two", state="offline"), dict(name="three", state="stopped")]
    fleet = window.machines(dict(size=[1, 2], machines=rows))
    assert fleet["one"]["size"] == [1, 2] and fleet["two"] == rows[1], fleet
    assert window.reachable(dict(machines=rows)) == ["three"]
    for bad in ([], [dict(name="a"), dict(name="a")], [dict(name="../a")], [dict(name="a", state="login")],
                [dict(name="a"), dict(name="b", state="lost")]):
        try:
            window.machines(dict(machines=bad))
        except ValueError:
            continue
        raise AssertionError(f"accepted {bad}")
    layout = mocks.arrange(list("abcdef"), 2)["Split"]
    assert (layout["direction"], layout["ratio"]) == ("Horizontal", 0.5)
    left = layout["first"]["Split"]
    assert (left["direction"], left["ratio"], left["first"]) == ("Vertical", 1 / 3, "a")
    assert left["second"]["Split"]["ratio"] == 0.5 and layout["second"]["Split"]["first"] == "d"


def builds():
    """Every state of the Builds panel, and every way a machine can be away."""
    with tempfile.TemporaryDirectory(dir=base) as directory:
        scene = Path(directory) / "builds.toml"
        scene.write_text("""
size = [1500, 1000]
[preferences]
builds = true
[[machines]]
name = "speilegg"
brokkr = {holder={project="fern", args="check --slow", age=7380, root="/x/fern-two"}, queue=[
    {project="moss", args="test -p moss", age=3660}, {args="check", age=-60, root="/x/scratch", times=69}]}
[[machines]]
name = "broken"
brokkr = "failed"
[[machines]]
name = "free"
brokkr = {}
workspaces = [{name="other", panes=[{run="codex working", folder="fern"}]}]
[[machines]]
name = "bare"
[[machines]]
name = "gone"
state = "offline"
[[machines]]
name = "locked"
state = "login"
[[machines]]
name = "asleep"
state = "stopped"
""")
        name = call("start", "--scenario", scene, *sys.argv[1:])
        try:
            rows = names(call("do", name, "until:Builds on speilegg", "text:codex", "until:Offline",
                              "until:Log in", "until:Connect", "still", "tree", "shot:queue"))
            for shown in ("fern \u00b7 fern-two", "check --slow", "2h 3m", "70 waiting", "moss", "1h 1m",
                          "scratch", "0s"):
                assert shown in rows, (shown, rows)
            # The machines without work follow the queues.
            rows = names(call("do", name, "move:1300,700", "wheel:down,90", "until:6 more", "still", "tree",
                              "shot:end"))
            for shown in ("Idle", "No brokkr", "No answer from brokkr"):
                assert shown in rows, (shown, rows)
            # The stream stays open. A server restarts one that ends after five seconds.
            home = base / ("w-" + name)
            for calls, ends in [("calls", False), ("machines/free/calls", False), ("machines/broken/calls", True)]:
                started = (home / calls).read_text().count('"lock", "--live"')
                assert started > 1 if ends else started == 1, (calls, started)
            # Choosing Connect starts the server of the machine that had none.
            call("do", name, "click:Connect", "wait:3", "still", "shot:connected")
            assert names(call("tree", name)).count("No brokkr") == 2
        finally:
            call("stop", name)


def beside_settings():
    """The sidebar works beside Settings, which takes all keys while open.
    So whatever is opened there has to close it."""
    name = call("start", "--loose", "--scenario", "fleet", *sys.argv[1:])
    try:
        for steps, shown in [
            (["click:Commands", "type:limits"], "Account limits"),
            (["click:Claude bygg"], "Close (Esc / ctrl+shift+y)"),
            (["right:bygg"], "Go to machine"),
            (["click:Builds"], "Hide builds"),
            (["click:Speech and phrases", "until:Listen all the time", "click:Settings"], "Settings"),
        ]:
            rows = names(call("do", name, "click:Settings", "until:Body font", *steps, "still", "tree"))
            assert shown in rows and "Done settings" not in rows, (steps, rows)
            call("do", name, "key:Escape", "still")
    finally:
        call("stop", name)


def repeatable():
    """Fresh launches of the owner's window give the same pictures."""
    steps = ["shot:sidebar", "click:Settings", "until:Body font", "still", "shot:settings", "key:escape",
             "key:ctrl+shift+j", "until:Builds on bygg", "still", "shot:builds"]
    runs = []
    for _ in range(2):
        output = call("run", "--scenario", "fleet", *sys.argv[1:], *steps)
        assert "Not repeatable" not in output, output
        runs.append([Path(line) for line in output.splitlines()])
    for first, second in zip(*runs, strict=True):
        assert first.name == second.name and first.read_bytes() == second.read_bytes(), (first, second)
        print("Same picture twice", first, flush=True)


barrier = threading.Barrier(4, timeout=120)


def master_repeat():
    with tempfile.TemporaryDirectory(dir=base) as directory:
        scene = Path(directory) / "repeat.toml"
        scene.write_text(
            'panes = ["claude working"]\nclient = """\n[window_keys]\n'
            'prefix = "ctrl+b"\nclose_pane = ["prefix+x", "ctrl+q"]\n"""\n'
        )
        output = call(
            "run", "--scenario", scene, *sys.argv[1:],
            "key:ctrl+shift+m", "type:keep", "key:ctrl+b",
            "keydown:x", "wait:1.1", "keyup:x",
            "keydown:ctrl+q", "wait:1.1", "keyup:ctrl+q",
            "still", "tree", "status",
        )
        rows = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
        assert any(r["name"] == "Message" and r["value"] == "keep" for r in rows)
        assert '"pane_id": "w1:p1"' in output


def spoken_jump():
    # The audio scenario requires the owner's local speech models.
    root = command.parents[1]
    wav = root.parent / "røst/brokkr.d/speech/npsc-short.wav"
    models = root / ".reports/voice"
    if not wav.exists() or not all((models / d).is_dir() for d in ("stt", "vad")):
        print("Skipping spoken jump without the audio fixtures")
        return
    with tempfile.TemporaryDirectory(dir=base) as directory:
        scene = Path(directory) / "spoken.toml"
        for mode in ("failure", "lost"):
            scene.write_text(f'wav="{wav}"\nmodels="{models}"\nmic="{mode}"\n')
            output = call(
                "run", "--scenario", scene, *sys.argv[1:], "size:1200,760", "wait:0.5",
                "text:speilegg $", "tree", "keydown:Alt_L", "until:Choose microphone",
                "keyup:Alt_L", "still", "tree",
            )
            rows = [json.loads(row) for row in output.splitlines() if row.startswith("{")]
            before, after = [r["value"] for r in rows if r["role"] == "Terminal"]
            assert before == after, mode
            message = "Microphone lost" if mode == "lost" else "Microphone unavailable"
            assert any(message in r["name"] for r in rows), mode
            print("Microphone", mode, output.splitlines()[-1], flush=True)
        scene.write_text(
            f'wav="{wav}"\nmodels="{models}"\n[[turns]]\ndelay=4\n'
            'action={routine={drive="start",machine="speilegg",project="fern",text="Review",show=true}}\n'
        )
        output = call(
            "run", "--scenario", scene, *sys.argv[1:], "size:1200,760", "wait:0.5",
            "keydown:Alt_L", "keydown:Shift_L", "wait:3", "keyup:Shift_L", "keyup:Alt_L",
            "wait:3", "type:echo one", "state:w2:p1,idle", "wait:2", "type: two", "still", "tree",
        )
        print("Spoken order with typing", output.splitlines()[-1], flush=True)
        rows = [json.loads(row) for row in output.splitlines() if row.startswith("{")]
        assert any(r["role"] == "Terminal" and "echo one two" in r["value"] for r in rows)


def master_jump():
    with tempfile.TemporaryDirectory(dir=base) as directory:
        scene = Path(directory) / "jump.toml"
        start = 'drive="start",machine="speilegg",project="fern",text="Review"'
        show = "{" + start + ",show=true}"
        terminal = 'text:Try "explain this code"'
        link = "until:Open pane on speilegg"

        def run(order, action, *steps, setup="", delay=0):
            scene.write_text(f"{setup}\n[[turns]]\ndelay={delay}\naction={{{action}}}\n")
            output = call(
                "run", "--scenario", scene, *sys.argv[1:], "key:ctrl+shift+m",
                "type:" + order, "key:Return", *steps, "still", "tree",
            )
            print(order, output.splitlines()[-1], flush=True)
            return [json.loads(row) for row in output.splitlines() if row.startswith("{")]

        order = "Start Claude in fern and take me there"
        # No mock receipt. Keyboard focus must arrive during the wait.
        run(order, "routine=" + show, terminal, "type:hello", "text:hello", "key:ctrl+shift+m", link)
        run("Start Claude in fern", "routine={" + start + "}", link, "until:Message")
        rows = run(order, "routine=" + show, "type:keep", link, delay=1)
        assert any(r["name"] == "Message" and r["value"] == "keep" for r in rows)
        for decision in [("click:Approve",), ("type:yes", "key:Return")]:
            run(order, start + ",show=true", "until:Approve", *decision, terminal)
        run("Show my agent", 'drive="show",machine="speilegg",pane_id="w1:p1"', terminal,
            setup='panes=["claude idle",""]')
        run("Show the missing pane", 'drive="show",machine="speilegg",pane_id="w9:p1"',
            "text:may have closed", "until:Message")
        rows = run("Start two and show the second", "orders=[{" + start + "}," + show + "]",
                   "state:w3:p1,idle", terminal, setup="receipt_delay=0.2")
        assert any(r["role"] == "ListBoxOption" and r["name"].startswith("w3 fern") and r["selected"] for r in rows)


def master_shortcuts(name):
    def panes():
        return [(p["pane_id"], p.get("agent")) for p in json.loads(call("do", name, "status"))]

    before = panes()
    assert len(before) == 9 and ("w9:p1", "claude") in before, before
    call("do", name, "key:ctrl+shift+m", "type:keep", "still")
    for key in "xwdr":
        call("do", name, "key:ctrl+shift+" + key, "wait:0.3", "still")
        after = panes()
        assert after == before, (key, before, after)
        rows = [json.loads(row) for row in call("tree", name).splitlines()]
        assert any(r["name"] == "Message" and r["value"] == "keep" for r in rows), key
    call("do", name, "key:ctrl+shift+p", "still")
    rows = [json.loads(row) for row in call("tree", name).splitlines()]
    for label in ("close pane", "close workspace", "clear pane", "split vertical"):
        assert any(r["name"].lower() == label and r["disabled"] for r in rows), label
    call("do", name, "key:escape", "key:ctrl+shift+m")


def exercise(scene):
    name = call("start", "--scenario", scene, *sys.argv[1:])
    try:
        barrier.wait()
        steps = {
            "everything": ["state:w4:p1,blocked"],
            "many": ["state:w9:p1,working"],
            "long": ["wheel:up,2"],
            "approval": ["move:60,470"],
        }
        print(scene, name, call("do", name, *steps[scene], "still", "shot:proof"), flush=True)
        assert name in call("list").splitlines()
        if scene == "many":
            master_shortcuts(name)
        if scene == "approval":
            rows = [json.loads(row) for row in call("tree", name).splitlines()]
            assert any(
                row["name"] == "Approve" and row["role"] == "Button" and row["bounds"] for row in rows
            ), rows
            call("do", name, "until:Approve", "click:Deny")
    finally:
        call("stop", name)
    assert not (base / ("w-" + name)).exists()


if __name__ == "__main__":
    races()
    scenes()
    builds()
    beside_settings()
    repeatable()
    key_names()
    isolation()
    startup_error()
    master_repeat()
    master_jump()
    spoken_jump()
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        list(pool.map(exercise, ["everything", "many", "long", "approval"]))
    name = call("start", "--idle", "1", *sys.argv[1:])
    time.sleep(3)
    assert name not in call("list").splitlines()
    name = call("start", *sys.argv[1:])
    with subprocess.Popen([command, "do", name, "wait:60"]) as client:
        time.sleep(0.5)
        client.kill()
    time.sleep(2)
    assert name not in call("list").splitlines()
