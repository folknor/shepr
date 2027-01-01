"""Local browser checks. Pass --bin DIR to reuse matching debug programs."""

import argparse
import concurrent.futures
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

tool = Path(__file__).resolve().parents[1] / "web.py"
sys.dont_write_bytecode = True
sys.path.insert(0, str(tool.parent))
import window

base = window.harness_base(web=True)
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--bin")
engine = parser.add_mutually_exclusive_group()
engine.add_argument("--browser", choices=("chromium", "firefox", "webkit"))
engine.add_argument("--firefox-dir")
parser.add_argument("--audio", action="store_true", help="also run local speech tests")
args = parser.parse_args()
build = ["--bin", args.bin] if args.bin else []
if args.browser:
    build += ["--browser", args.browser]
if args.firefox_dir:
    build += ["--firefox-dir", args.firefox_dir]


def call(*command):
    return subprocess.check_output([tool, *command], text=True).strip()


def run(*steps):
    result = call("run", *build, *steps)
    picture = Path(result.splitlines()[-1])
    assert picture.name == "final.png" and picture.stat().st_size, result
    print(picture, flush=True)
    return result


def shared_target():
    with tempfile.TemporaryDirectory(dir=base) as directory:
        shared = Path(directory) / "build"
        shared.mkdir()
        for checkout in ("one", "two"):
            root = Path(directory) / checkout
            scripts = root / "scripts"
            scripts.mkdir(parents=True)
            (root / "target").symlink_to(shared)
            for script in (tool, tool.with_name("window.py")):
                shutil.copy(script, scripts)
            for name in ("web", "window"):
                local = root / ".local" / ("dev-" + name)
                stale = local / "w-abcdefgh"
                stale.mkdir(parents=True)
                (stale / "lease").touch()
                subprocess.run([sys.executable, scripts / (name + ".py"), "list"], check=True)
                assert not stale.exists()
        assert not list(shared.iterdir())


def isolation():
    with tempfile.TemporaryDirectory(dir=base) as directory, socket.socket() as host:
        host.bind(("127.0.0.1", 0))
        host.listen()
        path = Path(directory) / "private.toml"
        path.write_text(f'probe_port={host.getsockname()[1]}\ncanary="{directory}"\n')
        run("--scenario", path, "isolation", "check-deploy", "turns:0", "tree")


def controls():
    name = call("start", *build, "--scenario", "many")
    try:
        assert name in call("list").splitlines()
        tree = call("do", name, "tap:Fleet", "text:w9:p1", "tree")
        assert "w1:p1" in tree, tree
        assert "claude" in call("logs", name)
        call("do", name, "tap:Workspace 7 Terminal w7:p1", "tap:Take over")
        paste = ("tap:textbox=Pane draft", "type:echo geometry-$COLUMNS-$LINES", "tap:Paste", "tap:Enter")
        first = call("do", name, *paste, "still", "tree")
        size = re.search(r"geometry-\d+-\d+", first)
        assert size, first
        call("do", name, "tap:Release", "size:844,390", "still", "shot:wide", "tap:Take over")
        second = call("do", name, *paste, "still", "tree")
        assert second.count(size.group()) == 2, second
        call("do", name, "large-paste")
        # An Enter tapped behind a paste that is refused must never arrive.
        call("do", name, "reject-paste", "tap:textbox=Pane draft", "type:echo refused-$((40+2))",
             "tap:Paste", "tap:Enter", "reject-now", "text:Input not queued", "tap:Enter")
        refused = call("do", name, "still", "tree")
        assert "refused-42" not in refused, refused
        call("do", name, "tap:Usage", "until:heading=Limits left", "tap:Fleet", "text:w9:p1")
        call("do", name, "tap:Workspace 7 Terminal w7:p1", "until:Take over", "tap:Back")
        bad = subprocess.run([tool, "do", name, "unknown"], capture_output=True, text=True)
        assert bad.returncode and "unknown step" in bad.stderr, bad
        assert (base / name / "failure.png").is_file()
        call("do", name, "tap:Master", "still")
        assert (base / name / "wide.png").is_file()
    finally:
        call("stop", name)
    assert not (base / ("w-" + name)).exists()


def idle():
    name = call("start", *build, "--idle", "1")
    for _ in range(40):
        if not (base / ("w-" + name)).exists():
            return
        time.sleep(0.1)
    raise AssertionError("private browser outlived idle expiry")


def usage():
    tree = run("--scenario", "everything", "fill:Keep my draft", "tap:Usage",
               "until:heading=Limits left", "text:37%", "text:78%",
               "until:progressbar=agy Gemini 5h remaining", "tree", "shot:usage",
               "offline", "text:Waiting for readings", "tree",
               "online", "text:37%", "tap:Master", "tree", "turns:0")
    assert 'button "Usage" [pressed]' in tree and "Keep my draft" in tree, tree
    assert "Resets in" in tree and "speilegg" in tree, tree
    assert "codex-resets.com" not in tree, tree
    for label in ["Claude 5h", "Codex 5h", "agy Gemini 5h"]:
        assert tree.count(f'progressbar "{label} remaining"') == 1, tree
    with tempfile.TemporaryDirectory(dir=base) as directory:
        path = Path(directory) / "reset.toml"
        path.write_text('accounts=[{provider="codex",used=22}]\ncodex_reset={seconds=5400}\n')
        tree = run("--scenario", path, "--size", "320x640", "tap:Usage",
                   "text:Codex reset", "text:in 1h 30m", "text:78%", "tree",
                   "offline", "text:Waiting for readings", "tree")
        assert tree.count('link "codex-resets.com"') == 1, tree


def follow():
    with tempfile.TemporaryDirectory(dir=base) as directory:
        path = Path(directory) / "follow.toml"
        path.write_text(
            '[[turns]]\n'
            'action = {drive="start", machine="speilegg", project="fern", '
            'text="Review the tests", show=true}\n'
        )
        tree = run("--scenario", path, "fill:Start the agent and open its pane",
                   "tap:Send", "tap:Approve", "text:Claude Code", "until:Take over",
                   "tree", "shot:agent", "reload", "text:Start the agent and open its pane", "still", "tree")
        assert tree.count('button "Take over"') == 1, tree
        # A first frame that arrives after the owner began typing stays put.
        run("--scenario", path, "hold-frame", "fill:Start the agent and open its pane",
            "tap:Send", "tap:Approve", "late-frame")


def speech():
    run("--scenario", "audio", "loss:muted", "tap:Record", "text:Microphone interrupted", "turns:0")
    run("--scenario", "audio", "tap:Record", "until:Stop", "text:Norges posisjon",
        "loss:gap", "text:Microphone interrupted", "turns:0")
    run("--scenario", "audio", "tap:Record", "until:Stop", "text:Norges posisjon",
        "loss:drain", "tap:Stop", "text:Microphone interrupted", "wait:3", "turns:0")
    run("--scenario", "audio", "tap:Record", "until:Stop", "wait:5", "text:Norges posisjon", "shot:preview",
        "tap:Stop", "text:Norges posisjon", "text:Ready.", "turns:1")
    tree = run("--scenario", "audio", "fill:Original draft", "tap:Record", "until:Stop",
               "wait:1", "tap:Cancel", "wait:1", "turns:0", "tree")
    assert "Original draft" in tree and "Review transcript" not in tree, tree
    tree = run("--scenario", "audio", "fill:Keep this", "tap:Fleet", "tap:work Terminal w1:p1",
               "tap:Take over", "tap:Record", "until:Stop", "text:Norges posisjon",
               "tap:Master", "text:Pane transcript", "turns:0", "tree")
    assert "Keep this" in tree and "Norges posisjon" in tree and "Add to draft" not in tree, tree
    run("--scenario", "audio", "tap:Record", "until:Stop", "offline", "wait:1",
        "online", "wait:3", "turns:0")
    run("--scenario", "audio", "tap:Record", "until:Stop", "wait:5",
        "drop:final", "tap:Stop", "dropped", "wait:3", "turns:0")


if __name__ == "__main__":
    base.mkdir(exist_ok=True, parents=True)
    shared_target()
    isolation()
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        futures = [pool.submit(test) for test in [idle, controls]]
        for future in futures:
            future.result()
    usage()
    run("--scenario", "approval", "until:Approve", "proposal-visibility", "tap:Deny", "text:Denied", "turns:1")
    tree = run("--scenario", "approval", "deny-elsewhere", "text:Denied", "turns:1", "tree")
    assert 'button "Approve"' not in tree and 'button "Deny"' not in tree, tree
    run("tap:Record", "text:Microphone permission denied", "turns:0")
    decisions = Path(__file__).with_name("decisions.json").read_text()
    run("pane-transcripts:" + decisions, "pane-opening", "paste-order", "build-binding", "turns:0")
    run("fill:Hello", "master-errors", "turns:0")
    run("fill:Hello", "turn-press", "turns:0")
    run("--scenario", "long", "until:heading=Review of fern", "until:heading=Results",
        "until:columnheader=Outcome", "until:cell=Waiting", "turns:1")
    for mode in ("buffer", "error"):
        run("fill:Hello", f"read-race:{mode}", "turns:0")
    run("fill:Hello", "read-race:send", "text:Ready.", "turns:1")
    tree = run("fill:Hello", "drop:accepted", "tap:Send", "dropped", "text:Ready.",
               "text:Delivery unknown", "until:Checked", "turns:1", "tree")
    assert 'button "Send" [disabled]' in tree and 'button "Record" [disabled]' in tree, tree
    run("fill:Hello", "silent:accepted", "tap:Send", "dropped", "text:Delivery unknown",
        "text:Ready.", "turns:1")
    follow()
    if args.audio:
        speech()
