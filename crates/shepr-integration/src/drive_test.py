"""Run both embedded commands with a single local observation per invocation."""
import json
import os
from pathlib import Path
import select
import shlex
import socket
import subprocess
import sys
import time

claude = ["sh", "-c", sys.argv[1]]
codex = json.loads(sys.argv[2])
fixture = json.loads(sys.stdin.buffer.readline())
task = fixture["task"]
turn = "01a2b2f9-731d-7382-af7c-6d9f0c9193c5"
env = dict(os.environ, SHEPR_SOCKET_PATH="api", SHEPR_ENV="1",
           SHEPR_BUILD_PROFILE="release", SHEPR_PANE_ID="w1:p1")


for marker in ("CLAUDE_JOB_DIR", "CLAUDE_CODE_SESSION_KIND", "CURSOR_VERSION",
               "HRAFNAR_WORKER_RUN"):
    env.pop(marker, None)


def excluded(command, event, **markers):
    argv = command if command == claude else command + [json.dumps(event)]
    child = subprocess.run(argv, env=dict(env, **markers), input=line(event),
                           capture_output=True, timeout=3, check=True)
    assert not child.stdout and not child.stderr
    # A connection would remain queued even after the hook times out.
    server.setblocking(False)
    try:
        server.accept()
        raise AssertionError("excluded event reported")
    except BlockingIOError:
        pass
    finally:
        server.settimeout(3)


def line(value):
    return (json.dumps(value) + "\n").encode()


def exchange(command, event, receipt, *, response=None, delivery=task, wake=False, delayed=False, expire=False):
    stop = command == claude
    request_id = "claude-stop" if stop else "codex-turn"
    argv = command if stop else command + [json.dumps(event)]
    if expire:
        # Shorten only the fixture's lifetime. Keep the actual socket waits.
        argv = shlex.split(claude[-1].split("\n", 1)[1])[1:]
        argv[3] = argv[3].replace('DRIVE["lifetime"]', '1')
    started = time.monotonic_ns()
    with subprocess.Popen(argv, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        if stop:
            child.stdin.write(line(event))
            child.stdin.close()
        with server.accept()[0] as api, socket.socket(socket.AF_UNIX) as feedback:
            api.settimeout(3)
            with api.makefile("rb") as stream:
                wire = stream.readline()
                assert len(wire) <= fixture["request_bytes"]
                request = json.loads(wire)
            assert request["id"] == request_id and request["method"] == "drive.observe"
            params = request["params"]
            assert params["receipt"] == receipt
            if stop and "last_assistant_message" in event:
                assert params["reply"] is None and params["reply_omitted"] is True
            else:
                assert "reply_omitted" not in params
            assert params["pane_id"] == "w1:p1"
            # Both agents order their turns by one clock that never steps back.
            assert started <= params["seq"] <= time.monotonic_ns()
            if stop:
                feedback.connect(fixture["address"] + params["offer"])
                feedback.settimeout(3)
            else:
                assert params["session"] == turn
            if delayed:
                assert not select.select([feedback], [], [], 0.1)[0]
            if response is None:
                sys.stdout.buffer.write(wire)
                sys.stdout.buffer.flush()
                ack = sys.stdin.buffer.readline()
                assert ack
                api.sendall(ack)
            else:
                api.sendall(response)
            if stop and response is None:
                assert feedback.recv(1) == b"R"
                if expire:
                    assert feedback.recv(1) == b""
                else:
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
    for marker in ({"CURSOR_VERSION": ""}, {"CURSOR_VERSION": "1"},
                   {"CLAUDE_JOB_DIR": "job"}, {"HRAFNAR_WORKER_RUN": turn},
                   {"SHEPR_BUILD_PROFILE": "dev"},
                   {"SHEPR_ENV": ""}, *({"CLAUDE_CODE_SESSION_KIND": kind}
                                        for kind in ("bg", "daemon", "daemon-worker"))):
        excluded(claude, stop, **marker)
    excluded(claude, dict(stop, cursor_version=None))
    excluded(claude, dict(stop, agent_id="child"))
    excluded(claude, dict(stop, padding="x" * (4 * 1048576)))
    exchange(claude, stop, task, wake=True, delayed=True)
    exchange(claude, stop, task, expire=True)
    env["HRAFNAR_WORKER_RUN"] = ""
    exchange(claude, stop, task, wake=True)
    del env["HRAFNAR_WORKER_RUN"]
    cap = fixture["request_bytes"]
    for reply in ("x" * (cap + 1), "\u00f8" * (cap // 2), "\x01" * (cap // 6)):
        exchange(claude, dict(stop, last_assistant_message=reply), task, wake=True)
    surrogate = dict(stop, last_assistant_message="a\ud800b")
    child = subprocess.Popen(claude, env=env, stdin=subprocess.PIPE)
    child.stdin.write(line(surrogate))
    child.stdin.close()
    with server.accept()[0] as api, api.makefile("rb") as stream:
        assert json.loads(stream.readline())["params"]["reply"] == "a?b"
        api.sendall(line({"id": "claude-stop", "error": {}}))
    child.wait(timeout=3)
    for tail in (b'{"partial":', b'broken\n', line({"padding": "a" * 1048576})):
        transcript.write_bytes(line(row) + tail)
        exchange(claude, stop, None, wake=True)
    transcript.write_bytes(line(row))
    exchange(claude, dict(stop, prompt_id="other"), None, wake=True)
    feedback = ('<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n'
                '<system-reminder>\nStop hook blocking error from command "Stop": '
                + task + "\n\n</system-reminder>")
    transcript.write_bytes(line(dict(row, origin={"kind": "task-notification"},
                                     message={"content": feedback})))
    exchange(claude, stop, task, wake=True)
    for incomplete in (feedback.removesuffix("\n\n</system-reminder>"),
                       feedback + " ", feedback.replace(task, task + " ")):
        transcript.write_bytes(line(dict(row, origin={"kind": "task-notification"},
                                         message={"content": incomplete})))
        exchange(claude, stop, task + " " if task + " " in incomplete else None, wake=True)
    notice = dict(row, origin={"kind": "task-notification"},
                  message={"content": "<task-notification>\n<summary>Build finished</summary>\n</task-notification>"})
    transcript.write_bytes(line(row) + line(notice))
    exchange(claude, stop, task, wake=True)
    for response in (b"", b'{"id":"claude-stop","result":{"type":"ok"}}',
                     b'{"id":"x","id":"claude-stop","result":{"type":"ok"}}\n',
                     b'{"id":"claude-stop","result":{"type":"x","type":"ok"}}\n',
                     line({"id": "codex-turn", "result": {"type": "ok"}}),
                     line({"id": "claude-stop", "result": {}}),
                     line({"id": "claude-stop", "result": {"type": "ok"}, "error": {}})):
        exchange(claude, stop, task, response=response)

    event = {"type": "agent-turn-complete", "client": "codex-tui", "thread-id": turn,
             "turn-id": turn, "last-assistant-message": "done", "input-messages": [task]}
    for key in ("thread-id", "turn-id"):
        for identifier in (turn.upper(), turn.replace("-7", "-4"), turn.replace("-af", "-ff")):
            excluded(codex, dict(event, **{key: identifier}))
        excluded(codex, {k: v for k, v in event.items() if k != key})
    excluded(codex, dict(event, client="auxiliary"))
    excluded(codex, event, HRAFNAR_WORKER_RUN=turn)
    env["HRAFNAR_WORKER_RUN"] = ""
    exchange(codex, event, task)
    del env["HRAFNAR_WORKER_RUN"]
    exchange(codex, event, task)
    exchange(codex, event, task, response=line({"id": "codex-turn", "error": {}}))
    exchange(codex, event, task, response=b"")
    for message, valid in fixture["cases"] + [["[shepr draft", False]]:
        receipt = message if valid else None
        transcript.write_bytes(line(dict(row, message={"content": message})))
        exchange(claude, stop, receipt, delivery=message, wake=valid)
        event["input-messages"] = [task, message]
        exchange(codex, event, receipt)
