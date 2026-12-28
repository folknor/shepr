"""Publish the menu entry last. This runs even on a host without a display."""

import os
from pathlib import Path
import tempfile


def argument(value):
    # Desktop Entry Exec has two layers of escaping. Quote an entire
    # argument, then escape the resulting backslashes for the key file.
    if any(ord(c) < 32 for c in value):
        raise ValueError("control character in desktop command")
    quoted = "".join(("\\" if c in '\\"$`' else "") + c for c in value)
    return '"' + quoted.replace("\\", "\\\\").replace("%", "%%") + '"'


def publish(destination, contents):
    # Replace a previous file in one rename, including on a reinstall.
    with tempfile.TemporaryDirectory(dir=destination.parent) as stage:
        path = Path(stage) / destination.name
        path.write_bytes(contents)
        path.replace(destination)


def main():
    home = Path.home()
    data = Path(os.getenv("XDG_DATA_HOME") or home / ".local/share")
    root = os.getenv("CARGO_INSTALL_ROOT") or os.getenv("CARGO_HOME") or home / ".cargo"
    binaries = Path(root).absolute() / "bin"
    for name in ("shepr", "shepr-server", "shepr-layout", "shepr-gui", "shepr-web"):
        path = binaries / name
        if not path.is_file() or not os.access(path, os.X_OK):
            raise SystemExit(f"missing executable {path}, check CARGO_INSTALL_ROOT")
    if not data.is_absolute() or ":" in str(binaries):
        raise SystemExit("need absolute XDG_DATA_HOME and a bin directory usable on PATH")

    icons = data / "icons/hicolor/scalable/apps"
    licenses = data / "licenses/shepr"
    apps = data / "applications"
    for directory in (icons, licenses, apps):
        directory.mkdir(parents=True, exist_ok=True)
    publish(icons / "shepr-gui.svg", Path("desktop/shepr-gui.svg").read_bytes())
    for notice in (
        "crates/shepr-gui/src/fonts/OFL-JetBrainsMono.txt",
        "crates/shepr-gui/src/fonts/Twemoji.txt",
        "crates/shepr-server/src/server/headless/names/NOTICE-frequency-words.txt",
        "LICENSE",
        "reference/NOTICE-gpui.txt",
        "reference/NOTICE-sheprd.txt",
        "reference/voice/NOTICE-roest.txt",
        "reference/voice/NOTICE-roest-whisper.txt",
    ):
        publish(licenses / Path(notice).name, Path(notice).read_bytes())

    # The desktop may never have read a shell profile. Pass the install
    # directory as $0, keeping it out of shell source even for unusual paths.
    launch = 'export PATH="$0:$HOME/.local/bin:${PATH:-/usr/local/bin:/usr/bin:/bin}" && exec "$0/shepr-gui"'
    entry = f"""[Desktop Entry]
Type=Application
Name=shepr
Comment=Terminal workspaces for coding agents
Exec=/bin/sh -c {argument(launch)} {argument(str(binaries))}
Icon=shepr-gui
Terminal=false
Categories=System;TerminalEmulator;
"""
    publish(apps / "shepr-gui.desktop", entry.encode())


if __name__ == "__main__":
    main()
