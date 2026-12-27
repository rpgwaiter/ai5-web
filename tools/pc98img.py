#!/usr/bin/env python3
"""Inspect and extract PC-98 disk images (d88/hfe/etc.).

The preservation-set images in Games/YUNO-pc98 do not all start with a plain
FAT12 boot sector (some carry a catalog header), so this tool probes:

  * file size vs. candidate geometries (cylinders x heads x sectors x size)
  * a FAT12 boot-sector signature (EB/FF jmp + OEM name) at every plausible
    header offset (0, 128, 256, 512, 1024, 2048) and sector size (512..4096)
  * a brute-force scan of the first 64 KiB for that signature

When a boot sector is found it parses the BPB, walks the FAT12 root directory
and can extract every file to a directory.

Usage:
  pc98img.py probe IMAGE            # geometry + boot-sector hunt, no extract
  pc98img.py list IMAGE             # root directory listing
  pc98img.py extract IMAGE OUTDIR   # extract all root files
"""
import os
import struct
import sys

SECTOR_CANDIDATES = (512, 1024, 2048, 4096)
HEADER_CANDIDATES = (0, 128, 256, 512, 1024, 2048)
BOOT_OEMS = (b"MSDOS5.0", b"MSDOS4.0", b"MSDOS3.3", b"OKYS", b"MKSYS",
             b"UNIX    ", b" mkdosfs", b"MSWIN4.0", b"MSWIN4.1")


def find_boot(data, limit=65536):
    """Return (offset, bps) of a FAT12 boot sector, or None."""
    for off in HEADER_CANDIDATES:
        for bps in SECTOR_CANDIDATES:
            if off + bps > len(data):
                continue
            sec = data[off:off + bps]
            if sec[0] in (0xEB, 0xE9, 0xFF) and sec[54:58] in BOOT_OEMS or \
               (sec[0] in (0xEB, 0xE9) and any(sec[i:i + 8] in BOOT_OEMS
                                               for i in (3, 11))):
                return off, bps
            # PC-98 images sometimes put the OEM id at 3..10 with jmp EB xx
            if sec[0] == 0xEB and any(sec[o:o + len(oem)] == oem
                                      for oem in BOOT_OEMS
                                      for o in (3,)):
                return off, bps
    # brute force: jmp EB/ E9 at some byte, OEM name within 64 bytes
    for i in range(min(limit, len(data) - 64)):
        if data[i] not in (0xEB, 0xE9):
            continue
        for oem in BOOT_OEMS:
            j = data.find(oem, i, i + 64)
            if j != -1 and j - i < 20:
                # sector size: next power of two that divides the image
                for bps in SECTOR_CANDIDATES:
                    if (len(data) - i) % bps == 0:
                        return i, bps
                return i, 1024
    return None


class Fat12:
    def __init__(self, data, boot_off, bps):
        self.d = data
        self.bps = bps
        b = data[boot_off:boot_off + bps]
        self.spc = b[13]
        self.rsv = struct.unpack_from("<H", b, 14)[0]
        self.nfat = b[16]
        self.rootn = struct.unpack_from("<H", b, 17)[0]
        self.tot16 = struct.unpack_from("<H", b, 19)[0]
        self.spfat = struct.unpack_from("<H", b, 22)[0]
        self.spt = struct.unpack_from("<H", b, 24)[0]
        self.heads = struct.unpack_from("<H", b, 26)[0]
        self.fat_off = boot_off + self.rsv * bps
        self.root_off = self.fat_off + self.nfat * self.spfat * bps
        self.data_off = self.root_off + ((self.rootn + 15) // 16) * 32

    def fat(self, cluster):
        i = cluster + (cluster // 2)
        if cluster % 2 == 0:
            return self.d[i] | ((self.d[i + 1] & 0x0F) << 8)
        return (self.d[i] >> 4) | (self.d[i + 1] << 4)

    def cluster_data(self, cluster):
        out = b""
        c = cluster
        while 2 <= c < 0xFF8:
            off = self.data_off + (c - 2) * self.spc * self.bps
            out += self.d[off:off + self.spc * self.bps]
            c = self.fat(c)
        return out

    def root_entries(self):
        ents = []
        for i in range(self.rootn):
            e = self.d[self.root_off + i * 32:self.root_off + i * 32 + 32]
            if len(e) < 32 or e[0] == 0x00:
                break
            if e[0] == 0xE5:
                continue
            name = e[0:11].decode("ascii", "replace")
            attr = e[11]
            size = struct.unpack_from("<I", e, 28)[0]
            clus = (e[26] << 8) | e[27]
            ents.append((name, attr, size, clus))
        return ents


def cmd_probe(path):
    data = open(path, "rb").read()
    print(f"{path}: {len(data)} bytes")
    for cyl, hd, spt in ((80, 2, 8), (80, 2, 9), (79, 2, 8), (80, 1, 8)):
        for bps in (512, 1024, 2048):
            if cyl * hd * spt * bps == len(data):
                print(f"  geometry match: {cyl}cyl {hd}head {spt}sect x{bps}")
    boot = find_boot(data)
    if boot:
        off, bps = boot
        print(f"  FAT12 boot sector at 0x{off:x}, {bps} B/sector")
        f = Fat12(data, off, bps)
        print(f"  spc={f.spc} nfat={f.nfat} rootn={f.rootn} "
              f"spfat={f.spfat} spt={f.spt} heads={f.heads}")
    else:
        print("  no FAT12 boot sector found in first 64 KiB")


def cmd_list(path):
    data = open(path, "rb").read()
    boot = find_boot(data)
    if not boot:
        print("no boot sector; cannot list")
        return
    f = Fat12(data, *boot)
    for name, attr, size, clus in f.root_entries():
        kind = "dir" if attr & 0x10 else "file"
        print(f"  {kind} {name} {size}")


def cmd_extract(path, outdir):
    data = open(path, "rb").read()
    boot = find_boot(data)
    if not boot:
        print("no boot sector; cannot extract")
        return
    f = Fat12(data, *boot)
    os.makedirs(outdir, exist_ok=True)
    for name, attr, size, clus in f.root_entries():
        if attr & 0x10:
            continue
        blob = f.cluster_data(clus)[:size]
        with open(os.path.join(outdir, name), "wb") as fh:
            fh.write(blob)
        print(f"  wrote {name} ({len(blob)} bytes)")




# ---------------------------------------------------------------- HFE v3
#
# HFE stores raw bitcells, not sectors: header (512B) + track LUT + per-track
# interleaved (side0 256B | side1 256B) bitstream blocks with HFEv3 opcodes.
# Decoding here: header -> LUT -> per-side bitstream (opcodes applied, bits
# LSB-first) -> MFM sector scan.

import struct as _st


def hfe_header(data):
    if data[:8] not in (b"HXCHFEV3", b"HXCPICFE"):
        return None
    return {
        "sig": data[:8].decode(),
        "revision": data[8],
        "ntracks": data[9],
        "nsides": data[10],
        "encoding": data[11],
        "bitrate": _st.unpack_from("<H", data, 12)[0],
        "tl_offset": _st.unpack_from("<H", data, 18)[0] * 512,
    }


def hfe_tracks(data):
    h = hfe_header(data)
    if not h:
        return None
    n = h["ntracks"]
    lut = []
    for i in range(n):
        off = _st.unpack_from("<H", data, h["tl_offset"] + i * 4)[0] * 512
        ln = _st.unpack_from("<H", data, h["tl_offset"] + i * 4 + 2)[0]
        lut.append((off, ln))
    return h, lut


def _bits_rev(b):
    return int(f"{b:08b}"[::-1], 2)


def hfe_side_bitstream(data, off, ln, side):
    """Return the (LSB-first) bit list for one side of a track."""
    bits = []
    pos = off
    end = off + ln
    while pos < end:
        blk = data[pos:pos + 512]
        half = blk[side * 256:side * 256 + 256]
        for byte in half:
            rb = _bits_rev(byte)
            # HFEv3 opcodes live in the raw byte's high nibble after reversal?
            # Spec: opcode pattern (byte & 0xF0) == 0xF0 on the raw byte.
            if (byte & 0xF0) == 0xF0:
                op = byte & 0x0F
                if op == 0xF - 0xF:  # NOP 0xF0
                    continue
                if op == 0x01:  # SETINDEX
                    continue
                if op == 0x02:  # SETBITRATE: consumes next byte too
                    pos += 1
                    continue
                if op == 0x03:  # SKIPBITS
                    continue
                if op == 0x04:  # RAND
                    continue
            bits.extend((rb >> (7 - i)) & 1 for i in range(8))
        pos += 512
    return bits


def hfe_dump(path, outdir):
    data = open(path, "rb").read()
    h, lut = hfe_tracks(data)
    if not h:
        print("not an HFE image")
        return
    print(f"HFE {h['sig']} rev={h['revision']} tracks={h['ntracks']} "
          f"sides={h['nsides']} enc={h['encoding']} bitrate={h['bitrate']}")
    os.makedirs(outdir, exist_ok=True)
    for t, (off, ln) in enumerate(lut):
        if not ln:
            continue
        for side in range(h["nsides"]):
            bits = hfe_side_bitstream(data, off, ln, side)
            by = bytearray()
            for i in range(0, len(bits) - 7, 8):
                v = 0
                for j in range(8):
                    v = (v << 1) | bits[i + j]
                by.append(v)
            with open(os.path.join(outdir, f"t{t:02d}s{side}.bin"), "wb") as f:
                f.write(by)
    print(f"wrote bitstreams to {outdir}")




# ---------------------------------------------------------------- MFI (MAME)
#
# MAME floppy image: 32-byte header (sign, cyl_count|resolution<<30, head_count,
# form_factor, variant), then a 16-byte entry per track/head
# (offset, compressed_size, uncompressed_size, write_splice), then per-track
# zlib-compressed u32 flux cells: bits 0-27 = delta-packed time, bits 28-31 =
# type (0=flux flip, 1=neutral, 2=damaged, 3=end). Times are absolute after
# de-deltaing. MFM decode from flux: interval T/2 twice -> data 1, interval T
# -> data 0.

import zlib


def mfi_tracks(data):
    if data[:15] not in (b"MAMEFLOPPYIMAGE", b"MESSFLOPPYIMAG"):
        return None
    cyl = _st.unpack_from("<I", data, 16)[0]
    resolution = cyl >> 30
    cyl &= 0x3fffffff
    heads = data[20]
    n_entries = (cyl << resolution) * heads
    ents = []
    for i in range(n_entries):
        off, comp, unc, splice = _st.unpack_from("<IIII", data, 32 + i * 16)
        ents.append((off, comp, unc, splice))
    return cyl, heads, ents


def mfi_cell_stream(data, off, comp, unc):
    raw = zlib.decompress(data[off:off + comp])
    cells = []
    t = 0
    for i in range(0, len(raw) - 3, 4):
        v = _st.unpack_from("<I", raw, i)[0]
        t += v & 0x0fffffff
        cells.append((v >> 28, t))
    return cells


def mfm_decode(cells):
    """Flux cells -> bytes via MFM decode.

    State machine: at a boundary flip, a T/2 interval to the next flip means
    a middle flip (data 1) followed by a T/2 back to a boundary; a T interval
    means the next flip is a boundary (data 0).
    """
    flips = [t for typ, t in cells if typ == 0]
    if len(flips) < 4:
        return b""
    intervals = [b - a for a, b in zip(flips, flips[1:])]
    # Nominal bit time from the modal interval (sync regions dominate a
    # track); a single jittered interval must not define the scale.
    from collections import Counter
    mode = Counter(intervals).most_common(1)[0][0]
    t_half = max(1, mode // 2)
    out = bytearray()
    cur = 0
    nbits = 0
    at_boundary = True
    for i, iv in enumerate(intervals):
        if at_boundary:
            if iv <= t_half + 1:
                cur = (cur << 1) | 1
                nbits += 1
                at_boundary = False  # now at a middle flip
            else:
                cur = cur << 1
                nbits += 1
                # at_boundary stays True (next flip is a boundary)
        else:
            # middle flip -> boundary; no data bit here
            at_boundary = True
        if nbits == 8:
            out.append(cur & 0xff)
            cur = 0
            nbits = 0
    return bytes(out)


def mfi_dump(path, outdir):
    data = open(path, "rb").read()
    info = mfi_tracks(data)
    if not info:
        print("not an MFI image")
        return
    cyl, heads, ents = info
    print(f"MFI cyl={cyl} heads={heads} entries={len(ents)}")
    os.makedirs(outdir, exist_ok=True)
    for i, (off, comp, unc, splice) in enumerate(ents):
        if not comp:
            continue
        cells = mfi_cell_stream(data, off, comp, unc)
        raw = mfm_decode(cells)
        trk, hd = i // heads, i % heads
        with open(os.path.join(outdir, f"t{trk:02d}s{hd}.bin"), "wb") as f:
            f.write(raw)
    print(f"wrote decoded tracks to {outdir}")




# ---------------------------------------------------------------- ISO9660
#
# CD data tracks (MODE1/2352): PVD at logical sector 16; walk the root
# directory (and subdirs) to list/extract files.

def iso_find_pvd(data, sector=2352):
    pvd = data.find(b"CD001", 16 * sector)
    if pvd == -1:
        return None
    return pvd - 1  # PVD starts at the type byte


def iso_list(data, sector=2352, verbose=True):
    p = iso_find_pvd(data)
    if p is None:
        print("no ISO9660 PVD")
        return
    base = p  # absolute offset of PVD type byte
    vol_id = data[base + 40:base + 40 + 32].decode("ascii", "replace").strip()
    # MODE1/2352: user data of logical sector N lives at N*2352 + 16.
    def user(n):
        return n * sector + 16
    root_len = data[base + 156]
    root_rec = data[base + 156:base + 156 + root_len]
    # root record: extent/location (LE at +2, BE at +10), len +4/+14
    ext_le = _st.unpack_from("<I", root_rec, 2)[0]
    len_le = _st.unpack_from("<I", root_rec, 10)[0]
    if verbose:
        print(f"ISO9660 volume: {vol_id}")

    def walk(ext, length, prefix, depth=0):
        blob = data[user(ext): user(ext) + length]
        i = 0
        while i < len(blob):
            rl = blob[i]
            if rl == 0:
                i += 1
                continue
            rec = blob[i:i + rl]
            if len(rec) < 34:
                i += rl
                continue
            flags = rec[25]
            extn = _st.unpack_from("<I", rec, 2)[0]
            ln = _st.unpack_from("<I", rec, 10)[0]
            name = rec[33:33 + rec[32]].decode("cp932", "replace").split(";")[0]
            if name in (".", "..") or not name:
                pass
            elif flags & 0x02:
                print("  " * depth + f"[dir] {name}")
                if depth < 6:
                    walk(extn, ln, name, depth + 1)
            else:
                print("  " * depth + f"{name} {ln}")
            i += rl

    walk(ext_le, len_le, "")




def iso_extract(path, outdir, only=None):
    data = open(path, "rb").read()
    p = iso_find_pvd(data)
    if p is None:
        print("no ISO9660 PVD")
        return
    sector = 2352

    def user(n):
        return n * sector + 16

    os.makedirs(outdir, exist_ok=True)

    seen = set()

    def walk(ext, length):
        if ext in seen or length == 0:
            return
        seen.add(ext)
        blob = data[user(ext): user(ext) + length]
        i = 0
        while i < len(blob):
            rl = blob[i]
            if rl == 0:
                i += 1
                continue
            rec = blob[i:i + rl]
            if len(rec) < 34:
                break
            flags = rec[25]
            extn = _st.unpack_from("<I", rec, 2)[0]
            ln = _st.unpack_from("<I", rec, 10)[0]
            name = rec[33:33 + rec[32]].decode("cp932", "replace").split(";")[0]
            if name and name not in (".", ".."):
                if not (flags & 0x02):
                    if only is None or name in only:
                        with open(os.path.join(outdir, name), "wb") as f:
                            f.write(data[user(extn):user(extn) + ln])
                        print(f"wrote {name} ({ln} bytes)")
                else:
                    walk(extn, ln)
            i += rl

    root_len = data[p + 156]
    root_rec = data[p + 156:p + 156 + root_len]
    walk(_st.unpack_from("<I", root_rec, 2)[0],
         _st.unpack_from("<I", root_rec, 10)[0])


if __name__ == "__main__":
    if len(sys.argv) < 3:
        print(__doc__)
        sys.exit(2)
    cmd = sys.argv[1]
    if cmd == "probe":
        cmd_probe(sys.argv[2])
    elif cmd == "list":
        cmd_list(sys.argv[2])
    elif cmd == "isoextract":
        iso_extract(sys.argv[2], sys.argv[3],
                    set(sys.argv[4:]) if len(sys.argv) > 4 else None)
    elif cmd == "iso":
        iso_list(open(sys.argv[2], "rb").read())
    elif cmd == "mfi":
        mfi_dump(sys.argv[2], sys.argv[3])
    elif cmd == "hfe":
        hfe_dump(sys.argv[2], sys.argv[3])
    elif cmd == "extract":
        cmd_extract(sys.argv[2], sys.argv[3])
    else:
        print(__doc__)
        sys.exit(2)