"""One more machine of the fleet, in a sandbox of its own: its own home, name,
processes and loopback. The window's sandbox reaches it only through the
socket here, which stands for its SSH server. See ssh in program.py."""

import os
import select
import socket
import subprocess
import sys
import threading

sys.path.insert(0, "/tools")
import mocks

from controller import scenario


def session(connection):
    """One SSH command, run by the account shell. It ends with its caller."""
    with connection:
        command, streams, _, _ = socket.recv_fds(connection, 65536, 3)
        child = subprocess.Popen(["/bin/bash", "-c", command.decode()], start_new_session=True,
                                 stdin=streams[0], stdout=streams[1], stderr=streams[2])
        for stream in streams:
            os.close(stream)
        ended = os.pidfd_open(child.pid)
        try:
            select.select([ended, connection], [], [])
            if child.poll() is None:
                child.kill()
            status = child.wait()
            # sshd reports a command killed by a signal without an exit status.
            connection.send(bytes([status if status >= 0 else 255]))
        except OSError:
            pass  # The caller has gone.
        finally:
            os.close(ended)


mocks.setup(dict(scenario, window=False))
if scenario.get("state") != "stopped":
    subprocess.Popen(["shepr-server"])
with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as listener:
    listener.bind("starting")
    listener.listen(16)
    os.rename("starting", "sshd")
    while True:
        threading.Thread(target=session, args=(listener.accept()[0],), daemon=True).start()
