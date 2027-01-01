# Codex runs notify for auxiliary threads too. Only the server can bind
# a thread to the launch by comparing its exact tagged prompt.


def main():
    env = os.environ
    # The host may reject an oversized exec argument before notify runs.
    if len(sys.argv[1].encode()) > EVENT_BYTES:
        return
    event = json.loads(sys.argv[1])
    if (env.get(DRIVE["env"]) != DRIVE["inside"] or event["client"] != "codex-tui"
            or event["type"] != "agent-turn-complete"):
        return
    thread = uuid.UUID(event["thread-id"])
    turn = uuid.UUID(event["turn-id"])
    messages = event["input-messages"]
    if (thread.version != 7 or turn.version != 7
            or str(thread) != event["thread-id"] or str(turn) != event["turn-id"]
            or not isinstance(messages, list) or not messages
            or not isinstance(messages[-1], str)):
        return
    # Inputs include prior turns. Never search backwards for a match.
    text = messages[-1]
    # Turn ids carry the wall clock, which can step back and leave every
    # later turn looking old. The server orders by this clock instead.
    params = dict(pane_id=env[DRIVE["pane"]], source=DRIVE["source"],
                  session=str(thread), offer=turn.hex, seq=time.monotonic_ns(),
                  reply=event["last-assistant-message"],
                  receipt=submission(text))
    # Notification is best effort. Never retry a missing or refused reply.
    observe("codex-turn", params)


try:
    main()
except Exception:
    pass
