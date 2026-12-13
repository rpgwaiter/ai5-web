//! Byte-aligned LZSS decompression, as used by AI5WIN archives for compressed
//! files (MES scripts, DATA). Ported from `libai5/src/lzss.c`
//! (`lzss_decompress_with_limit` with no output limit).
//!
//! Stream format: each control byte governs the next 8 items, LSB first.
//! A set bit is a literal byte. A clear bit is a back-reference of two bytes
//! `lo, hi`: `offset = ((hi & 0xf0) << 4) | lo` into a 4 KiB ring buffer, and
//! `count = 3 + (hi & 0x0f)`.

const FRAME_SIZE: usize = 0x1000;
const FRAME_MASK: usize = FRAME_SIZE - 1;
/// Initial write position of the ring buffer (as in the reference decoder).
const FRAME_INIT_POS: usize = 0xfee;

/// Decompress a byte-aligned LZSS stream.
///
/// Truncated input is tolerated: decoding stops at the end of the input and
/// returns whatever has been produced so far, matching the reference decoder.
pub fn decompress(input: &[u8]) -> Vec<u8> {
    let mut frame = [0u8; FRAME_SIZE];
    let mut frame_pos = FRAME_INIT_POS;
    let mut out = Vec::with_capacity(input.len() * 2);
    let mut pos = 0usize;

    'outer: while pos < input.len() {
        let ctl = input[pos];
        pos += 1;

        for bit in 0..8 {
            if ctl & (1 << bit) != 0 {
                // literal
                if pos >= input.len() {
                    break 'outer;
                }
                let b = input[pos];
                pos += 1;
                frame[frame_pos & FRAME_MASK] = b;
                frame_pos += 1;
                out.push(b);
            } else {
                // back-reference
                if input.len() - pos < 2 {
                    break 'outer;
                }
                let lo = input[pos];
                let hi = input[pos + 1];
                pos += 2;

                let mut offset = (((hi & 0xf0) as usize) << 4) | lo as usize;
                let count = 3 + (hi & 0x0f) as usize;
                for _ in 0..count {
                    let v = frame[offset & FRAME_MASK];
                    offset += 1;
                    frame[frame_pos & FRAME_MASK] = v;
                    frame_pos += 1;
                    out.push(v);
                }
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_literals() {
        // control byte 0xff: eight literal bytes follow
        let input = [0xff, b'H', b'E', b'L', b'L', b'O', b'!', b'!', b'?'];
        assert_eq!(decompress(&input), b"HELLO!!?".to_vec());
    }

    #[test]
    fn back_reference_into_initial_frame() {
        // ctl 0xfd: bit0 literal 'A' (written at ring pos 0xfee);
        // bit1 back-reference offset 0xfee, count 3 -> copies 'A','A','A'
        // (ring pos 0xfee is the literal); bits 2.. are 1 so the
        // remaining bits would read literals, but input ends, so decoding stops.
        let input = [0xfd, b'A', 0xee, 0xf0];
        assert_eq!(decompress(&input), vec![b'A', b'A', b'A', b'A']);
    }

    #[test]
    fn truncated_input_returns_partial_output() {
        let input = [0xff, b'X', b'Y'];
        assert_eq!(decompress(&input), b"XY".to_vec());
    }

    #[test]
    fn empty_input_is_empty_output() {
        assert!(decompress(&[]).is_empty());
    }
}
