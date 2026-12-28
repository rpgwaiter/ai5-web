//! Drum-kit loading for the native player.
//!
//! The OPNA ADPCM sample memory holds 4-bit delta codes, two per byte (see
//! `opna::adpcm`), and the chip presets six percussion regions at reset (bass
//! drum, snare, top cymbal, hi-hat, tom, rim). The Hoot archive distributes
//! the YU-NO OPNA drum kit as seven 8-bit PCM WAVs (bd/hh/rim/rym/sd/tom/top);
//! this module delta-encodes each WAV into its region so the rhythm part's
//! key-ons trigger real drum samples.
//!
//! Encoding is greedy: per sample, pick the code whose decoded step lands
//! closest to the target amplitude, adapting the step index exactly as the
//! decoder does, so the round trip tracks the source waveform.

use opna::Opna;

use crate::samples::{encode, read_wav_pcm, resample};

/// (kit name, ADPCM-A channel, start, end) — the chip's preset regions.
const REGIONS: [(&str, u32, u32, u32); 6] = [
    ("bd", 0, 0x0000, 0x01bf),
    ("sd", 1, 0x01c0, 0x043f),
    ("top", 2, 0x0440, 0x1b7f),
    ("hh", 3, 0x1b80, 0x1cff),
    ("tom", 4, 0x1d00, 0x1f7f),
    ("rim", 5, 0x1f80, 0x1fff),
];

/// ADPCM-A playback rate (Hz) for percussion channel `ch`. The chip clocks
/// ADPCM-A ch0-3 once every 3 FM-engine ticks and ch4-5 every 6
/// (`clock_fm_and_adpcm` in opna); the FM engine runs at
/// `NATIVE_RATE / fm_samples_per_output`, and M86 playback uses prescale 6
/// (18 samples per output). The kit WAVs are 44.1 kHz and must be resampled
/// to these rates before encoding, or the drums play back ~2.4x too slow and
/// detuned.
fn adpcm_a_playback_rate(ch: usize) -> f64 {
    let fm_engine = opna::NATIVE_RATE as f64 / 18.0;
    if ch < 4 {
        fm_engine / 3.0
    } else {
        fm_engine / 6.0
    }
}

/// Encode kit WAVs (keyed by name, raw file bytes) into the chip's sample
/// memory at the preset percussion regions. Missing drums are left silent.
pub fn load_kit(chip: &mut Opna, wavs: &[(&str, &[u8])]) -> Result<(), String> {
    let mem = chip.sample_memory_mut();
    for (name, ch, start, end) in REGIONS {
        let Some((_, wav)) = wavs.iter().find(|(n, _)| *n == name) else {
            continue;
        };
        let (wave, src_rate) = read_wav_pcm(wav).ok_or_else(|| format!("{name}: not a PCM wav"))?;
        // The chip plays ADPCM-A at a fixed engine rate; resample the 44.1 kHz
        // kit WAV to it so the drum reproduces its intended pitch instead of
        // being stretched ~2.4x.
        let wave = resample(&wave, src_rate as f64, adpcm_a_playback_rate(ch as usize));
        let codes = encode(&wave);
        let region = (end - start + 1) as usize;
        let n = codes.len().min(region);
        mem[start as usize..start as usize + n].copy_from_slice(&codes[..n]);
        // Silence the tail so a short sample cannot read stale bytes.
        if n < region {
            mem[start as usize + n..start as usize + region].fill(0);
        }
    }
    Ok(())
}

/// Build a SAMPLE_MEM_SIZE image from kit WAVs (same regions as `load_kit`),
/// for baking once on the host and serving as a static blob.
pub fn kit_image(wavs: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    use opna::SAMPLE_MEM_SIZE;
    let mut mem = vec![0u8; SAMPLE_MEM_SIZE];
    for (name, ch, start, end) in REGIONS {
        let Some((_, wav)) = wavs.iter().find(|(n, _)| *n == name) else {
            continue;
        };
        let (wave, src_rate) = read_wav_pcm(wav).ok_or_else(|| format!("{name}: not a PCM wav"))?;
        // The chip plays ADPCM-A at a fixed engine rate; resample the 44.1 kHz
        // kit WAV to it so the drum reproduces its intended pitch instead of
        // being stretched ~2.4x.
        let wave = resample(&wave, src_rate as f64, adpcm_a_playback_rate(ch as usize));
        let codes = encode(&wave);
        let region = (end - start + 1) as usize;
        let n = codes.len().min(region);
        mem[start as usize..start as usize + n].copy_from_slice(&codes[..n]);
    }
    Ok(mem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kit_load_and_keyon_are_audible() {
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let sub = format!("{}/drum_samples", dir);
        if !std::path::Path::new(&sub).exists() {
            return;
        }
        let mut wavs: Vec<(&str, Vec<u8>)> = Vec::new();
        for name in ["bd", "sd", "top", "hh", "tom", "rim"] {
            let path = format!("{}/2608_{}.wav", sub, name);
            wavs.push((Box::leak(name.to_string().into_boxed_str()), std::fs::read(&path).unwrap()));
        }
        let mut chip = Opna::new();
        load_kit(&mut chip, &wavs.iter().map(|(n, b)| (*n, b.as_slice())).collect::<Vec<_>>())
            .unwrap();
        // Key on the bass drum (ADPCM-A reg 0x10, channel 0) at full level.
        chip.write(0, 0x11);
        chip.write(1, 0x3f);
        chip.write(0, 0x18);
        chip.write(1, 0x1c | 0xc0);
        chip.write(0, 0x10);
        chip.write(1, 0x01);
        let mut buf = vec![0i16; 22050 * 2];
        chip.generate(&mut buf, 22050);
        let peak = buf.iter().map(|s| s.abs()).max().unwrap_or(0);
        assert!(peak > 200, "bass drum key-on produced peak {peak}");
    }
}