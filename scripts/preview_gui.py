#!/usr/bin/env python3
"""Preview the dev GUI in private Xvfb or GNOME Wayland sessions."""

import argparse
import json
import os
import secrets
import select
import shutil
import tarfile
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



def sample(directory):
    # This is bash startup in the disposable server's first real PTY. A
    # marker lets the same pane enter the alternate screen after capture.
    (directory / "sample.txt").write_text(
        "shepr   /   terminal rendering\n\n"
        "Wide cells    \u6771\u4eac   \u4e16\u754c   \U0001f600   \U0001f469\u200d\U0001f4bb   e\u0301\n"
        "Box drawing   \u250c\u2500\u2500\u252c\u2500\u2500\u2510\n"
        "              \u2514\u2500\u2500\u2534\u2500\u2500\u2518\n"
    )
    (directory / ".bashrc").write_text(r"""
cd "$HOME"
printf '\033[2J\033[H\n  \033[1;36mshepr\033[0m   /   terminal rendering\n\n'
for base in 0 8; do
    printf '  '
    for ((i=base; i<base+8; i++)); do printf '\033[48;5;%dm      ' "$i"; done
    printf '\033[0m\n'
done
printf '\n  '
for ((i=0; i<48; i++)); do printf '\033[48;2;%d;%d;210m ' "$((72+i*3))" "$((210-i*2))"; done
printf '\033[0m\n\n  \033[1mBold\033[0m   \033[3mItalic\033[0m   \033[2mDim\033[0m   \033[7m Reverse \033[0m   \033[9mStrike\033[0m\n'
printf '  \033[4mSingle\033[0m  \033[4:2mDouble\033[0m  \033[4:3mCurly\033[0m  \033[4:4mDotted\033[0m  \033[4:5mDashed\033[0m\n\n'
tail -n +3 sample.txt | sed 's/^/  /'
printf '\n  \033[38;5;114m\u2554\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2557\n'
printf '  \u2551 \u2581\u2582\u2583\u2584\u2585\u2586\u2587\u2588 \u2551\n'
printf '  \u255a\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u2550\u255d\033[0m\n\n'
printf '  \033[36m$\033[0m nano sample.txt\033[2 q'
touch ready
while [[ ! -f fullscreen ]]; do sleep 0.1; done
exec nano --ignorercfiles sample.txt
""")


def capture(binary, env, output):
    sample(output.parent)
    with running([binary], env=env) as gui:
        def shot(path):
            # Use exactly the environment available to an SSH caller.
            caller = {k: v for k, v in env.items()
                      if k not in {"DISPLAY", "XAUTHORITY", "XDG_RUNTIME_DIR"}}
            subprocess.run([binary, "shot", "--window", str(gui.pid), "--output", path],
                           env=caller, check=True, timeout=20)
            colors = subprocess.check_output(["identify", "-format", "%k", path])
            if int(colors) <= 1:
                raise SystemExit(f"Empty window in {path}")

        deadline = time.monotonic() + 30
        while not (output.parent / "ready").exists():
            if gui.poll() is not None:
                raise SystemExit(f"GUI exited before capture ({gui.returncode})")
            if time.monotonic() >= deadline:
                raise SystemExit("No sample pane within 30 seconds")
            time.sleep(0.15)
        time.sleep(1)
        shot(output)
        (output.parent / "fullscreen").touch()
        time.sleep(1)
        fullscreen = output.parent / "fullscreen.png"
        shot(fullscreen)
        fullscreen.replace(REPORTS / fullscreen.name)


@contextmanager
def private_server(directory, env, *, stop_on_exit=True):
    # The GUI launches its own sibling. Only this launch and the matching
    # local stop command see the private socket, config and saved session.
    env = {k: v for k, v in env.items() if not k.startswith("SHEPR_")}
    if env.get("WAYLAND_DISPLAY"):
        env["WAYLAND_DISPLAY"] = os.path.join(env["XDG_RUNTIME_DIR"], env["WAYLAND_DISPLAY"])
    env.update(HOME=str(directory), SHELL="/bin/bash", XDG_RUNTIME_DIR=str(directory),
               XDG_STATE_HOME=str(directory / "state"), XDG_CONFIG_HOME=str(directory / "config"),
               XDG_DATA_HOME=str(directory / "data"), XDG_CACHE_HOME=str(directory / "cache"))
    try:
        yield env
    finally:
        if stop_on_exit:
            stop = subprocess.run([directory / "shepr", "stop"], env=env, timeout=15)
            if stop.returncode != 4:  # Already stopped.
                stop.check_returncode()


def on_desktop(directory):
    with private_server(directory, os.environ) as env:
        with running([directory / "shepr-gui"], env=env) as gui:
            try:
                gui.wait(timeout=20)
            except subprocess.TimeoutExpired:
                return
            if gui.returncode:
                raise SystemExit(gui.returncode)


def desktop(directory):
    # Bound the whole process group even if SSH disconnects.
    command = """set -eu
cd "$HOME/Programs/shepr"
mkdir -p .reports/gui
dir=$(mktemp -d "$PWD/.reports/gui/run.XXXXXXXX")
trap 'rm -rf -- "$dir"' EXIT
tar -xf - -C "$dir"
systemd-run --user --quiet --wait --pipe --collect --working-directory="$PWD" \
    --property=RuntimeMaxSec=45 --property=TimeoutStopSec=3 \
    python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); import preview_gui as p; p.on_desktop(p.Path(sys.argv[1]))' "$dir"
"""
    bundle = directory / "preview.tar"
    with tarfile.open(bundle, "w") as archive:
        for name in ("shepr-layout", "shepr", "shepr-gui", "shepr-server"):
            archive.add(directory / name, arcname=name)
        archive.add(__file__, arcname="preview_gui.py")
    with bundle.open("rb") as stream:
        subprocess.run(["ssh", "-F", Path.home() / ".ssh/config", "-o", "BatchMode=yes",
                        "-C", "plantasjen", command], stdin=stream, check=True)


def wayland(directory, hardware=False):
    # No inherited bus, display, PipeWire connection, SSH agent or config.
    # The extension, virtual devices and screenshots live in this home only.
    env = dict(PATH="/usr/bin:/bin", HOME=str(directory), LANG="C.UTF-8",
               XDG_RUNTIME_DIR=str(directory), TMPDIR=str(directory),
               VK_DRIVER_FILES="/usr/share/vulkan/icd.d/lvp_icd.json")
    if hardware:
        del env["VK_DRIVER_FILES"]
    extension = directory / ".local/share/gnome-shell/extensions/preview@shepr"
    extension.mkdir(parents=True)
    version = subprocess.check_output(["gnome-shell", "--version"], env=env,
                                      text=True).split()[-1].split(".")[0]
    (extension / "metadata.json").write_text(json.dumps({
        "uuid": "preview@shepr", "name": "Preview", "description": "Private test",
        "shell-version": [version]}))
    shutil.copy(Path(__file__).with_suffix(".js"), extension / "extension.js")
    command = """
set -eu
gsettings set org.gnome.shell enabled-extensions "['preview@shepr']"
gsettings set org.gnome.desktop.interface enable-animations false
gsettings set org.gnome.desktop.interface color-scheme prefer-dark
gsettings set org.gnome.desktop.input-sources sources "[('xkb', 'no')]"
gsettings set org.gnome.desktop.wm.preferences button-layout ':minimize,maximize,close'
gnome-shell --headless --no-x11 --wayland-display=preview --virtual-monitor=1440x900 &
shell=$!
trap 'kill "$shell" || true; wait "$shell" || true' EXIT
sleep 3
kill -0 "$shell"
test -S preview
export WAYLAND_DISPLAY=preview SHELL=/bin/bash
timeout 32 ./shepr-gui &
gui=$!
touch started
exit_code=0
wait "$gui" || exit_code=$?
./shepr stop
test "$exit_code" = 0 && test -e done
"""
    with (directory / "session.log").open("w") as log:
        subprocess.run(["dbus-run-session", "--", "bash", "-c", command],
                       cwd=directory, env=env, stdout=log, stderr=log, check=True)


def input_preview(directory, remote, hardware=False):
    output = REPORTS / "WAYLAND-WINDOW"
    output.mkdir(exist_ok=True)
    if remote:
        # Keep pictures private on the host that rendered them.
        command = """
set -eu
cd "$HOME/Programs/shepr"
mkdir -p .reports/gui
dir=$(mktemp -d "$PWD/.reports/gui/w.XXXXXXXX")
trap 'rm -rf -- "$dir"' EXIT
cd "$dir"
tar xf -
exit_code=0
python3 -c 'import preview_gui as p; p.wayland(p.Path.cwd(), HARDWARE)' || exit_code=$?
report=$(mktemp -d "$HOME/Programs/shepr/.reports/gui/wayland.XXXXXXXX")
mv session.log "$report"
find . -maxdepth 1 -name "*.png" -exec mv -t "$report" {} +
echo "plantasjen:$report"
exit "$exit_code"
""".replace("HARDWARE", str(hardware))
        with tempfile.TemporaryFile(dir=directory) as bundle:
            with tarfile.open(fileobj=bundle, mode="w") as archive:
                for name in ("shepr-layout", "shepr", "shepr-gui", "shepr-server"):
                    archive.add(directory / name, arcname=name)
                for path in (Path(__file__), Path(__file__).with_suffix(".js")):
                    archive.add(path, arcname=path.name)
            bundle.seek(0)
            subprocess.run(["ssh", "-F", Path.home() / ".ssh/config", "-o",
                            "BatchMode=yes", "-C", "plantasjen", command],
                           stdin=bundle, check=True)
            return
    else:
        try:
            wayland(directory, hardware)
        finally:
            for path in [directory / "session.log", *directory.glob("*.png")]:
                if path.exists():
                    path.replace(output / path.name)
    print(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--input", action="store_true",
                      help="private GNOME Wayland input locally if available, otherwise on plantasjen")
    mode.add_argument("--plantasjen", action="store_true",
                      help="private GNOME Wayland input on plantasjen")
    mode.add_argument("--desktop", action="store_true",
                        help="open on plantasjen for up to 20 seconds instead of capturing locally")
    parser.add_argument("--hardware", action="store_true",
                        help="allow native graphics drivers in the private Wayland session")
    args = parser.parse_args()
    if args.hardware and not (args.input or args.plantasjen):
        parser.error("--hardware requires --input or --plantasjen")
    os.chdir(ROOT)
    build_env = os.environ.copy()
    remote = args.plantasjen or (args.input and not shutil.which("gnome-shell"))
    if args.desktop or remote:
        # bygg's native AVX-512 instructions fault on plantasjen's Zen 3.
        build_env["RUSTFLAGS"] = "-Ctarget-cpu=x86-64-v3 -Cstrip=debuginfo"
    REPORTS.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=REPORTS) as temp:
        directory = Path(temp)
        for name in ("shepr-layout", "shepr", "shepr-server", "shepr-gui"):
            binary = subprocess.check_output(["brokkr", "build", "--debug", name],
                                             env=build_env, text=True).strip()
            shutil.copy(binary, directory / name)
        if args.input or remote:
            input_preview(directory, remote, args.hardware)
            return
        if args.desktop:
            desktop(directory)
            return
        with display(temp) as env, private_server(directory, env) as private:
            image = directory / "preview.png"
            capture(directory / "shepr-gui", private, image)
            destination = REPORTS / image.name
            image.replace(destination)
            print(destination)


if __name__ == "__main__":
    main()
