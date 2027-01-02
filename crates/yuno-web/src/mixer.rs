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

/// MegaGRRL hardware passthrough: the device's driver consumes bytecode on a
/// 44 100 Hz timebase (`external/MegaGRRL/poc/PROTOCOL.md` §5), so captured
/// register writes are converted to that rate — the chip's native counter
/// ([`opna::NATIVE_RATE`]) is scaled by this ratio.
const HW_RATE: u64 = 44_100;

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

/// Parsed `EFFECT.DAT`: the PC-98 release's OPNA sound-effect bank. Every
/// entry is a complete PLAY6/"ELF" mini-module (see docs/m86-format.md §
/// "EFFECT.DAT"), rendered through the same `pmd` driver + `opna` chip as the
/// music. The directory is `u16 count` + `count × (id u16, offset u16)`; each
/// entry starts with `u16 len` (the offset of its `ELF ` trailer, = size − 5).
pub struct EffectBank {
    /// effect id → module bytes (the entry inclusive of the trailer).
    modules: HashMap<u16, Vec<u8>>,
}

impl EffectBank {
    /// Parse an `EFFECT.DAT` image. Returns the bank, or an error naming the
    /// first malformed entry (a bad directory offset or missing trailer).
    pub fn parse(data: &[u8]) -> Result<EffectBank, String> {
        if data.len() < 4 {
            return Err("EFFECT.DAT too small".into());
        }
        let count = u16::from_le_bytes([data[0], data[1]]) as usize;
        let dir_end = 2 + count * 4;
        if dir_end > data.len() {
            return Err("EFFECT.DAT directory beyond EOF".into());
        }
        let mut modules = HashMap::with_capacity(count);
        for i in 0..count {
            let id = u16::from_le_bytes([data[2 + i * 4], data[3 + i * 4]]);
            let off = u16::from_le_bytes([data[4 + i * 4], data[5 + i * 4]]) as usize;
            if off + 2 > data.len() {
                return Err(format!("effect {id}: offset beyond EOF"));
            }
            let len = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
            // The module is the entry plus its 5-byte "ELF \0" trailer.
            if off + len + 5 > data.len() {
                return Err(format!("effect {id}: entry beyond EOF"));
            }
            if &data[off + len..off + len + 3] != b"ELF" {
                return Err(format!("effect {id}: no ELF trailer"));
            }
            modules.insert(id, data[off..off + len + 5].to_vec());
        }
        Ok(EffectBank { modules })
    }

    pub fn get(&self, id: u16) -> Option<&[u8]> {
        self.modules.get(&id).map(|v| v.as_slice())
    }

    pub fn len(&self) -> usize {
        self.modules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.modules.is_empty()
    }
}

/// One playing OPNA sound effect: a `pmd` driver plus its own chip, advanced
/// sample-accurately inside [`Mixer::generate`] exactly like the music module.
/// Real-time advancement (rather than one-shot PCM render) is what puts the
/// effect's register writes on the hardware-capture timeline with correct
/// timestamps, so MegaGRRL hears the effect interleaved with the BGM.
struct SfxSlot {
    driver: pmd::Driver,
    chip: opna::Opna,
    /// VM channel this effect occupies (so a new effect / stop on the same
    /// channel replaces it, mirroring the PCM SE behaviour).
    ch: u32,
    /// `hw chip gen_nat − sfx chip gen_nat` at effect start. Added to captured
    /// write timestamps to place them on the global capture timeline (the two
    /// chips advance at the same rate, so the offset is constant).
    delta: u64,
    /// Frames left to let the chip's release envelope ring after the driver
    /// reports stopped. The driver stops at the part's key-on command, but the
    /// chip keeps decaying; dropping the slot instantly would cut the tail with
    /// a click. `u32::MAX` = not started yet.
    tail: u32,
}

/// Release-tail grace after a driver stops (~0.25 s at the mix rate).
const SFX_TAIL_FRAMES: u32 = MIX_RATE / 4;

pub struct Mixer {
    music: Option<VgmPlayer>,
    /// Chip owned by the mixer for module-only playback (no VGM loaded).
    chip: Option<opna::Opna>,
    /// Native M86 module: the PLAY6 driver port drives the chip directly.
    module: Option<pmd::Driver>,
    se: HashMap<u32, PcmSource>,
    voice: HashMap<String, PcmSource>,
    /// Parsed `EFFECT.DAT` OPNA sound-effect bank (id → module bytes).
    effects: Option<EffectBank>,
    /// Playing OPNA sound effects (usually one — the VM only uses CH_SE0).
    sfx: Vec<SfxSlot>,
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
    /// MegaGRRL hardware passthrough: while on, [`Mixer::generate`] still
    /// advances the music driver — so register writes happen with correct
    /// timestamps — but renders no audio locally. The captured writes are
    /// encoded to device bytecode and drained by the page via
    /// [`Mixer::hw_poll`]; SE and voice keep mixing locally.
    hw_capture: bool,
    /// `gen_nat` at capture start: trace timestamps are made relative to it
    /// (the device's stream starts from zero).
    hw_base: u64,
    /// Previous encoded write's device-sample position, kept across
    /// `hw_poll` calls so chunk-boundary waits survive (see [`hw_encode`]).
    hw_last: Option<u64>,
    /// Encoded MegaGRRL bytecode waiting to be drained (see `hw_poll`).
    hw_pending: Vec<u8>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            music: None,
            chip: None,
            module: None,
            se: HashMap::new(),
            voice: HashMap::new(),
            effects: None,
            sfx: Vec::new(),
            gains: [1.0, 1.0, 1.0],
            music_gain: 1.0,
            music_fade: None,
            music_fade_elapsed: 0,
            voice_enabled: false,
            music_fm_gains: [100; 6],
            music_ssg_gain: 100,
            music_adpcm_a_gain: 100,
            music_adpcm_b_gain: 100,
            hw_capture: false,
            hw_base: 0,
            hw_last: None,
            hw_pending: Vec::new(),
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
        self.start_hw_trace();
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
        self.start_hw_trace();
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
        // The chip (and its trace) is gone; don't leak the old track's
        // captured bytecode into whatever loads next.
        self.hw_pending.clear();
    }

    pub fn music_playing(&self) -> bool {
        self.music.is_some() || self.module.is_some()
    }

    /// The chip music currently plays on: the VGM player's chip when a VGM is
    /// loaded (the module overlay drives that same chip), else the mixer-
    /// owned chip. Hardware capture steers its write trace.
    fn hw_chip_mut(&mut self) -> Option<&mut opna::Opna> {
        match self.music.as_mut() {
            Some(p) => Some(p.chip_mut()),
            None => self.chip.as_mut(),
        }
    }

    /// Point the hardware-capture trace at the current music chip (fresh
    /// chip after a load, or an existing one): enable logging, drop stale
    /// entries, and rebase timestamps to the chip's position now. No-op
    /// while capture is off or no chip exists yet.
    fn start_hw_trace(&mut self) {
        if !self.hw_capture {
            return;
        }
        if let Some(chip) = self.hw_chip_mut() {
            chip.set_trace_writes(true);
            chip.take_write_log();
            self.hw_base = chip.position().1;
            self.hw_last = None;
        }
    }

    /// Toggle MegaGRRL hardware passthrough (see the `hw_capture` field).
    ///
    /// Turning capture on mid-song detaches the module driver
    /// ([`pmd::Driver::detach`]), so the next render re-applies the init-
    /// time chip writes and the device receives the current patch/tempo
    /// state instead of a reset chip. Turning it off stops logging; the
    /// chip clock has been advanced through [`opna::Opna::advance_output`]
    /// all along, so local playback resumes in sync.
    pub fn set_hw_capture(&mut self, on: bool) {
        if on == self.hw_capture {
            return;
        }
        self.hw_capture = on;
        self.hw_pending.clear();
        if on {
            if let Some(d) = self.module.as_mut() {
                d.detach();
            }
        }
        if let Some(chip) = self.hw_chip_mut() {
            chip.set_trace_writes(on);
            chip.take_write_log();
            if on {
                self.hw_base = chip.position().1;
                self.hw_last = None;
            }
        }
    }

    /// Whether hardware passthrough is active.
    pub fn hw_capture_on(&self) -> bool {
        self.hw_capture
    }

    /// Drain the encoded MegaGRRL bytecode captured since the last poll
    /// (empty when capture is off or nothing new happened). The page chunks
    /// it into ≤480-byte CMD packets and sends them stop-and-wait
    /// (`external/MegaGRRL/poc/PROTOCOL.md` §4).
    pub fn hw_poll(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.hw_pending)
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
        // An OPNA effect on this channel stops with it (C `channel_stop`).
        self.sfx.retain(|s| s.ch != ch);
    }

    /// Load the PC-98 `EFFECT.DAT` OPNA sound-effect bank. Returns the number
    /// of effects parsed. Idempotent — a second load replaces the bank (and
    /// any playing effects, whose module bytes came from the old bank).
    pub fn effect_bank_load(&mut self, data: &[u8]) -> Result<usize, String> {
        let bank = EffectBank::parse(data)?;
        let n = bank.len();
        self.effects = Some(bank);
        self.sfx.clear();
        Ok(n)
    }

    /// Play PC-98 effect `id` (an `EFFECT.DAT` directory id) on VM channel
    /// `ch`, rendered live through the `pmd` driver + a dedicated `opna` chip.
    /// Errors when the bank is unloaded or has no such effect, so the caller
    /// can fall back to the PCM path.
    pub fn se_play_effect(&mut self, ch: u32, id: u16) -> Result<(), String> {
        let module = self
            .effects
            .as_ref()
            .and_then(|b| b.get(id))
            .ok_or_else(|| format!("no OPNA effect {id}"))?
            .to_vec();
        let driver = pmd::Driver::load(&module)?;
        let mut chip = opna::Opna::new();
        // Log this chip's writes for hardware capture; drop anything stale.
        chip.set_trace_writes(true);
        chip.take_write_log();
        // Timestamp offset onto the global capture timeline: the hw chip's
        // position now minus this fresh chip's (0). The two advance at the
        // same rate, so writes captured later line up with the BGM stream.
        let hw_nat = self
            .hw_chip_mut()
            .map(|c| c.position().1)
            .unwrap_or(0);
        // Replace any effect already running on this channel (PCM SE above
        // also just takes over its channel).
        self.sfx.retain(|s| s.ch != ch);
        self.sfx.push(SfxSlot {
            driver,
            chip,
            ch,
            delta: hw_nat,
            tail: u32::MAX,
        });
        Ok(())
    }

    /// True while at least one OPNA sound effect is still rendering (used by
    /// the harness/tests; the page does not poll it during normal play).
    pub fn sfx_active(&self) -> bool {
        !self.sfx.is_empty()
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
        // C plays voices on a shared SDL_mixer channel (`Mix_PlayChannel`,
        // audio_sdl_mixer.c:111), so a new clip replaces whatever was
        // playing there — spamming through dialogue never overlaps lines.
        // The sources here are keyed by name, so stop them all first.
        self.voice_stop_all();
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
                    if self.hw_capture {
                        // Hardware passthrough: no local samples — advance the
                        // chip clock so the captured write timestamps (and the
                        // position invariant `generate` relies on) track
                        // musical time while the device synthesizes.
                        chip.advance_output(chunk as u32, MIX_RATE);
                    } else {
                        chip.generate(&mut music[done * 2..(done + chunk) * 2], chunk as u32);
                    }
                    done += chunk;
                }
            } else {
                let chip = self.chip.get_or_insert_with(opna::Opna::new);
                let player = self.module.as_mut().expect("checked above");
                while done < frames {
                    let next = player.samples_until_next_tick(MIX_RATE) as usize;
                    let chunk = next.min(frames - done).max(1);
                    player.render(chip, chunk as u32, MIX_RATE);
                    if self.hw_capture {
                        chip.advance_output(chunk as u32, MIX_RATE);
                    } else {
                        chip.generate(&mut music[done * 2..(done + chunk) * 2], chunk as u32);
                    }
                    done += chunk;
                }
            }
            frames as u32
        } else if let Some(p) = self.music.as_mut() {
            if self.hw_capture {
                // VGM-only stream under passthrough: keep the stream and
                // chip clock moving — any writes the stream makes are still
                // captured (the trace is on the same chip), while locally
                // this renders silence and the track stays in sync when
                // capture toggles off. Nothing on the page streams VGMs to
                // the device today (game music is native modules).
                p.generate_hw(frames as u32);
                frames as u32
            } else {
                p.generate(&mut music, frames as u32)
            }
        } else {
            0
        };
        // OPNA sound effects: each playing effect is a pmd driver + its own
        // chip, advanced sample-accurately here exactly like the music module
        // so its register writes land on the capture timeline. Locally the
        // chip renders into `sfx`; under passthrough the clock still advances
        // (writes are captured, the device synthesizes). Finished slots are
        // dropped only after their writes are captured below.
        let mut sfx = vec![0i16; frames * 2];
        let mut sfx_finished: Vec<usize> = Vec::new();
        for (idx, slot) in self.sfx.iter_mut().enumerate() {
            let mut done = 0usize;
            while done < frames {
                let next = slot.driver.samples_until_next_tick(MIX_RATE) as usize;
                let chunk = next.min(frames - done).max(1);
                slot.driver.render(&mut slot.chip, chunk as u32, MIX_RATE);
                if self.hw_capture {
                    slot.chip.advance_output(chunk as u32, MIX_RATE);
                } else {
                    slot.chip.generate(&mut sfx[done * 2..(done + chunk) * 2], chunk as u32);
                }
                done += chunk;
            }
            if slot.driver.stopped() {
                // Let the chip's release envelope ring out before dropping the
                // slot (cutting it instantly would click). The driver no longer
                // ticks, but the chip still renders/advances above.
                if slot.tail == u32::MAX {
                    slot.tail = SFX_TAIL_FRAMES;
                }
                slot.tail = slot.tail.saturating_sub(frames as u32);
                if slot.tail == 0 {
                    sfx_finished.push(idx);
                }
            }
        }
        // Hardware passthrough: encode whatever the chips logged this block
        // and hand it to the page. Music and effect writes are merged by
        // timestamp into one stream — the device consumes a single sequential
        // bytecode timeline, so out-of-order writes would collapse the waits.
        // Runs over the finished slots too, so their last writes are captured.
        if self.hw_capture {
            let mut all_logs: Vec<(u64, u32, u8)> = Vec::new();
            if let Some(chip) = self.hw_chip_mut() {
                all_logs.extend(chip.take_write_log());
            }
            for slot in self.sfx.iter_mut() {
                for (t, a, d) in slot.chip.take_write_log() {
                    all_logs.push((t.saturating_add(slot.delta), a, d));
                }
            }
            if !all_logs.is_empty() {
                all_logs.sort_by_key(|e| e.0);
                self.hw_pending
                    .extend(hw_encode(&all_logs, self.hw_base, &mut self.hw_last));
            }
        }
        // Drop finished effects back-to-front so indices stay valid.
        for idx in sfx_finished.into_iter().rev() {
            self.sfx.remove(idx);
        }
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
            // OPNA effect audio (stereo chip output) joins at the SE gain.
            let sl = sfx[f * 2] as f32 / 32768.0 * gs;
            let sr = sfx[f * 2 + 1] as f32 / 32768.0 * gs;
            out[f * 2] = (soft_clip(ml + s + sl) * 32767.0) as i16;
            out[f * 2 + 1] = (soft_clip(mr + s + sr) * 32767.0) as i16;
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

/// Encode a captured write log into MegaGRRL bytecode
/// (`external/MegaGRRL/poc/PROTOCOL.md` §5).
///
/// Each log entry is `(native sample, chip address, data)`, as logged by
/// `opna`'s trace hook. Addresses below 0x100 are port-0 writes — SSG,
/// rhythm/ADPCM-A, FM ch0–2 — and become `56 aa dd`; the upper bank
/// (0x100–0x1FF: ADPCM-B, FM ch3–5) becomes `57 aa dd` with the register
/// masked to eight bits, matching the device's port-1 addressing (its
/// firmware intercepts the ADPCM-B registers and passes the rest to the
/// real chip). Timestamps are chip-native ([`opna::NATIVE_RATE`]) and are
/// scaled to the device's 44 100 Hz timebase, relative to `base` (the
/// capture-start position — the device's stream starts from zero); gaps
/// become `61 nn nn` waits, chained when longer than 65 535 samples (one
/// wait is LE16). Writes sharing a timestamp emit no wait between them.
/// Opcodes 0x66/0x67/0x68 are never produced — the device panics or
/// corrupts on them (PROTOCOL.md §5.4), and the capture never logs them:
/// they are stream commands, not chip writes.
///
/// `last` is the previous write's device-sample position, kept ACROSS calls
/// (the page polls per rendered chunk): without it every chunk's first write
/// loses the wait spanning the chunk boundary and the device plays the track
/// compressed by the sum of those gaps. Callers reset it together with `base`
/// when capture starts or the timeline restarts.
///
/// `pub(crate)` so the standalone M86 player (`M86PlayerWasm`) reuses the
/// exact same encoder for its hardware passthrough.
pub(crate) fn hw_encode(log: &[(u64, u32, u8)], base: u64, last: &mut Option<u64>) -> Vec<u8> {
    let nat = u64::from(opna::NATIVE_RATE);
    let mut out = Vec::new();
    for &(t, addr, data) in log {
        // Native counter -> device samples, relative to capture start,
        // rounded to nearest.
        let dev = (t.saturating_sub(base))
            .saturating_mul(HW_RATE)
            .saturating_add(nat / 2)
            / nat;
        if let Some(prev) = *last {
            let mut gap = dev.saturating_sub(prev);
            while gap > 0 {
                let take = gap.min(65_535);
                out.push(0x61);
                out.push(take as u8);
                out.push((take >> 8) as u8);
                gap -= take;
            }
        }
        let (op, reg) = if addr < 0x100 {
            (0x56u8, addr as u8)
        } else {
            (0x57u8, (addr & 0xff) as u8)
        };
        out.push(op);
        out.push(reg);
        out.push(data);
        *last = Some(dev);
    }
    out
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

/// Shared test fixtures: used by the mixer tests below and by the SE-routing
/// test in `lib.rs` (which needs a valid `EFFECT.DAT` image).
#[cfg(test)]
pub(crate) mod testutil {
    /// Minimal one-note looping M86 module (same recipe as the pmd driver's
    /// own test fixture): tone 0, note C, loops forever.
    pub(crate) fn synth_module() -> Vec<u8> {
        let mut d = vec![0u8; 0x100];
        for i in 1..10 {
            d[2 + 2 * i..4 + 2 * i].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        d[0x2e..0x32].copy_from_slice(&[0x04; 4]); // DT
        d[0x32..0x36].copy_from_slice(&[0x10; 4]); // TL
        d[0x36..0x3a].copy_from_slice(&[0x1f; 4]); // KS/AR
        d[0x3a..0x3e].copy_from_slice(&[0x00; 4]); // AM/DR
        d[0x3e..0x42].copy_from_slice(&[0x00; 4]); // SR
        d[0x42..0x46].copy_from_slice(&[0x0f; 4]); // SL/RR
        d[0x46] = 0x30; // FB/ALG
        d[0x60] = 0x71; // tone command
        d[0x61] = 0x00; // tone 0
        d[0x62] = 0x0c; // note: C
        d[0x63] = 0x40; // length 64 ticks
        d[0x64] = 0x74; // end -> loop_ptr
        let magic = 0xf0usize;
        d[0..2].copy_from_slice(&(magic as u16).to_le_bytes());
        d[2..4].copy_from_slice(&0x60u16.to_le_bytes()); // FM1
        d[0x16..0x18].copy_from_slice(&0x62u16.to_le_bytes()); // loop -> note
        d[0x2a] = 0x40;
        d[magic..magic + 4].copy_from_slice(b"ELF ");
        d
    }

    /// A finite one-note module: like [`synth_module`] but every loop pointer
    /// is 0xffff, so the part ends after its single note (and the absent parts
    /// end at their injected end-of-stream command) and the driver reports
    /// `stopped` — the SFX-cleanup path. Real EFFECT.DAT entries likewise set
    /// all loop pointers to 0xffff.
    pub(crate) fn synth_finite_module() -> Vec<u8> {
        let mut d = synth_module();
        for i in 0x16..0x2a {
            d[i] = 0xff;
        }
        d
    }

    /// Build an `EFFECT.DAT` image: `u16 count` + `count × (id u16, off u16)`
    /// directory followed by the module entries back to back.
    pub(crate) fn synth_effect_bank(modules: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let count = modules.len();
        let dir_end = 2 + count * 4;
        let mut out = Vec::new();
        out.extend_from_slice(&(count as u16).to_le_bytes());
        let mut cur = dir_end;
        let mut offs = Vec::with_capacity(count);
        for (_, m) in modules {
            offs.push(cur);
            cur += m.len();
        }
        for (i, (id, _)) in modules.iter().enumerate() {
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&(offs[i] as u16).to_le_bytes());
        }
        for (_, m) in modules {
            out.extend_from_slice(m);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::{synth_effect_bank, synth_finite_module, synth_module};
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
    fn voice_play_replaces_the_previous_line() {
        // C plays voices on one SDL_mixer channel: a new clip replaces
        // whatever was playing (audio_sdl_mixer.c:111). Spamming through
        // dialogue must never overlap two lines — the second start cuts the
        // first, even mid-clip.
        let mut m = Mixer::new();
        m.set_voice_enabled(true);
        m.voice_push("VOICE_A\\0001.wav", &[16384; 16], 44100);
        m.voice_push("VOICE_A\\0002.wav", &[16384; 16], 44100);
        m.voice_play("VOICE_A\\0001.wav");
        m.generate(4); // first line is audible on its own
        m.voice_play("VOICE_A\\0002.wav"); // second line interrupts it
        let out = m.generate(4);
        // Only the second clip sounds: one 16384 sample at unity gain, not
        // the doubled level two overlapping lines would sum to.
        assert!(out[0].abs() > 7000 && out[0].abs() < 25000, "{}", out[0]);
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

    // ---- MegaGRRL hardware passthrough ------------------------------------

    #[test]
    fn hw_encode_maps_ports_and_scales_timebase() {
        // Port-0 addresses (SSG/FM ch0-2) become 0x56, the upper bank
        // (ADPCM-B / FM ch3-5) becomes 0x57 with the register masked; the
        // native counter (998 400 Hz) scales to the device's 44 100 Hz.
        let log = vec![
            (0, 0x2b, 0x11),       // FM block register, port 0
            (22_640, 0x100, 0x03), // ADPCM-B -> port 1, reg 0x00
            (45_280, 0x07, 0x3e),  // SSG mix
        ];
        let out = hw_encode(&log, 0, &mut None);
        // t = 0: first write, no wait. 22 640 native = 1 000 device samples.
        assert_eq!(&out[0..3], &[0x56, 0x2b, 0x11]);
        assert_eq!(&out[3..6], &[0x61, 0xe8, 0x03]); // 1 000 = 0x03e8 LE16
        assert_eq!(&out[6..9], &[0x57, 0x00, 0x03]);
        // 45 280 native = 2 000 device; gap from 1 000 is another 1 000.
        assert_eq!(&out[9..12], &[0x61, 0xe8, 0x03]);
        assert_eq!(&out[12..15], &[0x56, 0x07, 0x3e]);
        assert_eq!(out.len(), 15);
    }

    #[test]
    fn hw_encode_chains_waits_beyond_16_bits() {
        // 200 000 device samples of silence: 61 nn nn holds at most 65 535,
        // so the encoder chains waits (3 x 65 535 + 3 395).
        let gap_nat = 200_000u64 * u64::from(opna::NATIVE_RATE) / HW_RATE;
        let log = vec![(0, 0x2b, 0x00), (gap_nat, 0x2b, 0x11)];
        let out = hw_encode(&log, 0, &mut None);
        let mut i = 3;
        let mut total = 0u32;
        while out[i] == 0x61 {
            total += u16::from_le_bytes([out[i + 1], out[i + 2]]) as u32;
            i += 3;
        }
        assert_eq!(total, 200_000);
        assert_eq!(&out[i..], &[0x56, 0x2b, 0x11]);
    }

    #[test]
    fn hw_encode_is_relative_to_capture_base() {
        // Writes before the capture base collapse to "now" (the device's
        // stream starts from zero); a write exactly at base emits no wait.
        let log = vec![(998_400, 0x2b, 0x11), (998_400 + 22_640, 0x2b, 0x12)];
        let out = hw_encode(&log, 998_400, &mut None);
        assert_eq!(out, vec![0x56, 0x2b, 0x11, 0x61, 0xe8, 0x03, 0x56, 0x2b, 0x12]);
    }

    #[test]
    fn hw_encode_emits_no_forbidden_opcodes() {
        // Whatever the log holds, only 0x56/0x57/0x61 may appear — the
        // device panics or corrupts on 0x66/0x67/0x68 (PROTOCOL.md §5.4).
        let log: Vec<(u64, u32, u8)> = (0..200)
            .map(|i| (i * 50_000, (i % 2 == 0) as u32 * 0x100 + (i % 0x100) as u32, i as u8))
            .collect();
        let out = hw_encode(&log, 0, &mut None);
        let mut i = 0;
        while i < out.len() {
            match out[i] {
                0x56 | 0x57 | 0x61 => i += 3,
                other => panic!("forbidden opcode {other:#04x} at {i}"),
            }
        }
    }

    #[test]
    fn hw_capture_silences_local_music_and_streams_bytecode() {
        // End to end: a loaded module under capture renders silence locally
        // (SE/voice stay local, music goes to the device) and the polled
        // bytecode is a well-formed 0x56/0x57/0x61 stream starting with the
        // driver's init writes (the mid-track detach re-applies them).
        let mut m = Mixer::new();
        m.music_module_load(&synth_module(), &[]).unwrap();
        m.set_hw_capture(true);
        assert!(m.hw_capture_on());
        let out = m.generate(4_410); // 100 ms
        assert!(
            out.iter().all(|&s| s.abs() < 100),
            "local music must be silent under capture"
        );
        let bc = m.hw_poll();
        assert!(!bc.is_empty(), "init writes must be captured");
        assert_eq!(&bc[0..2], &[0x56, 0x07], "first init write is the SSG mix");
        let mut i = 0;
        while i < bc.len() {
            match bc[i] {
                0x56 | 0x57 | 0x61 => i += 3,
                other => panic!("unexpected opcode {other:#04x} at {i}"),
            }
        }
        // Draining empties the buffer until new writes are captured.
        assert!(m.hw_poll().is_empty());
    }

    #[test]
    fn hw_capture_merges_music_and_sfx_writes_by_timestamp() {
        // The normal in-game case: BGM running while an OPNA effect plays.
        // Both chips log writes; the merged stream must carry both sources
        // (ordered by global timestamp, waits chained) and stay within the
        // opcode set the device accepts (PROTOCOL.md §5.4).
        let mut merged = Mixer::new();
        merged.music_module_load(&synth_module(), &[]).unwrap();
        let bank = synth_effect_bank(&[(1, synth_module())]);
        merged.effect_bank_load(&bank).unwrap();
        merged.set_hw_capture(true);
        merged.se_play_effect(1, 1).unwrap();
        let mut merged_bytes = 0usize;
        for _ in 0..6 {
            merged.generate(4_410);
            merged_bytes += merged.hw_poll().len();
        }
        // Same run without the effect: the effect's writes must add to it.
        let mut music_only = Mixer::new();
        music_only.music_module_load(&synth_module(), &[]).unwrap();
        music_only.set_hw_capture(true);
        let mut music_bytes = 0usize;
        for _ in 0..6 {
            music_only.generate(4_410);
            music_bytes += music_only.hw_poll().len();
        }
        assert!(merged_bytes > music_bytes, "SFX writes must join the stream: {merged_bytes} vs {music_bytes}");
        // Re-derive the stream shape from a fresh capture (the buffer above
        // was drained): only 0x56/0x57/0x61 may appear — the device panics or
        // corrupts on anything else (PROTOCOL.md §5.4).
        let mut check = Mixer::new();
        check.music_module_load(&synth_module(), &[]).unwrap();
        check.effect_bank_load(&bank).unwrap();
        check.set_hw_capture(true);
        check.se_play_effect(1, 1).unwrap();
        let mut bc = Vec::new();
        for _ in 0..6 {
            check.generate(4_410);
            bc.extend(check.hw_poll());
        }
        let mut i = 0;
        while i < bc.len() {
            match bc[i] {
                0x56 | 0x57 | 0x61 => i += 3,
                other => panic!("forbidden opcode {other:#04x} in merged stream at {i}"),
            }
        }
    }

    #[test]
    fn hw_capture_toggles_off_and_music_resumes_in_sync() {
        // The advance_output clock keeps the chip's position invariant, so
        // toggling capture off resumes local playback at the same level as
        // a control run instead of desyncing or staying silent. (The synth
        // module's TL 0x10 makes it quiet in absolute terms — hence the
        // control comparison rather than a fixed threshold.)
        let mut ctrl = Mixer::new();
        ctrl.music_module_load(&synth_module(), &[]).unwrap();
        let mut ctrl_peak = 0i32;
        for _ in 0..20 {
            let out = ctrl.generate(4_410);
            ctrl_peak = ctrl_peak.max(out.iter().map(|&s| s.abs() as i32).max().unwrap());
        }
        assert!(ctrl_peak > 0, "control produced silence — test module broken");
        let mut m = Mixer::new();
        m.music_module_load(&synth_module(), &[]).unwrap();
        m.set_hw_capture(true);
        m.generate(4_410);
        assert!(!m.hw_poll().is_empty());
        m.set_hw_capture(false);
        assert!(!m.hw_capture_on());
        assert!(m.hw_poll().is_empty(), "toggle off drops pending bytecode");
        let mut peak = 0i32;
        for _ in 0..20 {
            let out = m.generate(4_410);
            peak = peak.max(out.iter().map(|&s| s.abs() as i32).max().unwrap());
        }
        assert!(
            peak * 2 >= ctrl_peak,
            "music must resume after toggle off: hw {peak} vs control {ctrl_peak}"
        );
    }

    #[test]
    fn hw_capture_enabled_before_module_load_picks_up_chip() {
        // Capture toggled on with no music: no chip to trace, generate is a
        // silent no-op. Loading a module afterwards arms the trace on the
        // fresh chip, so the init writes stream as bytecode from the start.
        let mut m = Mixer::new();
        m.set_hw_capture(true);
        let out = m.generate(100);
        assert!(out.iter().all(|&s| s.abs() < 100));
        assert!(m.hw_poll().is_empty());
        m.music_module_load(&synth_module(), &[]).unwrap();
        m.generate(4_410);
        let bc = m.hw_poll();
        assert!(!bc.is_empty(), "module loaded under capture must stream writes");
        assert_eq!(&bc[0..2], &[0x56, 0x07], "first init write is the SSG mix");
    }

    #[test]
    fn hw_capture_vgm_path_silences_but_captures() {
        // The VGM-only path under capture renders silence locally; the
        // stream's back-to-back writes (no waits between them) still reach
        // hw_poll as 0x56 commands.
        let mut m = Mixer::new();
        m.music_load(&fm_vgm()).unwrap();
        m.set_hw_capture(true);
        let out = m.generate(4);
        assert!(out.iter().all(|&s| s.abs() < 100));
        let bc = m.hw_poll();
        assert!(!bc.is_empty());
        assert_eq!(bc[0], 0x56);
        // The first VGM command is 0x56 0xa4 0x3f (latch block/fnum).
        assert_eq!(&bc[0..3], &[0x56, 0xa4, 0x3f]);
    }

    // ---- OPNA sound effects (EFFECT.DAT) -----------------------------------

    #[test]
    fn effect_bank_parses_directory() {
        let data = synth_effect_bank(&[(7, synth_finite_module()), (42, synth_finite_module())]);
        let bank = EffectBank::parse(&data).unwrap();
        assert_eq!(bank.len(), 2);
        assert!(bank.get(7).is_some());
        assert!(bank.get(42).is_some());
        assert!(bank.get(99).is_none());
        // The stored module is the entry plus its "ELF \0" trailer.
        let m7 = bank.get(7).unwrap();
        assert_eq!(&m7[m7.len() - 5..], &[0x45, 0x4c, 0x46, 0x20, 0x00]);
    }

    #[test]
    fn effect_bank_rejects_bad_data() {
        assert!(EffectBank::parse(&[]).is_err());
        assert!(EffectBank::parse(&[1, 0]).is_err()); // count=1, no directory
        // A valid directory whose entry lacks the ELF trailer.
        let bad = synth_effect_bank(&[(1, vec![0u8; 16])]);
        assert!(EffectBank::parse(&bad).is_err());
    }

    #[test]
    fn opna_sfx_renders_audio() {
        let mut m = Mixer::new();
        let bank = synth_effect_bank(&[(1, synth_module())]); // loops forever
        assert_eq!(m.effect_bank_load(&bank).unwrap(), 1);
        m.se_play_effect(1, 1).unwrap();
        let mut peak = 0i32;
        for _ in 0..5 {
            let out = m.generate(4410); // 100 ms blocks (driver interleaving)
            peak = peak.max(out.iter().map(|&s| s.abs() as i32).max().unwrap_or(0));
        }
        assert!(peak > 200, "OPNA SFX must carry signal: {peak}");
        assert!(m.sfx_active(), "looping effect stays active");
    }

    #[test]
    fn opna_sfx_finite_stops_and_frees_slot() {
        let mut m = Mixer::new();
        let bank = synth_effect_bank(&[(1, synth_finite_module())]);
        m.effect_bank_load(&bank).unwrap();
        m.se_play_effect(1, 1).unwrap();
        assert!(m.sfx_active());
        let mut saw_audio = false;
        for _ in 0..40 {
            let out = m.generate(4410);
            if out.iter().any(|&s| s.abs() > 200) {
                saw_audio = true;
            }
            if !m.sfx_active() {
                break;
            }
        }
        assert!(saw_audio, "finite SFX must produce sound");
        assert!(!m.sfx_active(), "finite SFX slot is freed when the driver stops");
    }

    #[test]
    fn opna_sfx_captures_writes_under_hw_capture() {
        let mut m = Mixer::new();
        let bank = synth_effect_bank(&[(1, synth_module())]);
        m.effect_bank_load(&bank).unwrap();
        m.set_hw_capture(true);
        m.se_play_effect(1, 1).unwrap();
        let mut got = Vec::new();
        for _ in 0..10 {
            m.generate(4410);
            got.extend(m.hw_poll());
        }
        assert!(!got.is_empty(), "SFX register writes must reach hw_poll");
        assert!(
            got.iter().any(|&b| b == 0x56 || b == 0x57),
            "captured SFX stream must contain chip-write opcodes"
        );
    }

    #[test]
    fn se_play_effect_replaces_same_channel() {
        let mut m = Mixer::new();
        let bank = synth_effect_bank(&[(1, synth_module()), (2, synth_module())]);
        m.effect_bank_load(&bank).unwrap();
        m.se_play_effect(1, 1).unwrap();
        m.se_play_effect(1, 2).unwrap(); // same channel replaces
        assert!(m.sfx_active());
        // Only one effect on channel 1.
        let out = m.generate(4410);
        assert!(out.iter().any(|&s| s != 0));
    }
}