"""Empty this checkout's test scratch before brokkr check runs tests."""

import fcntl
import os
from pathlib import Path
import stat

ROOT = Path(__file__).resolve().parents[1]


def clear(directory):
    with os.scandir(directory) as entries:
        for entry in entries:
            if entry.is_dir(follow_symlinks=False):
                # A failed permission test can leave even an unreadable directory.
                os.chmod(entry.path, 0o700, follow_symlinks=False)
                clear(entry.path)
                os.rmdir(entry.path)
            else:
                os.unlink(entry.path)


def main():
    target = ROOT / "target"
    # A linked target can serve several checkouts. Match shepr-test-support.
    base = ROOT / ".local/test-scratch" if target.is_symlink() else target / "t"
    for directory in (base.parent, base):
        try:
            mode = directory.lstat().st_mode
        except FileNotFoundError:
            return
        if not stat.S_ISDIR(mode):
            raise SystemExit(f"Refusing to clear scratch through {directory}")

    # Never replace the directory we lock. Test binaries take its shared
    # lock before touching .slots and hold it until process exit.
    if mode & 0o700 != 0o700:
        os.chmod(base, 0o700, follow_symlinks=False)
    fd = os.open(base, os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(f"Tests still hold {base}, refusing to clear scratch") from None
        clear(base)
    finally:
        os.close(fd)


if __name__ == "__main__":
    main()
    print("test scratch cleared")
