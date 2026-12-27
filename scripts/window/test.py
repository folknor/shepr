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

    with patch.object(window, "identity", side_effect=["a", "b", "b", "b", "b"]) as probe:
        stamp, _ = window.reconcile(Path)
        assert stamp == "b" and probe.call_count == 5
        assert probe.call_args.args == (Path("shepr"),)
    with patch.object(window, "identity", side_effect=map(str, range(16))):
        try:
            window.reconcile(Path)
        except ValueError as e:
            assert "tree is changing" in str(e)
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
    call("do", name, "key:Escape", "key:ctrl+shift+m")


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
    isolation()
    startup_error()
    master_repeat()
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
