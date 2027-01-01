#!/usr/bin/env python3
"""Drive a private shepr browser. See scripts/web/README.md.

  scripts/web.py run --scenario approval --device android tap:Deny
  scripts/web.py run --firefox-dir ~/.local/bin/firefox --scenario long
  scripts/web.py run --scenario many --landscape tap:Fleet tree
  w=$(scripts/web.py start --device iphone)
  scripts/web.py do "$w" 'fill:Check the tests' tap:Send text:Ready. shot:reply
  scripts/web.py stop "$w"

Steps include tap:NAME, fill:TEXT, text:TEXT, until:NAME, offline, online,
tree, still, shot:NAME, turns:COUNT, wait:SECONDS, size:W,H and scroll:PIXELS.
"""

import json
import os
import shutil
import sys
from pathlib import Path

sys.dont_write_bytecode = True
import window


def add_options(parser):
    parser.add_argument("--device", choices=("iphone", "android"), default="android")
    engine = parser.add_mutually_exclusive_group()
    engine.add_argument("--browser", choices=("chromium", "firefox", "webkit"), help="override device engine")
    engine.add_argument("--firefox-dir", type=Path, help="standalone Mozilla Firefox directory for WebDriver BiDi")
    parser.add_argument("--landscape", action="store_true")
    parser.add_argument("--font", type=Path, action="append", default=[], help="extra test font file")
    parser.add_argument("--size", metavar="WIDTHxHEIGHT", help="override device viewport in CSS pixels")


def configure(scenario, args, folder):
    if args.scenario == "audio":
        rost = window.ROOT.parent / "røst"
        scenario["wav"] = str(rost / "brokkr.d/speech/npsc-short.wav")
        scenario["models"] = str(rost / "models")
    if models := scenario.pop("models", None):
        scenario["browser_models"] = str((folder / models).resolve())

    fonts = [window.ROOT / "crates/shepr-gui/src/fonts/Twemoji.ttf", *args.font]
    if any(not font.is_file() for font in fonts):
        raise ValueError("expected a font file")
    scenario["browser_fonts"] = [str(font.resolve()) for font in fonts]
    size = None
    if args.size:
        width, height = map(int, args.size.lower().split("x"))
        if min(width, height) < 1:
            raise ValueError("expected positive viewport dimensions")
        size = dict(width=width, height=height)
    engine = args.browser or ("webkit" if args.device == "iphone" else "chromium")
    firefox = None
    if args.firefox_dir:
        directory = args.firefox_dir.resolve()
        if not all((directory / name).is_file() for name in ("firefox", "libxul.so", "application.ini")):
            raise ValueError("expected a Firefox application directory")
        engine, firefox = "firefox", str(directory)
    scenario["browser"] = dict(
        device=args.device, landscape=args.landscape, size=size,
        engine=engine, firefox=firefox,
    )


def browser_mounts(home):
    # Mount just the package and requested browser. Use Playwright's own
    # registration records, including installs made by pnpm outside the tree.
    node = shutil.which("node")
    if not node:
        raise ValueError("need Node.js for Playwright")
    cache = Path(os.environ.get("PLAYWRIGHT_BROWSERS_PATH", Path.home() / ".cache/ms-playwright"))
    scenario = json.loads((home / "scenario").read_text())["scenario"]
    engine = scenario["browser"]["engine"]
    mounts = []
    for i, path in enumerate(scenario["browser_fonts"]):
        mounts += ["--ro-bind", path, f"/work/data/fonts/{i}{Path(path).suffix}"]
    if engine == "webkit":
        # The WebKit browser ships with a shell launcher.
        for command in ("dirname", "readlink", "uname"):
            path = Path("/usr/bin") / command
            mounts += ["--ro-bind", path.resolve(), path]
    if models := scenario.get("browser_models"):
        for part in ("stt", "vad"):
            mounts += ["--ro-bind", Path(models) / part, "/work/config/rost/models/" + part]
    name = "chromium-headless-shell" if engine == "chromium" else engine
    links = sorted((cache / ".links").glob("*"), key=lambda file: file.stat().st_mtime, reverse=True)
    for link in links:
        package = Path(link.read_text().strip())
        if not (package / "browsers.json").is_file():
            continue
        common = ["--ro-bind", Path(node).resolve(), "/usr/bin/node",
                  "--ro-bind", package.resolve(), "/playwright"]
        if firefox := scenario["browser"]["firefox"]:
            return mounts + common + ["--ro-bind", firefox, "/firefox"]
        browsers = json.loads((package / "browsers.json").read_text())["browsers"]
        for browser in browsers:
            if browser["name"] != name:
                continue
            directory = name.replace("-", "_") + "-" + browser["revision"]
            if (cache / directory).is_dir():
                return mounts + common + ["--ro-bind", cache / directory, "/browsers/" + directory]
    raise ValueError(f"need Playwright and its {engine} browser in {cache}")


if __name__ == "__main__":
    window.entry(sys.modules[__name__])
