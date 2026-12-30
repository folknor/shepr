#!/usr/bin/env python3
"""Survey the tool calls in stored codex transcripts, to design their display.

Samples up to N rollouts a month and prints totals and masked shapes only.
Quoted text, and any name that is not common to many files, is never printed.

Usage: scripts/codex_calls.py [N] [PROCESSES]
"""

import collections
import json
import multiprocessing
import os
import random
import re
import sys
import time
from pathlib import Path

STRING = re.compile(r'"(?:\\.|[^"\\])*"|`(?:\\.|[^`\\])*`|\'(?:\\.|[^\'\\\n])*\'', re.S)
COMMAND = re.compile(r"""\b(?:cmd|command)["']?\s*:\s*$""")
TOOL = re.compile(r"\btools\.(\w+)")
CALLS = ("function_call", "custom_tool_call", "local_shell_call")
RESULTS = ("function_call_output", "custom_tool_call_output")


def masked(code):
    text = re.sub(r"\d+", "N", STRING.sub("S", code))
    return re.sub(r"\s+", " ", text).strip()


def script(code, out):
    """What the code of an `exec` call offers a one-line summary."""
    strings = list(STRING.finditer(code))
    commands = [m for m in strings if COMMAND.search(code[: m.start()][-40:])]
    tools = TOOL.findall(code)
    out["tools"].update(set(tools))
    kind = (
        "names a command" if commands
        else "saved helper" if re.search(r"\bload\(", code)
        else "other tool" if tools
        else "no tool"
    )
    out["js"][kind] += 1
    out["js commands"][min(len(commands), 5)] += 1
    out["shape"][masked(code)[:150]] += 1
    if commands:
        longest = max(strings, key=lambda m: len(m.group()))
        out["longest is a command"][longest in commands] += 1
        out["first is a command"][strings[0] in commands] += 1
        out["command starts within 160"][commands[0].start() < 120] += 1


def text_of(value):
    if isinstance(value, list):
        return "\n".join(p.get("text") or "" for p in value if isinstance(p, dict))
    return value if isinstance(value, str) else json.dumps(value)


def survey(job):
    month, path = job
    out = collections.defaultdict(collections.Counter)
    streak = 0
    try:
        with open(path, encoding="utf-8", errors="replace") as file:
            for line in file:
                if '"response_item"' not in line[:200]:
                    continue
                try:
                    row = json.loads(line)["payload"]
                except (ValueError, KeyError):
                    out["problem"]["bad line"] += 1
                    continue
                kind = row.get("type")
                if kind in CALLS:
                    streak += 1
                    name = row.get("name") or kind
                    given = row.get("arguments", row.get("input", row.get("action")))
                    given = given if isinstance(given, str) else json.dumps(given)
                    try:
                        value = json.loads(given)
                    except ValueError:
                        value = None
                    form = "JSON" if isinstance(value, dict) else "text"
                    out["call"][month, name, form] += 1
                    if form == "JSON":
                        out["keys"][name, " ".join(sorted(value))] += 1
                    elif name == "exec":
                        script(given, out)
                elif kind in RESULTS:
                    size = len(text_of(row.get("output")))
                    out["result"]["all"] += 1
                    for limit in (1000, 5000, 20000, 50000):
                        out["result"][limit] += size > limit
                elif kind == "message" and row.get("role") == "assistant":
                    out["streak"][streak] += 1
                    streak = 0
    except OSError:
        out["problem"]["unreadable file"] += 1
    out["streak"][streak] += streak > 0
    out["files"][month] += 1
    out["shape files"].update(out["shape"].keys())
    out["key files"].update(out["keys"].keys())
    return dict(out)


def main():
    count = int(sys.argv[1]) if len(sys.argv) > 1 else 120
    processes = int(sys.argv[2]) if len(sys.argv) > 2 else 6
    os.nice(10)
    began = time.monotonic()
    months = collections.defaultdict(list)
    for path in Path("~/.codex/sessions").expanduser().rglob("*.jsonl"):
        months[time.strftime("%Y-%m", time.localtime(path.stat().st_mtime))].append(path)
    chosen = random.Random(1)
    jobs = [
        (month, path)
        for month, paths in sorted(months.items())
        for path in chosen.sample(sorted(paths), min(count, len(paths)))
    ]
    total = collections.defaultdict(collections.Counter)
    with multiprocessing.Pool(processes) as pool:
        for part in pool.imap_unordered(survey, jobs, chunksize=4):
            for key, counter in part.items():
                total[key].update(counter)

    print(f"{len(jobs)} files in {time.monotonic() - began:.0f}s", dict(total["problem"]))
    calls = collections.defaultdict(collections.Counter)
    for (month, name, form), n in total["call"].items():
        calls[month][f"{name} {form}"] += n
    print("\nCalls by month")
    for month, counter in sorted(calls.items()):
        print(" ", month, sum(counter.values()), counter.most_common(5))
    print("\nJSON arguments, in at least 5 files")
    for key, n in total["keys"].most_common(40):
        if total["key files"][key] >= 5:
            print(f"  {n:6} {key[0]}: {key[1][:100]}")
    for key in ("js", "js commands", "longest is a command", "first is a command",
                "command starts within 160"):
        print(f"\nexec code, {key}:", total[key].most_common())
    print("\ntools used by exec code:", total["tools"].most_common(20))
    print("\nexec shapes, in at least 5 files")
    for shape, n in total["shape"].most_common(60):
        if total["shape files"][shape] >= 5:
            print(f"  {n:6} in {total['shape files'][shape]:4} files  {shape}")
    streaks = sorted(total["streak"].elements())
    if streaks:
        at = {p: streaks[min(len(streaks) - 1, len(streaks) * p // 100)] for p in (50, 75, 90, 99)}
        print("\ncalls before each assistant message, percentiles:", at, "most", streaks[-1])
    results = total["result"]
    print("results longer than", {k: f"{100 * v / max(1, results['all']):.1f}%"
                                  for k, v in results.items() if k != "all"}, "of", results["all"])


if __name__ == "__main__":
    main()
