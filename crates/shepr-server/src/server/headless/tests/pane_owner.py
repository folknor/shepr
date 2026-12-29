#!/usr/bin/python3 -I
"""Exercise the launcher's embedded Stop command as both owner and descendant."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

here = Path(__file__).parent
name = Path(__file__).name
assert not os.environ.get("HRAFNAR_WORKER_RUN")


def report(method, source="claude", **params):
    params.update(pane_id=os.environ["SHEPR_PANE_ID"], source="shepr:" + source)
    request = dict(id=str(os.getpid()), method="pane.report_agent" + method, params=params)
    for _ in range(3):
        with socket.socket(socket.AF_UNIX) as api:
            api.connect(os.environ["SHEPR_SOCKET_PATH"])
            api.sendall((json.dumps(request) + "\n").encode())
            result = json.loads(api.makefile("rb").readline())
        if not retry_requested():
            return result
    raise AssertionError("no owner evidence")


def retry_requested():
    try:
        (here / "retry").unlink()
        return True
    except FileNotFoundError:
        return False


def stop(reply, text, origin):
    row = dict(type="user", isSidechain=False, sessionId=session, promptId=reply,
               message=dict(content=text), origin=dict(kind=origin))
    transcript = here / "transcript"
    transcript.write_text(json.dumps(row) + "\n")
    event = dict(hook_event_name="Stop", session_id=session, prompt_id=reply,
                 transcript_path=str(transcript), last_assistant_message=reply)
    for _ in range(3):
        result = subprocess.run(["/bin/sh", "-c", command], input=json.dumps(event),
                                text=True, stderr=subprocess.PIPE, timeout=15)
        # Only a definite refusal before attribution permits another observation.
        if not retry_requested():
            return result
    raise AssertionError("no probe evidence")


if name == "claude" and len(sys.argv) == 1:
    child = dict(os.environ, CLAUDE_PID=str(os.getpid()))
    child.pop("CLAUDE_CODE_OAUTH_TOKEN", None)
    for overrides in ({}, {"HRAFNAR_WORKER_RUN": "1"}, {"CLAUDE_PID": "1"}):
        subprocess.run(["/usr/bin/python3", "-I", "-c", r"""
import json, os, socket
with socket.socket(socket.AF_UNIX) as api:
    api.connect(os.environ["SHEPR_SOCKET_PATH"])
    params = dict(pane_id=os.environ["SHEPR_PANE_ID"], source="shepr:claude",
                  seven_day=dict(used_percentage=95, resets_at=1798614000))
    api.sendall((json.dumps(dict(id="limits",method="pane.claude_limits", params=params)) + "\n").encode())
    api.recv(1024)
"""], env=dict(child, **overrides), check=True)
    time.sleep(15)
    sys.exit()


if name == "codex" and len(sys.argv) == 1:
    assert "result" in report("", "codex", agent_session_id="thread", state="working", seq=time.monotonic_ns())
    time.sleep(15)
    sys.exit()

session = sys.argv[2]
command = json.loads(sys.argv[4])["hooks"]["Stop"][0]["hooks"][0]["command"]
prompt = sys.argv[6]
chain = sys.argv[7:]
if not chain:
    assert "result" in report("_session", agent_session_id=session,
                              session_start_source="startup", seq=time.monotonic_ns())
    for path in [["claude"], ["codex", "claude", "wrapper", "claude"]]:
        subprocess.run([here / path[0], *sys.argv[1:7], *path], check=True)
    first = stop("first", prompt, "human")
    assert first.returncode == 2
    feedback = ('<task-notification>\n<summary>Stop hook feedback</summary>\n'
                '</task-notification>\n<system-reminder>\n'
                'Stop hook blocking error from command "Stop": '
                + first.stderr.removesuffix("\n") + '\n\n</system-reminder>')
    stop("second", feedback, "task-notification")
elif len(chain) > 1:
    subprocess.run([here / chain[1], *sys.argv[1:7], *chain[1:]], check=True)
else:
    assert "error" in report("_session", agent_session_id="nested",
                             session_start_source="resume", seq=time.monotonic_ns())
    assert "error" in report("", state="working", seq=time.monotonic_ns())
    # Even an exact copy of the outer submission cannot prove its receipt.
    assert stop("nested", prompt, "human").returncode == 0
