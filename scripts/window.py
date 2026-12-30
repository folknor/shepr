#!/usr/bin/env python3
"""Drive a private shepr window. See scripts/window/README.md.

  w=$(scripts/window.py start --scenario everything)
  scripts/window.py tree "$w"
  scripts/window.py do "$w" key:ctrl+shift+m 'type:Hei' key:Return still shot:chat
  scripts/window.py stop "$w"
  scripts/window.py run --scenario approval until:Approve click:Approve still

Steps (quote a whole step containing spaces)
  click:NAME or click:X,Y   double:... triple:... right:... move:...
  drag:X,Y,X,Y wheel:up,3 down:1 up:1 key:ctrl+shift+t
  keydown:Alt_L keyup:Alt_L type:TEXT size:W,H wait:SECONDS
  until:NAME text:SUBSTRING state:w1:p1,working still tree status shot:LABEL
Key names such as enter, right and escape accept any case. Unknown keys fail the step.
Scenarios: empty, everything, many, long, trouble, approval, audio or a TOML path.
"""

import argparse
import errno
import fcntl
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
BASE = ROOT / "target/dev-window"
TOOLS = HERE / "window"
BINS = ("shepr", "shepr-layout", "shepr-server", "shepr-gui")
BUILD = "window-build"
WEB = None


def fingerprint(env):
    files = subprocess.check_output(
        [
            "git",
            "ls-files",
            "-co",
            "--exclude-standard",
            "-z",
            "src",
            "crates",
            "docs",
            "*.toml",
            "Cargo.lock",
            "build.rs",
            ".cargo",
        ],
        cwd=ROOT,
    )
    h = hashlib.sha256(str(env.get("RUSTFLAGS")).encode())
    for name in sorted(set(files.split(b"\0")) - {b""}):
        path = ROOT / os.fsdecode(name)
        if path.is_file():
            h.update(name + b"\0" + hashlib.sha256(path.read_bytes()).digest())
    return h.hexdigest()


def identity(path):
    # Even a pre-tree GUI may treat unexpected arguments as a launch.
    cmd = ["bwrap", "--unshare-all", "--die-with-parent", "--dev", "/dev", "--proc", "/proc"]
    for directory in ("/usr/lib", "/usr/lib64", "/lib", "/lib64"):
        cmd += ["--ro-bind", directory, directory]
    cmd += ["--ro-bind", path, "/probe", "/probe", "--version"]
    result = subprocess.run(
        cmd, env={"PATH": "/usr/bin"}, check=False, capture_output=True, text=True, timeout=8
    )
    match = re.fullmatch(re.escape(path.name) + r" [^+\s]+\+([0-9a-f]{16})", result.stdout.strip())
    if result.returncode or not match:
        raise ValueError(f"{path} lacks a usable --version build ID: {result.stdout} {result.stderr}")
    return match[1]


def reconcile(env, key):
    # Each pass takes one brokkr lock. The raw snapshots survive the run,
    # so probing and linking them never holds up another project.
    for attempt in range(4):
        try:
            output = subprocess.check_output(["brokkr", "run", BUILD], cwd=ROOT, env=env)
        except subprocess.CalledProcessError:
            # An edit can invalidate brokkr's launch probe before we get any IDs.
            current = fingerprint(env)
            if current == key or attempt == 3:
                raise
            print("Retrying build after source change", file=sys.stderr)
            key = current
            continue
        paths = [Path(os.fsdecode(p)) for p in output.removesuffix(b"\0").split(b"\0")]
        if tuple(path.name for path in paths) != BINS:
            raise ValueError(f"unexpected {BUILD} artifacts: {paths}")
        ids = {path.name: identity(path) for path in paths}
        if len(set(ids.values())) == 1:
            return ids[BINS[0]], dict(zip(BINS, paths, strict=True))
        print("Retrying mixed builds", ids, file=sys.stderr)
        key = fingerprint(env)
    raise ValueError(f"tree is changing during builds: {ids}")


def build_set(env):
    BASE.mkdir(parents=True, exist_ok=True)
    variant = hashlib.sha256(env.get("RUSTFLAGS", "").encode()).hexdigest()[:12]
    sets = BASE / "sets" / variant
    sets.mkdir(parents=True, exist_ok=True)
    with (BASE / "build.lock").open("w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        cache = sets / "latest.json"
        saved = json.loads(cache.read_text()) if cache.exists() else {}
        last = sets / saved.get("id", "none")
        key = fingerprint(env)
        if saved.get("key") == key and all((last / n).is_file() for n in BINS):
            return last

        try:
            stamp, paths = reconcile(env, key)
        except (ValueError, subprocess.SubprocessError) as error:
            hint = (
                f". Last matching set: --bin {last}" if last.is_dir() else ". No matching set cached yet"
            )
            raise RuntimeError(str(error).rstrip(".") + hint) from error
        directory = sets / stamp
        with tempfile.TemporaryDirectory(dir=sets) as temp:
            for name, path in paths.items():
                # A shared target symlink can put the cache on another disk.
                try:
                    os.link(path, Path(temp) / name)
                except OSError as error:
                    if error.errno != errno.EXDEV:
                        raise
                    shutil.copy2(path, Path(temp) / name)
            if not directory.exists():
                os.rename(temp, directory)
            else:
                for name in BINS:
                    os.replace(Path(temp) / name, directory / name)
        # A converged set may predate an edit. Never key it to that newer tree.
        valid = key == fingerprint(env)
        cache.with_suffix(".new").write_text(json.dumps({"key": key if valid else None, "id": stamp}))
        cache.with_suffix(".new").replace(cache)
        return directory


def binaries(folder, dest):
    if not folder:
        folder = build_set(os.environ)
    for name in BINS:
        if folder.resolve().is_relative_to((BASE / "sets").resolve()):
            os.link(folder / name, dest / name)
        else:
            subprocess.run(["cp", "--reflink=auto", folder / name, dest / name], check=True)
    ids = {name: identity(dest / name) for name in BINS}
    if len(set(ids.values())) != 1:
        raise ValueError(f"mismatched --bin executables: {ids}")


def sandbox(home):
    # No host root, home, devices, bus, network or general bin directory.
    cmd = [
        "bwrap",
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--hostname",
        "speilegg",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--bind",
        home,
        "/work",
        "--bind",
        BASE / home.name[2:],
        "/work/report",
        "--chdir",
        "/work",
        "--ro-bind",
        home / "bin",
        "/app",
        "--ro-bind",
        home / "bin",
        "/work/bin",
        "--ro-bind",
        home / "tools",
        "/tools",
        "--symlink",
        "work/scratch",
        "/tmp",
    ]
    for path in [
        "/usr/lib",
        "/usr/lib64",
        "/usr/share",
        "/etc/fonts",
        "/etc/ld.so.cache",
        "/etc/localtime",
        "/etc/ImageMagick-7",
        "/var/cache/fontconfig",
    ]:
        if Path(path).exists():
            cmd += ["--ro-bind", path, path]
    for name in [
        "python3",
        "bash",
        "sh",
        "env",
        *([] if WEB else ["Xvfb", "xkbcomp", "xauth", "xdotool"]),
        "nano",
        "touch",
        "tail",
        "sed",
        "sleep",
        "cat",
        "true",
        "false",
        "hostname",
        "git",
    ]:
        path = "/usr/bin/" + name
        cmd += ["--ro-bind", Path(path).resolve(), path]
    if WEB:
        return cmd + WEB.browser_mounts(home) + ["/usr/bin/python3", "-IB", "/tools/web_worker.py"]
    return cmd + ["/usr/bin/python3", "-IB", "/tools/worker.py"]


def supervise(home, lease):
    try:
        env = {
            "PATH": "/work/mock:/app:/usr/bin",
            "HOME": "/work",
            "SHELL": "/bin/bash",
            "LANG": "C.UTF-8",
            "TMPDIR": "/work/scratch",
            "XDG_RUNTIME_DIR": "/work",
            "XDG_CONFIG_HOME": "/work/config",
            "XDG_DATA_HOME": "/work/data",
            "XDG_CACHE_HOME": "/work/cache",
            "XDG_STATE_HOME": "/work/state",
            "LP_NUM_THREADS": "3",
            "RAYON_NUM_THREADS": "2",
            # Nvidia's EGL library crashes Xvfb without its device nodes.
            "__EGL_VENDOR_LIBRARY_FILENAMES": "/usr/share/glvnd/egl_vendor.d/50_mesa.json",
        }
        subprocess.run(sandbox(home), env=env, check=True)
    finally:
        if WEB:
            for path in [home / "calls", *home.glob("state/**/*.log")]:
                if path.is_file():
                    shutil.copyfile(path, BASE / home.name[2:] / path.name)
        shutil.rmtree(home)


def clean():
    for home in BASE.glob("w-????????"):
        try:
            with (home / "lease").open() as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                shutil.rmtree(home)
        except (FileNotFoundError, BlockingIOError):
            continue


def request(home, steps):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.connect(str(home / "control"))
        conn.sendall(json.dumps(steps).encode() + b"\n")
        line = conn.makefile("rb").readline()
        if not line:
            raise RuntimeError("window exited, see " + str(BASE / home.name[2:] / "log"))
        reply = json.loads(line)
        for line in reply["output"]:
            print(line)
        if reply.get("error"):
            raise RuntimeError(reply["error"])


def start(args):
    source = TOOLS / (args.scenario + ".toml")
    if not source.exists():
        source = Path(args.scenario)
    scenario = tomllib.loads(source.read_text())
    if WEB:
        WEB.configure(scenario, args, source.parent)
    home = Path(tempfile.mkdtemp(prefix="w-", dir=BASE))
    name = home.name[2:]
    report = BASE / name
    report.mkdir()
    with (home / "lease").open("w") as lease:
        fcntl.flock(lease, fcntl.LOCK_EX)
        for directory in ["scratch", "bin", "tools", "mock"]:
            (home / directory).mkdir()
        (home / "scratch/.X11-unix").mkdir()
        binaries(args.bin, home / "bin")
        for path in [HERE / "preview_gui.py", *TOOLS.glob("*.py")]:
            shutil.copy(path, home / "tools")
        if WEB:
            for script in ("web_worker.py", "browser.cjs"):
                shutil.copy(HERE / "web" / script, home / "tools")
        if clip := scenario.get("wav"):
            shutil.copyfile(source.parent / clip, home / "input.wav")
            if not WEB:
                fixture = ROOT / "crates/shepr-voice/src/pulse/sources-pipewire.bin"
                shutil.copyfile(fixture, home / "sources.bin")
        if models := scenario.get("models"):
            destination = home / "config/rost/models"
            destination.mkdir(parents=True)
            for part in ("stt", "vad"):
                subprocess.run(
                    ["cp", "-r", "--reflink=auto", source.parent / models / part, destination],
                    check=True,
                )
        (home / "scenario").write_text(
            json.dumps({"scenario": scenario, "idle": args.idle, "report": str(report)})
        )
        (home / "report").mkdir()
        with (report / "log").open("wb") as log:
            proc = subprocess.Popen(
                [sys.executable, WEB.__file__ if WEB else __file__, "_supervise", home, str(lease.fileno())],
                pass_fds=(lease.fileno(),),
                start_new_session=True,
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
            )
    try:
        deadline = time.monotonic() + 20
        while not (home / "control").exists():
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError((report / "log").read_text()[-1500:])
            time.sleep(0.03)
        if args.action == "run":
            request(home, ["run", *args.steps])
        else:
            request(home, ["start"])
            print(name, flush=True)
            if args.hold:
                proc.wait()
            return
    finally:
        if args.action == "run" or sys.exc_info()[0]:
            if WEB:
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    pass
            if proc.poll() is None:
                proc.terminate()
            proc.wait()
            clean()


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(
        description=WEB.__doc__ if WEB else __doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    commands = parser.add_subparsers(dest="action", required=True)
    for action in ("run", "start", "list", "do", "shot", "tree", "logs", "stop"):
        p = commands.add_parser(action)
        if action in ("run", "start"):
            if action == "start":
                p.add_argument("--hold", action="store_true", help="keep a container exec session alive")
            if WEB:
                WEB.add_options(p)
            p.add_argument("--scenario", default="empty")
            p.add_argument("--bin", type=Path, help="four matching debug siblings")
            p.add_argument("--idle", type=int, default=600, help="unused seconds before shutdown")
        elif action != "list":
            p.add_argument("name")
        if action in ("run", "do"):
            p.add_argument("steps", nargs="*")
    args = parser.parse_args()
    BASE.mkdir(parents=True, exist_ok=True)
    clean()
    if args.action in ("start", "run"):
        if args.idle <= 0:
            parser.error("--idle must be positive")
        return start(args)
    if args.action == "list":
        for path in BASE.glob("w-*/control"):
            print(path.parent.name[2:])
        return
    if not re.fullmatch("[a-z0-9_]{8}", args.name):
        parser.error("invalid instance name")
    home = BASE / ("w-" + args.name)
    if args.action == "logs":
        if home.is_dir():
            request(home, ["logs"])
        print((BASE / args.name / "log").read_text(errors="replace"))
        paths = [home / "calls", *home.glob("state/**/*.log")]
        if WEB and not home.exists():
            report = BASE / args.name
            paths = [report / "calls", *report.glob("*.log")]
        for path in paths:
            if path.is_file():
                print(path.name, path.read_text(errors="replace")[-8000:])
        return
    request(home, [args.action, *getattr(args, "steps", [])])
    if args.action == "stop":
        for _ in range(100):
            if not home.exists():
                return
            time.sleep(0.05)
        raise RuntimeError("shutdown timed out")


def entry(web=None):
    global WEB, BASE, BINS, BUILD
    if web:
        WEB = web
        BASE = ROOT / "target/dev-web"
        BINS = ("shepr", "shepr-layout", "shepr-server", "shepr-web")
        BUILD = "web-build"

    if sys.argv[1:2] == ["_supervise"]:
        home = Path(sys.argv[2])
        lease = int(sys.argv[3])
        if (
            home.parent != BASE
            or not re.fullmatch("w-[a-z0-9_]{8}", home.name)
            or not os.path.samestat(os.fstat(lease), (home / "lease").stat())
        ):
            sys.exit("invalid instance lease")
        supervise(home, lease)
    else:
        try:
            main()
        except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as e:
            clean()
            sys.exit(str(e))


if __name__ == "__main__":
    entry()
