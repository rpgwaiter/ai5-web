//! Adapter: pmd events and the drum kit onto the `opna` chip.
//!
//! The chip presets ADPCM-A percussion regions at reset (bass drum, snare,
//! top cymbal, hi-hat, tom, rim — see `opna`'s init) and reads sample data
//! from `sample_memory` as 4-bit delta codes. This module encodes the Hoot
//! kit WAVs into those regions and turns `AdpcmKeyOn` events into the
//! register writes that key a drum on at a volume.

use opna::Opna;

use crate::samples::{encode, read_wav_pcm};
use crate::stream::Event;

/// (kit name, ADPCM-A channel, start, end) — the chip's preset regions.
const REGIONS: [(&str, u32, u32, u32); 6] = [
    ("bd", 0, 0x0000, 0x01bf),
    ("sd", 1, 0x01c0, 0x043f),
    ("top", 2, 0x0440, 0x1b7f),
    ("hh", 3, 0x1b80, 0x1cff),
    ("tom", 4, 0x1d00, 0x1f7f),
    ("rim", 5, 0x1f80, 0x1fff),
];

/// Encode kit WAVs (keyed by name, raw file bytes) into the chip's sample
/// memory at the preset percussion regions. Missing drums are left silent.
pub fn load_kit(chip: &mut Opna, wavs: &[(&str, &[u8])]) -> Result<(), String> {
    let mem = chip.sample_memory_mut();
    for (name, ch, start, end) in REGIONS {
        let Some((_, wav)) = wavs.iter().find(|(n, _)| *n == name) else {
            continue;
        };
        let wave = read_wav_pcm(wav).ok_or_else(|| format!("{name}: not a PCM wav"))?;
        // The Hoot kit WAVs are stored at ~1/1000 amplitude; scale back up so
        // the drum sits at an audible level in the chip's sample memory.
        let wave: Vec<i16> = wave
            .iter()
            .map(|s| ((*s as i32) * crate::samples::KIT_GAIN).clamp(-2048, 2047) as i16)
            .collect();
        let codes = encode(&wave);
        let region = (end - start + 1) as usize;
        let n = codes.len().min(region);
        mem[start as usize..start as usize + n].copy_from_slice(&codes[..n]);
        // Silence the tail so a short sample cannot read stale bytes.
        if n < region {
            mem[start as usize + n..start as usize + region].fill(0);
        }
        let _ = ch;
    }
    Ok(())
}

/// Build a SAMPLE_MEM_SIZE image from kit WAVs (same regions as `load_kit`),
/// for baking once on the host and serving as a static blob.
pub fn kit_image(wavs: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    use opna::SAMPLE_MEM_SIZE;
    let mut mem = vec![0u8; SAMPLE_MEM_SIZE];
    for (name, _ch, start, end) in REGIONS {
        let Some((_, wav)) = wavs.iter().find(|(n, _)| *n == name) else {
            continue;
        };
        let wave = read_wav_pcm(wav).ok_or_else(|| format!("{name}: not a PCM wav"))?;
        let wave: Vec<i16> = wave
            .iter()
            .map(|s| ((*s as i32) * crate::samples::KIT_GAIN).clamp(-2048, 2047) as i16)
            .collect();
        let codes = encode(&wave);
        let region = (end - start + 1) as usize;
        let n = codes.len().min(region);
        mem[start as usize..start as usize + n].copy_from_slice(&codes[..n]);
    }
    Ok(mem)
}

/// Apply one module event to the chip. ADPCM key-ons write the channel's
/// level/pan register (bits 0-5 level, 6-7 pan, both on for center) and then
/// the key-on control bit; other events are no-ops here.
pub fn apply(chip: &mut Opna, ev: &Event) {
    if let Event::AdpcmKeyOn { sample, vol, .. } = ev {
        let ch = *sample;
        if ch > 5 {
            return;
        }
        // Total level (ADPCM-A address 0x11 = regnum 1): the reset default
        // mutes ADPCM output (0 ^ 0x3f = 63); set it to full once per event.
        chip.write(0, 0x11);
        chip.write(1, 0x3f);
        // Level/pan register: ADPCM-A address 0x18 + ch (port phases:
        // address write first, then data write).
        // Instrument level is inverted on the chip (0 = loudest).
        let lvl = !(((*vol >> 2) & 0x3f) as u8) & 0x3f;
        chip.write(0, (0x18 + ch) as u8);
        chip.write(1, lvl | 0xc0);
        // Key-on control: address 0x10, bit ch, bit 7 clear = on.
        chip.write(0, 0x10u8);
        chip.write(1, (1u8 << ch));
    }
}

/// Tick rate for a module: the driver's TIMER B overflow rate,
/// master_clock / (72 * 2 * tempo_d) with the OPNA master clock.
pub fn ticks_per_second(tempo_d: u8) -> f64 {
    let tb = tempo_d.max(1) as f64;
    7_987_200.0 / (144.0 * tb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_alone_produces_sound() {
        use opna::adpcm::AdpcmaEngine;
        use opna::fm::FmOutput;
        let mut eng = AdpcmaEngine::new();
        eng.write(1, 0x3f); // total level: reset default is muted
        eng.write(8, 0xf0); // ch0 level/pan (pan bits 6-7 on)
        eng.set_start_end(0, 0, 0xff);
        let mut mem = vec![0x88u8; 0x100];
        eng.write(0, 1); // key-on ch0
        let mut peak = 0i32;
        let mut out = FmOutput::default();
        for _ in 0..2000 {
            eng.clock(0x3f, &mut mem);
            out = FmOutput::default();
            eng.output(&mut out, 0x3f);
            peak = peak.max(out.data[0].abs()).max(out.data[1].abs());
        }
        eprintln!("engine-only peak={peak}");
        assert!(peak > 100, "engine alone silent: {peak}");
    }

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
        apply(&mut chip, &Event::AdpcmKeyOn { sample: 0, pitch: 0, vol: 0xc0, pan: 0 });
        let mut buf = [0i16; 44100]; // stereo: 22050 frames = 0.5 s
        let n = (buf.len() / 2) as u32; // stereo frames
        chip.generate(&mut buf, n);
        let peak = buf.iter().map(|s| s.abs()).max().unwrap_or(0);
        assert!(peak > 200, "bass drum key-on produced peak {peak} (level tuning pending)");
    }
}