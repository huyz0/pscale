#!/usr/bin/env python3
"""Packs time zones into the files pscale-exec compiles in (OQ-66): the zone files a Postgres build
installed, and its `Default` abbreviations. Run it again when the recorded Postgres moves.

    python3 scripts/pack-tz.py <sharedir>/timezone <sharedir>/timezonesets/Default <release>

zones.bin: a line of text (`tz <release> <count>`), then a zone each in order of its lowercase name:
a byte of length, the name, the offset (4 bytes, big-endian) and length (2) of its TZif data in what
follows. Zones that are links share their data. abbrevs.txt: `abbreviation tz|dtz|dyntz value`."""

import pathlib
import struct
import sys

OUT = pathlib.Path(__file__).resolve().parent.parent / "crates/exec/src/scalar/tz"


def main():
    zones, abbrevs, release = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]), sys.argv[3]
    files = {str(p.relative_to(zones)): p.read_bytes() for p in zones.rglob("*") if p.is_file()}
    files = {n: b for n, b in files.items() if b[:4] == b"TZif"}
    head, body, seen = b"", b"", {}
    for name in sorted(files, key=str.lower):
        data = files[name]
        if data not in seen:
            seen[data] = len(body)
            body += data
        head += bytes([len(name)]) + name.encode() + struct.pack(">IH", seen[data], len(data))
    (OUT / "zones.bin").write_bytes(f"tz {release} {len(files)}\n".encode() + head + body)
    lines = []
    for line in abbrevs.read_text().splitlines():
        words = line.split("#")[0].split()
        if not words:
            continue
        if words[0].startswith("@"):
            sys.exit(f"pack-tz: {words[0]} in the abbreviations")
        name, value = words[0].lower(), words[1]
        kind = "dtz" if words[2:] == ["D"] else "tz" if value.lstrip("-+").isdigit() else "dyntz"
        lines.append(f"{name} {kind} {value}\n")
    (OUT / "abbrevs.txt").write_text("".join(sorted(lines)))
    print(f"pack-tz: {len(files)} zones, {len(seen)} distinct, {len(lines)} abbreviations")


main()
