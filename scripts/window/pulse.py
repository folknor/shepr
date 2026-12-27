"""The recording subset of PulseAudio v14, on a private Unix socket."""

import os
import socket
import struct
import threading
import time
import wave
from pathlib import Path

CONTROL = 0xFFFFFFFF
SOURCE = b"talsa_input.usb-MXL_990-00.analog-stereo\0"
FORMAT = b"a\x05\x01" + struct.pack(">I", 16000) + b"m\x01\0"


def number(value):
    return b"L" + struct.pack(">I", value)


def frame(conn, channel, data):
    conn.sendall(struct.pack(">II12x", len(data), channel) + data)


def stream(conn, samples, mode):
    start = time.monotonic()
    for i in range(0, 16000 * 130, 320):
        time.sleep(max(0, start + i / 16000 - time.monotonic()))
        if mode == "lost" and i >= 32000:
            frame(conn, CONTROL, number(65) + number(CONTROL) + number(0))
            return
        frame(conn, 0, samples[i * 4 : (i + 320) * 4] or bytes(1280))


def serve(conn, samples, sources, mode):
    with conn, conn.makefile("rb") as reader:
        try:
            while header := reader.read(20):
                size, channel = struct.unpack(">II12x", header)
                if channel != CONTROL:
                    raise ValueError("expected a command")
                command, seq = struct.unpack(">xIxI", reader.read(size)[:10])
                reply = number(2) + number(seq)
                if command == 8:  # auth
                    reply += number(14)
                elif command == 9:  # set client name
                    reply += number(1)
                elif command == 24:  # source list
                    reply += sources
                elif command == 5:  # create corked recording
                    if mode in ("failure", "busy") or not samples:
                        reply = number(0) + number(seq) + number(26 if mode == "busy" else 5)
                    else:
                        reply += number(0) * 2 + number(4194304) + number(1280)
                        reply += FORMAT + number(1) + SOURCE + b"0U" + bytes(8)
                elif command == 58:  # uncork
                    frame(conn, CONTROL, reply)
                    if mode == "stall":
                        reader.read(1)
                    else:
                        stream(conn, samples, mode)
                    return
                else:
                    raise ValueError(f"unexpected PulseAudio command {command}")
                frame(conn, CONTROL, reply)
        except ConnectionError:
            pass  # Release and cancellation close the stream.


def microphone(scene):
    path = Path.cwd() / "native"
    os.environ["PULSE_SERVER"] = "unix:" + str(path)
    mode = scene.get("mic")
    samples = sources = b""
    if "wav" in scene:
        with wave.open("input.wav") as wav:
            if (wav.getnchannels(), wav.getframerate(), wav.getsampwidth()) != (1, 16000, 2):
                raise ValueError("need mono 16 kHz PCM16 WAV")
            pcm = wav.readframes(wav.getnframes())
        samples = b"".join(struct.pack("<f", n / 32768) for n, in struct.iter_unpack("<h", pcm))
        sources = Path("sources.bin").read_bytes()
    elif not mode:
        return
    listener = socket.socket(socket.AF_UNIX)
    listener.bind(str(path))
    listener.listen()

    def accept():
        while True:
            conn, _ = listener.accept()
            threading.Thread(target=serve, args=(conn, samples, sources, mode), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()
