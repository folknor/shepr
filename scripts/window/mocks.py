import fcntl
import http.server
import json
import os
import shutil
import socket
import subprocess
import termios
import threading
import time
import wave
from pathlib import Path


def api(method, **params):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(3)
        conn.connect(str(next(Path("/work").glob("shepr-dev/shepr.sock"))))
        conn.sendall(json.dumps({"id": "window", "method": method, "params": params}).encode() + b"\n")
        result = json.loads(conn.makefile().readline())
        if "error" in result:
            raise ValueError(result)
        return result["result"]


HOME = Path("/work")
PROGRAMS = ["claude", "codex", "agy", "deploy", "cowbell", "gh", "ssh", "terminal"]


def write(path, value):
    path = HOME / path
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(value if isinstance(value, str) else json.dumps(value))


def quotas(accounts):
    sources = []
    for index, account in enumerate(accounts):
        provider = account["provider"]
        token = "fixture-" + str(index)
        directory = HOME / ("." + provider)
        if any(s["provider"] == provider for s in sources):
            directory = HOME / token
        sources.append({"directory": str(directory), "provider": provider})
        problem = account.get("problem")
        if problem == "missing":
            continue
        if provider == "claude":
            data = {
                "claudeAiOauth": {
                    "accessToken": token,
                    "expiresAt": 1 if problem == "expired" else int(time.time() + 86400) * 1000,
                    "scopes": ["user:inference"] if problem == "scope" else [],
                }
            }
            path = directory / ".credentials.json"
        elif provider == "codex":
            data = {"tokens": {"access_token": token, "account_id": token}}
            path = directory / "auth.json"
        else:
            raise ValueError(provider)
        write(
            path, {"invalid": "{", "logout": {}, "key": {"OPENAI_API_KEY": "fixture"}}.get(problem, data)
        )
    write("state/shepr-dev/usage-sources.json", {"version": 1, "sources": sources})

    class Usage(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            token = self.headers["Authorization"].split()[-1]
            account = accounts[int(token.removeprefix("fixture-"))]
            reset = int(time.time()) + account.get("reset", 3600)
            used = account.get("used", 37)
            status = account.get("status", 200)
            if self.path.endswith("/profile"):
                data = {"account": {"uuid": token}, "organization": {"uuid": "studio"}}
            elif "wham" in self.path:
                data = {
                    "rate_limit": {
                        "primary_window": {
                            "used_percent": used,
                            "limit_window_seconds": 18000,
                            "reset_at": reset,
                        }
                    }
                }
            else:
                data = {"five_hour": {"utilization": used, "resets_at": reset}}
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(account.get("body", data)).encode())

    if accounts:
        server = http.server.HTTPServer(("127.0.0.1", 0), Usage)
        os.environ["SHEPR_DEV_USAGE_PORT"] = str(server.server_port)
        threading.Thread(target=server.serve_forever, daemon=True).start()


def microphone(scene):
    if "wav" in scene:
        with wave.open("input.wav") as wav:
            if (wav.getnchannels(), wav.getframerate(), wav.getsampwidth()) != (1, 16000, 2):
                raise ValueError("need mono 16 kHz PCM16 WAV")
            samples = wav.readframes(wav.getnframes())
        os.mkfifo("audio")
        write(
            ".asoundrc",
            'pcm.!default { type file slave.pcm "null" infile "/work/audio" file "/dev/null" format "raw" }',
        )

        def play():
            while True:
                with open("audio", "wb", buffering=0) as out:
                    start = time.monotonic()
                    i = 0
                    try:
                        while True:
                            out.write(samples[i : i + 640] or bytes(640))
                            i += 640
                            time.sleep(max(0, start + i / 32000 - time.monotonic()))
                    except BrokenPipeError:
                        pass

        threading.Thread(target=play, daemon=True).start()
    elif scene.get("mic") == "failure":
        write(
            ".asoundrc",
            'pcm.!default { type file slave.pcm "null" infile "/work/missing" file "/dev/null" }',
        )
    elif scene.get("mic") == "busy":
        # ALSA's file PCM opens infile at hw_params. An exclusive private
        # PTY makes that open fail with the kernel's real EBUSY.
        _master, slave = os.openpty()
        fcntl.ioctl(slave, termios.TIOCEXCL)
        write(
            ".asoundrc",
            f'pcm.!default {{ type file slave.pcm "null" infile "{os.ttyname(slave)}" file "/dev/null" }}',
        )
        # Both FDs stay open until the instance exits.


def restore_fixture():
    def workspace(number, name, **owner):
        pane = dict(cwd="/work/Programs/fern", public_number=1, label=None, **owner)
        return dict(
            id=f"w{number}", name=name, next_public_pane_number=2, layout={"Pane": pane},
            zoomed=False, focused=1, root_pane=1,
        )

    session = dict(source="shepr:codex", session_ref=dict(kind="id", value="fixture-session"))
    write("state/shepr-dev/session.json", dict(
        version=3, active=0,
        host_theme=dict(foreground=None, background=None, palette=[None] * 256),
        workspaces=[
            workspace(1, "Saved", agent_session=session),
            workspace(2, "Unknown", agent="claude"),
            workspace(3, "Terminal"),
        ],
    ))


def setup(scene):
    for program in PROGRAMS:
        (HOME / "mock" / program).symlink_to("/tools/program.py")
    write(".bashrc", "PS1='studio $ '\n: > /work/ready\n")
    write("config/shepr/client.toml", scene.get("client", ""))
    write("config/shepr/server.toml", scene.get("server", ""))
    write(
        "Programs/cowbell/cowbell.toml",
        "root='/work/Programs'\nuser='demo'\nhosts=['studio']\nrepos=['fern']\n",
    )
    write("Programs/deploy/deploy.toml", "[projects.fern]\ntype='rust'\nhost='studio'\n")
    write("config/hrafnar/config.toml", "[_hosts.studio]\n")
    for name in scene.get("projects", ["fern"]):
        (HOME / "Programs" / name).mkdir(parents=True, exist_ok=True)
    if scene.get("external"):
        write("config/hrafnar/config.toml", "[_defaults]\nclaude_token_command='/work/mock/login'\n")
        (HOME / "mock/login").symlink_to("/tools/program.py")
    if "agy" in scene:
        write(".gemini/antigravity-cli/antigravity-oauth-token", "fixture")
    if scene.get("restore"):
        restore_fixture()
    quotas(scene.get("accounts", []))
    microphone(scene)


def isolation(scene):
    for key in ("SSH_AUTH_SOCK", "DBUS_SESSION_BUS_ADDRESS", "SHEPR_SOCKET_PATH", "CLAUDE_CONFIG_DIR"):
        if key in os.environ:
            raise RuntimeError("inherited " + key)
    for path in (scene["canary"], "/run/user", "/dev/snd"):
        if Path(path).exists():
            raise RuntimeError("unexpected mount " + path)
    with socket.socket() as sock:
        sock.settimeout(1)
        if not sock.connect_ex(("127.0.0.1", scene["probe_port"])):
            raise RuntimeError("host loopback visible")
    for name in PROGRAMS:
        path = HOME / "mock" / name
        if shutil.which(name) != str(path):
            raise RuntimeError("unexpected program " + name)
        path.unlink()
        try:
            subprocess.run([name], check=False)
        except FileNotFoundError:
            pass
        else:
            raise RuntimeError("missing mock fell through " + name)
        finally:
            path.symlink_to("/tools/program.py")
