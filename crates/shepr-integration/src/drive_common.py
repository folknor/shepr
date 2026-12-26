# Embedded before each agent's hook. Keep the envelope in sync with
# Submission::new. Only the server can confirm an exact pending submission.
import json
import os
import socket
import sys
import uuid


def submission(value):
    if not isinstance(value, str) or not value.startswith("[shepr "):
        return None
    tag, separator, text = value[7:].partition("] ")
    if not separator or len(tag) != 36:
        return None
    try:
        identifier = uuid.UUID(tag)
        size = len(text.encode("utf-8"))
    except ValueError:
        return None
    if identifier.version != 4 or str(identifier) != tag:
        return None
    if (not text.strip() or size > 4096
            or any((ord(c) < 32 and c not in "\n\t") or 127 <= ord(c) <= 159 for c in text)):
        return None
    return value


def observe(request_id, params):
    request = dict(id=request_id, method="drive.observe", params=params)
    with socket.socket(socket.AF_UNIX) as api:
        api.settimeout(4)
        api.connect(os.environ["SHEPR_SOCKET_PATH"])
        api.sendall((json.dumps(request) + "\n").encode())
        with api.makefile("rb") as stream:
            line = stream.readline(4096)
        expected = {"id": request_id, "result": {"type": "ok"}}
        if not line.endswith(b"\n") or json.loads(line) != expected:
            raise ValueError("observation was not acknowledged")
