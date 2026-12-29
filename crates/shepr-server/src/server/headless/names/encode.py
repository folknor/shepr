"""Run python3 encode.py PATH_TO_FrequencyWords/content/2018 beside the notice."""

from itertools import islice
from pathlib import Path
import sys

notice = Path(__file__).with_name("NOTICE-frequency-words.txt")
tokens = notice.read_text().split("\nSupplement\n")[1].split()
for language in ("en", "no"):
    source = Path(sys.argv[1]) / language / f"{language}_50k.txt"
    with source.open(encoding="utf-8") as rows:
        for row in islice(rows, 20000):
            token = row.split()[0]
            if token.isalpha():
                tokens.append(token)

words = sorted({
    token.lower().replace("æ", "ae").replace("ø", "oe").replace("å", "aa")
    for token in tokens
})
lines = [
    "// Generated prefix-coded FrequencyWords data. Licence and recipe in the accompanying notice.",
    'pub(super) const WORDS: &[u8] = b"\\',
]
previous = ""
line = "    "
for word in words:
    prefix = 0
    for left, right in zip(previous, word):
        if left != right or not left.isascii() or prefix == 31:
            break
        prefix += 1
    record = bytes([prefix]) + word[prefix:].encode()
    escaped = "".join(chr(b) if 97 <= b <= 122 else f"\\x{b:02x}" for b in record)
    if len(line) + len(escaped) > 98:
        lines.append(line + "\\")
        line = "    "
    line += escaped
    previous = word
lines.append(line + '";')
notice.with_name("common.rs").write_text("\n".join(lines) + "\n")
