"""Instance controller, executed only inside the private namespaces."""

import ctypes
import json
import os
import re
import select
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, "/tools")
import mocks
import preview_gui

settings = json.loads(Path("scenario").read_text())
scenario = settings["scenario"]
output = []


def until(check, reason, timeout=12):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.09)
    raise TimeoutError(reason)


def run(*args):
    return subprocess.check_output(list(map(str, args)), text=True, timeout=15).strip()


def x(*args):
    return run("xdotool", *args)


# xdotool can exit successfully for an unknown name. Resolve the entire
# chord before sending any part, especially for keydown.
x11 = ctypes.CDLL("libX11.so.6")
xkb = ctypes.CDLL("libxkbcommon.so.0")
aliases = {
    "ctrl": "Control_L", "control": "Control_L", "shift": "Shift_L",
    "alt": "Alt_L", "super": "Super_L", "win": "Super_L", "meta": "Meta_L",
    "enter": "Return", "esc": "Escape", "del": "Delete", "ins": "Insert",
    "pageup": "Prior", "pgup": "Prior", "pagedown": "Next", "pgdn": "Next",
}


def key_name(name):
    # Keep exact X11 spellings, including the distinction between a and A.
    if name and "\0" not in name:
        raw = name.encode()
        if x11.XStringToKeysym(raw):
            return name
        if alias := aliases.get(name.lower()):
            return alias
        symbol = xkb.xkb_keysym_from_name(raw, 1)  # XKB_KEYSYM_CASE_INSENSITIVE
        buf = ctypes.create_string_buffer(128)
        if symbol and xkb.xkb_keysym_get_name(symbol, buf, len(buf)) > 0:
            if x11.XStringToKeysym(buf.value):
                return buf.value.decode()
    raise ValueError(f"unknown key {name!r}")


def inspect():
    tree = json.loads(run("shepr-gui", "tree"))
    if tree.get("error"):
        raise RuntimeError(tree["error"])
    return tree


def nodes():
    tree = inspect()
    focus = tree["active_descendant_focus"] or tree["gpui_focus"]
    names = {}
    for key, node in tree["nodes"].items():
        aria = node["aria"]
        if "label" in aria and node.get("bounds"):
            names.setdefault(aria["label"], []).append(node["bounds"])
        yield {
            "id": key,
            "role": aria["role"],
            "name": aria.get("label", ""),
            "value": aria.get("value", ""),
            "bounds": node.get("bounds"),
            "focused": key == focus,
            "selected": aria.get("selected"),
            "disabled": aria.get("disabled", False),
        }

    for i, item in enumerate(tree["painted"]):
        left, top, right, bottom = item["bounds"]
        x, y = (left + right) / 2, (top + bottom) / 2
        if item["text"].strip() and not any(
            a <= x <= c and b <= y <= d for a, b, c, d in names.get(item["text"], [])
        ):
            yield {
                "id": f"text-{i}",
                "role": "Label",
                "name": item["text"],
                "bounds": item["bounds"],
                "disabled": False,
                "value": "",
            }


def locate(name):
    found = [n for n in nodes() if n["name"] == name]
    if len(found) > 1:
        raise ValueError(f"ambiguous {name!r}: {found}")
    return found and found[0]


def point(value):
    if re.fullmatch(r"\d+,\d+", value):
        return list(map(int, value.split(",")))
    node = locate(value)
    if not node or node["disabled"] or not node["bounds"]:
        raise ValueError(f"no enabled target {value!r}: {node}")
    a, b, c, d = node["bounds"]
    return [int((a + c) / 2), int((b + d) / 2)]


def shot(label):
    if not re.fullmatch(r"[\w.-]+", label):
        raise ValueError("invalid picture name")
    path = Path("report", label + ".png")
    if path.exists():
        path = path.with_stem(label + str(time.time_ns()))
    run("shepr-gui", "shot", "--output", path.absolute())
    output.append(settings["report"] + "/" + path.name)


def still():
    previous = None

    def same():
        nonlocal previous
        path = Path("probe.png")
        path.unlink(missing_ok=True)
        try:
            run("shepr-gui", "shot", "--output", path.absolute())
        except subprocess.CalledProcessError:
            return False
        current = path.read_bytes()
        matched = current == previous
        previous = current
        return matched

    until(same, "window did not settle")


def panes():
    return [p for w in mocks.api("drive.list")["workspaces"] for p in w["panes"]]


def step(spec):
    op, _, arg = spec.partition(":")
    clicks = {"click": 1, "double": 2, "triple": 3, "right": 1}
    if op in clicks or op == "move":
        x("mousemove", "--window", window, *point(arg))
        if op in clicks:
            x("click", "--repeat", clicks[op], "--delay", 70, 3 if op == "right" else 1)
    elif op == "drag":
        a, b, c, d = map(int, arg.split(","))
        x("mousemove", "--window", window, a, b, "mousedown", 1)
        try:
            for i in range(1, 11):
                x("mousemove", "--window", window, a + (c - a) * i // 10, b + (d - b) * i // 10)
                time.sleep(0.02)
        finally:
            x("mouseup", 1)
    elif op == "wheel":
        direction, _, count = arg.partition(",")
        x("click", "--repeat", int(count or 1), {"up": 4, "down": 5, "left": 6, "right": 7}[direction])
    elif op in ("down", "up"):
        x("mouse" + op, int(arg))
    elif op in ("key", "keydown", "keyup"):
        x(op, "+".join(key_name(name) for name in arg.split("+")))
    elif op == "type":
        x("type", "--delay", 24, "--", arg)
    elif op == "size":
        x("windowsize", window, *map(int, arg.split(",")))
    elif op == "wait":
        time.sleep(float(arg))
    elif op == "until":
        until(lambda: locate(arg), "missing " + arg)
    elif op == "text":
        until(lambda: any(arg in n["name"] or arg in n["value"] for n in nodes()), "missing text " + arg)
    elif op == "state":
        pane, state = arg.split(",")
        until(lambda: any(p["pane_id"] == pane and p["state"] == state for p in panes()), spec)
    elif op == "fullscreen" and scenario.get("preview"):
        Path("fullscreen").touch()
    elif op == "isolation":
        mocks.isolation(scenario)
    elif op == "tree":
        output.extend(json.dumps(n, ensure_ascii=False) for n in nodes())
    elif op == "status":
        output.append(json.dumps(panes()))
    elif op == "still":
        still()
    elif op == "shot":
        shot(arg or "window")
    else:
        raise ValueError("unknown step " + op)


def initialize():
    global window, gui
    mocks.setup(scenario)
    if scenario.get("preview"):
        preview_gui.sample(Path("/work"))
    gui = subprocess.Popen(["shepr-gui"])

    def visible():
        if gui.poll() is not None:
            raise RuntimeError(f"GUI exited {gui.returncode}")
        try:
            return x("search", "--onlyvisible", "--name", "^shepr").splitlines()[0]
        except subprocess.CalledProcessError:
            return None

    window = until(visible, "no shepr window", 30)
    x("windowfocus", window)
    deadline = time.monotonic() + 15
    while True:
        if gui.poll() is not None:
            raise RuntimeError(f"GUI exited {gui.returncode}")
        try:
            tree = inspect()
        except subprocess.CalledProcessError as e:
            if time.monotonic() >= deadline:
                raise RuntimeError(e.output) from e
        else:
            issues = [tree[k] for k in ("startup", "layout_error", "status") if tree.get(k)]
            if not issues and "terminal" in tree["nodes"] and Path("ready").exists():
                break
            if time.monotonic() >= deadline or tree.get("layout_error") or tree.get("startup"):
                raise RuntimeError(" | ".join(issues) or "no first pane")
        time.sleep(0.15)
    still()
    for i, pane in enumerate(scenario.get("panes", [])):
        if i:
            step("click:+")
            step("type:" + str(i + 1))
            step("key:Return")
            still()
            until(lambda count=i: len(panes()) > count, "workspace did not open")
        if pane:
            step("type:" + pane)
            step("key:Return")
            still()
    for spec in scenario.get("steps", []):
        step(spec)


def watch(conn, done):
    # The caller keeps its end open until the response, even during long waits.
    while not done.is_set():
        if select.select([conn], [], [], 0.15)[0] and not done.is_set():
            os._exit(1)


def serve():
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind("pending")
        listener.listen()
        os.rename("pending", "control")
        first = True
        while True:
            deadline = time.monotonic() + (10 if first else settings["idle"])
            while not select.select([listener], [], [], 0.2)[0]:
                if time.monotonic() >= deadline or (not first and gui.poll() is not None):
                    return
            with listener.accept()[0] as conn:
                conn.settimeout(5)
                action, *steps = json.loads(conn.makefile("rb").readline())
                done = threading.Event()
                threading.Thread(target=watch, args=(conn, done), daemon=True).start()
                output.clear()
                error = None
                spec = "startup"
                try:
                    if first:
                        initialize()
                    if action in ("tree", "shot"):
                        steps = [action]
                    if action == "run":
                        steps += ["still", "shot:final"]
                    for spec in steps:
                        step(spec)
                except (
                    OSError,
                    ValueError,
                    KeyError,
                    IndexError,
                    RuntimeError,
                    subprocess.SubprocessError,
                ) as e:
                    error = f"{spec}: {e}"
                    if isinstance(e, subprocess.CalledProcessError):
                        error += str(e.output)
                    if spec == "startup":
                        error += " (see " + settings["report"] + "/log)"
                    else:
                        try:
                            shot("failure")
                        except (OSError, subprocess.SubprocessError) as failure:
                            error += f" (capture failed: {failure})"
                done.set()
                conn.sendall(json.dumps({"error": error, "output": output}).encode() + b"\n")
                if action in ("run", "stop") or (first and error):
                    return
                first = False


with preview_gui.display("/work") as env:
    os.environ.update(env)
    serve()
