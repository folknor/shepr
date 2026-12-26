# Claude Stop hook. The only nonzero exit is a deliberate async wake.
import json
import os
import secrets
import socket
import struct
import sys
import time


def receipt(event):
    # Only the current main turn can acknowledge a submission. Never send
    # arbitrary user drafts or the transcript to the server.
    try:
        with open(event["transcript_path"], "rb") as stream:
            stream.seek(max(0, os.fstat(stream.fileno()).st_size - 1048576))
            for line in reversed(stream.read().splitlines()):
                row = json.loads(line)
                if (row.get("type") != "user" or row.get("isSidechain") is not False
                        or row.get("sessionId") != event["session_id"]
                        or not event.get("prompt_id") or row.get("promptId") != event["prompt_id"]):
                    continue
                text = row["message"]["content"]
                if not isinstance(text, str):
                    continue
                if row.get("origin", {}).get("kind") == "human":
                    return text if text.startswith("[shepr ") else None
                prefix = '<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command "Stop": '
                if row.get("origin", {}).get("kind") == "task-notification" and text.startswith(prefix + "[shepr "):
                    return text[len(prefix):].removesuffix("\n\n</system-reminder>")
    except Exception:
        pass
    return None


def main():
    env = os.environ
    if (env.get("SHEPR_BUILD_PROFILE") != sys.argv[1] or env.get("SHEPR_ENV") != "1"
            or env.get("CLAUDE_JOB_DIR") or env.get("CURSOR_VERSION")
            or env.get("CLAUDE_CODE_SESSION_KIND") in ("bg", "daemon", "daemon-worker")):
        return
    event = json.load(sys.stdin)
    if event.get("agent_id") or event.get("hook_event_name") != "Stop":
        return
    offer = secrets.token_hex(16)
    params = dict(pane_id=env["SHEPR_PANE_ID"], source="shepr:claude",
                  session=event["session_id"], offer=offer, seq=time.time_ns(),
                  reply=event.get("last_assistant_message"), receipt=receipt(event))
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind("\0shepr-drive-" + offer)
        listener.listen(1)
        listener.settimeout(5)
        with socket.socket(socket.AF_UNIX) as api:
            api.settimeout(4)
            api.connect(env["SHEPR_SOCKET_PATH"])
            api.sendall((json.dumps(dict(id="claude-stop", method="drive.observe", params=params)) + "\n").encode())
            if "result" not in json.loads(api.makefile("rb").readline()):
                return
        with listener.accept()[0] as client:
            if struct.unpack("3i", client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[1] != os.getuid():
                return
            client.settimeout(86390)
            line = client.makefile("rb").readline(65536)
            if line.endswith(b"\n"):
                message = json.loads(line)
                if isinstance(message, str) and message.startswith("[shepr "):
                    print(message, file=sys.stderr)
                    sys.exit(2)


try:
    main()
except Exception:
    pass
