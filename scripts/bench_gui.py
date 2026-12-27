#!/usr/bin/env python3
"""Time visible terminal updates on private Xvfb. Requires xdotool and preview_gui's tools.

Use --bin DIR to repeat with four staged debug binaries. CPU is percent of
one core, RSS is MiB. Frames count distinct sampled images, a lower bound.
Keep the default window size, layout and scale for comparable results.
"""

import argparse
import ctypes as c
import json
import os
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

import preview_gui as preview

now = time.monotonic
REPORT = preview.REPORTS / 'GUI-PERF'
NAMES = ('shepr-layout', 'shepr', 'shepr-server', 'shepr-gui')

# Raw mode, no local echo. Only the PTY's response changes the sampled
# pixels. Flood in batches with a changing counter on every line.
PANE = r"""
import os, select, time, tty
from pathlib import Path
tty.setraw(0)
os.write(1, b'\033[?25l\033[2J\033[H')
Path(str(os.getpid()) + '.ready').touch()
i = 0
while True:
    if Path('busy').exists():
        while Path('busy').exists():
            block = b''.join(b'%08x abcdefghijklm\r\n' % j for j in range(i, i+128))
            os.write(1, block)
            i += 128
        Path(str(os.getpid()) + '.bytes').write_text(str(i*len(block)//128))
    if select.select([0], [], [], .05)[0]:
        if not os.read(0, 1):
            break
        i += 1
        os.write(1, b'\033[H' + (b'W' if i%2 else b'i') * 40)
"""


def stats(pid):
    root = Path('/proc') / str(pid)
    fields = (root / 'stat').read_text().split()
    cpu = sum(map(int, fields[13:15])) / os.sysconf('SC_CLK_TCK')
    return cpu, int(fields[23]) * os.sysconf('SC_PAGE_SIZE') / 2**20


def wait_for(check):
    deadline = now() + 10
    while now() < deadline:
        if value := check():
            return value
        time.sleep(.04)
    raise TimeoutError(check)


class Window:
    def __init__(self, env):
        self.env = env
        self.id = int(self.x('search', '--onlyvisible', '--name', '^shepr$').splitlines()[0])
        self.x('windowfocus', self.id)
        self.lib = lib = c.CDLL('libX11.so.6')
        lib.XOpenDisplay.restype = c.c_void_p
        os.environ['XAUTHORITY'] = env['XAUTHORITY']
        self.display = c.c_void_p(lib.XOpenDisplay(env['DISPLAY'].encode()))
        if not self.display:
            raise RuntimeError('Cannot open private display')
        lib.XGetImage.restype = c.c_void_p
        self.xtest = c.CDLL("libXtst.so.6")
        self.code = lib.XKeysymToKeycode(self.display, ord("a"))

    def x(self, *args):
        return subprocess.check_output(['xdotool', *map(str, args)], env=self.env, timeout=4)

    def pixels(self, busy=False):
        # XImage starts with width, height, xoffset, format, data.
        width, height = (640, 8) if busy else (90, 16)
        image = c.c_void_p(self.lib.XGetImage(self.display, self.id, 285,
                            130 if busy else 62, width, height, -1, 2))
        if not image:
            raise RuntimeError('Cannot read window')
        try:
            return c.string_at(c.c_void_p.from_address(image.value + 16), width*height*4)
        finally:
            self.lib.XDestroyImage(image)

    def latency(self, slow=False):
        times = []
        for _ in range(16):
            time.sleep(.06)
            before = self.pixels()
            start = now()
            self.xtest.XTestFakeKeyEvent(self.display, self.code, 1, 0)
            self.lib.XFlush(self.display)
            try:
                while self.pixels() == before:
                    if now() - start > 3:
                        raise TimeoutError('No PTY echo')
                    time.sleep(.001)
                times.append((now()-start)*1000)
            finally:
                self.xtest.XTestFakeKeyEvent(self.display, self.code, 0, 0)
                self.lib.XFlush(self.display)
        if slow and min(times) < 95:
            raise RuntimeError("Delayed bridge was bypassed")
        print('key_ms median/max', round(statistics.median(times), 1), round(max(times), 1))


def measure(window, pids, seconds, name):
    cpu = [stats(pid)[0] for pid in pids]
    start = now()
    frames = 0
    previous = window.pixels(True)
    while now() - start < seconds:
        time.sleep(.003 if name == 'busy' else .1)
        current = window.pixels(True)
        frames += current != previous
        previous = current
    elapsed = now() - start
    result = dict(phase=name, fps=round(frames/elapsed, 1))
    for label, pid, initial in zip(('gui', 'server'), pids, cpu):
        end, rss = stats(pid)
        result[label] = dict(cpu=round(100*(end-initial)/elapsed, 2), rss=round(rss, 1))
    print(json.dumps(result), flush=True)


# Run the actual remote CLI and bridge against the same isolated server.
# Send the bridge input through a persistent SSH round trip if requested.
# A 100 ms delay per read also limits throughput under backpressure.
RELAY = r"""#!/usr/bin/python3 -I
import os, subprocess, sys, time
command = sys.argv[-1]
if sys.argv[-2] != 'slow' or not command.startswith('/bin/sh '):
    sys.exit(1)
if 'remote-client-bridge' not in command:
    os.execl('/bin/sh', 'sh', '-c', command)
with subprocess.Popen(command, shell=True, stdin=subprocess.PIPE) as bridge:
    with subprocess.Popen(RELAY_COMMAND, stdout=subprocess.PIPE) as relay:
        while data := os.read(relay.stdout.fileno(), 65536):
            time.sleep(.1)
            bridge.stdin.write(data)
            bridge.stdin.flush()
        bridge.stdin.close()
"""


def slow_link(home, env, host):
    relay = ['cat'] if not host else [
        '/usr/bin/ssh', '-F', str(Path.home()/'.ssh/config'), '-oBatchMode=yes',
        '-oStrictHostKeyChecking=yes', '-oControlPath=none', '--', host, 'cat']
    wrapper = home / 'ssh'
    wrapper.write_text(RELAY.replace('RELAY_COMMAND', repr(relay)))
    wrapper.chmod(0o700)
    config = home / 'config/shepr'
    config.mkdir(parents=True, exist_ok=True)
    (config / 'client.toml').write_text('[[machines]]\nlabel="slow"\nssh="slow"\npalette="green"\n')
    env['PATH'] = f'{home}:/usr/bin:/bin'


def bench(home, env, seconds, host):
    (home / '.bashrc').write_text('cd "$HOME" && exec python3 pane.py\n')
    (home / 'pane.py').write_text(PANE)
    with preview.running([home / 'shepr-server'], env=env, cwd=home) as server:
        time.sleep(.4)
        slow_link(home, env, host)
        with preview.running([home / 'shepr-gui'], env=env, cwd=home) as gui:
            def panes():
                return len(list(home.glob('*.ready')))
            time.sleep(1)
            wait_for(panes)
            time.sleep(1)
            window = Window(env)
            pids = gui.pid, server.pid
            window.latency()
            window.x('mousemove', '--window', window.id, 60, 143, 'click', 1)
            time.sleep(.7)
            window.latency(True)
            window.x('mousemove', '--window', window.id, 60, 62, 'click', 1)
            time.sleep(.6)
            vertical, horizontal = 'ctrl+shift+d', 'ctrl+shift+o'
            up, down, left = 'ctrl+alt+k', 'ctrl+alt+j', 'ctrl+alt+h'
            for key in [vertical, horizontal, up, vertical, down, vertical,
                        left, left, horizontal, up, vertical, down, vertical]:
                count = panes()
                window.x('key', '--delay', 30, key)
                if key in (vertical, horizontal):
                    wait_for(lambda: panes() > count)
                time.sleep(.12)
            time.sleep(1)
            measure(window, pids, 7, 'idle')
            busy = home / 'busy'
            busy.touch()
            time.sleep(2)
            measure(window, pids, seconds / 2, 'busy')
            measure(window, pids, seconds / 2, 'busy')
            window.x('key', 'ctrl+shift+m')
            time.sleep(.6)
            measure(window, pids, 3, 'master')
            window.x('key', 'Escape')
            busy.unlink()
            wait_for(lambda: len(list(home.glob('*.bytes'))) == panes())
            print('panes', panes(), 'MiB', sum(int(p.read_text()) for p in home.glob('*.bytes')) // 2**20)
            measure(window, pids, 4, 'settled')
            window.lib.XCloseDisplay(window.display)
        subprocess.run([home / 'shepr', 'stop'], env=env, check=True, timeout=15)
        server.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bin', type=Path)
    parser.add_argument('--seconds', type=int, default=32)
    parser.add_argument('--ssh', help='also round-trip bridge input through this SSH host')
    args = parser.parse_args()
    REPORT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=REPORT) as directory:
        home = Path(directory)
        for name in NAMES:
            binary = args.bin / name if args.bin else subprocess.check_output(
                ['brokkr', 'build', '--debug', name], cwd=preview.ROOT, text=True).strip()
            shutil.copy(binary, home / name)
        with preview.display(directory) as env, preview.private_server(home, env, stop_on_exit=False) as private:
            os.chdir(home)
            (home / "r").mkdir(mode=0o700)
            private["XDG_RUNTIME_DIR"] = f"/proc/{os.getpid()}/cwd/r"
            private.update(GPUI_X11_SCALE_FACTOR='1', TMPDIR=directory)
            bench(home, private, args.seconds, args.ssh)


if __name__ == '__main__':
    main()
