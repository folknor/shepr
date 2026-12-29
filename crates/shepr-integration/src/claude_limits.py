"""Passive Claude status line. The shell bounds the whole command and silences failures."""
import json
import os
from pathlib import Path
import socket
import sys
import time


SOURCE = "shepr:claude"


def unambiguous(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate key")
    return obj


def read_object(stream):
    raw = stream.read(1048577)
    if len(raw) > 1048576:
        raise ValueError("oversized input")
    return json.loads(raw, object_pairs_hook=unambiguous)


def unchanged_login(config, project, pid):
    # /login removes the launch token in memory, invisible in proc environ.
    # Never open the saved login. Reject changes since launch, including
    # within the uncertainty of the start clock.
    proc = Path("/proc") / str(int(pid))
    ticks = int((proc / "stat").read_bytes().rsplit(b") ", 1)[1].split()[19])
    started = time.time() - time.clock_gettime(time.CLOCK_BOOTTIME) + ticks / os.sysconf("SC_CLK_TCK")
    try:
        login = (config / ".credentials.json").stat()
        if max(login.st_ctime, login.st_mtime) >= started - 1:
            return False
    except FileNotFoundError:
        pass
    args = (proc / "cmdline").read_bytes().split(b"\0")
    if any(arg.split(b"=", 1)[0] == b"--settings" for arg in args):
        return False
    # Settings can override the exec environment. Check key names only.
    managed = Path("/etc/claude-code")
    if (managed / "managed-settings.json").exists() or (managed / "managed-settings.d").exists():
        return False
    for path in (config / "settings.json", config / "settings.local.json",
                 project / ".claude/settings.json", project / ".claude/settings.local.json"):
        try:
            with path.open("rb") as stream:
                settings = read_object(stream)
        except FileNotFoundError:
            continue
        if any(k.startswith(("ANTHROPIC_", "CLAUDE_CODE_OAUTH", "CLAUDE_CODE_USE_", "CLAUDE_CONFIG_DIR"))
               for k in settings.get("env", {})):
            return False
    return True


def main(env):
    if (env.get("HRAFNAR_WORKER_RUN") or env.get("CLAUDE_JOB_DIR")
            or env.get("CLAUDE_CODE_SESSION_KIND") in ("bg", "daemon", "daemon-worker")
            or env.get("SHEPR_BUILD_PROFILE") != "release"):
        return
    data = read_object(sys.stdin.buffer)
    limits = data.get("rate_limits")
    if not isinstance(limits, dict):
        return
    params = {}
    for name in ("five_hour", "seven_day"):
        limit = limits.get(name)
        if not isinstance(limit, dict):
            continue
        used, reset = limit.get("used_percentage"), limit.get("resets_at")
        if (type(used) in (int, float) and 0 <= used <= 100
                and type(reset) is int and 0 < reset < 2**63):
            params[name] = dict(used_percentage=used, resets_at=reset)
    if not params or not unchanged_login(Path(__file__).parent.parent,
                                         Path(env["CLAUDE_PROJECT_DIR"]), env["CLAUDE_PID"]):
        return
    params.update(pane_id=env["SHEPR_PANE_ID"], source=SOURCE)
    request = dict(id="limits", method="pane.claude_limits", params=params)
    with socket.socket(socket.AF_UNIX) as api:
        api.settimeout(0.35)
        api.connect(env["SHEPR_SOCKET_PATH"])
        api.sendall((json.dumps(request) + "\n").encode())
        api.recv(1)  # Stay alive through the server's peer check.


main(os.environ)
