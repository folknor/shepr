"""Run both embedded commands with a single local observation per invocation."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time

claude = ["sh", "-c", sys.argv[1]]
codex = json.loads(sys.argv[2])
tag = "[shepr 12345678-1234-4321-8765-123456789abc] "
task = tag + "one\n\ttwo"
turn = "01a2b2f9-731d-7382-af7c-6d9f0c9193c5"
env = dict(os.environ, SHEPR_SOCKET_PATH="api", SHEPR_ENV="1",
           SHEPR_BUILD_PROFILE="release", SHEPR_PANE_ID="w1:p1")


def line(value):
    return (json.dumps(value) + "\n").encode()


def exchange(command, event, receipt, *, response=None, delivery=task, wake=False):
    stop = command == claude
    request_id = "claude-stop" if stop else "codex-turn"
    argv = command if stop else command + [json.dumps(event)]
    started = time.monotonic_ns()
    with subprocess.Popen(argv, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        if stop:
            child.stdin.write(line(event))
            child.stdin.close()
        with server.accept()[0] as api, socket.socket(socket.AF_UNIX) as feedback:
            api.settimeout(3)
            with api.makefile("rb") as stream:
                request = json.loads(stream.readline())
            assert request["id"] == request_id and request["method"] == "drive.observe"
            params = request["params"]
            assert params["receipt"] == receipt
            assert params["pane_id"] == "w1:p1"
            # Both agents order their turns by one clock that never steps back.
            assert started <= params["seq"] <= time.monotonic_ns()
            if stop:
                feedback.connect("\0shepr-drive-" + params["offer"])
                feedback.settimeout(3)
            else:
                assert params["session"] == turn
            api.sendall(response if response is not None else
                        line({"id": request_id, "result": {"type": "ok"}}))
            if stop and response is None:
                assert feedback.recv(1) == b"R"
                feedback.sendall(line(delivery))
        assert child.wait(timeout=3) == (2 if wake else 0)
        assert not child.stdout.read()
        assert child.stderr.read() == ((delivery + "\n").encode() if wake else b"")


with socket.socket(socket.AF_UNIX) as server:
    server.bind("api")
    server.listen()
    server.settimeout(3)
    stop = dict(session_id="session", prompt_id="prompt", hook_event_name="Stop",
                transcript_path="transcript")
    row = dict(type="user", isSidechain=False, sessionId="session", promptId="prompt",
               origin={"kind": "human"}, message={"content": task})
    transcript = Path("transcript")
    transcript.write_bytes(line(row))
    exchange(claude, stop, task, wake=True)
    exchange(claude, dict(stop, prompt_id="other"), None, wake=True)
    feedback = ('<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n'
                '<system-reminder>\nStop hook blocking error from command "Stop": '
                + task + "\n\n</system-reminder>")
    transcript.write_bytes(line(dict(row, origin={"kind": "task-notification"},
                                     message={"content": feedback})))
    exchange(claude, stop, task, wake=True)
    for response in (b"", b'{"id":"claude-stop","result":{"type":"ok"}}',
                     line({"id": "codex-turn", "result": {"type": "ok"}}),
                     line({"id": "claude-stop", "result": {}}),
                     line({"id": "claude-stop", "result": {"type": "ok"}, "error": {}})):
        exchange(claude, stop, task, response=response)

    event = {"type": "agent-turn-complete", "client": "codex-tui", "thread-id": turn,
             "turn-id": turn, "last-assistant-message": "done", "input-messages": [task]}
    exchange(codex, event, task)
    exchange(codex, event, task, response=line({"id": "codex-turn", "error": {}}))
    exchange(codex, event, task, response=b"")
    for invalid in ("[shepr draft", "[shepr " + turn + "] test", tag + " \t",
                    tag + "x\x80", tag + "x\0", tag + "a" + "\u00f8" * 2048):
        transcript.write_bytes(line(dict(row, message={"content": invalid})))
        exchange(claude, stop, None, delivery=invalid)
        event["input-messages"] = [task, invalid]
        exchange(codex, event, None)
    limit = tag + "\u00f8" * 2048
    exchange(claude, stop, None, delivery=limit, wake=True)
