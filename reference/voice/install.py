"""Run with python3 from the desktop account. No network before consent."""

import hashlib
import os
from pathlib import Path
import tempfile
import urllib.request

MODELS = (
    ("stt/nb-whisper-small-q5_0.bin", 175209680,
     "2a9025afb6e825fc4ae6a46671e0cb2f43e62f1dec87270deea6fe61b5285a20",
     "https://huggingface.co/NbAiLab/nb-whisper-small/resolve/"
     "e9bb5cb83cb74c96239fd506163aa97cff2fce4c/ggml-model-q5_0.bin"),
    ("vad/silero_vad.onnx", 2327524,
     "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3",
     "https://github.com/snakers4/silero-vad/raw/v6.2.1/src/silero_vad/data/silero_vad.onnx"),
)


def install(root):
    pending = []
    for name, size, checksum, url in MODELS:
        path = root / name
        print(f"{path} ({size:,} bytes)\n  {url}\n  SHA-256 {checksum}")
        if path.exists():
            with path.open("rb") as source:
                if (path.stat().st_size != size or
                        hashlib.file_digest(source, "sha256").hexdigest() != checksum):
                    raise SystemExit(f"Different file at {path}. Move it aside to install.")
            print("  Already verified")
        else:
            pending.append((path, size, checksum, url))
    if not pending:
        return
    if input("Download missing files and install here? Type yes to proceed: ") != "yes":
        raise SystemExit("Cancelled")
    for path, size, checksum, url in pending:
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(dir=path.parent) as output:
            digest = hashlib.sha256()
            with urllib.request.urlopen(url, timeout=60) as source:
                while chunk := source.read(65536):
                    if output.tell() + len(chunk) > size:
                        raise SystemExit(f"Oversize download for {path}")
                    digest.update(chunk)
                    output.write(chunk)
            if output.tell() != size or digest.hexdigest() != checksum:
                raise SystemExit(f"Bad length or SHA-256 for {path}")
            output.flush()
            os.link(output.name, path)
        print(f"Installed {path}")


if __name__ == "__main__":
    base = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    if not base.is_absolute():
        raise SystemExit("Use an absolute config directory")
    install(base / "rost/models")
