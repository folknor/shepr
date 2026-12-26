#!/usr/bin/env python3
"""Build the dev GUI from this tree and photograph only its window on bygg."""

import argparse
import os
import secrets
import select
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPORTS = ROOT / ".reports/gui"


@contextmanager
def running(command, **options):
    with subprocess.Popen(command, **options) as process:
        try:
            yield process
        finally:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()


@contextmanager
def display(directory):
    env = dict(os.environ, XAUTHORITY=f"{directory}/auth", XDG_RUNTIME_DIR=directory,
               VK_DRIVER_FILES="/usr/share/vulkan/icd.d/lvp_icd.json")
    for key in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "VK_ICD_FILENAMES"):
        env.pop(key, None)

    # Xvfb reads the cookie regardless of the display number. Add the client
    # entry once the server has chosen a free display and signalled readiness.
    cookie = secrets.token_hex(16)
    Path(env["XAUTHORITY"]).touch(mode=0o600)

    def authorize(name):
        subprocess.run(["xauth", "source", "-"], env=env, check=True,
                       input=f"add {name} . {cookie}\n", text=True)

    authorize(":0")
    with running(["Xvfb", "-noreset", "-displayfd", "1", "-nolisten", "tcp", "-auth", env["XAUTHORITY"],
                  "-screen", "0", "1440x900x24"], stdout=subprocess.PIPE, env=env) as server:
        if not select.select([server.stdout], [], [], 10)[0]:
            raise SystemExit("Xvfb startup timed out")
        number = server.stdout.readline().strip()
        if not number.isdigit():
            raise SystemExit("Xvfb failed to start")
        env["DISPLAY"] = f":{int(number)}"
        authorize(env["DISPLAY"])
        yield env


def capture(binary, env, output):
    with running([binary], env=env) as gui:
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if gui.poll() is not None:
                raise SystemExit(f"GUI exited before capture ({gui.returncode})")
            info = subprocess.run(["xwininfo", "-name", "shepr"], env=env, timeout=3,
                                  capture_output=True, text=True)
            if "Map State: IsViewable" in info.stdout:
                # Mapping precedes the first software-rendered frame.
                subprocess.run(["import", "-silent", "-window", "shepr", str(output)],
                               env=env, check=True, timeout=10)
                colors = subprocess.check_output(["identify", "-format", "%k", output])
                if int(colors) > 1:
                    return
            time.sleep(0.15)
        raise SystemExit("No painted shepr window within 30 seconds")


def desktop(binary):
    # Send only a disposable executable. The user manager supplies the desktop
    # session environment and bounds the lifetime even if SSH disconnects.
    command = """set -eu
cd "$HOME/Programs/shepr"
mkdir -p .reports/gui
dir=$(mktemp -d "$PWD/.reports/gui/run.XXXXXXXX")
trap 'rm -f "$dir/shepr-gui"; rmdir "$dir"' EXIT
cat > "$dir/shepr-gui"
chmod 700 "$dir/shepr-gui"
systemd-run --user --quiet --wait --pipe --collect --working-directory="$PWD" \
    --property=RuntimeMaxSec=30 --property=TimeoutStopSec=3 \
    timeout --kill-after=3 20 "$dir/shepr-gui" || test "$?" = 124
"""
    with open(binary, "rb") as executable:
        subprocess.run(["ssh", "-F", Path.home() / ".ssh/config", "-o", "BatchMode=yes",
                        "-C", "plantasjen", command], stdin=executable, check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", action="store_true",
                        help="open on plantasjen for up to 20 seconds instead of capturing locally")
    args = parser.parse_args()
    os.chdir(ROOT)
    build_env = os.environ.copy()
    if args.desktop:
        # bygg's native AVX-512 instructions fault on plantasjen's Zen 3.
        build_env["RUSTFLAGS"] = "-Ctarget-cpu=x86-64-v3 -Cstrip=debuginfo"
    binary = subprocess.check_output(["brokkr", "build", "--debug", "shepr-gui"],
                                     env=build_env, text=True).strip()
    if args.desktop:
        desktop(binary)
        return
    REPORTS.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=REPORTS) as directory, display(directory) as env:
        image = Path(directory) / "preview.png"
        capture(binary, env, image)
        destination = REPORTS / image.name
        image.replace(destination)
        print(destination)


if __name__ == "__main__":
    main()
