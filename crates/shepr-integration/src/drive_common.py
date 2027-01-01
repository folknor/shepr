# Embedded before each agent's hook, after the contract table drive_code writes.
# Only the server can confirm an exact pending submission.
import json
import os
import socket
import sys
import time
import uuid

DEADLINE = time.monotonic() + DRIVE["lifetime"]

# A hrafnar worker inherits the pane variables but is not the pane's agent.
# `claude -p` waits for its Stop hook, so an accepted offer would hold its turn.
if os.environ.get(DRIVE["worker"]):
    sys.exit(0)

EVENT_BYTES = 4 * 1024 * 1024
# The longest request line the server reads, MAX_INITIAL_REQUEST_BYTES.
REQUEST_BYTES = DRIVE["request_bytes"]


def submission(value):
    if not isinstance(value, str) or not value.startswith(DRIVE["tag"]):
        return None
    tag, separator, text = value[len(DRIVE["tag"]):].partition(DRIVE["separator"])
    if not separator:
        return None
    try:
        identifier = uuid.UUID(tag)
        size = len(text.encode("utf-8"))
    except ValueError:
        return None
    if identifier.version != 4 or str(identifier) != tag:
        return None
    if (not text.strip() or size > DRIVE["prompt_bytes"]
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


def wait(sock, deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError
    sock.settimeout(remaining)


def read_line(sock, limit, deadline):
    # A partial read cannot renew the wait for the rest of the line.
    data = bytearray()
    while len(data) < limit:
        wait(sock, deadline)
        chunk = sock.recv(limit - len(data))
        if not chunk:
            break
        data.extend(chunk)
        if b"\n" in chunk:
            break
    return bytes(data)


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
            raise ValueError("observation too large")
    with socket.socket(socket.AF_UNIX) as api:
        deadline = min(DEADLINE, time.monotonic() + DRIVE["api_wait"])
        wait(api, deadline)
        api.connect(os.environ[DRIVE["socket"]])
        wait(api, deadline)
        api.sendall(wire)
        line = read_line(api, 4096, deadline)
        expected = {"id": request_id, "result": {"type": "ok"}}
        if not line.endswith(b"\n") or json.loads(line, object_pairs_hook=unique) != expected:
            raise ValueError("observation was not acknowledged")
