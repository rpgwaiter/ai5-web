//! GP8 background image decoder (8-bit indexed, LZSS-compressed pixels).
//! Ported from `libai5/src/cg/gp8.c` (`gp8_decode`), with the header layout
//! from `libai5/include/ai5/cg.h` (`struct cg`, `metrics`).
//!
//! Entry layout (the input to [`decode`] is the raw stored entry, not
//! LZSS-decompressed as a whole):
//!
//! ```text
//! u16le  x
//! u16le  y
//! u16le  width
//! u16le  height
//! u8     palette[256][4]          (raw, copied verbatim)
//! u8     pixels...                (byte-aligned LZSS, see lzss::decompress)
//! ```
//!
//! The decompressed pixel stream stores rows bottom-up. Each row is padded to
//! a multiple of 4 bytes (`stride`). `gp8.c` copies the first `width` bytes of
//! each stored row into the output in reverse row order.

use std::fmt;

use crate::lzss;

const HEADER_LEN: usize = 8;
const PALETTE_LEN: usize = 256 * 4;
const PIXELS_OFFSET: usize = HEADER_LEN + PALETTE_LEN;

/// Error decoding a GP8 entry, with the byte offset (within the entry) where it occurred.
/// Errors are raised by the checks this port adds to `gp8_decode` in `gp8.c`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gp8Error {
    pub offset: usize,
    pub message: String,
}

impl fmt::Display for Gp8Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at offset 0x{:08x}: {}", self.offset, self.message)
    }
}

impl std::error::Error for Gp8Error {}

/// A decoded GP8 image, as produced by `gp8_decode` in `gp8.c`.
///
/// `pixels` is 8-bit indexed, not RGBA: it has `width * height` bytes (one
/// byte per pixel), in top-to-bottom, left-to-right order. Each byte indexes
/// `palette`. `palette` entries are the 4 raw bytes from the file, unchanged
/// (`gp8.c` copies them without reordering).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gp8Image {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub palette: Vec<[u8; 4]>,
    pub pixels: Vec<u8>,
}

fn le16(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([data[off], data[off + 1]])
}

/// Decode a raw GP8 entry (as stored in the archive, before any decompression).
/// Ports `gp8_decode` in `gp8.c`.
///
/// Returns an error on truncated headers, a zero width or height, or pixel
/// data that decompresses to fewer bytes than `stride * height`. Zero width or
/// height is rejected here, although `gp8.c:30-31` would produce an empty
/// image. Extra decompressed bytes are ignored (the reference decoder warns).
pub fn decode(data: &[u8]) -> Result<Gp8Image, Gp8Error> {
    if data.len() < PIXELS_OFFSET {
        return Err(Gp8Error {
            offset: data.len(),
            message: format!(
                "GP8 header and palette need {PIXELS_OFFSET} bytes; got {}",
                data.len()
            ),
        });
    }

    let x = le16(data, 0);
    let y = le16(data, 2);
    let width = le16(data, 4);
    let height = le16(data, 6);
    if width == 0 {
        return Err(Gp8Error {
            offset: 4,
            message: format!("GP8 image has zero width ({width}x{height})"),
        });
    }
    if height == 0 {
        return Err(Gp8Error {
            offset: 6,
            message: format!("GP8 image has zero height ({width}x{height})"),
        });
    }

    let palette: Vec<[u8; 4]> = data[HEADER_LEN..PIXELS_OFFSET]
        .chunks_exact(4)
        .map(|c| [c[0], c[1], c[2], c[3]])
        .collect();

    let w = width as usize;
    let h = height as usize;
    // Deliberately not truncated to u16 as in gp8.c:34-36, so widths 65533..=65535 do not wrap to zero.
    let stride = (w + 3) & !3;
    let expected = stride * h;

    let px = lzss::decompress(&data[PIXELS_OFFSET..]);
    if px.len() < expected {
        return Err(Gp8Error {
            offset: PIXELS_OFFSET,
            message: format!(
                "GP8 pixel data too short: expected {expected} bytes, decompressed {}",
                px.len()
            ),
        });
    }

    let mut pixels = vec![0u8; w * h];
    for i in 0..h {
        let src = stride * (h - (i + 1));
        pixels[w * i..w * (i + 1)].copy_from_slice(&px[src..src + w]);
    }

    Ok(Gp8Image {
        x,
        y,
        width,
        height,
        palette,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Header + palette with palette[0] = [0x10, 0x20, 0x30, 0x00] and the rest zero.
    fn header(x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&x.to_le_bytes());
        v.extend_from_slice(&y.to_le_bytes());
        v.extend_from_slice(&w.to_le_bytes());
        v.extend_from_slice(&h.to_le_bytes());
        let mut pal = vec![0u8; PALETTE_LEN];
        pal[..4].copy_from_slice(&[0x10, 0x20, 0x30, 0x00]);
        v.extend_from_slice(&pal);
        v
    }

    #[test]
    fn round_trips_tiny_image() {
        // 3x2 image: top row [1,2,3], bottom row [4,5,6].
        // Stride is 4, rows are stored bottom-up, so the stream is
        // [4,5,6,0] then [1,2,3,0]. Eight literals: control byte 0xff.
        let mut data = header(7, 9, 3, 2);
        data.push(0xff);
        data.extend_from_slice(&[4, 5, 6, 0, 1, 2, 3, 0]);

        let img = decode(&data).expect("decode");
        assert_eq!(img.x, 7);
        assert_eq!(img.y, 9);
        assert_eq!(img.width, 3);
        assert_eq!(img.height, 2);
        assert_eq!(img.pixels, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(img.palette.len(), 256);
        assert_eq!(img.palette[0], [0x10, 0x20, 0x30, 0x00]);
    }

    #[test]
    fn truncated_pixel_data_is_error() {
        // Only 4 of the 8 bytes needed for a 3x2 image.
        let mut data = header(0, 0, 3, 2);
        data.push(0xff);
        data.extend_from_slice(&[4, 5, 6, 0]);
        let err = decode(&data).unwrap_err();
        assert_eq!(err.offset, PIXELS_OFFSET);
    }

    #[test]
    fn short_header_is_error() {
        let err = decode(&[0u8; 5]).unwrap_err();
        assert_eq!(err.offset, 5);
    }

    #[test]
    fn truncated_palette_is_error() {
        let data = header(0, 0, 3, 2);
        let err = decode(&data[..100]).unwrap_err();
        assert_eq!(err.offset, 100);
    }

    #[test]
    fn zero_width_is_error() {
        let mut data = header(0, 0, 0, 2);
        data.push(0xff);
        let err = decode(&data).unwrap_err();
        assert_eq!(err.offset, 4);
    }

    #[test]
    fn zero_height_is_error() {
        let mut data = header(0, 0, 3, 0);
        data.push(0xff);
        let err = decode(&data).unwrap_err();
        assert_eq!(err.offset, 6);
    }
}
