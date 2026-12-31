import http.server
import json
import os
import shutil
import socket
import subprocess
import threading
import time
from pathlib import Path

from pulse import microphone

# A scenario without machines keeps the one name Master needs.
HOST = socket.gethostname()
# What the mock login command prints. A pane has to run Claude with the same
# token before shepr takes limits from its replies.
TOKEN = "fixture-external-0000000000000000"
HUES = ["green", "blue", "purple", "orange", "cyan", "magenta", "yellow", "red"]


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


def quotas(accounts, scheduled):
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

    announcement = None
    if scheduled is not None:
        when = None
        if "seconds" in scheduled:
            at = time.time() + scheduled["seconds"]
            when = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(at))
        announcement = dict(status="scheduled", reset_type=scheduled.get("kind", "regular"), scheduled_for=when)

    class Usage(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path == "/https://codex-resets.com/api/v1/status":
                for name in ("Authorization", "ChatGPT-Account-Id", "Cookie"):
                    assert name not in self.headers, name
                if self.headers.get("If-None-Match") == '"schedule"':
                    self.send_response(304)
                    self.end_headers()
                    return
                data = dict(scheduled_reset=announcement, latest_reset={"id": "old"},
                            active_watch={"level": "strong", "reset_chance_percent": 99})
                self.send_response(200)
                self.send_header("ETag", '"schedule"')
                self.send_header("Cache-Control", "public, max-age=14400, s-maxage=60")
                self.end_headers()
                self.wfile.write(json.dumps(dict(meta={"api_version": "v1"}, data=data)).encode())
                return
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
                            "limit_window_seconds": account.get("window", 18000),
                            "reset_at": reset,
                        }
                    }
                }
            else:
                data = {"five_hour": {"utilization": used, "resets_at": reset}}
            self.send_response(status)
            self.end_headers()
            self.wfile.write(json.dumps(account.get("body", data)).encode())

    server = http.server.HTTPServer(("127.0.0.1", 0), Usage)
    os.environ["SHEPR_DEV_USAGE_PORT"] = str(server.server_port)
    threading.Thread(target=server.serve_forever, daemon=True).start()


def restore_fixture(commands=()):
    def workspace(number, name, **owner):
        pane = dict(cwd="/work/Programs/fern", public_number=1, label=None, **owner)
        return dict(
            id=f"w{number}", name=name, next_public_pane_number=2, layout={"Pane": pane},
            zoomed=False, focused=1, root_pane=1,
        )

    session = dict(source="shepr:codex", session_ref=dict(kind="id", value="fixture-session"))
    if commands:
        # The browser can inspect a populated fleet before taking over a pane.
        with Path(".bashrc").open("a") as shell:
            shell.write('case "$SHEPR_PANE_ID" in\n')
            for index, command in enumerate(commands, start=1):
                if command:
                    shell.write(f"w{index}:p1) {command} ;;\n")
            shell.write("esac\n")
    write("state/shepr-dev/session.json", dict(
        version=3, active=0,
        host_theme=dict(foreground=None, background=None, palette=[None] * 256),
        workspaces=[workspace(i, f"Workspace {i}") for i in range(1, len(commands) + 1)] or [
            workspace(1, "Saved", agent_session=session),
            workspace(2, "Unknown", agent="claude"),
            workspace(3, "Terminal"),
        ],
    ))


def arrange(panes, columns):
    """Columns of equal width, each with panes of equal height."""
    def split(direction, parts):
        if len(parts) == 1:
            return parts[0]
        return {"Split": dict(direction=direction, ratio=1 / len(parts), first=parts[0],
                              second=split(direction, parts[1:]))}

    rows = -(-len(panes) // columns)
    groups = [panes[i : i + rows] for i in range(0, len(panes), rows)]
    return split("Horizontal", [split("Vertical", group) for group in groups])


def saved_workspaces(rows, sized=False):
    """Seed the layout file, so a server opens with these panes. A shell reads
    its command from .bashrc by pane ID, and the mock agent the rest. With
    sized they start once the window has its size, as they draw only once."""
    wait = "until [ -e /work/sized ]; do sleep 0.05; done; " if sized else ""
    spaces, cases = [], []
    for number, row in enumerate(rows, start=1):
        panes = []
        for index, pane in enumerate(row["panes"], start=1):
            directory = HOME / "Programs" / pane["folder"] if "folder" in pane else HOME
            directory.mkdir(parents=True, exist_ok=True)
            panes.append({"Pane": dict(cwd=str(directory), public_number=index, label=None)})
            if command := pane.get("run"):
                cases.append(f"w{number}:p{index}) {wait}{command} ;;\n")
        focused = row.get("focused", 1)
        spaces.append(dict(
            id=f"w{number}", name=row["name"], next_public_pane_number=len(panes) + 1,
            layout=arrange(panes, row.get("columns", 1)), zoomed=False, focused=focused, root_pane=1,
        ))
    with (HOME / ".bashrc").open("a") as shell:
        shell.write('case "$SHEPR_PANE_ID" in\n' + "".join(cases) + "esac\n")
    write("state/shepr-dev/session.json", dict(
        version=3, active=0,
        host_theme=dict(foreground=None, background=None, palette=[None] * 256),
        workspaces=spaces,
    ))


def client_config(scene):
    """The scenario's own text first, since it can start with top-level keys."""
    text = scene.get("client", "")
    for index, row in enumerate(scene.get("machines", [])):
        text += (f"\n[[machines]]\nlabel = \"{row['name']}\"\nssh = \"{row['name']}\"\n"
                 f"palette = \"{row.get('palette', HUES[index % len(HUES)])}\"\n")
    return text


def setup(scene):
    for program in PROGRAMS:
        (HOME / "mock" / program).symlink_to("/tools/program.py")
    if "brokkr" in scene:
        (HOME / "mock/brokkr").symlink_to("/tools/program.py")
    write(".bashrc", f"PS1='{HOST} $ '\n: > /work/ready\n")
    if "replies" in scene:
        if scene.get("external") != "enabled":
            raise ValueError("replies need external = \"enabled\"")
        with (HOME / ".bashrc").open("a") as shell:
            shell.write(f"export CLAUDE_CODE_OAUTH_TOKEN={TOKEN}\n")
    write("config/shepr/client.toml", client_config(scene))
    for name, value in scene.get("preferences", {}).items():
        write("state/shepr-dev-client/gui/" + name, str(value).lower() if isinstance(value, bool) else str(value))
    write("config/shepr/server.toml", scene.get("server", ""))
    write(
        "Programs/cowbell/cowbell.toml",
        "root='/work/Programs'\nuser='demo'\nhosts=['" + HOST + "']\nrepos=['fern']\n",
    )
    write("Programs/deploy/deploy.toml", f"[projects.fern]\ntype='rust'\nhost='{HOST}'\n")
    write("config/hrafnar/config.toml", f"[_hosts.{HOST}]\n")
    for name in scene.get("projects", ["fern"]):
        (HOME / "Programs" / name).mkdir(parents=True, exist_ok=True)
    if scene.get("external"):
        write("config/hrafnar/config.toml", "[_defaults]\nclaude_token_command='/work/mock/login'\n")
        (HOME / "mock/login").symlink_to("/tools/program.py")
    if "runs" in scene:
        (HOME / "mock/hrafnar").symlink_to("/tools/program.py")
    if "agy" in scene or scene.get("name"):
        # Without a login shepr reports a sign-in problem. Without the
        # program it reports nothing, like a machine that never had agy.
        write(".gemini/antigravity-cli/antigravity-oauth-token", "fixture")
    if scene.get("name") and "agy" not in scene:
        (HOME / "mock/agy").unlink()
    if "browser" not in scene and scene.get("window", True):
        microphone(scene)
    if "workspaces" in scene:
        # Only the window's own machine sees the window reach its size.
        saved_workspaces(scene["workspaces"], "size" in scene and scene.get("window", True))
    if scene.get("restore"):
        restore_fixture()
    if scene.get("name") and scene.get("external") and not {"accounts", "codex_reset"} & scene.keys():
        # A server with a usage fixture never runs the login command for its
        # limits. Without one it asks nothing here, as no login is saved.
        return
    if "replies" in scene:
        raise ValueError("replies need a machine without accounts and codex_reset")
    quotas(scene.get("accounts", []), scene.get("codex_reset"))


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
    if "brokkr" not in scene and shutil.which("brokkr"):
        raise RuntimeError("unexpected program brokkr")
    for name in PROGRAMS:
        path = HOME / "mock" / name
        if not path.is_symlink():
            if shutil.which(name):
                raise RuntimeError("unexpected program " + name)
            continue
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
