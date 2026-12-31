//! Minimal VGM (Video Game Music) reader for OPNA (YM2608) playback.
//!
//! A VGM file is a sample-accurate log of sound-chip register writes plus
//! "wait" commands that advance time. This module parses the 256-byte header
//! and decodes the command stream far enough to drive [`crate::Opna`]: YM2608
//! register writes and sample waits. Command meanings follow the VGM 1.71
//! specification (vgmrips.net/wiki/VGM_Specification) and the reference
//! decoder in VGMPlay (`VGMPlay/VGMPlay.c`); header normalization mirrors
//! `ReadVGMHeader` in that file.
//!
//! Divergences / limitations:
//! - Only YM2608 (OPNA) writes are acted on; other chips' write commands are
//!   skipped using their documented operand widths, so mixed streams don't
//!   desync.
//! - 0x67 (PCM data stream) blocks are consumed but their payloads are not
//!   applied: the ROM/RAM images they carry (e.g. type 0x81, a YM2608
//!   DELTA-T image — VGMPlay's `ym2608_write_data_pcmrom`) have no
//!   counterpart in this chip, which models ADPCM sample data through
//!   [`Opna::sample_memory_mut`]. FM/SSG rips never need them.
//! - Data blocks (0x64) and PCM RAM writes (0x68) are not consumed here;
//!   VGMPlay likewise has no 0x64 case (it ends the stream on one), and
//!   0x68 only applies to PCM-bank chips. (If one is hit, decoding stops
//!   rather than desyncing.)
//! - Timing is expressed in VGM samples (the header `rate`, normally 44100).
//!   [`VgmPlayer`] creates the chip at that rate; the chip engine runs at
//!   [`crate::NATIVE_RATE`] and resamples internally, so pitch is correct.

use crate::Opna;

/// "Vgm " file identification at header offset 0x00.
pub const VGM_MAGIC: &[u8; 4] = b"Vgm ";

/// Size of the fixed VGM header.
pub const VGM_HEADER_SIZE: usize = 0x100;

// Header field offsets (little-endian u32 unless noted).
const HDR_EOF_OFFSET: usize = 0x04;
const HDR_VERSION: usize = 0x08;
const HDR_TOTAL_SAMPLES: usize = 0x18;
const HDR_LOOP_OFFSET: usize = 0x1C;
const HDR_LOOP_SAMPLES: usize = 0x20;
const HDR_RATE: usize = 0x24;
const HDR_DATA_OFFSET: usize = 0x34;
const HDR_YM2608_CLOCK: usize = 0x48;

/// Default VGM playback rate when the header rate is 0.
const DEFAULT_RATE: u32 = 44_100;

/// Fixed samples for the 1/60 s and 1/50 s delay commands at 44.1 kHz
/// (`case 0x62`/`case 0x63` in VGMPlay.c).
const WAIT_60HZ: u32 = 735;
const WAIT_50HZ: u32 = 882;

/// Errors produced while parsing a VGM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VgmError {
    /// File shorter than the 256-byte header.
    TooShort,
    /// Missing or wrong "Vgm " magic.
    BadMagic,
    /// Header version older than 1.50 (YM2608 fields not guaranteed).
    BadVersion(u32),
}

/// The header fields needed to drive the OPNA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VgmHeader {
    pub version: u32,
    pub total_samples: u32,
    pub rate: u32,
    pub ym2608_clock: u32,
    /// Absolute byte offset where the command stream begins.
    pub data_offset: usize,
    /// Absolute byte offset where the command stream ends (decoded data stops
    /// here, mirroring `VGMPos >= lngEOFOffset` in VGMPlay.c).
    pub eof_offset: usize,
    /// Absolute byte offset to rewind to on the 0x66 end-of-data command, or
    /// 0 when the stream has no loop.
    pub loop_offset: usize,
    pub loop_samples: u32,
}

/// Read a little-endian u32 at `off` in `data`.
fn read_le32_at(data: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
}

impl VgmHeader {
    /// Parse the fixed header. `data` must be at least [`VGM_HEADER_SIZE`] bytes.
    /// Pointer fields are relative to their own offset and normalized exactly
    /// as in `ReadVGMHeader` in VGMPlay.c.
    pub fn parse(data: &[u8]) -> Result<VgmHeader, VgmError> {
        if data.len() < VGM_HEADER_SIZE {
            return Err(VgmError::TooShort);
        }
        if data[..4] != *VGM_MAGIC {
            return Err(VgmError::BadMagic);
        }
        let version = read_le32_at(data, HDR_VERSION);
        if version < 0x150 {
            return Err(VgmError::BadVersion(version));
        }

        // EOF offset: relative to 0x04; 0 or past the file means "file end".
        let eof_raw = read_le32_at(data, HDR_EOF_OFFSET) as usize;
        let mut eof_offset = if eof_raw != 0 {
            HDR_EOF_OFFSET + eof_raw
        } else {
            data.len()
        };
        if eof_offset > data.len() {
            eof_offset = data.len();
        }

        // Data offset: relative to 0x34; v1.50 files always start at 0x40,
        // and an offset past EOF falls back to 0x40.
        let mut data_offset = HDR_DATA_OFFSET + read_le32_at(data, HDR_DATA_OFFSET) as usize;
        if version < 0x151 || data_offset == 0 || data_offset >= eof_offset {
            data_offset = 0x40;
        }

        // Loop offset: relative to 0x1C; disabled when there are no loop
        // samples or when it points past EOF.
        let loop_samples = read_le32_at(data, HDR_LOOP_SAMPLES);
        let mut loop_offset = HDR_LOOP_OFFSET + read_le32_at(data, HDR_LOOP_OFFSET) as usize;
        if loop_samples == 0 || loop_offset >= eof_offset {
            loop_offset = 0;
        }

        Ok(VgmHeader {
            version,
            total_samples: read_le32_at(data, HDR_TOTAL_SAMPLES),
            rate: {
                let rate = read_le32_at(data, HDR_RATE);
                if rate == 0 {
                    DEFAULT_RATE
                } else {
                    rate
                }
            },
            ym2608_clock: read_le32_at(data, HDR_YM2608_CLOCK),
            data_offset,
            eof_offset,
            loop_offset,
            loop_samples,
        })
    }
}

/// Drives an [`Opna`] chip from a VGM command stream.
///
/// Timing note: VGM wait values are in "samples" at the header `rate`
/// (normally 44 100 Hz). The chip is created at that rate (see
/// [`Opna::set_sample_rate`]), so one VGM sample maps to one chip output
/// sample. The chip engine itself runs at [`crate::NATIVE_RATE`] and
/// resamples internally — that is what makes the pitch come out right; an
/// earlier revision clocked the engine at the call rate instead and every
/// note came out NATIVE_RATE/rate times too slow.
pub struct VgmPlayer {
    chip: Opna,
    data: Vec<u8>,
    pos: usize,
    end: usize,
    loop_offset: usize,
    wait_remaining: u32,
    done: bool,
}

impl VgmPlayer {
    pub fn new(data: Vec<u8>) -> Result<Self, VgmError> {
        let header = VgmHeader::parse(&data)?;
        // Run the chip at the recording's rate so one VGM sample equals one
        // chip output sample. `header.rate` is already normalized (0 ->
        // 44 100); `set_sample_rate` ignores implausible values.
        let mut chip = Opna::new();
        chip.set_sample_rate(header.rate);
        Ok(Self {
            chip,
            data,
            pos: header.data_offset,
            end: header.eof_offset,
            loop_offset: header.loop_offset,
            wait_remaining: 0,
            done: false,
        })
    }

    /// Whether the command stream has ended (end-of-data without a loop, or
    /// the player stopped on an unknown command). Looping tracks rewind
    /// instead, so this never turns true for them. A data block that runs
    /// out at EOF without an end-of-data command does not set this; there,
    /// `generate` simply stops producing frames.
    pub fn done(&self) -> bool {
        self.done
    }

    /// Mutable access to the chip, so an external source (e.g. the native M86
    /// player's ADPCM layer) can drive the same chip the VGM stream plays on.
    pub fn chip_mut(&mut self) -> &mut Opna {
        &mut self.chip
    }

    /// Mixer gain pass-throughs (see `Opna::set_fm_gain` and friends). The
    /// page's channel controls call these mid-playback; the gains apply to
    /// every frame generated from now on.
    pub fn set_fm_gain(&mut self, ch: u32, pct: u8) {
        self.chip.set_fm_gain(ch as usize, pct);
    }

    pub fn set_adpcm_a_gain(&mut self, pct: u8) {
        self.chip.set_adpcm_a_gain(pct);
    }

    pub fn set_adpcm_b_gain(&mut self, pct: u8) {
        self.chip.set_adpcm_b_gain(pct);
    }

    pub fn set_ssg_gain(&mut self, pct: u8) {
        self.chip.set_ssg_gain(pct);
    }

    /// Fill `output` with up to `frames` stereo samples (interleaved i16),
    /// applying VGM register writes and waits in order. Returns the number of
    /// frames actually produced (may be less at end of stream).
    pub fn generate(&mut self, output: &mut [i16], frames: u32) -> u32 {
        let mut written = 0;
        while (written as usize) < frames as usize && !self.done {
            if self.wait_remaining > 0 {
                let take = (frames - written).min(self.wait_remaining);
                let start = (written as usize) * 2;
                let end_i = start + (take as usize) * 2;
                self.chip.generate(&mut output[start..end_i], take);
                written += take;
                self.wait_remaining -= take;
            } else {
                self.step();
            }
        }
        written
    }

    /// Advance the command stream and the chip clock by up to `frames`
    /// samples without rendering audio. Hardware passthrough mode: the
    /// device synthesizes from the captured write trace, but the stream
    /// position must keep moving so local playback resumes in sync when
    /// capture is toggled off. Returns the frames advanced (may be less at
    /// end of stream), like [`VgmPlayer::generate`].
    pub fn generate_hw(&mut self, frames: u32) -> u32 {
        let mut written = 0;
        while (written as usize) < frames as usize && !self.done {
            if self.wait_remaining > 0 {
                let take = (frames - written).min(self.wait_remaining);
                self.chip.advance_output(take, self.chip.sample_rate());
                written += take;
                self.wait_remaining -= take;
            } else {
                self.step();
            }
        }
        written
    }

    /// Decode and apply the next command (a write, or start a wait).
    fn step(&mut self) {
        if self.pos >= self.end {
            self.done = true;
            return;
        }
        let cmd = self.data[self.pos];
        self.pos += 1;
        match cmd {
            0x56 => { // YM2608 write port 0: address, data
                let a = self.read_u8();
                let d = self.read_u8();
                self.chip.write(0, a);
                self.chip.write(1, d);
            }
            0x57 => { // YM2608 write port 1: address, data
                let a = self.read_u8();
                let d = self.read_u8();
                self.chip.write(2, a);
                self.chip.write(3, d);
            }
            0x61 => { // 16-bit sample wait
                let n = self.read_u16();
                self.wait_remaining = n as u32;
            }
            0x62 => self.wait_remaining = WAIT_60HZ,
            0x63 => self.wait_remaining = WAIT_50HZ,
            0x70..=0x7f => self.wait_remaining = ((cmd & 0x0f) + 1) as u32,
            0x66 => { // End of data: loop or finish
                if self.loop_offset != 0 {
                    self.pos = self.loop_offset;
                } else {
                    self.done = true;
                }
            }
            0x67 => { // PCM data stream: <unused><type><len:le32><payload>
                // VGMPlay reads the type from the third byte and advances
                // 7 + len bytes in total; the first byte after the command
                // is never looked at. The high bit of the length selects a
                // second chip instance, which this player does not have.
                self.read_u8();
                let _typ = self.read_u8();
                let len = self.read_u32() & 0x7fff_ffff;
                self.skip(len); // payload consumed, not applied (see module docs)
            }
            // Skip other documented chip writes so mixed streams don't desync.
            0x50 => { self.read_u8(); }                       // SN76496
            0x31 | 0x4f => { self.read_u8(); }                // AY8910 stereo mask / GG stereo
            0x51..=0x55 | 0x58..=0x5f => { self.read_u8(); self.read_u8(); }
            // YM2413 / YM2612 / YM2151 / YM2203 / YM2610 / YM3812 / YM3526 /
            // Y8950 / YMZ280B / YMF262 (0x56/0x57 handled above).
            0xa0 | 0xa6 | 0xa7 => { self.read_u8(); self.read_u8(); }
            // AY8910, or a second YM2608 instance ("cheat mode"); the second
            // instance is skipped — this player drives one chip.
            0xe0 => { // Seek to PCM data bank position (32-bit operand)
                for _ in 0..4 { self.read_u8(); }
            }
            _ => self.done = true, // unknown/data block: stop rather than desync
        }
    }

    fn read_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            self.done = true;
            0
        }
    }

    fn read_u16(&mut self) -> u16 {
        let lo = self.read_u8() as u16;
        let hi = self.read_u8() as u16;
        lo | (hi << 8)
    }

    fn read_u32(&mut self) -> u32 {
        let b = [
            self.read_u8(),
            self.read_u8(),
            self.read_u8(),
            self.read_u8(),
        ];
        u32::from_le_bytes(b)
    }

    /// Advance past `n` payload bytes (bounds-checked like [`Self::read_u8`],
    /// but without touching each byte).
    fn skip(&mut self, n: u32) {
        self.pos = (self.pos + n as usize).min(self.data.len());
        if self.pos >= self.end {
            self.done = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_vgm(commands: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8; 0x100];
        v[0..4].copy_from_slice(b"Vgm ");
        v[0x08..0x0c].copy_from_slice(&0x00000171u32.to_le_bytes()); // version 1.71
        v[0x24..0x28].copy_from_slice(&44100u32.to_le_bytes());       // rate
        v[0x34..0x38].copy_from_slice(&(0x100u32 - 0x34).to_le_bytes()); // data offset (rel to 0x34)
        v[0x48..0x4c].copy_from_slice(&7159280u32.to_le_bytes());     // ym2608 clock
        v.extend_from_slice(commands);
        // EOF offset: end of file (relative to 0x04).
        let len = v.len() as u32;
        v[0x04..0x08].copy_from_slice(&(len - 0x04).to_le_bytes());
        v
    }

    #[test]
    fn looping_track_rewinds_at_end_of_data() {
        // A tiny loop: sample wait, then 0x66. With loop samples set, the
        // player rewinds to the wait at EOF instead of finishing, so BGM
        // cycles forever like C's mixer (audio_mixer.c cb_loop).
        let mut vgm = build_vgm(&[0x61, 0x10, 0x00, 0x66]);
        let loop_at = 0x100usize; // the wait command
        vgm[0x1C..0x20].copy_from_slice(&((loop_at - 0x1C) as u32).to_le_bytes());
        vgm[0x20..0x24].copy_from_slice(&1000u32.to_le_bytes()); // loop samples
        let mut p = VgmPlayer::new(vgm).unwrap();
        let mut buf = vec![0i16; 200 * 2];
        assert!(p.generate(&mut buf, 100) > 0);
        assert!(!p.done(), "looping track must not finish");
        assert!(p.generate(&mut buf, 100) > 0, "loop must keep producing");
        assert!(!p.done());
    }

    #[test]
    fn non_looping_track_finishes() {
        let mut p = VgmPlayer::new(build_vgm(&[0x61, 0x01, 0x00, 0x66])).unwrap();
        let mut buf = vec![0i16; 200 * 2];
        assert!(p.generate(&mut buf, 200) > 0);
        assert!(p.done(), "track without a loop offset must finish");
    }

    #[test]
    fn parse_header() {
        // One command byte so EOF sits past the data offset (a header-only
        // file would trip the data-offset-past-EOF fallback).
        let vgm = build_vgm(&[0x66]);
        let h = VgmHeader::parse(&vgm).unwrap();
        assert_eq!(h.version, 0x171);
        assert_eq!(h.rate, 44100);
        assert_eq!(h.data_offset, 0x100);
        assert_eq!(h.eof_offset, vgm.len());
        assert_eq!(h.ym2608_clock, 7159280);
        assert_eq!(h.loop_offset, 0);
    }

    #[test]
    fn bad_magic() {
        let mut vgm = build_vgm(&[]);
        vgm[0] = b'X';
        assert_eq!(VgmHeader::parse(&vgm), Err(VgmError::BadMagic));
    }

    #[test]
    fn header_normalization() {
        // Pad so the loop offset (0x110) lands inside the EOF boundary.
        // Loop offset set but no loop samples -> loop disabled.
        let mut vgm = build_vgm(&[0u8; 0x20]);
        vgm[0x1c..0x20].copy_from_slice(&(0x110u32 - 0x1c).to_le_bytes());
        let h = VgmHeader::parse(&vgm).unwrap();
        assert_eq!(h.loop_offset, 0);

        // Loop offset and samples set -> loop enabled at absolute offset.
        let mut vgm = build_vgm(&[0u8; 0x20]);
        vgm[0x1c..0x20].copy_from_slice(&(0x110u32 - 0x1c).to_le_bytes());
        vgm[0x20..0x24].copy_from_slice(&1000u32.to_le_bytes());
        let h = VgmHeader::parse(&vgm).unwrap();
        assert_eq!(h.loop_offset, 0x110);
    }

    #[test]
    fn player_wait_produces_samples() {
        let vgm = build_vgm(&[0x61, 0x10, 0x00, 0x66]); // wait 16, end
        let mut player = VgmPlayer::new(vgm).unwrap();
        let mut out = vec![0i16; 64];
        let produced = player.generate(&mut out, 32);
        assert_eq!(produced, 16);
    }

    #[test]
    fn player_applies_write_and_wait() {
        // 0x56 addr=0x28 data=0xf0 (port-0 write), wait 4, end
        let vgm = build_vgm(&[0x56, 0x28, 0xf0, 0x61, 0x04, 0x00, 0x66]);
        let mut player = VgmPlayer::new(vgm).unwrap();
        let mut out = vec![0i16; 16];
        let produced = player.generate(&mut out, 8);
        assert_eq!(produced, 4);
    }

    #[test]
    fn player_short_waits() {
        // 0x70 = wait 1 sample, 0x7f = wait 16 samples, then end
        let vgm = build_vgm(&[0x70, 0x7f, 0x66]);
        let mut player = VgmPlayer::new(vgm).unwrap();
        let mut out = vec![0i16; 64];
        let produced = player.generate(&mut out, 32);
        assert_eq!(produced, 17);
    }

    #[test]
    fn player_skips_pcm_data_stream() {
        // Mirrors the shape of real OPNA rips (e.g. the YU-NO Prologue VGM):
        // a 0x67 PCM data stream block — type 0x81 (YM2608 DELTA-T), length
        // 8, eight payload bytes — sitting in front of the FM patch writes.
        // Decoding must stay in sync and still produce sound.
        let mut cmds = vec![
            0x67, 0x66, 0x81, // command, unused byte, type
            0x08, 0x00, 0x00, 0x00, // payload length 8
            0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, // payload
        ];
        cmds.extend_from_slice(&[
            0x56, 0xa4, 0x3f, // latch: block 7, fnum high bits
            0x56, 0xa0, 0x08, // latch: fnum low bits
            0x56, 0x40, 0x00, 0x56, 0x50, 0x1f,
            0x56, 0x48, 0x00, 0x56, 0x58, 0x1f,
            0x56, 0x44, 0x00, 0x56, 0x54, 0x1f,
            0x56, 0x4c, 0x00, 0x56, 0x5c, 0x1f,
            0x56, 0xb0, 0x00,
            0x56, 0xb4, 0xc0,
            0x56, 0x28, 0xf0, // key on channel 0
            0x61, 0x80, 0x00, // wait 128
            0x66,
        ]);
        let vgm = build_vgm(&cmds);
        let mut player = VgmPlayer::new(vgm).unwrap();
        let mut buf = [0i16; 256];
        let produced = player.generate(&mut buf, 128);
        assert!(produced >= 128, "0x67 block must not stop the stream");
        assert!(
            buf.iter().any(|&s| s != 0),
            "writes after a 0x67 block must still reach the chip"
        );
    }

    #[test]
    fn player_skips_other_chip_writes() {
        // A YM2612 write (0x52, 3 bytes) and an AY8910 stereo mask (0x31,
        // 2 bytes) interleaved with the patch: skipped widths must keep the
        // stream aligned.
        let vgm = build_vgm(&[
            0x52, 0x2a, 0x00, // YM2612 write, skipped
            0x31, 0x01, // AY8910 stereo mask, skipped
            0x56, 0xa4, 0x3f,
            0x56, 0xa0, 0x08,
            0x56, 0x40, 0x00, 0x56, 0x50, 0x1f,
            0x56, 0x48, 0x00, 0x56, 0x58, 0x1f,
            0x56, 0x44, 0x00, 0x56, 0x54, 0x1f,
            0x56, 0x4c, 0x00, 0x56, 0x5c, 0x1f,
            0x56, 0xb0, 0x00,
            0x56, 0xb4, 0xc0,
            0x56, 0x28, 0xf0,
            0x61, 0x80, 0x00,
            0x66,
        ]);
        let mut player = VgmPlayer::new(vgm).unwrap();
        let mut buf = [0i16; 256];
        let produced = player.generate(&mut buf, 128);
        assert!(produced >= 128);
        assert!(buf.iter().any(|&s| s != 0));
    }

    /// Real-rip regression test: plays a VGM file from the environment
    /// (`OPNA_VGM_FILE`, a raw .vgm — the crate has no gzip support) and
    /// checks the stream decodes and the chip produces audio. Skipped when
    /// the variable is unset, like the game-file tests in ai5-core.
    #[test]
    fn real_vgm_produces_sound() {
        let Ok(path) = std::env::var("OPNA_VGM_FILE") else {
            return;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return; // missing fixture: skip, don't fail
        };
        let mut player = VgmPlayer::new(bytes).unwrap();
        // 30 s at 44.1 kHz in 4096-frame chunks; assert the stream does not
        // end early and that audible output appears.
        let chunk = 4096usize;
        let mut total = 0usize;
        let mut heard = false;
        let mut buf = vec![0i16; chunk * 2];
        for _ in 0..(30 * 44100 / chunk) {
            let n = player.generate(&mut buf, chunk as u32);
            total += n as usize;
            if !heard {
                heard = buf[..n as usize * 2]
                    .iter()
                    .any(|&s| s.abs() > 100);
            }
            if n < chunk as u32 {
                break; // end of stream (or loop exhaustion)
            }
        }
        assert!(total >= chunk, "stream should produce at least one chunk");
        assert!(heard, "real VGM should produce audible output");
    }

    #[test]
    fn vgm_fm_patch_produces_sound() {
        // End-to-end: the same channel-0 patch as `fm_keyon_produces_sound`
        // (block 7 / fnum 0x708, four operators at full volume, fast attack,
        // key on), expressed as YM2608 VGM writes, must drive the chip to
        // audible output. Operator offsets for ch0 are {0, 8, 4, 12}.
        let cmds = [
            0x56, 0xa4, 0x3f, // latch: block 7, fnum high bits
            0x56, 0xa0, 0x08, // latch: fnum low bits (applies block_freq)
            0x56, 0x40, 0x00, 0x56, 0x50, 0x1f, // op offset 0:  TL, AR
            0x56, 0x48, 0x00, 0x56, 0x58, 0x1f, // op offset 8:  TL, AR
            0x56, 0x44, 0x00, 0x56, 0x54, 0x1f, // op offset 4:  TL, AR
            0x56, 0x4c, 0x00, 0x56, 0x5c, 0x1f, // op offset 12: TL, AR
            0x56, 0xb0, 0x00, // algorithm 0, feedback 0
            0x56, 0xb4, 0xc0, // enable left+right output
            0x56, 0x28, 0xf0, // key on channel 0, all operators
            0x61, 0x80, 0x00, // wait 128 samples
            0x66,             // end of data
        ];
        let vgm = build_vgm(&cmds);
        let mut player = VgmPlayer::new(vgm).unwrap();
        let mut buf = [0i16; 256];
        let produced = player.generate(&mut buf, 128);
        assert!(produced >= 128, "player should produce the full wait");
        assert!(
            buf.iter().any(|&s| s != 0),
            "VGM-driven FM key-on should produce audible output"
        );
    }
}