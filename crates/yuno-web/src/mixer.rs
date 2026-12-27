//! Engine-side audio mixer: the single stream every source feeds.
//!
//! TODO ("VGM" section): all audio playback happens in-engine so per-source
//! mixing (voices louder than music, arbitrary gains) is possible. The mixer
//! owns three source groups — music (YM2608 emulation via
//! [`opna::vgm::VgmPlayer`]), sound effects (PCM decoded in-engine from the
//! registered `SFX` WAVs) and voices (PCM the page pushes after decoding the
//! fan-pack OGGs, which have no Rust decoder) — and sums them with one gain
//! per group plus a per-channel multiplier. The frontend plays the mixed
//! stream and owns no sources of its own.

use std::collections::HashMap;

use opna::vgm::VgmPlayer;

/// Output rate of [`Mixer::generate`]. The chip renders at the VGM header
/// rate (normally 44 100) and PC sources are resampled to this on load.
pub const MIX_RATE: u32 = 44_100;

/// Music baseline trim. Was 0.5 while the chip stream summed unnormalized
/// (square-wave saturation made everything read as "too loud"); with the
/// scale fixed and per-rip calibration matching the known-good recordings,
/// unity is the faithful level. The per-source slider still scales on top.
pub const MUSIC_BASE_TRIM: f32 = 1.0;

/// Gain groups. Index order is part of the wasm ABI.
pub const GAIN_MUSIC: u32 = 0;
pub const GAIN_SE: u32 = 1;
pub const GAIN_VOICE: u32 = 2;
pub const GAIN_GROUPS: usize = 3;

/// A linear gain ramp measured in rendered frames (no wall clock needed).
#[derive(Clone, Copy)]
struct Fade {
    start: f32,
    target: f32,
    total: u64,
}

impl Fade {
    fn at(&self, elapsed: u64) -> f32 {
        let t = (elapsed as f32 / self.total as f32).clamp(0.0, 1.0);
        self.start + (self.target - self.start) * t
    }
}

/// One mono PCM source (an SE clip or a voice clip).
pub struct PcmSource {
    pcm: Vec<i16>,
    playing: bool,
    pos: usize,
    /// Per-channel multiplier (volume/fade events), 1.0 unless changed.
    chan_gain: f32,
    fade: Option<Fade>,
    fade_elapsed: u64,
}

impl Default for PcmSource {
    fn default() -> Self {
        Self { pcm: Vec::new(), playing: false, pos: 0, chan_gain: 1.0, fade: None, fade_elapsed: 0 }
    }
}

impl PcmSource {
    fn new(pcm: Vec<i16>) -> Self {
        Self { pcm, playing: false, pos: 0, chan_gain: 1.0, fade: None, fade_elapsed: 0 }
    }

    /// Next sample, or None once the clip ran out (and mark it stopped).
    /// A running fade ramps `chan_gain` between its endpoints per frame.
    fn tick(&mut self) -> Option<f32> {
        if !self.playing {
            return None;
        }
        if self.pos >= self.pcm.len() {
            self.playing = false;
            return None;
        }
        if let Some(f) = self.fade {
            self.fade_elapsed += 1;
            self.chan_gain = f.at(self.fade_elapsed);
            if self.fade_elapsed >= f.total {
                self.fade = None;
            }
        }
        let v = self.pcm[self.pos] as f32 / 32768.0;
        self.pos += 1;
        Some(v * self.chan_gain)
    }

    /// Jump straight to `gain` (C `channel_volume` / SDL_mixer SetVolume).
    fn set_gain_now(&mut self, gain: f32) {
        self.fade = None;
        self.chan_gain = gain.clamp(0.0, 4.0);
    }

    /// Ramp to `gain` over `ms` milliseconds (C `channel_fade`).
    fn set_fade(&mut self, gain: f32, ms: u32) {
        let total = (ms as u64 * MIX_RATE as u64) / 1000;
        if total == 0 {
            self.set_gain_now(gain);
            return;
        }
        self.fade = Some(Fade { start: self.chan_gain, target: gain.clamp(0.0, 4.0), total });
        self.fade_elapsed = 0;
    }

    fn reset(&mut self) {
        self.pos = 0;
        self.playing = true;
    }
}

pub struct Mixer {
    music: Option<VgmPlayer>,
    /// Chip owned by the mixer for module-only playback (no VGM loaded).
    chip: Option<opna::Opna>,
    /// Native M86 module: the PLAY6 driver port drives the chip directly.
    module: Option<pmd::Driver>,
    se: HashMap<u32, PcmSource>,
    voice: HashMap<String, PcmSource>,
    gains: [f32; GAIN_GROUPS],
    /// Per-rip loudness calibration (RMS ratio vs the known-good recording,
    /// clamped); see `vgm_calibrate`. 1.0 = uncalibrated.
    music_gain: f32,
    /// Music-group volume ramp (C BGM fade), frame-counted.
    music_fade: Option<Fade>,
    music_fade_elapsed: u64,
    voice_enabled: bool,
    /// Per-channel music output gains (percent) applied to whichever chip is
    /// playing music — FM1-6, SSG, ADPCM-A/B. Stored so a freshly created
    /// chip picks them up; the page's channel mixer controls these live (and
    /// they also drive the on-page M86 player tool, which mirrors these).
    music_fm_gains: [u8; 6],
    music_ssg_gain: u8,
    music_adpcm_a_gain: u8,
    music_adpcm_b_gain: u8,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            music: None,
            chip: None,
            module: None,
            se: HashMap::new(),
            voice: HashMap::new(),
            gains: [1.0, 1.0, 1.0],
            music_gain: 1.0,
            music_fade: None,
            music_fade_elapsed: 0,
            voice_enabled: false,
            music_fm_gains: [100; 6],
            music_ssg_gain: 100,
            music_adpcm_a_gain: 100,
            music_adpcm_b_gain: 100,
        }
    }
}

impl Mixer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load a raw .vgm as the music source, replacing whatever played before.
    pub fn music_load(&mut self, vgm: &[u8]) -> Result<(), String> {
        self.music = Some(VgmPlayer::new(vgm.to_vec()).map_err(|e| format!("{e:?}"))?);
        Ok(())
    }

    /// Load a native M86 module plus a pre-encoded kit image
    /// (SAMPLE_MEM_SIZE bytes) into the same chip the VGM stream plays on.
    /// The module's PLAY6 driver port reproduces the game driver's OPNA
    /// register writes tick-for-tick.
    pub fn music_module_load(&mut self, module: &[u8], kit: &[u8]) -> Result<(), String> {
        let player = pmd::Driver::load(module)?;
        // Copy the stored per-channel gains out first so they can be applied
        // to the chip below without borrowing `self` twice.
        let (fm, ssg, ad_a, ad_b) = (
            self.music_fm_gains,
            self.music_ssg_gain,
            self.music_adpcm_a_gain,
            self.music_adpcm_b_gain,
        );
        // Module-only playback: the mixer owns the chip. A loaded VGM (tooling
        // / calibration paths) keeps its own chip and receives the overlay.
        let chip = match self.music.as_mut() {
            Some(p) => p.chip_mut(),
            None => {
                self.chip.get_or_insert_with(opna::Opna::new);
                self.chip.as_mut().expect("just inserted")
            }
        };
        if !kit.is_empty() {
            let n = kit.len().min(chip.sample_memory_mut().len());
            chip.sample_memory_mut()[..n].copy_from_slice(&kit[..n]);
        }
        // A freshly created chip starts at unity; apply the page's channel
        // mixer levels so in-game music matches what the tool shows.
        for (i, g) in fm.iter().enumerate() {
            chip.set_fm_gain(i, *g);
        }
        chip.set_ssg_gain(ssg);
        chip.set_adpcm_a_gain(ad_a);
        chip.set_adpcm_b_gain(ad_b);
        self.module = Some(player);
        Ok(())
    }

    /// Per-channel music output gain, percent (0 = silent, 100 = unity; values
    /// above 100 clamp). `ch` is the FM channel (0-5). Stored and applied to
    /// whichever chip is playing music, so a module loaded later picks it up.
    pub fn set_music_fm_gain(&mut self, ch: usize, pct: u8) {
        let ch = ch.min(5);
        let pct = pct.min(100);
        self.music_fm_gains[ch] = pct;
        if let Some(p) = self.music.as_mut() {
            p.chip_mut().set_fm_gain(ch, pct);
        }
        if let Some(chip) = self.chip.as_mut() {
            chip.set_fm_gain(ch, pct);
        }
    }

    /// Music SSG gain (all three SSG channels share this control), percent.
    pub fn set_music_ssg_gain(&mut self, pct: u8) {
        let pct = pct.min(100);
        self.music_ssg_gain = pct;
        if let Some(p) = self.music.as_mut() {
            p.chip_mut().set_ssg_gain(pct);
        }
        if let Some(chip) = self.chip.as_mut() {
            chip.set_ssg_gain(pct);
        }
    }

    /// Music ADPCM-A (percussion/sample engine) gain, percent.
    pub fn set_music_adpcm_a_gain(&mut self, pct: u8) {
        let pct = pct.min(100);
        self.music_adpcm_a_gain = pct;
        if let Some(p) = self.music.as_mut() {
            p.chip_mut().set_adpcm_a_gain(pct);
        }
        if let Some(chip) = self.chip.as_mut() {
            chip.set_adpcm_a_gain(pct);
        }
    }

    /// Music ADPCM-B gain, percent.
    pub fn set_music_adpcm_b_gain(&mut self, pct: u8) {
        let pct = pct.min(100);
        self.music_adpcm_b_gain = pct;
        if let Some(p) = self.music.as_mut() {
            p.chip_mut().set_adpcm_b_gain(pct);
        }
        if let Some(chip) = self.chip.as_mut() {
            chip.set_adpcm_b_gain(pct);
        }
    }

    pub fn music_stop(&mut self) {
        self.music = None;
        self.module = None;
        self.chip = None;
    }

    pub fn music_playing(&self) -> bool {
        self.music.is_some() || self.module.is_some()
    }

    /// Decode and play an SE clip (16-bit PCM WAV, mono or stereo) on the
    /// given VM channel.
    pub fn se_play(&mut self, ch: u32, wav: &[u8]) -> Result<(), String> {
        let (pcm, rate) = decode_wav(wav)?;
        let pcm = resample(&pcm, rate, MIX_RATE);
        let src = self.se.entry(ch).or_default();
        src.pcm = pcm;
        src.reset();
        Ok(())
    }

    pub fn se_stop(&mut self, ch: u32) {
        if let Some(src) = self.se.get_mut(&ch) {
            src.playing = false;
        }
    }

    /// Store a decoded voice clip (the page decodes the fan-pack OGG; there
    /// is no Rust vorbis decoder) keyed by the name the script used.
    pub fn voice_push(&mut self, name: &str, pcm: &[i16], rate: u32) {
        let pcm = resample(pcm, rate, MIX_RATE);
        self.voice.entry(name.to_string()).or_default();
        let src = self.voice.get_mut(name).expect("just inserted");
        src.pcm = pcm;
    }

    pub fn voice_play(&mut self, name: &str) {
        if let Some(src) = self.voice.get_mut(name) {
            src.reset();
        }
    }

    pub fn voice_stop(&mut self, name: &str) {
        if let Some(src) = self.voice.get_mut(name) {
            src.playing = false;
        }
    }

    pub fn voice_stop_all(&mut self) {
        for src in self.voice.values_mut() {
            src.playing = false;
        }
    }

    /// Voice-overlay gate (C `FLAG_VOICE_ENABLE`): voices stay silent while
    /// off, matching the engine's SYS-Voice path.
    pub fn set_voice_enabled(&mut self, on: bool) {
        self.voice_enabled = on;
    }

    /// Per-rip loudness calibration applied on top of the music group gain.
    pub fn set_music_gain(&mut self, gain: f32) {
        self.music_gain = gain.clamp(0.0, 8.0);
    }

    /// Group gain (0..=1+): music, SE or voice. Per-source mixing lives here.
    pub fn set_gain(&mut self, group: u32, gain: f32) {
        if (group as usize) < GAIN_GROUPS {
            self.gains[group as usize] = gain.max(0.0);
        }
    }

    pub fn gain(&self, group: u32) -> f32 {
        self.gains.get(group as usize).copied().unwrap_or(1.0)
    }

    /// Jump a channel's volume straight to `gain` (C `channel_volume`;
    /// channel 0 is the music group).
    pub fn set_volume(&mut self, ch: u32, gain: f32) {
        let g = gain.clamp(0.0, 4.0);
        if ch == 0 {
            self.music_fade = None;
            self.gains[GAIN_MUSIC as usize] = g;
        } else if let Some(src) = self.se.get_mut(&ch) {
            src.set_gain_now(g);
        }
    }

    /// Ramp a channel's volume to `gain` over `ms` (C `channel_fade`).
    pub fn set_fade(&mut self, ch: u32, gain: f32, ms: u32) {
        let g = gain.clamp(0.0, 4.0);
        if ch == 0 {
            let total = (ms as u64 * MIX_RATE as u64) / 1000;
            if total == 0 {
                self.set_volume(ch, g);
            } else {
                self.music_fade = Some(Fade { start: self.gains[GAIN_MUSIC as usize], target: g, total });
                self.music_fade_elapsed = 0;
            }
        } else if let Some(src) = self.se.get_mut(&ch) {
            src.set_fade(g, ms);
        }
    }

    /// Per-channel multiplier (volume/fade events), applied on top of the
    /// group gain for the SE channel `ch`.
    pub fn set_channel_gain(&mut self, ch: u32, gain: f32) {
        let g = gain.clamp(0.0, 4.0);
        if let Some(src) = self.se.get_mut(&ch) {
            src.chan_gain = g;
        }
    }

    /// sum of every active source at its gains.
    pub fn generate(&mut self, frames: u32) -> Vec<i16> {
        let frames = frames as usize;
        let mut out = vec![0i16; frames * 2];
        let mut music = vec![0i16; frames * 2];
        // Native M86 module: drive the PLAY6 driver port and the chip in a
        // sample-accurate interleaving — advance to just before each Timer B
        // tick, render the chip up to it, fire the tick, and continue. Firing
        // a whole block's ticks at the block boundary instead quantized note
        // onsets to ~93 ms (notes lag / land on the wrong beat).
        let music_frames = if self.module.is_some() {
            let mut done = 0usize;
            // The chip the module drives: the VGM player's chip when a VGM is
            // loaded (calibration/tooling overlay), else the mixer-owned chip.
            if let Some(p) = self.music.as_mut() {
                let chip = p.chip_mut();
                let player = self.module.as_mut().expect("checked above");
                while done < frames {
                    let next = player.samples_until_next_tick(MIX_RATE) as usize;
                    let chunk = next.min(frames - done).max(1);
                    player.render(chip, chunk as u32, MIX_RATE);
                    chip.generate(&mut music[done * 2..(done + chunk) * 2], chunk as u32);
                    done += chunk;
                }
            } else {
                let chip = self.chip.get_or_insert_with(opna::Opna::new);
                let player = self.module.as_mut().expect("checked above");
                while done < frames {
                    let next = player.samples_until_next_tick(MIX_RATE) as usize;
                    let chunk = next.min(frames - done).max(1);
                    player.render(chip, chunk as u32, MIX_RATE);
                    chip.generate(&mut music[done * 2..(done + chunk) * 2], chunk as u32);
                    done += chunk;
                }
            }
            frames as u32
        } else if let Some(p) = self.music.as_mut() {
            p.generate(&mut music, frames as u32)
        } else {
            0
        };
        if let Some(f) = self.music_fade {
            self.music_fade_elapsed += 1;
            self.gains[GAIN_MUSIC as usize] = f.at(self.music_fade_elapsed);
            if self.music_fade_elapsed >= f.total {
                self.music_fade = None;
            }
        }
        let gm = self.gains[GAIN_MUSIC as usize] * MUSIC_BASE_TRIM * self.music_gain;
        let gs = self.gains[GAIN_SE as usize];
        let gv = if self.voice_enabled { self.gains[GAIN_VOICE as usize] } else { 0.0 };
        let mut se_acc: Vec<f32> = vec![0.0; frames];
        let mut voice_acc: Vec<f32> = vec![0.0; frames];
        // SE channels first, then voices (voice names sort for determinism).
        let mut se_ch: Vec<u32> = self.se.keys().copied().collect();
        se_ch.sort_unstable();
        for ch in se_ch {
            if let Some(src) = self.se.get_mut(&ch) {
                for f in 0..frames {
                    if let Some(v) = src.tick() {
                        se_acc[f] += v;
                    }
                }
            }
        }
        let mut vnames: Vec<String> = self.voice.keys().cloned().collect();
        vnames.sort();
        for name in vnames {
            if let Some(src) = self.voice.get_mut(&name) {
                for f in 0..frames {
                    if let Some(v) = src.tick() {
                        voice_acc[f] += v;
                    }
                }
            }
        }
        for f in 0..frames {
            let (ml, mr) = if (f as u32) < music_frames {
                let i = f * 2;
                // The chip stream is i16; normalize to ±1.0 like the PCM
                // sources before scaling. Unnormalized, the sum sat at
                // ±16000 and the soft limiter squashed music into a
                // full-scale square wave.
                (music[i] as f32 / 32768.0 * gm, music[i + 1] as f32 / 32768.0 * gm)
            } else {
                (0.0, 0.0)
            };
            let s = se_acc[f] * gs + voice_acc[f] * gv;
            out[f * 2] = (soft_clip(ml + s) * 32767.0) as i16;
            out[f * 2 + 1] = (soft_clip(mr + s) * 32767.0) as i16;
        }
        out
    }
}

/// Soft limiter: transparent below 0.7, tanh knee above, asymptote 1.0.
/// Sources stack (music + SE + voice each peak near full scale), so a hard
/// clamp turned every overlap into square-wave clipping; the knee keeps the
/// sum musical instead.
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.7 {
        return x;
    }
    let over = a - 0.7;
    let y = 0.7 + 0.3 * (over / (over + 0.3));
    x.signum() * y
}

/// Minimal RIFF/WAVE reader for the SE clips: 8- or 16-bit PCM, mono or
/// stereo (stereo is averaged), any rate. Returns (samples, rate).
pub fn decode_wav(bytes: &[u8]) -> Result<(Vec<i16>, u32), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16, u16)> = None; // (format, channels, rate, bits, block)
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body = pos + 8;
        let end = body + size.min(bytes.len() - body);
        if id == b"fmt " && end - body >= 16 {
            let format = u16::from_le_bytes(bytes[body..body + 2].try_into().unwrap());
            let channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().unwrap());
            let rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().unwrap());
            let bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().unwrap());
            fmt = Some((format, channels, rate, bits, 0));
        } else if id == b"data" {
            data = Some(&bytes[body..end]);
        }
        pos = end + (size & 1) as usize; // chunks pad to even
    }
    let (format, channels, rate, bits, _) = fmt.ok_or("no fmt chunk")?;
    let data = data.ok_or("no data chunk")?;
    if format != 1 {
        return Err("only PCM wavs are supported".into());
    }
    let mut pcm = Vec::with_capacity(data.len() / (bits as usize / 8) as usize);
    let mut acc = [0i32; 2];
    let mut n = 0;
    let mut i = 0;
    while i < data.len() {
        let s = match bits {
            8 => (data[i] as i32 - 128) << 8,
            16 => {
                if i + 2 > data.len() {
                    break;
                }
                i16::from_le_bytes(data[i..i + 2].try_into().unwrap()) as i32
            }
            _ => return Err("only 8/16-bit pcm".into()),
        };
        acc[n % channels as usize] = s;
        n += 1;
        i += bits as usize / 8;
        if n % channels as usize == 0 {
            let sum: i32 = acc[..channels as usize].iter().sum();
            pcm.push((sum / channels as i32).clamp(-32768, 32767) as i16);
        }
    }
    if pcm.is_empty() {
        return Err("empty data chunk".into());
    }
    Ok((pcm, rate))
}

/// Linear resample `pcm` from `from` to `to` Hz (both > 0).
pub fn resample(pcm: &[i16], from: u32, to: u32) -> Vec<i16> {
    if pcm.is_empty() || from == 0 || from == to {
        return pcm.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let len = ((pcm.len() as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let src = i as f64 * ratio;
        let a = src.floor() as usize;
        let b = (a + 1).min(pcm.len() - 1);
        let frac = (src - a as f64) as f32;
        let v = pcm[a] as f32 + (pcm[b] as f32 - pcm[a] as f32) * frac;
        out.push(v.clamp(-32768.0, 32767.0) as i16);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav16(pcm: &[i16], rate: u32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&((4 + 8 + 16 + 8 + pcm.len() as usize * 2) as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(pcm.len() as u32 * 2).to_le_bytes());
        for s in pcm {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    #[test]
    fn decodes_pcm16_mono_wav() {
        let (pcm, rate) = decode_wav(&wav16(&[0, 1000, -1000, 32767], 22050)).unwrap();
        assert_eq!(rate, 22050);
        assert_eq!(pcm, vec![0, 1000, -1000, 32767]);
    }

    #[test]
    fn rejects_non_pcm_and_junk() {
        assert!(decode_wav(b"RIFF????WAVEfmt ").is_err());
        assert!(decode_wav(b"not a wav at all").is_err());
    }

    #[test]
    fn resample_doubles_length_and_interpolates() {
        let up = resample(&[0, 1000], 22050, 44100);
        assert_eq!(up.len(), 4);
        assert_eq!(up[0], 0);
        assert_eq!(up[1], 500);
        assert_eq!(up[2], 1000);
    }

    #[test]
    fn se_plays_at_group_gain_and_stops_at_end() {
        let mut m = Mixer::new();
        m.se_play(1, &wav16(&[16384, 16384, 16384, 16384], 44100)).unwrap();
        m.set_gain(GAIN_SE, 0.5);
        let out = m.generate(6);
        // First four frames carry the clip at half gain; frames 4-5 silence.
        assert!(out[0].abs() > 7000 && out[0].abs() < 9000, "{}", out[0]);
        assert!(out[8].abs() < 100 && out[9].abs() < 100, "{} {}", out[8], out[9]);
    }

    #[test]
    fn voice_gate_silences_voices() {
        let mut m = Mixer::new();
        m.voice_push("VOICE_A\\0001.wav", &[16384; 8], 44100);
        m.voice_play("VOICE_A\\0001.wav");
        let off = m.generate(4);
        assert!(off.iter().all(|&s| s.abs() < 100));
        m.set_voice_enabled(true);
        let on = m.generate(4);
        assert!(on[0].abs() > 7000);
    }

    #[test]
    fn soft_clip_is_transparent_then_limits() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.7), -0.7);
        let hi = soft_clip(1.6);
        assert!(hi < 1.0 && hi > 0.9, "knee too hard/soft: {hi}");
        assert!(soft_clip(10.0) < 1.0 && soft_clip(-10.0) > -1.0);
    }

    #[test]
    fn music_load_rejects_junk_and_accepts_vgm_header() {
        let mut m = Mixer::new();
        assert!(m.music_load(b"junk").is_err());
        // Minimal valid VGM: 0x100-byte header (magic `Vgm `, version
        // 0x150, EOF at 0x44) plus a two-command end-of-data stream.
        let mut vgm = vec![0u8; 0x100];
        vgm[0..4].copy_from_slice(b"Vgm ");
        vgm[0x04..0x08].copy_from_slice(&0x40u32.to_le_bytes()); // EOF offset rel 0x04
        vgm[0x08..0x0c].copy_from_slice(&0x150u32.to_le_bytes()); // version
        vgm[0x18..0x1c].copy_from_slice(&0x200u32.to_le_bytes()); // total samples
        vgm[0x24..0x28].copy_from_slice(&44_100u32.to_le_bytes()); // rate
        vgm[0x40..0x42].copy_from_slice(&[0x66, 0x66]); // end of data
        assert!(m.music_load(&vgm).is_ok());
        assert!(m.music_playing());
        let out = m.generate(4); // finished stream => silence, no panic
        assert!(out.iter().all(|&s| s.abs() < 100));
    }

    /// Audible FM patch as a complete VGM (same register recipe as opna's
    /// player test): key-on tone held long enough for two generate blocks.
    fn fm_vgm() -> Vec<u8> {
        let cmds = [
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
        ];
        let mut vgm = vec![0u8; 0x100];
        vgm[0..4].copy_from_slice(b"Vgm ");
        vgm[0x04..0x08].copy_from_slice(&(0x100 + cmds.len() as u32 - 0x04).to_le_bytes());
        vgm[0x08..0x0c].copy_from_slice(&0x171u32.to_le_bytes()); // version
        vgm[0x24..0x28].copy_from_slice(&44_100u32.to_le_bytes()); // rate
        vgm[0x34..0x38].copy_from_slice(&((0x100 - 0x34) as u32).to_le_bytes()); // data offset
        vgm[0x48..0x4c].copy_from_slice(&7_159_280u32.to_le_bytes()); // ym2608 clock
        vgm.extend_from_slice(&cmds);
        vgm
    }

    #[test]
    fn music_stream_is_normalized_not_saturated() {
        // An audible FM patch through the full mixer path (same register
        // recipe as opna's player test). The chip stream arrives as i16;
        // summing it unnormalized pinned the mix against the soft limiter's
        // rails — a full-scale square wave, not music. The peak must carry
        // signal yet stay well under full scale.
        let mut m = Mixer::new();
        assert!(m.music_load(&fm_vgm()).is_ok());
        let out = m.generate(256);
        let peak = out.iter().map(|s| s.abs()).max().unwrap();
        assert!(peak > 1000, "music must carry signal: {peak}");
        assert!(peak < 30_000, "music must not saturate the mix: {peak}");
    }

    #[test]
    fn music_gain_scales_the_chip_stream() {
        // The per-rip calibration gain multiplies the chip stream: with a
        // steady tone held, doubling it must roughly double the peak.
        let mut a = Mixer::new();
        a.music_load(&fm_vgm()).unwrap();
        let pa = a.generate(256).iter().map(|s| s.abs()).max().unwrap();
        let mut b = Mixer::new();
        b.music_load(&fm_vgm()).unwrap();
        b.set_music_gain(2.0);
        let pb = b.generate(256).iter().map(|s| s.abs()).max().unwrap();
        assert!(pa > 1000, "no signal to scale: {pa}");
        let ratio = pb as f32 / pa as f32;
        assert!(ratio > 1.7 && ratio < 2.3, "gain ratio {ratio}");
    }
}