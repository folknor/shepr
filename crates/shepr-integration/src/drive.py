# Claude Stop hook. The only nonzero exit is a deliberate async wake.
import secrets
import struct


TRANSCRIPT_BYTES = 1048576


def receipt(event):
    # Only the current main turn can acknowledge a submission. Never send
    # arbitrary user drafts or the transcript to the server.
    if not isinstance(event.get("prompt_id"), str) or not event["prompt_id"].strip():
        return None
    try:
        with open(event["transcript_path"], "rb") as stream:
            end = os.fstat(stream.fileno()).st_size
            start = max(0, end - TRANSCRIPT_BYTES)
            stream.seek(start)
            data = stream.read(end - start)
            # A clipped first row or unfinished final row cannot prove receipt.
            if len(data) != end - start or not data.endswith(b"\n"):
                return None
            for line in reversed(data.split(b"\n")[int(start > 0):-1]):
                row = json.loads(line)
                if (row.get("type") != "user" or row.get("isSidechain") is not False
                        or row.get("sessionId") != event["session_id"]
                        or row.get("promptId") != event["prompt_id"]):
                    continue
                text = row["message"]["content"]
                if not isinstance(text, str):
                    continue
                if row.get("origin", {}).get("kind") == "human":
                    return submission(text)
                prefix = '<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command "Stop": '
                suffix = "\n\n</system-reminder>"
                # Any other notification, such as a finished background task,
                # is not a submission and does not hide the one before it.
                if row.get("origin", {}).get("kind") == "task-notification" and text.startswith(prefix):
                    return submission(text[len(prefix):-len(suffix)]) if text.endswith(suffix) else None
    except Exception:
        pass
    return None


def main():
    env = os.environ
    if (env.get(DRIVE["profile"]) != sys.argv[1] or env.get(DRIVE["env"]) != DRIVE["inside"]
            or env.get("CLAUDE_JOB_DIR") or "CURSOR_VERSION" in env
            or env.get("CLAUDE_CODE_SESSION_KIND") in ("bg", "daemon", "daemon-worker")):
        return
    payload = sys.stdin.buffer.read(EVENT_BYTES + 1)
    if len(payload) > EVENT_BYTES:
        return
    event = json.loads(payload)
    if ("cursor_version" in event or event.get("agent_id") or event.get("hook_event_name") != "Stop"
            or not isinstance(event.get("session_id"), str) or not event["session_id"].strip()):
        return
    offer = secrets.token_hex(DRIVE["offer_bytes"])
    params = dict(pane_id=env[DRIVE["pane"]], source=DRIVE["source"],
                  session=event["session_id"], offer=offer, seq=time.monotonic_ns(),
                  reply=event.get("last_assistant_message"), receipt=receipt(event))
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(DRIVE["address"] + offer)
        listener.listen(1)
        observe("claude-stop", params)
        wait(listener, min(DEADLINE, time.monotonic() + DRIVE["accept_wait"]))
        with listener.accept()[0] as client:
            if struct.unpack("3i", client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[1] != os.getuid():
                return
            wait(client, DEADLINE)
            client.sendall(b"R")
            line = read_line(client, 65536, DEADLINE)
            if line.endswith(b"\n"):
                message = submission(json.loads(line))
                if message is not None:
                    sys.stderr.buffer.write((message + "\n").encode("utf-8"))
                    sys.exit(2)


try:
    main()
except Exception:
    pass
