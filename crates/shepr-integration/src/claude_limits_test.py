"""Exercise the release command against an isolated socket and settings."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys

config = Path(sys.argv[1])
command = json.loads((config / "settings.json").read_text())["statusLine"]["command"]
env = dict(PATH="/usr/bin:/bin", HOME=str(config.parent), CLAUDE_PID=str(os.getpid()),
           CLAUDE_PROJECT_DIR=str(config.parent), SHEPR_SOCKET_PATH=sys.argv[2],
           SHEPR_PANE_ID="w1:p1", SHEPR_BUILD_PROFILE="release")
week = dict(used_percentage=95, resets_at=1798614000)
five = dict(used_percentage=2.5, resets_at=1798610000)


def run(limits, expected=None, **extra):
    with subprocess.Popen(["/bin/sh", "-c", command], env=dict(env, **extra),
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as p:
        p.stdin.write(json.dumps(dict(session_id="private", rate_limits=limits)).encode())
        p.stdin.close()
        if expected:
            with server.accept()[0] as peer:
                peer.settimeout(2)
                request = json.loads(peer.makefile("rb").readline())
                assert request == dict(id="limits", method="pane.claude_limits",
                                       params=dict(expected, pane_id="w1:p1", source="shepr:claude"))
                peer.sendall(b"ok")
        assert p.wait(timeout=3) == 0
        assert not p.stdout.read() and not p.stderr.read()
        server.setblocking(False)
        try:
            server.accept()
            raise AssertionError("unexpected report")
        except BlockingIOError:
            pass
        server.settimeout(2)


with socket.socket(socket.AF_UNIX) as server:
    server.bind(sys.argv[2])
    server.listen()
    server.settimeout(2)
    run(None)
    run(dict(seven_day=week), CLAUDE_CONFIG_DIR="")
    run(dict(seven_day=week), CLAUDE_CONFIG_DIR="relative")
    run(dict(seven_day=week), dict(seven_day=week), CLAUDE_CONFIG_DIR="~/" + config.name)
    run(dict(seven_day=dict(week, private="no"), five_hour=None), dict(seven_day=week))
    run(dict(five_hour=five, seven_day=dict(week, used_percentage=True)), dict(five_hour=five))
    run(dict(seven_day=week), HRAFNAR_WORKER_RUN="1")
    run(dict(seven_day=week), SHEPR_BUILD_PROFILE="dev")
    run(dict(seven_day=week), CLAUDE_CODE_SESSION_KIND="bg")
    (config / "settings.local.json").write_text('{"env":{"ANTHROPIC_AUTH_TOKEN":"fixture"}}')
    run(dict(seven_day=week))
    (config / "settings.local.json").unlink()
    (config / ".credentials.json").touch()
    run(dict(seven_day=week))
