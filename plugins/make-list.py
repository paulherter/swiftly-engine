#!/usr/bin/env python3
"""Writes index.json, the list a plugin source consists of, from the .wasm files in files/.

Usage: python3 make-list.py <folder> <name of the source>
"""

import hashlib
import json
import pathlib
import sys


def number(data, at):
    """An unsigned LEB128 number and the place behind it."""
    value = shift = 0
    while True:
        byte = data[at]
        value |= (byte & 0x7F) << shift
        at, shift = at + 1, shift + 7
        if byte < 0x80:
            return value, at


def manifest(data):
    if data[:8] != b"\0asm\1\0\0\0":
        sys.exit("not a WebAssembly module")
    at = 8
    while at < len(data):
        kind = data[at]
        size, at = number(data, at + 1)
        end = at + size
        if kind == 0:
            length, name = number(data, at)
            if data[name : name + length] == b"swiftly.manifest":
                return json.loads(data[name + length : end])
        at = end
    sys.exit("no manifest")


if len(sys.argv) != 3:
    sys.exit(__doc__)
folder = pathlib.Path(sys.argv[1])
plugins = []
for file in sorted((folder / "files").glob("*.wasm")):
    data = file.read_bytes()
    entry = manifest(data)
    entry.pop("settings", None)
    entry["file"] = f"files/{file.name}"
    entry["sha256"] = hashlib.sha256(data).hexdigest()
    plugins.append(entry)
text = json.dumps({"api": 1, "name": sys.argv[2], "plugins": plugins}, ensure_ascii=False, indent=2)
(folder / "index.json").write_text(text + "\n", encoding="utf-8")
print(f"{len(plugins)} plugins")
