# Codex runs notify for auxiliary threads too. Only the server can bind
# a thread to the launch by comparing its exact tagged prompt.
import json
import os
import socket
import sys
import uuid


def main():
    env = os.environ
    event = json.loads(sys.argv[1])
    if (env.get("SHEPR_ENV") != "1" or event["client"] != "codex-tui"
            or event["type"] != "agent-turn-complete"):
        return
    thread = uuid.UUID(event["thread-id"])
    turn = uuid.UUID(event["turn-id"])
    messages = event["input-messages"]
    if (thread.version != 7 or turn.version != 7
            or not isinstance(messages, list) or not messages):
        return
    # Inputs include prior turns. Never search backwards for a match.
    text = messages[-1]
    params = dict(pane_id=env["SHEPR_PANE_ID"], source="shepr:codex",
                  session=str(thread), offer=turn.hex, seq=turn.int >> 80,
                  reply=event["last-assistant-message"],
                  receipt=text if text.startswith("[shepr ") else None)
    with socket.socket(socket.AF_UNIX) as api:
        api.settimeout(4)
        api.connect(env["SHEPR_SOCKET_PATH"])
        api.sendall((json.dumps(dict(id="codex-turn", method="drive.observe", params=params)) + "\n").encode())
        api.recv(4096)


try:
    main()
except Exception:
    pass
