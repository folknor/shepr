#!/usr/bin/python3
"""Only installed in the isolated PATH."""

import codecs
import datetime
import fcntl
import json
import os
import re
import select
import socket
import subprocess
import sys
import termios
import time
import tty
import uuid
from pathlib import Path

from mocks import HOME, TOKEN, api

settings = json.loads((HOME / "scenario").read_text())
scene = settings["scenario"]
name = Path(sys.argv[0]).name
args = sys.argv[1:]


def record(**fields):
    with (HOME / "calls").open("a") as file:
        print(json.dumps(dict(program=name, **fields), ensure_ascii=False), file=file)


def master():
    session = args[args.index("--resume") + 1] if "--resume" in args else str(uuid.uuid4())

    def emit(**fields):
        print(json.dumps(dict(session_id=session, **fields)), flush=True)

    message = json.loads(input())
    with (HOME / "turns").open("a+") as turns:
        fcntl.flock(turns, fcntl.LOCK_EX)
        index = turns.tell()
        turns.write(".")
    record(input=message, session=session)
    turns = scene.get("turns", [])
    turn = turns[index] if index < len(turns) else {"reply": "Ready."}
    time.sleep(turn.get("delay", 0))
    if turn.get("exit"):
        sys.exit(turn["exit"])
    emit(type="system", subtype="init", model="studio")
    emit(type="user", isReplay=True, message=message["message"])
    if turn.get("compact"):
        emit(type="system", subtype="compact_boundary")
    if "limits" in turn:
        emit(type="rate_limit_event", rate_limit_info=turn["limits"])
    emit(
        type="assistant",
        message={
            "model": "studio",
            "usage": {
                "input_tokens": turn.get("tokens", 2400),
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
            },
        },
    )
    reply = turn.get("reply", "")
    if "action" in turn:
        reply = json.dumps(turn["action"])
    if pause := turn.get("stream"):
        for i in range(0, len(reply), 10):
            emit(type="stream_event", event={"delta": {"type": "text_delta", "text": reply[i : i + 10]}})
            time.sleep(pause)
    emit(
        type="result",
        subtype="success",
        is_error=turn.get("error", False),
        stop_reason="end_turn",
        result=reply,
        modelUsage={"studio": {"contextWindow": turn.get("context", 200000)}},
    )
    for row in sys.stdin:
        query = json.loads(row)
        record(input=query)
        emit(
            type="control_response",
            response={
                "subtype": "success",
                "request_id": query["request_id"],
                "response": {
                    "model": "studio",
                    "autoCompactThreshold": turn.get("threshold", 170000),
                    "isAutoCompactEnabled": True,
                },
            },
        )
        break


class Resized(Exception):
    """Carries the draft to the next paint."""


def composer(codex, draft="", painted=None):
    """Reads one prompt. Given the size the screen was painted at, a change
    raises Resized, since the lines above the prompt have to be drawn again.
    It is looked for only between keys, so none is lost to a resize."""
    hint = "Ask Codex to do anything" if codex else 'Try "explain this code"'
    print("\0337", end="")  # Save the origin across wrapped draft redraws.
    saved = termios.tcgetattr(0)
    tty.setcbreak(0, termios.TCSANOW)
    decoder = codecs.getincrementaldecoder("utf-8")()
    try:
        while True:
            print("\0338\033[J", end="")
            if codex:
                body = draft or "\033[2m" + hint + "\033[0m\033[3G"
                marker = "\033[1m\u203a\033[0m "
            else:
                width = os.get_terminal_size().columns
                rule = "\u2500" * (width - 1)
                rows = 1 + (2 + len(draft or hint)) // width
                print(f"\033[?25l{rule}\n\033[{rows}B{rule}\r\033[{rows}A", end="")
                marker = "\u276f\u00a0"
                body = (
                    draft + "\033[7m \033[0m\033[D"
                    if draft
                    else "\033[2;7m" + hint[0] + "\033[27m" + hint[1:] + "\033[0m\033[3G"
                )
            print(marker + body, end="", flush=True)
            ch = ""
            while not ch:
                while not select.select([0], [], [], 0.1)[0]:
                    if painted and os.get_terminal_size() != painted:
                        raise Resized(draft)
                byte = os.read(0, 1)
                if not byte:
                    return "/exit"
                ch = decoder.decode(byte)
            if ch == "\x04":
                return "/exit"
            if ch in "\r\n":
                return draft
            if ch in "\x7f\b":
                draft = draft[:-1]
            elif ch == "\x15":
                draft = ""
            elif ch.isprintable():
                draft += ch
    finally:
        termios.tcsetattr(0, termios.TCSANOW, saved)
        print("\033[?25h", end="", flush=True)


def saved_pane():
    """What the scenario says about this pane, if it seeded the workspaces."""
    place = re.fullmatch(r"w(\d+):p(\d+)", os.getenv("SHEPR_PANE_ID", ""))
    try:
        space, index = (int(number) - 1 for number in place.groups())
        return scene["workspaces"][space]["panes"][index]
    except (AttributeError, KeyError, IndexError):
        return {}


def pane():
    config = saved_pane()
    state = args[0] if args else "idle"
    prompt = draft = ""
    codex = name == "codex"
    launched = not codex and "--session-id" in args
    session = args[args.index("--session-id") + 1] if launched else str(uuid.uuid4())
    hook = {
        "pane_id": os.getenv("SHEPR_PANE_ID"),
        "source": "shepr:" + name,
        "agent_session_id": session,
    }
    if scene.get("hooks", True) and hook["pane_id"]:
        record(
            session=api(
                "pane.report_agent_session", **hook, seq=time.time_ns(), session_start_source="startup"
            )
        )
    if not codex and "replies" in scene and hook["pane_id"]:
        # Like Claude's status command, a child without the login token.
        env = dict(os.environ, CLAUDE_PID=str(os.getpid()))
        env.pop("CLAUDE_CODE_OAUTH_TOKEN", None)
        subprocess.Popen(["/usr/bin/python3", "-IB", "/tools/reply.py"], env=env,
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if launched and "receipt_delay" in scene:
        time.sleep(scene["receipt_delay"])
        record(receipt=api(
            "drive.observe", pane_id=hook["pane_id"], source=hook["source"], session=session,
            seq=time.time_ns(), offer=uuid.uuid4().hex, receipt=args[-1],
        ))
    while True:
        painted = os.get_terminal_size() if config else None
        title = {
            "working": "\u280b Working",
            "permission": "Action Required",
            "question": "Action Required",
        }.get(state, name)
        if "title" in config and state not in ("permission", "question"):
            # Claude marks its title. The sidebar shows it without the mark.
            title = ("\u280b " if state == "working" else "\u2733 ") + config["title"]
        print("\033]0;" + title + "\007", end="")
        print("\033[2J\033[H\033[36m" + ("OpenAI Codex" if codex else "Claude Code") + "\033[0m\n")
        print(config.get("text", "").strip("\n"))
        print(prompt)
        print(
            {
                "working": "\u2022 Working (12s \u2022 esc to interrupt)"
                if codex
                else "\u2733 Checking\u2026 (12s)",
                "permission": "Allow command?\npress enter to confirm or esc to cancel"
                if codex
                else "Do you want to proceed?\n\u276f Yes\nEnter to confirm, Esc to cancel",
                "question": "Which file?\nenter to submit answer"
                if codex
                else "Which file?\nEnter to select, Esc to cancel",
                "finished": "All tests passed.",
            }.get(state, "")
        )
        if scene.get("hooks", True) and "SHEPR_PANE_ID" in os.environ:
            report = (
                "blocked"
                if state in ("permission", "question")
                else "working"
                if state == "working"
                else "idle"
            )
            record(hook=api("pane.report_agent", **hook, seq=time.time_ns(), state=report))
        if state == "working" and prompt:
            time.sleep(scene.get("work", 1))
            state = "finished"
            continue
        try:
            line = input() if state in ("permission", "question") else composer(codex, draft, painted)
        except Resized as change:
            draft = change.args[0]
            continue
        draft = ""
        record(prompt=line)
        if line == "/exit":
            break
        if line.startswith("/"):
            state, prompt = line[1:], ""
        else:
            state, prompt = "working", line


def runs():
    # Each watch lives until its reader closes the pipe.
    def emit(value):
        print(json.dumps(value), flush=True)

    def moved(run):
        return "moves" in run and time.time() - (HOME / "ready").stat().st_mtime > run["moves"]

    if args == ["ps", "--json", "--watch"]:
        shown = None
        while True:
            rows = [
                {
                    "launch": run["launch"], "project": run["project"], "harness": run["harness"],
                    "state": "in_flight", "labels": run.get("labels", {}),
                    "profile": {"table": f"[profiles.{run['profile']}.{run['harness']}]"},
                    "runs": [{"session": run["launch"] + ("-2" if moved(run) else "-1")}],
                }
                for run in scene["runs"]
            ]
            if rows != shown:
                shown = rows
                emit({"launches": rows, "runs_without_launch": [], "unreadable": []})
            time.sleep(0.2)
    session = args[1]
    launch, _, number = session.rpartition("-")
    run = next(run for run in scene["runs"] if run["launch"] == launch)
    rows, count = [], 0
    for row in run["entries" if number == "1" else "moved"]:
        rows.append({"n": row.get("n", count), **row})
        if "times" in row:
            rows[-1]["content"] = "the start\n" + row["content"] * row["times"] + "the end"
        count = max(count, rows[-1]["n"] + 1)
    done = int(args[args.index("--expect") + 1]) if "--expect" in args else 0
    end = max(done, run.get("start", len(rows)))
    while True:
        total = max(row["n"] for row in rows[:end]) + 1
        emit({"session": session, "entries": rows[done:end], "total": total, "continuation": str(end)})
        if end == len(rows):
            break
        done, end = end, end + 1
        time.sleep(run.get("pace", 1))
    while True:
        time.sleep(60)


def write_all(value):
    print(json.dumps(value, separators=(",", ":")), flush=True)


def brokkr():
    """`brokkr lock --live`: docs/commands/check.hygiene.md and src/lock/live.rs
    in the brokkr checkout have the format."""
    config = scene["brokkr"]
    if args != ["lock", "--live"]:
        sys.exit("only lock --live has a stand-in")
    write_all({"event": "version", "version": 1})
    if config == "failed":
        sys.exit("[error] cannot inspect the lock")

    def entrant(event, row, number):
        project, arguments = row.get("project"), row.get("args", "check")
        # Counted from the launch, not from this process, so a restarted
        # stream tells the same times.
        write_all({
            "event": event, "at_unix_ms": int((settings["started"] - row.get("age", 0)) * 1000),
            "id": f"{number:032x}", "project": project, "command": arguments.split()[0],
            "args": arguments, "root": row.get("root", f"/home/folk/Programs/{project or 'scratch'}"),
        })

    if "holder" in config:
        entrant("acquired", config["holder"], 0)
    queue = [row for row in config.get("queue", []) for _ in range(row.get("times", 1))]
    for number, row in enumerate(queue, start=1):
        entrant("queued", row, number)
    write_all({"event": "ready"})
    # It has nothing more to say, and ends when its reader goes away.
    reader = select.poll()
    reader.register(sys.stdout, 0)
    reader.poll()


def ssh():
    """Runs the command in the sandbox of another machine. machine.py is the
    other end. It gets these very pipes, so nothing is copied here."""
    at = args.index("-T")
    target, command = args[at + 1], " ".join(args[at + 2 :])
    state = {row["name"]: row.get("state", "online") for row in scene["machines"]}.get(target)
    if state == "login":
        print(f"{target}: Permission denied (publickey).", file=sys.stderr)
        sys.exit(255)
    try:
        if state == "offline":
            raise OSError
        remote = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        remote.connect(str(HOME / "machines" / target / "sshd"))
    except OSError:
        print(f"ssh: connect to host {target} port 22: No route to host", file=sys.stderr)
        sys.exit(255)
    with remote:
        socket.send_fds(remote, [command.encode()], [0, 1, 2])
        for stream in (0, 1, 2):
            os.close(stream)
        status = remote.recv(1)
    os._exit(status[0] if status else 255)


record(args=args)
if name == "claude" and "stream-json" in args:
    master()
elif name in ("claude", "codex"):
    pane()
elif name == "hrafnar" and args[0] in ("ps", "transcript"):
    runs()
elif name == "brokkr":
    brokkr()
elif name == "ssh" and "machines" in scene:
    ssh()
elif name == "login":
    if scene["external"] == "failed":
        sys.exit(1)
    print(TOKEN)
elif name == "terminal":
    for i in range(scene.get("lines", 80)):
        print(f"\033[38;5;{i % 256}m{i:04}   \u6771\u4eac  bl\u00e5b\u00e6r   \U0001f600\033[0m")
    print(scene.get("content", ""))
elif name == "agy" and args[-2:] == ["usage", "--json"]:
    config = scene["agy"]
    if "error" in config:
        sys.exit(config["error"])

    def bucket(row):
        result = {"id": row.get("id", "gemini-demo"), "window": row.get("window", "5h"),
                  "remaining_fraction": row.get("left", 0.7)}
        if row.get("reset") != "unknown":
            reset = datetime.datetime.now(datetime.UTC) + datetime.timedelta(seconds=row.get("reset", 1800))
            result["reset_time"] = reset.isoformat().replace("+00:00", "Z")
        return result

    if "account" in config:
        # agy's own log is where shepr learns that two hosts share a login.
        Path(args[args.index("--log-file") + 1]).write_text(
            f"server_oauth.go:1] applyAuthResult: email={config['account']}, authMethod=fixture\n"
        )
    buckets = [bucket(row) for row in config.get("windows", [config])]
    print(
        json.dumps(
            config.get(
                "body",
                {
                    "status": "SUCCESS",
                    "command": {"name": "usage", "data": {"groups": [{"buckets": buckets}]}},
                },
            )
        )
    )
elif name in ("gh", "cowbell", "deploy") and name in scene:
    print(scene[name].get("stdout", ""))
    sys.exit(scene[name].get("exit", 0))
else:
    sys.exit("no fixture for " + name)
