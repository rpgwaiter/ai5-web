#!/usr/bin/env python3
"""Extract per-track FM patch tables from VGM rips into frontend/patches.json.

The M86 modules carry note data but no FM operator parameters; the original
driver's per-song patches survive in the VGM rips (converted from the same
modules by an emulator of the real driver). For each track we take the modal
value of every operator register group and emit a binary patch table
(6 channels x 4 operators x 6 registers: DT/MULT, TL, KS/AR, AM/DR, SR,
SL/RR) that the mixer applies on module load.

Usage: extract_patches.py [vgm-dir] [out-json]
"""
import collections
import json
import os
import struct
import sys

# OPN operator register groups (op offset = ch*4 + op).
REG_BASES = (0x30, 0x40, 0x50, 0x60, 0x70, 0x80)
NAMES = ("DT", "TL", "KSAR", "AMDR", "SR", "SLRR")


def chip_writes(data):
    """Yield (port, value) for every YM2608 (0x56) write in a VGM."""
    pos = 0x40
    while pos + 1 < len(data):
        c = data[pos]
        if c == 0x66:
            return
        if c == 0x61:
            pos += 3
            continue
        if c in (0x62, 0x63):
            pos += 1
            continue
        if 0x70 <= c <= 0x7f:
            pos += 1
            continue
        if c == 0x56:
            yield data[pos + 1], data[pos + 2]
            pos += 3
            continue
        if c == 0x50:
            pos += 2
            continue
        if 0x51 <= c <= 0x5f:
            pos += 3
            continue
        if c == 0x67:
            ln = struct.unpack_from("<I", data, pos + 3)[0] & 0x7fffffff
            pos += 7 + ln
            continue
        pos += 1


def track_patch(data):
    """Modal register values per (channel, operator, register group)."""
    # OPNA interleaves operators: (ch, op) -> op offset 0..23.
    opmap = [
        [0, 6, 3, 9], [1, 7, 4, 10], [2, 8, 5, 11],
        [12, 18, 15, 21], [13, 19, 16, 22], [14, 20, 17, 23],
    ]
    inv = {opnum: (ch, op) for ch in range(6) for op in range(4)
           for opnum in opmap[ch][op:op + 1]} if False else {}
    inv = {}
    for ch in range(6):
        for op in range(4):
            inv[opmap[ch][op]] = (ch, op)
    mode = collections.defaultdict(collections.Counter)
    for port, val in chip_writes(data):
        base = port & 0xf0
        if base not in REG_BASES:
            continue
        opoffs = port - base
        if opoffs > 23 or opoffs not in inv:
            continue
        # TL (0x40) carries key-off writes (0x7f) that can outnumber note-on
        # values; prefer note-on-range values for the modal pick.
        if base == 0x40 and val >= 0x60:
            cnt = mode[(base, opoffs)]
            if cnt and all(v < 0x60 for v in cnt.elements() if True) is False and any(v < 0x60 for v in cnt):
                continue
        mode[(base, opoffs)][val] += 1
    patches = [[[0 for _ in range(6)] for _ in range(4)] for _ in range(6)]
    for (base, opoffs), cnt in mode.items():
        ch, op = inv[opoffs]
        ri = REG_BASES.index(base)
        best = cnt.most_common(1)[0][0]
        if base == 0x40 and best >= 0x60:
            lo = [v for v, n in cnt.items() if v < 0x60]
            if lo:
                best = max(lo, key=lambda v: cnt[v])
        if base == 0x30 and (best & 0x0f) == 0:
            # MULT 0 silences the operator; ties at 0 mean the converter never
            # wrote a real multiplier for it. Fall back to MULT 1.
            best = best | 0x01
        patches[ch][op][ri] = best
    return patches


def main():
    vgm_dir = sys.argv[1] if len(sys.argv) > 1 else "vgm"
    out = sys.argv[2] if len(sys.argv) > 2 else "frontend/patches.json"
    mapping_path = os.path.join("frontend", "m86-map.json")
    vgm_map_path = os.path.join("frontend", "vgm-map.json")
    if not (os.path.exists(vgm_map_path) and os.path.exists(mapping_path)):
        print("missing maps")
        return
    vgm_map = json.load(open(vgm_map_path))
    out_json = {}
    for name, vgm in vgm_map.items():
        path = os.path.join(vgm_dir, vgm)
        if not os.path.exists(path):
            continue
        patches = track_patch(open(path, "rb").read())
        out_json[name] = [b for ch in patches for op in ch for b in op]
    json.dump(out_json, open(out, "w"))
    print(f"wrote {out} with {len(out_json)} tracks")


if __name__ == "__main__":
    main()