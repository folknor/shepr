"""Run with python3 from the desktop account. No network before consent."""

import argparse
import hashlib
import os
from pathlib import Path
import tempfile
import urllib.request

# Pinned in rost models.tsv. No implicit extras.
MODELS = {
    "mel": ("wake_word/melspectrogram.onnx", 1087958,
        "ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f",
        "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/melspectrogram.onnx"),
    "embedding": ("wake_word/embedding_model.onnx", 1326578,
        "70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f",
        "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/embedding_model.onnx"),
    "wake": ("wake_word/hey_jarvis_v0.1.onnx", 1271370,
        "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb",
        "https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/hey_jarvis_v0.1.onnx"),
    "vad": ("vad/silero_vad.onnx", 2327524,
        "1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3",
        "https://github.com/snakers4/silero-vad/raw/v6.2.1/src/silero_vad/data/silero_vad.onnx"),
    "small": ("stt/nb-whisper-small-q5_0.bin", 175209680,
        "2a9025afb6e825fc4ae6a46671e0cb2f43e62f1dec87270deea6fe61b5285a20",
        "https://huggingface.co/NbAiLab/nb-whisper-small/resolve/e9bb5cb83cb74c96239fd506163aa97cff2fce4c/ggml-model-q5_0.bin"),
    "medium": ("stt/nb-whisper-medium-q5_0.bin", 539212484,
        "18733de634af639a43b0f8c5f5a2ea0920de4c5b32a5570ec130981581c0e5e7",
        "https://huggingface.co/NbAiLab/nb-whisper-medium/resolve/d3a8e74ee398b63facc4a79ae9d0466cf807fe0c/ggml-model-q5_0.bin"),
    "large": ("stt/nb-whisper-large-q5_0.bin", 1081140203,
        "feb5951ae694a62cfeb81fb501f6cfa8cc50d96bcddb1e4e8215f7006bac23a2",
        "https://huggingface.co/NbAiLab/nb-whisper-large/resolve/78cb1b6fd47d697cdd7f3106d64138a0009c5b76/ggml-model-q5_0.bin"),
}


def install(root, names=("small", "vad")):
    pending = []
    for key in dict.fromkeys(names):
        name, size, checksum, url = MODELS[key]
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
    parser = argparse.ArgumentParser(description="Install named models, or small and vad by default.")
    parser.add_argument("models", nargs="*", metavar="MODEL", help=", ".join(MODELS))
    names = parser.parse_args().models
    for name in names:
        if name not in MODELS:
            parser.error(f"Unknown model {name}. Choose from {', '.join(MODELS)}")
    install(base / "rost/models", names or ("small", "vad"))
