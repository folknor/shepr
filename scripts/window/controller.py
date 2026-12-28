"""Shared control socket for one private browser or GUI instance."""

import json
import os
import select
import socket
import subprocess
import threading
import time
from pathlib import Path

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


def watch(conn, done):
    # The caller keeps its end open until the response, even during long waits.
    while not done.is_set():
        if select.select([conn], [], [], 0.15)[0] and not done.is_set():
            os._exit(1)


def serve(initialize, step, shot, alive, initial=()):
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind("pending")
        listener.listen()
        os.rename("pending", "control")
        first = True
        while True:
            deadline = time.monotonic() + (10 if first else settings["idle"])
            while not select.select([listener], [], [], 0.2)[0]:
                if time.monotonic() >= deadline or (not first and not alive()):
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
                        steps = [*initial, *steps]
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
                        except (OSError, RuntimeError, subprocess.SubprocessError) as failure:
                            error += f" (capture failed: {failure})"
                done.set()
                conn.sendall(json.dumps({"error": error, "output": output}).encode() + b"\n")
                if action in ("run", "stop") or (first and error):
                    return
                first = False
