//! Reader for AI5WIN `.ARC` archives using the "typical" index encoding
//! (XOR-obfuscated entry table). Ported from
//! `libai5/src/arc/open.c` (`arc_get_metadata`, `typical_read_entry`,
//! `create_index`).
//!
//! File layout:
//!
//! ```text
//! u32le  nr_files
//! entry[nr_files]  (each: name[name_length] + u32le offset + u32le size, XOR-obfuscated)
//! file data...
//! ```
//!
//! The name length, name XOR key, field order and both XOR keys are not stored
//! anywhere; they are recovered from the first three index entries, because the
//! first file's data begins right after the index.

use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use crate::lzss;

/// Upper bound from the reference implementation; anything larger is rejected.
const MAX_SANE_FILES: u32 = 100_000;
/// Candidate name-field lengths, in the order the reference tries them.
const NAME_LENGTHS: [usize; 6] = [0x0c, 0x10, 0x14, 0x1e, 0x20, 0x100];
/// Bytes of the index needed to probe all candidate layouts (3 entries of the largest size).
const PROBE_LEN: usize = 0x318;
/// Offset of the entry table within the archive.
const INDEX_OFFSET: u32 = 4;

/// Errors returned when opening or reading an archive.
#[derive(Debug)]
pub enum ArcError {
    /// Underlying I/O failure, including reads past the end of the source.
    Io(io::Error),
    /// The header declares an implausible number of files.
    InsaneFileCount(u32),
    /// The index layout could not be recognised (not a typical-format archive).
    UnrecognisedIndex,
    /// An entry points outside the archive.
    EntryOutOfBounds {
        index: usize,
        offset: u32,
        size: u32,
        archive_size: u64,
    },
    /// No entry with the requested name exists.
    NotFound(String),
    /// Entry index out of range.
    IndexOutOfRange(usize),
}

impl fmt::Display for ArcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArcError::Io(e) => write!(f, "archive I/O error: {e}"),
            ArcError::InsaneFileCount(n) => write!(f, "archive file count is not sane: {n}"),
            ArcError::UnrecognisedIndex => write!(f, "unrecognised archive index layout"),
            ArcError::EntryOutOfBounds {
                index,
                offset,
                size,
                archive_size,
            } => write!(
                f,
                "entry {index} ({offset:#x} + {size:#x}) extends beyond end of archive ({archive_size:#x})"
            ),
            ArcError::NotFound(name) => write!(f, "no archive entry named {name:?}"),
            ArcError::IndexOutOfRange(i) => write!(f, "entry index {i} out of range"),
        }
    }
}

impl std::error::Error for ArcError {}

impl From<io::Error> for ArcError {
    fn from(e: io::Error) -> Self {
        ArcError::Io(e)
    }
}

/// How the stored bytes of an entry should be interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    /// Stored bytes are the file as-is (images, sound, music).
    Raw,
    /// Stored bytes are byte-aligned LZSS (MES scripts and DATA in YU-NO).
    Lzss,
}

/// One file in the archive, as described by the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// File name exactly as stored (Shift-JIS in the original game; not decoded here).
    pub name: Vec<u8>,
    /// Absolute byte offset of the stored data.
    pub offset: u32,
    /// Size of the stored data (before decompression).
    pub size: u32,
}

impl Entry {
    /// Lossy UTF-8 view of the name, for display only.
    pub fn name_lossy(&self) -> String {
        String::from_utf8_lossy(&self.name).into_owned()
    }
}


/// Archive handle. `R` is any seekable byte source (a `File`, a `Cursor`, or a
/// browser-backed reader), so this crate has no filesystem dependency.
pub struct Archive<R> {
    source: R,
    archive_size: u64,
    entries: Vec<Entry>,
    /// Upper-cased name -> index into `entries`. First occurrence wins.
    index: HashMap<Vec<u8>, usize>,
}

fn le32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn is_print(c: u8) -> bool {
    (0x20..=0x7e).contains(&c)
}

/// Port of `get_offset_and_size_key`. `off` and `size` hold the three
/// (encrypted) values for the first, second and third entries, in that order.
/// Returns `(offset_key, size_key)` if the guessed offset is consistent.
fn check_keys(off: [u32; 3], size: [u32; 3], off_guess: u32, archive_size: u64) -> Option<(u32, u32)> {
    let off_key = off[0] ^ off_guess;
    let off_next = off[1] ^ off_key;
    if off_next <= off_guess {
        return None;
    }

    let size_guess = off_next - off_guess;
    let size_key = size[0] ^ size_guess;
    let size_next = size[1] ^ size_key;
    // The reference implementation performs these sums in 32-bit unsigned arithmetic.
    if (off_guess.wrapping_add(size_guess) as u64) >= archive_size
        || (off_next.wrapping_add(size_next) as u64) >= archive_size
    {
        return None;
    }

    let off_next2 = off[2] ^ off_key;
    let size_next2 = size[2] ^ size_key;
    if off_next.wrapping_add(size_next) != off_next2 {
        return None;
    }
    if (off_next2.wrapping_add(size_next2) as u64) >= archive_size {
        return None;
    }

    Some((off_key, size_key))
}

/// Recovered layout of the index entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    name_length: usize,
    name_key: u8,
    offset_field: usize,
    size_field: usize,
    offset_key: u32,
    size_key: u32,
}

impl Layout {
    fn entry_size(&self) -> usize {
        self.name_length + 8
    }
}


/// Port of the probing loop in `arc_get_metadata`: try each candidate name
/// length and both field orders until the three probe entries are consistent.
fn detect_layout(probe: &[u8], nr_files: u32, archive_size: u64) -> Option<Layout> {
    for &len in NAME_LENGTHS.iter() {
        let name_key = probe[len - 1];

        // The name (up to its terminator) must be printable once decoded.
        let name_ok = probe[..len]
            .iter()
            .take_while(|&&b| b != name_key)
            .all(|&b| is_print(b ^ name_key));
        if !name_ok {
            continue;
        }

        let stride = len + 8;
        let fst_a = le32(probe, len);
        let fst_b = le32(probe, len + 4);
        let snd_a = le32(probe, stride + len);
        let snd_b = le32(probe, stride + len + 4);
        let thd_a = le32(probe, 2 * stride + len);
        let thd_b = le32(probe, 2 * stride + len + 4);

        let off_guess = INDEX_OFFSET.wrapping_add(nr_files.wrapping_mul(stride as u32));

        // Offset stored before size.
        if let Some((offset_key, size_key)) = check_keys(
            [fst_b, snd_b, thd_b],
            [fst_a, snd_a, thd_a],
            off_guess,
            archive_size,
        ) {
            return Some(Layout {
                name_length: len,
                name_key,
                offset_field: len + 4,
                size_field: len,
                offset_key,
                size_key,
            });
        }

        // Size stored before offset.
        if let Some((offset_key, size_key)) = check_keys(
            [fst_a, snd_a, thd_a],
            [fst_b, snd_b, thd_b],
            off_guess,
            archive_size,
        ) {
            return Some(Layout {
                name_length: len,
                name_key,
                offset_field: len,
                size_field: len + 4,
                offset_key,
                size_key,
            });
        }
    }
    None
}

fn decode_entry(raw: &[u8], layout: &Layout, index: usize, archive_size: u64) -> Result<Entry, ArcError> {
    // Name is null-terminated after XOR; take bytes up to the terminator.
    let name: Vec<u8> = raw[..layout.name_length]
        .iter()
        .map(|&b| b ^ layout.name_key)
        .take_while(|&b| b != 0)
        .collect();

    let offset = le32(raw, layout.offset_field) ^ layout.offset_key;
    let size = le32(raw, layout.size_field) ^ layout.size_key;

    // Reference implementation sums these in 32-bit arithmetic.
    if (offset.wrapping_add(size) as u64) > archive_size {
        return Err(ArcError::EntryOutOfBounds {
            index,
            offset,
            size,
            archive_size,
        });
    }

    Ok(Entry { name, offset, size })
}

impl<R: Read + Seek> Archive<R> {
    /// Open an archive from a seekable source and read its index.
    pub fn open(mut source: R) -> Result<Self, ArcError> {
        let archive_size = source.seek(SeekFrom::End(0))?;
        source.seek(SeekFrom::Start(0))?;

        let mut head = [0u8; 4];
        source.read_exact(&mut head)?;
        let nr_files = u32::from_le_bytes(head);
        if nr_files > MAX_SANE_FILES {
            return Err(ArcError::InsaneFileCount(nr_files));
        }

        let mut probe = vec![0u8; PROBE_LEN];
        source.seek(SeekFrom::Start(INDEX_OFFSET as u64))?;
        source.read_exact(&mut probe)?;

        let layout = detect_layout(&probe, nr_files, archive_size).ok_or(ArcError::UnrecognisedIndex)?;

        let entry_size = layout.entry_size();
        let mut table = vec![0u8; nr_files as usize * entry_size];
        source.seek(SeekFrom::Start(INDEX_OFFSET as u64))?;
        source.read_exact(&mut table)?;

        let mut entries = Vec::with_capacity(nr_files as usize);
        for (i, raw) in table.chunks_exact(entry_size).enumerate() {
            entries.push(decode_entry(raw, &layout, i, archive_size)?);
        }

        // Case-insensitive index; the first of any duplicate names wins.
        let mut index = HashMap::with_capacity(entries.len());
        for (i, e) in entries.iter().enumerate() {
            index.entry(e.name.to_ascii_uppercase()).or_insert(i);
        }

        Ok(Archive {
            source,
            archive_size,
            entries,
            index,
        })
    }

    /// Size of the archive in bytes.
    pub fn archive_size(&self) -> u64 {
        self.archive_size
    }

    /// All entries, in archive order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Index of the entry with the given name (ASCII case-insensitive).
    pub fn find(&self, name: &str) -> Option<usize> {
        self.index.get(&name.as_bytes().to_ascii_uppercase()).copied()
    }

    /// Read the stored bytes of entry `index`, decompressing if requested.
    pub fn read(&mut self, index: usize, compression: Compression) -> Result<Vec<u8>, ArcError> {
        let (offset, size) = {
            let e = self.entries.get(index).ok_or(ArcError::IndexOutOfRange(index))?;
            (e.offset, e.size)
        };

        self.source.seek(SeekFrom::Start(offset as u64))?;
        let mut buf = vec![0u8; size as usize];
        self.source.read_exact(&mut buf)?;

        Ok(match compression {
            Compression::Raw => buf,
            Compression::Lzss => lzss::decompress(&buf),
        })
    }

    /// Read an entry by name (case-insensitive).
    pub fn read_by_name(&mut self, name: &str, compression: Compression) -> Result<Vec<u8>, ArcError> {
        let index = self
            .find(name)
            .ok_or_else(|| ArcError::NotFound(name.to_string()))?;
        self.read(index, compression)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Build a typical-format archive. Name field is `name_length` bytes,
    /// NUL-terminated then XOR'd with `name_key`; offset and size are
    /// little-endian u32 XOR'd with their keys.
    fn build_archive(files: &[(&str, &[u8])], name_length: usize, name_key: u8, offset_key: u32, size_key: u32) -> Vec<u8> {
        let nr = files.len() as u32;
        let entry_size = name_length + 8;
        let data_start = 4 + files.len() * entry_size;

        let mut out = nr.to_le_bytes().to_vec();
        // Layout detection reads a fixed-size probe (PROBE_LEN) from the index,
        // so pad small archives the same way the real files are padded.
        let min_len = 4 + PROBE_LEN;
        let mut data = Vec::new();
        let mut table = Vec::new();
        let mut offset = data_start as u32;
        for (name, body) in files {
            let mut field = vec![0u8; name_length];
            field[..name.len()].copy_from_slice(name.as_bytes());
            for b in field.iter_mut() {
                *b ^= name_key;
            }
            table.extend_from_slice(&field);
            table.extend_from_slice(&(offset ^ offset_key).to_le_bytes());
            table.extend_from_slice(&((body.len() as u32) ^ size_key).to_le_bytes());
            data.extend_from_slice(body);
            offset += body.len() as u32;
        }
        out.extend_from_slice(&table);
        out.extend_from_slice(&data);
        if out.len() < min_len {
            // Padding only affects the probe window; entry offsets are unchanged.
            out.resize(min_len, 0);
        }
        out
    }

    #[test]
    fn opens_synthetic_archive_and_reads_files() {
        // Layout detection needs at least three entries.
        let files: Vec<(&str, &[u8])> = vec![
            ("START.MES", b"first file body"),
            ("DATA.BIN", b"second"),
            ("LAST.TXT", b"third file, a little longer"),
        ];
        let bytes = build_archive(&files, 0x0c, 0x5a, 0x1234_5678, 0x0bad_f00d);
        let mut arc = Archive::open(Cursor::new(bytes)).expect("open");

        assert_eq!(arc.entries().len(), 3);
        assert_eq!(arc.entries()[0].name, b"START.MES".to_vec());
        assert_eq!(arc.read_by_name("data.bin", Compression::Raw).expect("read"), b"second".to_vec());
        assert_eq!(arc.read(2, Compression::Raw).expect("read"), b"third file, a little longer".to_vec());
    }

    #[test]
    fn duplicate_names_first_wins() {
        let files: Vec<(&str, &[u8])> = vec![("A.BIN", b"one"), ("B.BIN", b"two"), ("A.BIN", b"three")];
        let bytes = build_archive(&files, 0x10, 0x33, 0x0100_0007, 0x0000_0003);
        let mut arc = Archive::open(Cursor::new(bytes)).expect("open");
        assert_eq!(arc.find("A.BIN"), Some(0));
        assert_eq!(arc.read_by_name("A.BIN", Compression::Raw).unwrap(), b"one".to_vec());
    }

    #[test]
    fn missing_name_is_not_found() {
        let files: Vec<(&str, &[u8])> = vec![("A", b"a"), ("B", b"b"), ("C", b"c")];
        let bytes = build_archive(&files, 0x0c, 0x21, 0x10, 0x20);
        let mut arc = Archive::open(Cursor::new(bytes)).expect("open");
        assert!(matches!(arc.read_by_name("NOPE", Compression::Raw), Err(ArcError::NotFound(_))));
    }

    #[test]
    fn rejects_insane_file_count() {
        let mut bytes = (MAX_SANE_FILES + 1).to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0u8; PROBE_LEN]);
        assert!(matches!(Archive::open(Cursor::new(bytes)), Err(ArcError::InsaneFileCount(_))));
    }
}
