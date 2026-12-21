"""Regenerates pyunicode.json: the Unicode facts of Python's own str that `pyfmt` must reproduce.

Run from the repository root's `server` directory with the server's interpreter (`;` separates
paths on Windows, `:` elsewhere). The script imports nothing from the server, but the interpreter
is the one every other fixture uses:

    cd server && PYTHONPATH="src;." uv run --no-sync python ../rust/server-rs/tests/fixtures/generate_pyunicode.py

Contents: the characters `str.isspace` accepts (what `str.strip()` removes), the code point
ranges `str.isprintable` rejects (what `repr()` escapes) and every character with a decimal digit
value (what `int()` reads). The values are produced by Python, never written by hand; the Unicode
version is the interpreter's, so a different interpreter can change the file.
"""
import json
import pathlib
import sys
import unicodedata

whitespace = [cp for cp in range(0x110000) if chr(cp).isspace()]

nonprintable = []
start = None
for cp in range(0x110000):
    if not chr(cp).isprintable() and cp != 0x20:
        if start is None:
            start = cp
        last = cp
    elif start is not None:
        nonprintable.append([start, last])
        start = None
if start is not None:
    nonprintable.append([start, last])

decimal = [[cp, unicodedata.decimal(chr(cp))] for cp in range(0x110000) if unicodedata.decimal(chr(cp), None) is not None]

out = {
    "python": sys.version.split()[0],
    "unidata_version": unicodedata.unidata_version,
    "whitespace": whitespace,
    "nonprintable_ranges": nonprintable,
    "decimal": decimal,
}
target = pathlib.Path(__file__).with_name("pyunicode.json")
target.write_text(json.dumps(out, separators=(",", ":")) + "\n", encoding="utf-8")
print(f"wrote {target}")
