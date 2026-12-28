//! ADPCM sample-bank loading for the native player.
//!
//! The OPNA ADPCM sample memory holds 4-bit delta codes, two per byte
//! (see `opna::adpcm`): each code is `mul = 2*(n&7)+1` steps of the adaptive
//! step table, signed by bit 3. The Hoot archive distributes the OPNA drum
//! kit as seven 8-bit PCM WAVs (bd/hh/rim/rym/sd/tom/top); this module
//! delta-encodes each WAV into a region of the sample memory so `AdpcmKeyOn`
//! events can trigger real drum samples.
//!
//! Encoding is greedy: per sample, pick the code whose decoded step lands
//! closest to the target amplitude, adapting the step index exactly as the
//! decoder does, so the round trip tracks the source waveform.

/// One drum's region in the sample memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// Inclusive start offset in sample memory (byte-addressed; 2 codes/byte).
    pub start: u32,
    /// Inclusive end offset.
    pub end: u32,
}

/// Amplitude gain applied to Hoot kit WAVs on load. The WAVs are already
/// full-scale PCM; scaling them again only drove the delta encoder into
/// saturation (square-wave hits), so the default is unity.
pub const KIT_GAIN: i32 = 1;

/// Kit slot order (matches the Hoot WAV names).
pub const KIT: [&str; 7] = ["bd", "hh", "rim", "rym", "sd", "tom", "top"];

/// Delta-encode an 8-bit PCM waveform into ADPCM codes, two per byte.
pub fn encode(wave: &[i16]) -> Vec<u8> {
    // Step table and increments are opna's (the decoder's), imported so the
    // encoder can never diverge from it.
    use opna::adpcm::{ADPCM_STEPS, ADPCM_STEP_INC};
    let steps = |i: usize| ADPCM_STEPS[i] as i32;
    let inc = |i: usize| ADPCM_STEP_INC[i] as i32;
    let mut out = vec![0u8; (wave.len() + 1) / 2];
    // Start from the decoder's key-on state (accumulator = 0, step_index = 0,
    // `adpcm_a_channel::keyonoff` in ymfm_adpcm.cpp). The encoder must model
    // the chip exactly: a warm-started step would emit codes the chip decodes
    // against a different step trajectory, ramping every hit up late and soft.
    let mut acc: i32 = 0;
    let mut step = 0usize;
    for (i, &s) in wave.iter().enumerate() {
        // Target as a 12-bit accumulator value (same scale the decoder uses).
        let target = ((s as i32) >> 4).clamp(-2048, 2047);
        let sv = if acc >= 0x800 { acc - 0x1000 } else { acc };
        let err = target - sv;
        // Sign of the step; magnitude: largest odd multiplier whose delta
        // does not overshoot, so step adaptation alone closes residual error.
        let neg = err < 0;
        let aerr = err.abs();
        let mut mul = 1i32;
        while mul < 15 && (mul + 2) * steps(step) / 8 <= aerr {
            mul += 2;
        }
        let nib = ((mul - 1) / 2) as u8 | if neg { 8 } else { 0 };
        let mut d = mul * steps(step) / 8;
        if neg {
            d = -d;
        }
        acc = (acc.wrapping_add(d)) & 0xfff;
        step = ((step as i32 + inc((nib & 7) as usize)).clamp(0, 48)) as usize;
        let best = nib;
        let byte = i / 2;
        out[byte] = if i % 2 == 0 {
            (out[byte] & 0x0f) | (best << 4)
        } else {
            (out[byte] & 0xf0) | best
        };
    }
    out
}

/// Linear-interpolation resample of an i16 waveform from `src_rate` Hz to
/// `dst_rate` Hz. The Hoot kit WAVs are 44.1 kHz, but the chip plays ADPCM-A
/// at a fixed engine rate (see `chip::adpcm_a_playback_rate`); encoding the
/// WAV at its file rate and letting the chip stretch it would play every drum
/// ~2.4x too slow and detuned. Resampling first makes playback reproduce the
/// source waveform's intended pitch and timing.
pub fn resample(wave: &[i16], src_rate: f64, dst_rate: f64) -> Vec<i16> {
    if wave.is_empty() || src_rate <= 0.0 || dst_rate <= 0.0 {
        return Vec::new();
    }
    // source samples per output sample
    let ratio = src_rate / dst_rate;
    let out_len = (wave.len() as f64 / ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = wave[idx.min(wave.len() - 1)];
        let b = wave[(idx + 1).min(wave.len() - 1)];
        out.push((a as f32 + (b as f32 - a as f32) * frac) as i16);
    }
    out
}

/// Load a kit WAV (8-bit or 16-bit PCM, mono) into `i16` samples. Returns the
/// samples plus the WAV's sample rate (the resampler needs it).
pub fn read_wav_pcm(data: &[u8]) -> Option<(Vec<i16>, u32)> {
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return None;
    }
    let mut pos = 12;
    let mut bits = 0u16;
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut payload: &[u8] = &[];
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes(data[pos + 4..pos + 8].try_into().ok()?) as usize;
        let body = pos + 8;
        let end = body + size.min(data.len() - body);
        if id == b"fmt " && end - body >= 16 {
            channels = u16::from_le_bytes(data[body + 2..body + 4].try_into().ok()?);
            rate = u32::from_le_bytes(data[body + 4..body + 8].try_into().ok()?);
            bits = u16::from_le_bytes(data[body + 14..body + 16].try_into().ok()?);
        } else if id == b"data" {
            payload = &data[body..end];
        }
        pos = end + (size & 1);
    }
    if bits != 8 && bits != 16 || channels == 0 || rate == 0 {
        return None;
    }
    let mut out = Vec::with_capacity(payload.len() / channels as usize);
    let mut acc = 0i32;
    let mut n = 0;
    for chunk in payload.chunks_exact(channels as usize * (bits as usize / 8)) {
        for i in 0..channels as usize {
            let raw = if bits == 8 {
                (chunk[i] as i32 - 128) << 8
            } else {
                i16::from_le_bytes(chunk[i * 2..i * 2 + 2].try_into().ok()?) as i32
            };
            acc += raw;
        }
        n += 1;
        if n == channels as usize {
            out.push((acc / channels as i32) as i16);
            acc = 0;
            n = 0;
        }
    }
    Some((out, rate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_round_trips_a_sine() {
        let wave: Vec<i16> = (0..512)
            .map(|i| ((i as f32 * 0.2).sin() * 8000.0) as i16)
            .collect();
        let codes = encode(&wave);
        assert_eq!(codes.len(), 256);
        // Decode the codes back and correlate against the source: a greedy
        // delta encoder must track the waveform, not flatten it. Decode from
        // the chip's key-on state (step_index = 0), not a warm start.
        use opna::adpcm::{ADPCM_STEPS, ADPCM_STEP_INC};
        let mut acc: i32 = 0;
        let mut step = 0usize;
        let mut decoded = Vec::with_capacity(512);
        for &b in &codes {
            for nib in [b >> 4, b & 0x0f] {
                let mul = (2 * (nib & 7) + 1) as i32;
                let mut d = mul * ADPCM_STEPS[step] as i32 / 8;
                if nib & 8 != 0 {
                    d = -d;
                }
                acc = (acc.wrapping_add(d)) & 0xfff;
                step = ((step as i32 + ADPCM_STEP_INC[(nib & 7) as usize] as i32).clamp(0, 48)) as usize;
                let sv = if acc >= 0x800 { acc - 0x1000 } else { acc };
                decoded.push((sv << 4) as i16);
            }
        }
        let mut num = 0i64;
        let mut da = 0i64;
        let mut dw = 0i64;
        for (d, w) in decoded.iter().zip(wave.iter()) {
            num += (*d as i64) * (*w as i64);
            da += (*d as i64) * (*d as i64);
            dw += (*w as i64) * (*w as i64);
        }
        let corr = num as f64 / ((da as f64 * dw as f64).sqrt());
        if std::env::var("PMD_DEBUG").is_ok() {
            eprintln!("codes   {:?}", &codes[..8]);
            eprintln!("decoded {:?}", &decoded[..8]);
            eprintln!("wave    {:?}", &wave[..8]);
        }
        assert!(corr > 0.9, "encoder correlation too low: {corr}");
    }

    #[test]
    fn resample_decimates_and_interpolates() {
        // Integer 4:1 decimation of a ramp picks every 4th sample.
        let wave: Vec<i16> = (0..20).map(|i| (i * 100) as i16).collect();
        assert_eq!(resample(&wave, 4.0, 1.0), vec![0, 400, 800, 1200, 1600]);
        // A 3:2 ratio interpolates between neighbours (midpoint 1500).
        let w2: Vec<i16> = vec![0, 1000, 2000, 3000];
        let out2 = resample(&w2, 3.0, 2.0);
        assert_eq!(out2.len(), 3);
        assert_eq!(out2[1], 1500);
        // Empty / degenerate rates stay safe.
        assert!(resample(&[], 44100.0, 18489.0).is_empty());
    }

    #[test]
    fn reads_kit_wavs_from_game_dir() {
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let sub = format!("{}/drum_samples", dir);
        if !std::path::Path::new(&sub).exists() {
            return; // kit not unpacked next to the modules; skip
        }
        for name in KIT {
            let path = format!("{}/2608_{}.wav", sub, name);
            let data = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let (wave, rate) = read_wav_pcm(&data).unwrap_or_else(|| panic!("parse {path}"));
            assert!(wave.len() > 100, "{name} too short");
            assert!(rate > 0, "{name} has no sample rate");
            if std::env::var("PMD_DEBUG").is_ok() {
                eprintln!("{name}: len {} head {:?}", wave.len(), &wave[..wave.len().min(8)]);
            }
            let codes = encode(&wave);
            assert!(!codes.is_empty());
        }
    }
}