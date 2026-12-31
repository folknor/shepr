"""Tells the server what a Claude reply said about its limits, once. Runs as a
child of the mock Claude, since the server checks whose status command it is."""

import json
import os
import sys
import time

sys.path.insert(0, "/tools")
from mocks import HOME, api

replies = json.loads((HOME / "scenario").read_text())["scenario"]["replies"]
params = {
    name: {"used_percentage": row["used"], "resets_at": int(time.time()) + row["reset"]}
    for name, row in replies.items()
}
# The server refuses it until it has seen Claude start in the pane.
for _ in range(60):
    try:
        api("pane.claude_limits", pane_id=os.environ["SHEPR_PANE_ID"], source="shepr:claude", **params)
        break
    except (OSError, ValueError):
        time.sleep(0.25)
