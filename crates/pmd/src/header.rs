//! M86 module header parsing.
//!
//! Layout (verified empirically against the YU-NO Hoot set, and consistent
//! with the PMD family docs):
//!
//! ```text
//! 0x00  u16  sequence-data length (informational; bounds come from the file)
//! 0x02  u8   0xdd magic
//! 0x03  u8   version (0 = PC-98)
//! 0x04  13 × u16 LE section offsets:
//!        FM1 FM2 FM3 FM4 FM5 FM6  SSG1 SSG2 SSG3  ADPCM  RHY-SEQ  RHY-PAT  INSTR
//! 0x1e  tail pointers (uninterpreted; ignored by the player)
//! ```
//!
//! Section offsets point at per-part byte streams interpreted by `stream`.

/// Section slots in header order.
pub const SECTIONS: [&str; 13] = [
    "FM1", "FM2", "FM3", "FM4", "FM5", "FM6", "SSG1", "SSG2", "SSG3", "ADPCM", "RHYSEQ", "RHYPAT",
    "INSTR",
];

/// Parsed M86 header: the 13 section offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: u8,
    /// Section offsets, in [`SECTIONS`] order. 0 = section absent.
    pub sections: [u32; 13],
}

impl Header {
    /// Parse a module's header from its full bytes.
    pub fn parse(data: &[u8]) -> Result<Header, String> {
        if data.len() < 0x1e {
            return Err("module too small for header".into());
        }
        if data[2] != 0xdd {
            return Err(format!("bad magic {:#04x} (want 0xdd)", data[2]));
        }
        let mut sections = [0u32; 13];
        for (i, slot) in sections.iter_mut().enumerate() {
            *slot = u16::from_le_bytes([data[4 + i * 2], data[5 + i * 2]]) as u32;
        }
        Ok(Header { version: data[3], sections })
    }

    /// Byte range of a section, or None when absent/empty.
    pub fn section<'a>(&self, data: &'a [u8], idx: usize) -> Option<&'a [u8]> {
        let start = self.sections[idx] as usize;
        if start == 0 || start >= data.len() {
            return None;
        }
        // Sections run until the next non-zero offset greater than start.
        let end = self
            .sections
            .iter()
            .map(|&o| o as usize)
            .filter(|&o| o > start)
            .min()
            .unwrap_or(data.len());
        Some(&data[start..end.min(data.len())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_header() {
        let mut d = vec![0u8; 0x1e];
        d[2] = 0xdd;
        d[3] = 0;
        // FM1 at 0x40, ADPCM at 0x80, rest 0.
        d[4..6].copy_from_slice(&0x40u16.to_le_bytes());
        d[4 + 9 * 2..6 + 9 * 2].copy_from_slice(&0x80u16.to_le_bytes());
        let h = Header::parse(&d).unwrap();
        assert_eq!(h.version, 0);
        assert_eq!(h.sections[0], 0x40);
        assert_eq!(h.sections[9], 0x80);
        assert_eq!(h.sections[1], 0);
        let mut body = vec![0u8; 0x100];
        body[0x40] = 0x01;
        assert_eq!(h.section(&body, 0), Some(&body[0x40..0x80]));
        assert_eq!(h.section(&body, 9), Some(&body[0x80..0x100]));
        assert_eq!(h.section(&body, 1), None);
    }

    #[test]
    fn rejects_bad_magic() {
        let d = vec![0u8; 0x1e];
        assert!(Header::parse(&d).is_err());
    }

    /// Real-module smoke test (game data is git-ignored; env-gated).
    #[test]
    fn parses_real_module() {
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let path = format!("{}/YUNO152B.M86", dir);
        let data = std::fs::read(&path).expect("read module");
        let h = Header::parse(&data).unwrap();
        // Every referenced section must sit inside the file and be non-empty.
        for (i, slot) in SECTIONS.iter().enumerate() {
            if h.sections[i] != 0 {
                let s = h.section(&data, i).unwrap_or_else(|| panic!("{slot} empty"));
                assert!(!s.is_empty(), "{slot} section empty");
            }
        }
        // FM sections exist for a real track.
        assert!(h.sections[0] != 0);
    }
}