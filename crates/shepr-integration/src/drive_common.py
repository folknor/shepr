# Embedded before each agent's hook. Keep the envelope in sync with
# Submission::new. Only the server can confirm an exact pending submission.
import json
import os
import socket
import sys
import uuid

# A hrafnar worker inherits the pane variables but is not the pane's agent.
# `claude -p` waits for its Stop hook, so an accepted offer would hold its turn.
if os.environ.get("HRAFNAR_WORKER_RUN"):
    sys.exit(0)

EVENT_BYTES = 4 * 1024 * 1024
# The longest request line the server reads, MAX_INITIAL_REQUEST_BYTES.
REQUEST_BYTES = 1024 * 1024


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


def encoded(request):
    # An unpaired surrogate has no UTF-8 form. Losing it must not lose the turn.
    return (json.dumps(request, ensure_ascii=False) + "\n").encode("utf-8", "replace")


def unique(pairs):
    # A repeated key makes the answer ambiguous, as in the Rust API client.
    value = dict(pairs)
    if len(value) != len(pairs):
        raise ValueError("duplicate JSON key")
    return value


def observe(request_id, params):
    request = dict(id=request_id, method="drive.observe", params=params)
    # Keep the offer and evidence even when JSON escaping expands a reply.
    # Say when a reply was left out, so that it never reads as no reply.
    reply = params["reply"]
    if not isinstance(reply, str):
        params["reply"] = None
    elif len(reply) > REQUEST_BYTES:
        params.update(reply=None, reply_omitted=True)
    wire = encoded(request)
    if len(wire) > REQUEST_BYTES:
        params.update(reply=None, reply_omitted=True)
        wire = encoded(request)
        if len(wire) > REQUEST_BYTES:
            return
    with socket.socket(socket.AF_UNIX) as api:
        api.settimeout(4)
        api.connect(os.environ["SHEPR_SOCKET_PATH"])
        api.sendall(wire)
        with api.makefile("rb") as stream:
            line = stream.readline(4096)
        expected = {"id": request_id, "result": {"type": "ok"}}
        if not line.endswith(b"\n") or json.loads(line, object_pairs_hook=unique) != expected:
            raise ValueError("observation was not acknowledged")
