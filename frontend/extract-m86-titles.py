#!/usr/bin/env python3
"""Extract friendly titles from the .M86 modules' embedded ELF headers.

Format (docs/m86-format.md, verified empirically):
  u16 @0            = offset of the header block (near EOF)
  hdr+0..3          = "ELF " magic
  hdr+4..NUL        = title text, CP-932 encoded

Title shapes seen in the YU-NO set:
  * short ASCII/Japanese name        ("Prisoner", "Ruins", ...)
  * full score header (YUNO_0x set): "= <game> = 第NN曲 For YM-2608 ..."
    with the actual song title inside 『...』 brackets
  * empty ("ELF \\0")                -> no title, omitted from the map

Writes frontend/m86-titles.json: { "YUNO_01.M86": "Prologue", ... }

Usage: python3 extract-m86-titles.py [hoot-dir] [out-json]
"""
import json
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
HOOT = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, '..', 'Games', 'YUNO-pc98', 'hoot')
OUT = sys.argv[2] if len(sys.argv) > 2 else os.path.join(HERE, 'm86-titles.json')

LQ, RQ = '\u300e', '\u300f'  # 『 』


def extract_title(path):
    with open(path, 'rb') as f:
        data = f.read()
    if len(data) < 6:
        return None
    (hdroff,) = struct.unpack_from('<H', data, 0)
    if hdroff + 5 > len(data) or data[hdroff:hdroff + 4] != b'ELF ':
        return None
    end = data.find(b'\x00', hdroff + 4)
    if end < 0:
        end = len(data)
    raw = data[hdroff + 4:end]
    try:
        text = raw.decode('cp932')
    except UnicodeDecodeError:
        text = raw.decode('cp932', errors='replace')
    # score-header form: pull the song title out of the 『...』 brackets
    if LQ in text and RQ in text:
        a = text.index(LQ)
        b = text.index(RQ, a)
        inner = text[a + 1:b].strip()
        if inner:
            return inner
    # plain form: first line, trimmed
    line = text.split('\r\n')[0].split('\n')[0].strip()
    return line or None


def main():
    titles = {}
    for name in sorted(os.listdir(HOOT)):
        if not name.lower().endswith('.m86'):
            continue
        t = extract_title(os.path.join(HOOT, name))
        if t:
            titles[name] = t
    with open(OUT, 'w', encoding='utf-8') as f:
        json.dump(titles, f, ensure_ascii=False, indent=1, sort_keys=True)
        f.write('\n')
    total = sum(1 for n in os.listdir(HOOT) if n.lower().endswith('.m86'))
    print(f'wrote {OUT}: {len(titles)}/{total} modules titled')
    for k, v in sorted(titles.items()):
        print(f'  {k:20s} {v}')


if __name__ == '__main__':
    main()