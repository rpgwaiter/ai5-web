//! M86 module header parsing (PLAY6 / "ELF" dialect of the FMP format).
//!
//! The module's first u16 is an offset to its header block, which sits at the
//! END of the file and starts with the magic `ELF ` (YU-NO's PLAY6 driver;
//! see the VGMRips "what is PLAY6?" thread and 98fmplayer's `fmp_load`).
//! The part/loop tables live at the START of the file, before the magic:
//!
//! ```text
//! 0x00  u16   offset of the header block ("ELF " magic; near EOF)
//! 0x02  6×u16 FM part pointers   (FM1..FM6; 0xffff = absent)
//! 0x0e  3×u16 SSG part pointers  (SSG1..SSG3)
//! 0x14  u16   RHYTHM part pointer
//! 0x16  6×u16 FM loop pointers
//! 0x22  3×u16 SSG loop pointers
//! 0x28  u16   RHYTHM loop pointer
//! 0x2a  u8    bar (default note length = bar >> 2)
//! 0x2b  u8    flags: bit0 q-gate, bit1 ppz, bit2 lfo octave fix
//! 0x2c  u16   (zero)
//! 0x2e  FM tone table (fmtoneptr; 25-byte entries)
//! ...   part streams ...
//! magic-2  u16  SSG tone table pointer (ssgtoneptr; 0xffff = absent)
//! magic+0  "ELF "
//! magic+3  u8    version byte (0 here)
//! magic+4  title text (NUL-terminated, CP-932)
//! ```
//!
//! The ADPCM melody part and the FM_EX parts do not exist in this dialect:
//! the reference player hardcodes their pointers to 0xffff.

/// Parsed M86 (PLAY6) header.
#[derive(Debug, Clone)]
pub struct Header {
    /// Version byte following the `ELF ` magic.
    pub version: u8,
    /// Part pointers: FM1-6, SSG1-3, RHYTHM (indices 0-9). 0xffff = absent.
    pub partptr: [u32; 10],
    /// Loop pointers, same order as [`Header::partptr`]. 0xffff = no loop.
    pub loopptr: [u32; 10],
    /// `bar` field: default note length is `bar >> 2`.
    pub bar: u8,
    /// Flags byte (q / ppz / lfo octave fix).
    pub flags: u8,
    /// FM tone table offset (always 0x2e in this dialect).
    pub fmtoneptr: u32,
    /// SSG tone table offset, or 0xffff when absent.
    pub ssgtoneptr: u32,
    /// Raw title bytes (up to the first NUL), for debugging only.
    pub title: Vec<u8>,
}

impl Header {
    /// Parse a module's header from its full bytes.
    ///
    /// Ported from the `ELF` branch of `fmp_load` in 98fmplayer's
    /// `fmdriver_fmp.c` (behavioural reference).
    pub fn parse(data: &[u8]) -> Result<Header, String> {
        if data.len() < 0x2e {
            return Err("module too small for header".into());
        }
        let magic = u16::from_le_bytes([data[0], data[1]]) as usize;
        if magic + 4 > data.len() || &data[magic..magic + 3] != b"ELF" {
            return Err(format!("no ELF magic at 0x{magic:x}"));
        }
        let mut partptr = [0xffffu32; 10];
        let mut loopptr = [0xffffu32; 10];
        for i in 0..10 {
            partptr[i] = u16::from_le_bytes([data[2 + 2 * i], data[3 + 2 * i]]) as u32;
            loopptr[i] = u16::from_le_bytes([data[0x16 + 2 * i], data[0x17 + 2 * i]]) as u32;
        }
        let bar = data[0x2a];
        let flags = data[0x2b];
        // ssgtoneptr: the u16 two bytes before the magic (fmp_load).
        let ssgtoneptr = if magic >= 2 && magic + 2 <= data.len() {
            let p = u16::from_le_bytes([data[magic - 2], data[magic - 1]]) as u32;
            if (p as usize) + 2 > data.len() {
                0xffff
            } else {
                p
            }
        } else {
            0xffff
        };
        // Title: NUL-terminated text after the magic (fmp_title).
        let mut title = Vec::new();
        let mut i = magic + 4;
        while i < data.len() && data[i] != 0 && title.len() < 256 {
            title.push(data[i]);
            i += 1;
        }
        Ok(Header {
            version: data[magic + 3],
            partptr,
            loopptr,
            bar,
            flags,
            fmtoneptr: 0x2e,
            ssgtoneptr,
            title,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal synthetic PLAY6 module: magic at the end, tables at 0x02.
    fn synth() -> Vec<u8> {
        let mut d = vec![0u8; 0x80];
        // part pointers: FM1 at 0x30, SSG1 at 0x40, RHY at 0x50; rest absent.
        for i in 1..10 {
            d[2 + 2 * i..4 + 2 * i].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        d[2..4].copy_from_slice(&0x30u16.to_le_bytes());
        d[0x0e..0x10].copy_from_slice(&0x40u16.to_le_bytes());
        d[0x14..0x16].copy_from_slice(&0x50u16.to_le_bytes());
        d[0x16..0x18].copy_from_slice(&0xffffu16.to_le_bytes()); // FM1 loop none
        d[0x2a] = 0x40; // bar
        d[0x2b] = 0x06; // flags: lfo octave fix
        // magic near the end, with the ssgtoneptr u16 before it.
        let magic = 0x70;
        d[0..2].copy_from_slice(&(magic as u16).to_le_bytes());
        d[magic..magic + 4].copy_from_slice(b"ELF ");
        d[magic + 3] = 0;
        d[magic - 2..magic].copy_from_slice(&0x60u16.to_le_bytes()); // ssg tone tbl
        d[magic + 4] = b'X';
        d[magic + 5] = 0;
        d
    }

    #[test]
    fn parses_synth_header() {
        let h = Header::parse(&synth()).unwrap();
        assert_eq!(h.partptr[0], 0x30);
        assert_eq!(h.partptr[6], 0x40);
        assert_eq!(h.partptr[9], 0x50);
        assert_eq!(h.partptr[1], 0xffff);
        assert_eq!(h.loopptr[0], 0xffff);
        assert_eq!(h.bar, 0x40);
        assert_eq!(h.flags, 0x06);
        assert_eq!(h.fmtoneptr, 0x2e);
        assert_eq!(h.ssgtoneptr, 0x60);
        assert_eq!(h.title, b"X");
    }

    #[test]
    fn rejects_missing_magic() {
        let d = vec![0u8; 0x40];
        assert!(Header::parse(&d).is_err());
    }

    /// Real-module smoke test (game data is git-ignored; env-gated).
    #[test]
    fn parses_real_module() {
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        for name in ["YUNO152B.M86", "YUNO_01.M86"] {
            let data = std::fs::read(format!("{dir}/{name}")).expect("read module");
            let h = Header::parse(&data).unwrap();
            // FM1 must exist and point inside the file.
            assert!(h.partptr[0] != 0xffff && (h.partptr[0] as usize) < data.len(), "{name} FM1");
            // Part pointers must be ordered (FM1 < FM2 < ... as laid out).
            for i in 0..9 {
                if h.partptr[i] != 0xffff && h.partptr[i + 1] != 0xffff {
                    assert!(h.partptr[i] < h.partptr[i + 1], "{name} part order {i}");
                }
            }
            eprintln!("{name}: title={:?}", String::from_utf8_lossy(&h.title));
        }
    }
}