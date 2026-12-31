//! Yamaha YM2608 (OPNA) sound-chip emulator for the NEC PC-9801.
//!
//! Pure Rust, no external dependencies, `no_std`-compatible (builds for
//! `wasm32-unknown-unknown`). Ports the OPNA sections of ymfm (BSD 3-Clause,
//! Aaron Giles): the FM section (`ymfm_fm.ipp`), the SSG section
//! (`ymfm_ssg.cpp`), ADPCM-A/B (`ymfm_adpcm.cpp`) and the chip wrapper
//! (`ymfm_opn.cpp`, `ym2608`).
//!
//! This replaces the .ogg music files in YU-NO with real sound-chip emulation:
//! drive it by calling [`Opna::write`] for every OPNA register write and
//! [`Opna::generate`] to fill a stereo interleaved i16 buffer.
//!
//! Intentional divergences from ymfm are noted at each site; the big ones:
//! - ymfm reads ADPCM sample data through a host callback
//!   (`ymfm_external_read`); here the chip owns a fixed sample-memory buffer
//!   ([`Opna::sample_memory_mut`]) that the integrator fills with percussion
//!   /sample data. ADPCM-A and ADPCM-B share the one address space.
//! - ymfm drives FM timers through the host interface (`ymfm_set_timer` in
//!   master ticks); here they are self-contained countdowns in FM-sample
//!   units (one FM sample == `OPERATORS * prescale` master ticks).
//! - The chip "busy" flag (`ymfm_is_busy`) is not tracked; it is never
//!   observable through the status register for our purposes.
//! - ymfm gates FM channels 3-5 on IRQ-enable bit 7; here all six channels
//!   are always output (the YU-NO VGM rips never set that bit, which left
//!   the guitar channels silent). The chip also carries per-unit output
//!   gains for the page's channel mixer — no ymfm counterpart.

#![forbid(unsafe_code)]

pub mod adpcm;
pub mod fm;
pub mod ssg;
pub mod vgm;

pub use adpcm::{AdpcmaEngine, AdpcmbEngine};
pub use fm::{FmEngine, FmOutput};
pub use ssg::SsgEngine;

use fm::{ALL_CHANNELS, DEFAULT_PRESCALE};

/// `bitfield` from ymfm.h.
pub(crate) const fn bitfield(value: u32, start: u32, length: u32) -> u32 {
    (value >> start) & ((1 << length) - 1)
}

/// `clamp` from ymfm.h.
pub(crate) fn clamp(value: i32, min: i32, max: i32) -> i32 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// Size of the internal ADPCM sample memory. Covers the YM2608 embedded
/// percussion ROM region (0x0000-0x1fff). Addresses wrap within it.
pub const SAMPLE_MEM_SIZE: usize = 0x2000;

/// The rate at which the chip engine runs internally, in Hz: ymfm's
/// maximum-fidelity OPN rate, `master_clock / 8` (7,987,200 / 8 for the
/// PC-98's YM2608). The FM engine is clocked at `master_clock /
/// (OPERATORS * prescale)` — 55,466 Hz at the default prescale 6 — and
/// `fm_samples_per_output` output samples are produced per FM clock
/// (18 at prescale 6), so 55,466 * 18 = 998,400. This holds for every
/// prescale at MAX fidelity (111,200 * 9 and 166,400 * 6 also give
/// 998,400). [`Opna::generate`] resamples the native stream down to the
/// host's [`Opna::sample_rate`]; ymfm itself leaves that decimation to the
/// host, and running the engine at the call rate instead (as an earlier
/// revision of this port did) slows every note by NATIVE_RATE/call_rate.
pub const NATIVE_RATE: u32 = 998_400;

// chip-level extended status bits, from ymfm_opn.h (ym2608)
/// Default host output rate, Hz (the VGM format's default, too).
const DEFAULT_SAMPLE_RATE: u32 = 44_100;

const STATUS_ADPCM_B_EOS: u8 = 0x04;
const STATUS_ADPCM_B_BRDY: u8 = 0x08;
const STATUS_ADPCM_B_PLAYING: u8 = 0x20;
const STATUS_ADPCM_B_MASK: u8 = STATUS_ADPCM_B_EOS | STATUS_ADPCM_B_BRDY | STATUS_ADPCM_B_PLAYING;
const STATUS_TIMERA: u8 = 0x01;
const STATUS_TIMERB: u8 = 0x02;

/// SSG resampler modes, from `ssg_resampler` in ymfm_opn.cpp. The OPNA
/// resampler mixes the 3 SSG channels to one output with a 2/3 factor
/// (`MixTo1`, `FirstOutput = 2`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SsgResampleMode {
    /// resample_n_1<Multiplier>: 1 SSG sample per `Multiplier` output samples.
    N1(u32),
    /// resample_1_n<Divisor>: `Divisor` SSG samples per output sample.
    OneN(u32),
    /// resample_2_3, resample_4_3, resample_2_9: fractional ratios.
    R23,
    R43,
    R29,
    /// resample_nop: no SSG output, just advance the index.
    Nop,
}

/// SSG resampler state: `ssg_resampler` in ymfm_opn.cpp. Divergence: ymfm holds
/// a reference to the SSG engine; here `resample_one` takes it as a parameter.
pub struct SsgResampler {
    sampindex: u32,
    last: [i32; 3],
    mode: SsgResampleMode,
}

impl SsgResampler {
    pub const fn new() -> Self {
        Self {
            sampindex: 0,
            last: [0; 3],
            mode: SsgResampleMode::Nop,
        }
    }

    /// `ssg_resampler::configure` in ymfm_opn.cpp.
    pub fn configure(&mut self, outsamples: u32, srcsamples: u32) {
        self.mode = match outsamples * 10 + srcsamples {
            41 => SsgResampleMode::N1(4), // 4:1
            21 => SsgResampleMode::N1(2), // 2:1
            43 => SsgResampleMode::R43,   // 4:3
            11 => SsgResampleMode::N1(1), // 1:1
            23 => SsgResampleMode::R23,   // 2:3
            13 => SsgResampleMode::OneN(3), // 1:3
            29 => SsgResampleMode::R29,   // 2:9
            16 => SsgResampleMode::OneN(6), // 1:6
            _ => SsgResampleMode::Nop,    // 0:0 (ymfm asserts on anything else)
        };
    }

    /// `ssg_resampler::write_to_output` (MixTo1): mix the 3 SSG channels into
    /// one value with a 2/3 factor, then advance the sample index.
    fn write_to_output(&mut self, sum0: i32, sum1: i32, sum2: i32, divisor: i32) -> i32 {
        let value = (sum0 + sum1 + sum2).wrapping_mul(2) / (3 * divisor);
        self.sampindex = self.sampindex.wrapping_add(1);
        value
    }

    /// Advance the SSG engine by one output sample and return the mixed mono
    /// value. Mirrors the per-sample body of the ymfm resample_* functions.
    pub fn resample_one(&mut self, ssg: &mut SsgEngine) -> i32 {
        match self.mode {
            SsgResampleMode::N1(m) => {
                if self.sampindex % m == 0 {
                    ssg.clock();
                    ssg.output(&mut self.last);
                }
                self.write_to_output(self.last[0], self.last[1], self.last[2], 1)
            }
            SsgResampleMode::OneN(d) => {
                let (mut s0, mut s1, mut s2) = (0, 0, 0);
                for _ in 0..d {
                    ssg.clock();
                    ssg.output(&mut self.last);
                    s0 += self.last[0];
                    s1 += self.last[1];
                    s2 += self.last[2];
                }
                self.write_to_output(s0, s1, s2, d as i32)
            }
            SsgResampleMode::R23 => {
                let (mut s0, mut s1, mut s2) = (0, 0, 0);
                if bitfield(self.sampindex, 0, 1) == 0 {
                    ssg.clock();
                    ssg.output(&mut self.last);
                    s0 += self.last[0] * 2;
                    s1 += self.last[1] * 2;
                    s2 += self.last[2] * 2;
                    ssg.clock();
                    ssg.output(&mut self.last);
                    s0 += self.last[0];
                    s1 += self.last[1];
                    s2 += self.last[2];
                } else {
                    s0 += self.last[0];
                    s1 += self.last[1];
                    s2 += self.last[2];
                    ssg.clock();
                    ssg.output(&mut self.last);
                    s0 += self.last[0] * 2;
                    s1 += self.last[1] * 2;
                    s2 += self.last[2] * 2;
                }
                self.write_to_output(s0, s1, s2, 3)
            }
            SsgResampleMode::R43 => {
                let (mut s0, mut s1, mut s2) = (0, 0, 0);
                let step = bitfield(self.sampindex, 0, 2);
                s0 += self.last[0] * step as i32;
                s1 += self.last[1] * step as i32;
                s2 += self.last[2] * step as i32;
                if step != 3 {
                    ssg.clock();
                    ssg.output(&mut self.last);
                    let scale = 3 - step;
                    s0 += self.last[0] * scale as i32;
                    s1 += self.last[1] * scale as i32;
                    s2 += self.last[2] * scale as i32;
                }
                self.write_to_output(s0, s1, s2, 3)
            }
            SsgResampleMode::R29 => {
                let (mut s0, mut s1, mut s2) = (0, 0, 0);
                if bitfield(self.sampindex, 0, 1) != 0 {
                    s0 += self.last[0];
                    s1 += self.last[1];
                    s2 += self.last[2];
                }
                for _ in 0..4 {
                    ssg.clock();
                    ssg.output(&mut self.last);
                    s0 += self.last[0] * 2;
                    s1 += self.last[1] * 2;
                    s2 += self.last[2] * 2;
                }
                if bitfield(self.sampindex, 0, 1) == 0 {
                    ssg.clock();
                    ssg.output(&mut self.last);
                    s0 += self.last[0];
                    s1 += self.last[1];
                    s2 += self.last[2];
                }
                self.write_to_output(s0, s1, s2, 9)
            }
            SsgResampleMode::Nop => {
                // resample_nop only advances the index; SSG contributes 0
                self.sampindex = self.sampindex.wrapping_add(1);
                0
            }
        }
    }
}

/// The YM2608 (OPNA) chip: `ym2608` in ymfm_opn.cpp.
///
/// Register writes go through [`Opna::write`] using the OPNA offset-in-port
/// convention (`offset & 3`: 0 = address, 1 = data, 2 = address high,
/// 3 = data high). Audio is produced by [`Opna::generate`] as stereo
/// interleaved i16 (left, right, left, ...).
pub struct Opna {
    fm: FmEngine,
    ssg: SsgEngine,
    resampler: SsgResampler,
    adpcm_a: AdpcmaEngine,
    adpcm_b: AdpcmbEngine,
    /// Internal ADPCM sample memory (divergence: ymfm uses a host callback).
    /// Load percussion / sample data here; see [`Opna::sample_memory_mut`].
    sample_memory: [u8; SAMPLE_MEM_SIZE],
    address: u32,
    irq_enable: u8,
    flag_control: u8,
    last_fm: FmOutput,
    fm_samples_per_output: u32,
    /// Host output rate in Hz (see [`Opna::set_sample_rate`]). The engine
    /// always runs at [`NATIVE_RATE`]; [`Opna::generate`] resamples to this.
    sample_rate: u32,
    /// Reusable scratch for native-rate samples during [`Opna::generate`].
    native_buf: Vec<i16>,
    /// Output samples produced by [`Opna::generate`] so far, and native-rate
    /// samples the engine has produced so far. Chunked `generate()` calls must
    /// stay sample-accurate: output sample `m` (absolute) sits at native
    /// position `m * NATIVE_RATE / sample_rate`, so the engine has to be
    /// advanced to that absolute position on every call. Advancing by only the
    /// per-call decimation span instead (the former behaviour) under-advanced
    /// the engine by `NATIVE_RATE/sample_rate - 2` samples per call, drifting
    /// pitch/tempo progressively on long chunked playback.
    gen_out: u64,
    gen_nat: u64,
    /// Per-unit output gains, percent (0-100, 100 = unity). Divergence: ymfm
    /// has no such control; the page's VGM player mixer drives these
    /// (see [`Opna::set_fm_gain`] and friends).
    fm_gains: [u8; fm::CHANNELS],
    adpcm_a_gain: u8,
    adpcm_b_gain: u8,
    ssg_gain: u8,
    /// Optional register-write trace for the pipeline debugger: each entry is
    /// (native sample index at write time, effective address, data). Empty and
    /// unused unless [`Opna::set_trace_writes`] is enabled.
    write_log: Vec<(u64, u32, u8)>,
    trace_writes: bool,
}

impl Opna {
    /// Create a reset YM2608 at the default prescale (6).
    pub fn new() -> Self {
        let mut opna = Self {
            fm: FmEngine::new(),
            ssg: SsgEngine::new(),
            resampler: SsgResampler::new(),
            adpcm_a: AdpcmaEngine::new(),
            adpcm_b: AdpcmbEngine::new(),
            sample_memory: [0; SAMPLE_MEM_SIZE],
            address: 0,
            irq_enable: 0x1f,
            flag_control: 0x1c,
            last_fm: FmOutput::default(),
            fm_samples_per_output: 0,
            sample_rate: DEFAULT_SAMPLE_RATE,
            native_buf: Vec::new(),
            gen_out: 0,
            gen_nat: 0,
            fm_gains: [100; fm::CHANNELS],
            adpcm_a_gain: 100,
            adpcm_b_gain: 100,
            ssg_gain: 100,
            write_log: Vec::new(),
            trace_writes: false,
        };
        opna.reset();
        opna.update_prescale(DEFAULT_PRESCALE);
        opna
    }

    /// `ym2608::reset` in ymfm_opn.cpp.
    pub fn reset(&mut self) {
        self.fm.reset();
        self.ssg.reset();
        self.adpcm_a.reset();
        self.adpcm_b.reset();
        // stand-in percussion: rips key the drum channels but carry no samples
        self.load_drum_kit();

        // configure ADPCM percussion sounds; these are present in an embedded
        // ROM on real hardware (the waveform data lives in sample_memory here)
        self.adpcm_a.set_start_end(0, 0x0000, 0x01bf); // bass drum
        self.adpcm_a.set_start_end(1, 0x01c0, 0x043f); // snare drum
        self.adpcm_a.set_start_end(2, 0x0440, 0x1b7f); // top cymbal
        self.adpcm_a.set_start_end(3, 0x1b80, 0x1cff); // high hat
        self.adpcm_a.set_start_end(4, 0x1d00, 0x1f7f); // tom tom
        self.adpcm_a.set_start_end(5, 0x1f80, 0x1fff); // rim shot

        // initialize our special interrupt states, then read the upper status
        // register, which updates the IRQs
        self.irq_enable = 0x1f;
        self.flag_control = 0x1c;
        self.read_status_hi();
    }

    /// Mutable access to the internal ADPCM sample memory. Load percussion /
    /// sample waveform data here (divergence: ymfm reads sample data through a
    /// host callback). Addresses wrap within [`SAMPLE_MEM_SIZE`].
    pub fn sample_memory_mut(&mut self) -> &mut [u8] {
        &mut self.sample_memory
    }

    /// Diagnostic (M86 debugging): per-operator FM state for one channel —
    /// (env_attenuation, env_state, key_state, keyon_live) in the channel's
    /// operator order. Not part of the emulated surface; temporary helper.
    pub fn fm_channel_debug(&self, ch: usize) -> [(u16, u32, u8, u8); 4] {
        let mut out = [(0u16, 0u32, 0u8, 0u8); 4];
        for i in 0..4 {
            let opnum = fm::OPNA_OPERATOR_MAP[ch][i] as usize;
            let op = &self.fm.operators[opnum];
            out[i] = (
                op.env_attenuation,
                op.env_state,
                op.key_state,
                op.keyon_live,
            );
        }
        out
    }

    /// Enable recording of every register write (effective address + data),
    /// timestamped with the native-sample index at the moment it landed. Used
    /// by the pipeline debugger to A/B key-on/key-off patterns against rips.
    pub fn set_trace_writes(&mut self, on: bool) {
        self.trace_writes = on;
    }

    /// Drain the recorded register-write log: `(native sample index, address,
    /// data)`. Divide the first field by [`NATIVE_RATE`] for seconds.
    pub fn take_write_log(&mut self) -> Vec<(u64, u32, u8)> {
        std::mem::take(&mut self.write_log)
    }

    /// Current output / native sample positions (the counters [`Opna::generate`]
    /// maintains; see its docs). Exposed for hardware-passthrough capture,
    /// which syncs its own tick counter to the chip's timeline when a session
    /// starts mid-playback.
    pub fn position(&self) -> (u64, u64) {
        (self.gen_out, self.gen_nat)
    }

    /// The host output rate [`Opna::generate`] renders at, Hz. The VGM
    /// hardware passthrough needs it to advance the clock at the same rate
    /// [`Opna::advance_output`] would.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Advance the output/native position counters by `frames` output samples
    /// at `sample_rate`, without clocking the engine or producing samples.
    ///
    /// Hardware passthrough (the MegaGRRL bridge) needs the write-log
    /// timestamps to track musical time while the emulated audio is never
    /// mixed — the PLAY6 driver port is write-only towards the chip, so its
    /// engine state is irrelevant while passthrough is active. The counters
    /// stay on the same rational curve [`Opna::generate`] maintains
    /// (`gen_nat == (gen_out - 1) * NATIVE_RATE / sample_rate + 2`), so a
    /// later `generate()` call still advances the engine by exactly its own
    /// output span — playback resumes cleanly when passthrough is toggled
    /// off.
    pub fn advance_output(&mut self, frames: u32, sample_rate: u32) {
        if frames == 0 {
            return;
        }
        let rate = u64::from(sample_rate.max(1));
        let nat = u64::from(NATIVE_RATE);
        self.gen_out = self.gen_out.wrapping_add(frames as u64);
        self.gen_nat = ((self.gen_out - 1) * nat) / rate + 2;
    }

    /// Load an OPNA drum/sample ROM image into the ADPCM sample memory.
    ///
    /// Follows how the open-source PC-98 players do it (libopna / 98fmplayer
    /// load a YM2608 ADPCM drum ROM as an external binary resource): the ROM
    /// is not bundled for licensing reasons, so callers that have one (a
    /// dump, or a rip's 0x67 sample blocks) supply the bytes; the chip then
    /// plays authentic kit samples. Without a ROM the synthesized stand-in
    /// kit from [`Opna::load_drum_kit`] stays in place.
    pub fn load_drum_rom(&mut self, rom: &[u8]) {
        let n = rom.len().min(SAMPLE_MEM_SIZE);
        self.sample_memory[..n].copy_from_slice(&rom[..n]);
    }

    /// Fill the ADPCM sample memory with a stand-in drum kit.
    ///
    /// The YU-NO VGM rips key the ADPCM-A drum channels but carry no sample
    /// data (their 0x67 blocks are 8-byte stubs), so a faithful chip starts
    /// with silent percussion while the game's own recordings have real
    /// drums. Delta-encode short synthesized hits into the reset drum
    /// regions (the layout the chip's start/end registers expect) so the
    /// rips play back with percussion. Divergence: documented in the module
    /// docs and docs/opna-music.md; replace with a real kit ROM when one is
    /// available.
    pub fn load_drum_kit(&mut self) {
        let rate = 8000.0f64;
        let mut rng = 0x2545f491u32;
        let mut noise = || {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            (rng as f64 / u32::MAX as f64) * 2.0 - 1.0
        };
        const REGIONS: [(usize, usize, u8); 6] = [
            (0x0000, 0x01bf, 1), // bass drum
            (0x01c0, 0x043f, 2), // snare drum
            (0x0440, 0x1b7f, 3), // top cymbal
            (0x1b80, 0x1cff, 4), // high hat
            (0x1d00, 0x1f7f, 5), // tom tom
            (0x1f80, 0x1fff, 6), // rim shot
        ];
        for &(start, end, kind) in &REGIONS {
            let n = end - start + 1;
            let mut acc: i32 = 0;
            let mut step = 24usize;
            for i in 0..n {
                // target waveform, signed 12-bit
                let x = i as f64 / rate;
                let t: f32 = match kind {
                    1 => ((x * 2.0 * std::f64::consts::PI * 60.0).sin()
                        * (-x * 9.0).exp()
                        * 2200.0) as f32,
                    2 => {
                        (noise() * (-x * 11.0).exp() * 1500.0
                            + (x * 2.0 * std::f64::consts::PI * 180.0).sin()
                                * (-x * 24.0).exp()
                                * 700.0) as f32
                    }
                    3 => (noise() * (-x * 1.4).exp() * 1400.0) as f32,
                    4 => (noise() * (-x * 22.0).exp() * 1100.0) as f32,
                    5 => ((x * 2.0 * std::f64::consts::PI * 150.0).sin()
                        * (-x * 12.0).exp()
                        * 2000.0) as f32,
                    _ => (noise() * (-x * 70.0).exp() * 1500.0) as f32,
                };
                // pick the 4-bit code that lands the accumulator closest
                let mut best = 0u8;
                let mut best_err = i32::MAX;
                let mut best_acc = acc;
                let mut best_step = step;
                for code in 0..16u32 {
                    let mul = (2 * (code & 7) + 1) as i32;
                    let mut d = mul * adpcm::ADPCM_STEPS[step] as i32 / 8;
                    if code & 8 != 0 {
                        d = -d;
                    }
                    let na = (acc.wrapping_add(d)) & 0xfff;
                    let sv = if na < 0x800 { na } else { na - 0x1000 };
                    let ns = (step as i32
                        + adpcm::ADPCM_STEP_INC[(code & 7) as usize] as i32)
                        .clamp(0, 48) as usize;
                    let err = (sv - t as i32).abs();
                    if err < best_err {
                        best_err = err;
                        best = code as u8;
                        best_acc = na;
                        best_step = ns;
                    }
                }
                acc = best_acc;
                step = best_step;
                let idx = (start + i / 2) & (SAMPLE_MEM_SIZE - 1);
                if i % 2 == 0 {
                    self.sample_memory[idx] = (self.sample_memory[idx] & 0x0f) | (best << 4);
                } else {
                    self.sample_memory[idx] = (self.sample_memory[idx] & 0xf0) | best;
                }
            }
        }
    }

    /// Set the output rate produced by [`Opna::generate`], in Hz — typically
    /// the host audio device's rate (Web Audio's `AudioContext.sampleRate`,
    /// usually 44,100 or 48,000). The chip engine always runs at
    /// [`NATIVE_RATE`]; generated audio is linearly resampled to this rate at
    /// exact rational positions, the same decimation ymfm leaves to its host.
    /// Rates outside `1..=192_000` are ignored.
    pub fn set_sample_rate(&mut self, rate: u32) {
        if (1..=192_000).contains(&rate) {
            self.sample_rate = rate;
        }
    }

    /// Mixer gain for FM channel `ch` (0-5), in percent (0 = silent,
    /// 100 = unity). Divergence: no ymfm counterpart — added for the page's
    /// VGM player channel controls. Values above 100 are clamped.
    pub fn set_fm_gain(&mut self, ch: usize, pct: u8) {
        if ch < fm::CHANNELS {
            self.fm_gains[ch] = pct.min(100);
        }
    }

    /// Mixer gain for ADPCM-A (the percussion/sample engine), in percent.
    pub fn set_adpcm_a_gain(&mut self, pct: u8) {
        self.adpcm_a_gain = pct.min(100);
    }

    /// Mixer gain for ADPCM-B, in percent.
    pub fn set_adpcm_b_gain(&mut self, pct: u8) {
        self.adpcm_b_gain = pct.min(100);
    }

    /// Mixer gain for the SSG channels (all twelve share this one control),
    /// in percent.
    pub fn set_ssg_gain(&mut self, pct: u8) {
        self.ssg_gain = pct.min(100);
    }

    /// `ym2608::write` in ymfm_opn.cpp. `addr_offset & 3` selects the port:
    /// 0 = address, 1 = data, 2 = address high, 3 = data high.
    pub fn write(&mut self, addr_offset: u32, data: u8) {
        match addr_offset & 3 {
            0 => self.write_address(data),
            1 => self.write_data(data),
            2 => self.write_address_hi(data),
            _ => self.write_data_hi(data),
        }
    }

    /// `ym2608::read` in ymfm_opn.cpp. Provided for completeness; the music
    /// path only needs [`Opna::write`] and [`Opna::generate`].
    pub fn read(&mut self, addr_offset: u32) -> u8 {
        match addr_offset & 3 {
            0 => self.read_status(),
            1 => self.read_data(),
            2 => self.read_status_hi(),
            _ => self.read_data_hi(),
        }
    }

    /// `ym2608::write_address` in ymfm_opn.cpp.
    fn write_address(&mut self, data: u8) {
        self.address = data as u32;
        // special case: update the prescale
        if self.address >= 0x2d && self.address <= 0x2f {
            if self.address == 0x2d {
                self.update_prescale(6);
            } else if self.address == 0x2e && self.fm.clock_prescale == 6 {
                self.update_prescale(3);
            } else if self.address == 0x2f {
                self.update_prescale(2);
            }
        }
    }

    /// `ym2608::write_data` in ymfm_opn.cpp.
    fn write_data(&mut self, data: u8) {
        // ignore if paired with upper address
        if bitfield(self.address, 8, 1) != 0 {
            return;
        }
        if self.trace_writes {
            self.write_log.push((self.gen_nat, self.address, data));
        }
        if self.address < 0x10 {
            // 00-0F: write to SSG
            self.ssg.write(self.address & 0x0f, data);
        } else if self.address < 0x20 {
            // 10-1F: write to ADPCM-A
            self.adpcm_a.write(self.address & 0x0f, data);
        } else if self.address == 0x29 {
            // 29: special IRQ mask register
            self.irq_enable = data;
            self.fm.set_irq_mask(self.irq_enable & !self.flag_control & 0x1f);
        } else {
            // 20-28, 2A-FF: write to FM
            self.fm.write(self.address, data);
        }
        // the chip "busy" flag is not tracked (divergence; never observable here)
    }

    /// `ym2608::write_address_hi` in ymfm_opn.cpp.
    fn write_address_hi(&mut self, data: u8) {
        self.address = 0x100 | data as u32;
    }

    /// `ym2608::write_data_hi` in ymfm_opn.cpp.
    fn write_data_hi(&mut self, data: u8) {
        // ignore if not paired with upper address
        if bitfield(self.address, 8, 1) == 0 {
            return;
        }
        if self.trace_writes {
            self.write_log.push((self.gen_nat, self.address, data));
        }
        if self.address < 0x110 {
            // 100-10F: write to ADPCM-B
            self.adpcm_b.write(self.address & 0x0f, data, &mut self.sample_memory);
        } else if self.address == 0x110 {
            // 110: IRQ flag control
            if bitfield(data as u32, 7, 1) != 0 {
                self.fm.set_reset_status(0, 0xff);
                self.adpcm_b.clear_status(adpcm::STATUS_EOS as u8 | adpcm::STATUS_PLAYING as u8);
            } else {
                self.flag_control = data;
                self.fm.set_irq_mask(self.irq_enable & !self.flag_control & 0x1f);
            }
        } else {
            // 111-1FF: write to FM
            self.fm.write(self.address, data);
        }
    }

    /// `ym2608::read_status` in ymfm_opn.cpp (busy flag not tracked).
    fn read_status(&mut self) -> u8 {
        self.fm.status() & (STATUS_TIMERA | STATUS_TIMERB)
    }

    /// `ym2608::read_data` in ymfm_opn.cpp.
    fn read_data(&mut self) -> u8 {
        let mut result = 0;
        if self.address < 0x10 {
            // 00-0F: Read from SSG
            result = self.ssg.read(self.address & 0x0f);
        } else if self.address == 0xff {
            // FF: ID code
            result = 1;
        }
        result
    }

    /// `ym2608::read_status_hi` in ymfm_opn.cpp (busy flag not tracked).
    fn read_status_hi(&mut self) -> u8 {
        // fetch regular status, masking out the ADPCM-B bits we recompute below
        let mut status = self.fm.status() & !STATUS_ADPCM_B_MASK;
        // fetch ADPCM-B status, and merge in the bits
        let adpcm_status = self.adpcm_b.status() as u32;
        if adpcm_status & adpcm::STATUS_EOS != 0 {
            status |= STATUS_ADPCM_B_EOS;
        }
        if adpcm_status & adpcm::STATUS_BRDY != 0 {
            status |= STATUS_ADPCM_B_BRDY;
        }
        if adpcm_status & adpcm::STATUS_PLAYING != 0 {
            status |= STATUS_ADPCM_B_PLAYING;
        }
        // turn off any bits that have been requested to be masked
        status &= !(self.flag_control & 0x1f);
        // update the status so that IRQs are propagated
        self.fm.set_reset_status(status, !status);
        status
    }

    /// `ym2608::read_data_hi` in ymfm_opn.cpp.
    fn read_data_hi(&mut self) -> u8 {
        let mut result = 0;
        if (self.address & 0xff) < 0x10 {
            // 00-0F: Read from ADPCM-B
            result = self.adpcm_b.read(self.address & 0x0f, &mut self.sample_memory);
        }
        result
    }

    /// `ym2608::update_prescale` in ymfm_opn.cpp. Only MAX fidelity is
    /// implemented (the default); `m_ssg.overridden()` is always false here,
    /// so the nop-resampler override never applies.
    fn update_prescale(&mut self, prescale: u8) {
        self.fm.set_clock_prescale(prescale);
        // m_ssg.prescale_changed() is a no-op (SSG is never overridden)
        // Fidelity MAX: prescale 6 -> 18:1, 3 -> 9:1, 2 -> 6:1
        match prescale {
            3 => {
                self.fm_samples_per_output = 9;
                self.resampler.configure(2, 1);
            }
            2 => {
                self.fm_samples_per_output = 6;
                self.resampler.configure(1, 1);
            }
            _ => {
                // case 6 and default
                self.fm_samples_per_output = 18;
                self.resampler.configure(4, 1);
            }
        }
    }

    /// `ym2608::clock_fm_and_adpcm` in ymfm_opn.cpp.
    ///
    /// Divergences: ymfm gates FM channels 3-5 on IRQ-enable bit 7
    /// (`fmmask`); here all six channels are always output — the YU-NO VGM
    /// rips never set that bit, which left the guitar channels (3-5) silent.
    /// The per-unit output gains (the page's mixer) have no ymfm counterpart.
    fn clock_fm_and_adpcm(&mut self) {
        // clock the system
        let env_counter = self.fm.clock(ALL_CHANNELS);
        // clock the ADPCM-A engine on every envelope cycle (channels 4 and 5
        // clock every 2 envelope clocks)
        if bitfield(env_counter, 0, 2) == 0 {
            let mask = if bitfield(env_counter, 2, 1) != 0 { 0x0f } else { 0x3f };
            self.adpcm_a.clock(mask, &mut self.sample_memory);
        }
        // clock the ADPCM-B engine every cycle
        self.adpcm_b.clock(&mut self.sample_memory);
        // update the FM content; OPNA is 13-bit with no intermediate clipping.
        // One output call per channel so each can carry its mixer gain.
        self.last_fm.clear();
        for ch in 0..fm::CHANNELS {
            let mut per_ch = FmOutput::default();
            self.fm.output(&mut per_ch, 1, 32767, 1 << ch);
            let gain = i32::from(self.fm_gains[ch]);
            self.last_fm.data[0] += per_ch.data[0] * gain / 100;
            self.last_fm.data[1] += per_ch.data[1] * gain / 100;
        }
        // mix in the ADPCM (each engine through its own gain) and clamp
        let mut per_ad = FmOutput::default();
        self.adpcm_a.output(&mut per_ad, 0x3f);
        let gain_a = i32::from(self.adpcm_a_gain);
        self.last_fm.data[0] += per_ad.data[0] * gain_a / 100;
        self.last_fm.data[1] += per_ad.data[1] * gain_a / 100;
        per_ad.clear();
        self.adpcm_b.output(&mut per_ad, 1);
        let gain_b = i32::from(self.adpcm_b_gain);
        self.last_fm.data[0] += per_ad.data[0] * gain_b / 100;
        self.last_fm.data[1] += per_ad.data[1] * gain_b / 100;
        self.last_fm.clamp16();
    }

    /// `ym2608::generate` in ymfm_opn.cpp, at the native rate. Fills
    /// `output` with `numsamples` stereo samples (interleaved i16: left,
    /// right, ...). FM is repeated the prescale number of times (0 is a
    /// special 1.5 case); SSG is resampled and mixed in.
    ///
    /// Divergence: ymfm writes FM to `output->data[0..1]` and SSG to
    /// `data[2]` of a 3-slot buffer; here the two are summed into one stereo
    /// pair (SSG is already 2/3-scaled by the resampler).
    fn generate_native(&mut self, output: &mut [i16], numsamples: u32) {
        // FM output is just repeated the prescale number of times; note that
        // 0 is a special 1.5 case. `base` is the SSG sample index before any
        // resampling this call (ymfm reads it before resample() advances it).
        let base = self.resampler.sampindex;
        for samp in 0..numsamples {
            let mut fm_l;
            let mut fm_r;
            if self.fm_samples_per_output != 0 {
                if (base + samp) % self.fm_samples_per_output == 0 {
                    self.clock_fm_and_adpcm();
                }
                fm_l = self.last_fm.data[0];
                fm_r = self.last_fm.data[1];
            } else {
                // 1.5 case
                let step = (base + samp) % 3;
                if step == 0 {
                    self.clock_fm_and_adpcm();
                }
                fm_l = self.last_fm.data[0];
                fm_r = self.last_fm.data[1];
                if step == 1 {
                    let prev_l = fm_l;
                    let prev_r = fm_r;
                    self.clock_fm_and_adpcm();
                    fm_l = (prev_l + self.last_fm.data[0]) / 2;
                    fm_r = (prev_r + self.last_fm.data[1]) / 2;
                }
            }
            // resample the SSG by one output sample and mix it in (through
            // the mixer's SSG gain). Divergence from ymfm: SSG mixes at 1/10
            // of ymfm's raw ratio. ymfm's MAME-derived amplitude table (max
            // 16382, x2/3 after the 3-channel mix) renders SSG ~10x louder
            // relative to FM than PC-98 game masters do: fitting the game's
            // own renders (vgm_compare stems vs the MUSIC.ARC WAVs) gives
            // SSG/FM = 0.20 for YUNO_36 "Search" (ymfm-native: 2.07) and 0.17
            // for YUNO160 "Travel" (ymfm-native: 2.48), and libopna
            // (98fmplayer) swaps in a "captured from YMF288" SSG volume table
            // capped at 1020 — 1/10.7 of ymfm's post-mix max (10921). The
            // /1000 (gain is percent) applies that 1/10 factor.
            let ssg = self.resampler.resample_one(&mut self.ssg);
            let ssg = ssg * i32::from(self.ssg_gain) / 1000;
            let li = (samp * 2) as usize;
            let ri = li + 1;
            output[li] = clamp16(fm_l + ssg);
            output[ri] = clamp16(fm_r + ssg);
        }
    }

    /// Fill `output` with `numsamples` stereo samples (interleaved i16: left,
    /// right, ...) at [`Opna::sample_rate`]. The chip engine runs at
    /// [`NATIVE_RATE`] (ymfm's maximum-fidelity OPN rate — the rate ymfm's
    /// host is expected to call `generate` at); the native stream is decimated
    /// to the output rate with linear interpolation at exact rational
    /// positions: output sample `m` (counted from the first `generate` call)
    /// sits between native samples `m * NATIVE_RATE / sample_rate` and its
    /// successor.
    ///
    /// The position is absolute, not per-call: `gen_out` / `gen_nat` carry the
    /// running output/native sample counts so every call advances the engine to
    /// the native position its output samples actually fall on. Advancing by
    /// only the per-call decimation span instead under-advanced the engine by
    /// `NATIVE_RATE/sample_rate - 2` native samples per call, which drifted
    /// pitch and tempo progressively on long chunked playback (the VGM player,
    /// the engine mixer, and the M86 tool all call this in chunks).
    ///
    /// [`Opna::set_sample_rate`] must be called before the first `generate` —
    /// changing the rate mid-stream would desynchronise the position trackers.
    pub fn generate(&mut self, output: &mut [i16], numsamples: u32) {
        let n = numsamples as usize;
        if n == 0 {
            return;
        }
        let rate = u64::from(self.sample_rate);
        let nat = u64::from(NATIVE_RATE);
        // Absolute native position of this call's last output sample, plus one
        // interpolation lookahead sample: the engine must be advanced to here.
        let out0 = self.gen_out;
        let nat0 = self.gen_nat;
        let last = ((out0 + n as u64 - 1) * nat) / rate;
        let target = last + 2;
        // Native samples to produce now. `target >= nat0` always holds while
        // the sample rate is stable (NATIVE_RATE/sample_rate >= 5 for the
        // supported rates), so this never underflows in practice.
        let gen = (target - nat0) as usize;
        debug_assert!(gen > 0, "generate() position trackers desynced");
        // Take the scratch buffer out so `generate_native` can borrow `self`
        // mutably; hand it back afterwards.
        let mut buf = std::mem::take(&mut self.native_buf);
        if buf.len() < gen * 2 {
            buf.resize(gen * 2, 0);
        }
        self.generate_native(&mut buf, gen as u32);
        for i in 0..n {
            let num = (out0 + i as u64) * nat;
            let idx = ((num / rate) - nat0) as usize * 2;
            let frac = (((num % rate) << 8) / rate) as i32;
            let l = i32::from(buf[idx]);
            let r = i32::from(buf[idx + 1]);
            let nl = i32::from(buf[idx + 2]);
            let nr = i32::from(buf[idx + 3]);
            output[2 * i] = clamp16(l + ((nl - l) * frac >> 8));
            output[2 * i + 1] = clamp16(r + ((nr - r) * frac >> 8));
        }
        self.gen_nat = target;
        self.gen_out = out0 + n as u64;
        self.native_buf = buf;
    }
}

/// Clamp a mixed sample to the i16 range.
fn clamp16(value: i32) -> i16 {
    clamp(value, -32768, 32767) as i16
}

impl Default for Opna {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitfield_and_clamp() {
        assert_eq!(bitfield(0xABCD, 4, 4), 0xC);
        assert_eq!(bitfield(0x100, 8, 1), 1);
        assert_eq!(clamp(10, 0, 5), 5);
        assert_eq!(clamp(-10, 0, 5), 0);
        assert_eq!(clamp(3, 0, 5), 3);
    }


    #[test]
    fn new_chip_is_silent() {
        let mut opna = Opna::new();
        let mut buf = [0i16; 64];
        opna.generate(&mut buf, 32);
        // nothing keyed on: FM and ADPCM should both be silent; SSG envelope
        // is at reset (state 0) so its contribution is 0 as well
        for s in buf.iter() {
            assert_eq!(*s, 0);
        }
    }

    #[test]
    fn reset_sets_percussion_regions() {
        let opna = Opna::new();
        // bass drum: start 0x0000, end 0x01bf
        assert_eq!(opna.adpcm_a.regs.ch_start(0), 0x0000);
        assert_eq!(opna.adpcm_a.regs.ch_end(0), 0x01bf);
        // rim shot: start 0x1f80, end 0x1fff
        assert_eq!(opna.adpcm_a.regs.ch_start(5), 0x1f80);
        assert_eq!(opna.adpcm_a.regs.ch_end(5), 0x1fff);
    }

    #[test]
    fn reset_irq_defaults() {
        let opna = Opna::new();
        assert_eq!(opna.irq_enable, 0x1f);
        assert_eq!(opna.flag_control, 0x1c);
    }

    #[test]
    fn advance_output_stamps_writes_and_stays_on_the_generate_curve() {
        let mut opna = Opna::new();
        opna.set_trace_writes(true);
        // 4410 output samples at 44 100 Hz: gen_nat must land exactly where
        // generate() would have left it — ((4410-1)*998400)/44100 + 2.
        opna.advance_output(4410, 44_100);
        assert_eq!(opna.position(), (4410, 99_819));
        // Writes stamped after the advance carry the advanced position, so a
        // passthrough capture sees them in musical order.
        opna.write(0, 0x28);
        opna.write(1, 0xf0);
        let log = opna.take_write_log();
        assert_eq!(log, vec![(99_819, 0x28, 0xf0)]);
        // A generate() call after the advance still advances the engine by
        // its own output span (the debug-asserted position invariant holds):
        // gen_nat moves to ((4410+128-1)*998400)/44100 + 2 = 102_717.
        let mut buf = vec![0i16; 128 * 2];
        opna.generate(&mut buf, 128);
        assert_eq!(opna.position().0, 4410 + 128);
        assert_eq!(opna.position().1, 102_717);
    }

    #[test]
    fn advance_output_zero_is_a_noop() {
        let mut opna = Opna::new();
        opna.advance_output(0, 44_100);
        assert_eq!(opna.position(), (0, 0));
    }

    #[test]
    fn prescale_select_writes() {
        let mut opna = Opna::new();
        // default prescale 6 -> 18 FM samples per output
        assert_eq!(opna.fm_samples_per_output, 18);
        // write address 0x2E (prescale 3, only when current is 6)
        opna.write(0, 0x2e);
        assert_eq!(opna.fm_samples_per_output, 9);
        assert_eq!(opna.fm.clock_prescale, 3);
        // write address 0x2F (prescale 2)
        opna.write(0, 0x2f);
        assert_eq!(opna.fm_samples_per_output, 6);
        assert_eq!(opna.fm.clock_prescale, 2);
        // write address 0x2D (prescale 6)
        opna.write(0, 0x2d);
        assert_eq!(opna.fm_samples_per_output, 18);
        assert_eq!(opna.fm.clock_prescale, 6);
    }

    #[test]
    fn fm_keyon_produces_sound() {
        // key on channel 0 (operator offsets 0, 3, 6, 9) with all four
        // operators at full volume and verify generate() produces output
        let mut opna = Opna::new();
        // channel 0 frequency: block 7, fnum 0x708 -> block_freq 0x3f08.
        // 0xa0-0xaf writes are latched: write the upper half (0xa4: block +
        // fnum bits 8-10) first, then the lower half (0xa0) applies it.
        opna.write(0, 0xa4); opna.write(1, 0x3f); // block 7, fnum high 7
        opna.write(0, 0xa0); opna.write(1, 0x08); // fnum low 0x08
        // total level 0 (full volume) and attack rate 0x1f (-> 62 ==
        // EG_ATTACK_FULL after *2 scaling: envelope opens immediately) for
        // all four operators of channel 0. The map values are operator
        // numbers; register offsets come from operator_offset (every third
        // register is skipped: 0, 6, 3, 9 -> 0, 8, 4, 12).
        for i in 0..4 {
            let off = fm::operator_offset(fm::OPNA_OPERATOR_MAP[0][i] as u32);
            opna.write(0, (0x40 + off) as u8); opna.write(1, 0x00); // total level
            opna.write(0, (0x50 + off) as u8); opna.write(1, 0x1f); // attack rate
        }
        // algorithm 0 (O1->O2->O3->O4), feedback 0: reg 0xb0+choffs
        opna.write(0, 0xb0); opna.write(1, 0x00);
        // enable output on both channels: reg 0xb4+choffs bits 6,7
        opna.write(0, 0xb4); opna.write(1, 0xc0);
        // key on channel 0, all operators
        opna.write(0, 0x28); opna.write(1, 0xf0);
        // generate and check for nonzero output (FM clocks every 18 native
        // samples at the default prescale 6 / fidelity MAX)
        let mut buf = [0i16; 256];
        opna.generate(&mut buf, 128);
        let any_nonzero = buf.iter().any(|&s| s != 0);
        assert!(any_nonzero, "FM key-on should produce audible output");
    }

    #[test]
    fn chunked_generate_matches_single_call() {
        // The decimation reads the native stream at absolute positions carried
        // by gen_out/gen_nat, so rendering one chip state in small chunks must
        // be bit-identical to one big call. The old per-call-relative scheme
        // under-advanced the engine by NATIVE_RATE/sample_rate - 2 native
        // samples every call, so chunked playback drifted progressively (the
        // VGM player / engine mixer / M86 tool all generate in chunks).
        fn setup(opna: &mut Opna) {
            opna.set_sample_rate(44_100);
            // channel 0: block 7, fnum 0x708 (latched high half first)
            opna.write(0, 0xa4); opna.write(1, 0x3f);
            opna.write(0, 0xa0); opna.write(1, 0x08);
            for i in 0..4 {
                let off = fm::operator_offset(fm::OPNA_OPERATOR_MAP[0][i] as u32);
                opna.write(0, (0x40 + off) as u8); opna.write(1, 0x00); // total level
                opna.write(0, (0x50 + off) as u8); opna.write(1, 0x1f); // attack rate
            }
            opna.write(0, 0xb0); opna.write(1, 0x00); // algorithm 0, feedback 0
            opna.write(0, 0xb4); opna.write(1, 0xc0); // enable both outputs
            opna.write(0, 0x28); opna.write(1, 0xf0); // key on channel 0
        }
        let n = 20_000usize;
        let mut big = Opna::new();
        setup(&mut big);
        let mut out_big = vec![0i16; n * 2];
        big.generate(&mut out_big, n as u32);
        assert!(out_big.iter().any(|&s| s != 0), "setup must produce sound");

        let mut chunked = Opna::new();
        setup(&mut chunked);
        let mut out_chunked = vec![0i16; n * 2];
        let mut pos = 0;
        while pos < n {
            // 997 does not divide n, so the final partial chunk is exercised
            // too; the prime stride keeps every call boundary off the 18-sample
            // FM clock grid.
            let c = 997.min(n - pos);
            chunked.generate(&mut out_chunked[pos * 2..(pos + c) * 2], c as u32);
            pos += c;
        }
        assert_eq!(
            out_big, out_chunked,
            "chunked generate must be bit-identical to a single call"
        );
    }

    #[test]
    fn fm_channels_3_to_5_output_without_irq_bit7() {
        // Regression guard: ymfm masks FM ch3-5 unless IRQ-enable bit 7 is
        // set, and the YU-NO VGM rips never set it — the guitar channels
        // came out silent. The port now always outputs all six channels.
        // Key on ch3 (bank bit 2 set, channel bits 0b00 -> 0 + 3) and
        // verify generate() produces sound.
        let mut opna = Opna::new();
        // ch3's registers live in the 0x100+ address space
        // (channel_offset(3) == 0x100): port 2 sets the upper address
        // (ORed with 0x100), port 3 writes the upper data.
        opna.write(2, 0xa4);
        opna.write(3, 0x3f); // block 7, fnum high bits
        opna.write(2, 0xa0);
        opna.write(3, 0x08); // fnum low bits
        for i in 0..4 {
            let off = fm::operator_offset(fm::OPNA_OPERATOR_MAP[3][i] as u32);
            opna.write(2, ((0x40 + off) & 0xff) as u8);
            opna.write(3, 0x00); // total level
            opna.write(2, ((0x50 + off) & 0xff) as u8);
            opna.write(3, 0x1f); // attack rate
        }
        opna.write(2, 0xb0);
        opna.write(3, 0x00); // algorithm 0, feedback 0
        opna.write(2, 0xb4);
        opna.write(3, 0xc0); // left+right output
        opna.write(0, 0x28);
        opna.write(1, 0xf4); // key on channel 3, all operators
        // IRQ-enable bit 7 stays clear (the games never set it).
        assert_eq!(opna.irq_enable & 0x80, 0);
        let mut buf = [0i16; 256];
        opna.generate(&mut buf, 128);
        assert!(
            buf.iter().any(|&s| s != 0),
            "FM ch3 should output even with IRQ-enable bit 7 clear"
        );
    }

    #[test]
    fn fm_gain_scales_output() {
        // The mixer gains: 0 silences a channel, 50 halves its peak, and
        // values above 100 clamp to 100. Each measurement runs on a fresh
        // chip: FM output is only refreshed every 18 native samples, so a
        // value carried over from a previous window would leak into the
        // next one's first samples. Same key-on patch as
        // `fm_keyon_produces_sound` (channel 0).
        fn chip_with_keyon() -> Opna {
            let mut opna = Opna::new();
            opna.write(0, 0xa4);
            opna.write(1, 0x3f); // block 7, fnum high bits
            opna.write(0, 0xa0);
            opna.write(1, 0x08); // fnum low bits
            for i in 0..4 {
                let off = fm::operator_offset(fm::OPNA_OPERATOR_MAP[0][i] as u32);
                opna.write(0, (0x40 + off) as u8);
                opna.write(1, 0x00); // total level
                opna.write(0, (0x50 + off) as u8);
                opna.write(1, 0x1f); // attack rate
            }
            opna.write(0, 0xb0);
            opna.write(1, 0x00); // algorithm 0, feedback 0
            opna.write(0, 0xb4);
            opna.write(1, 0xc0); // left+right output
            opna.write(0, 0x28);
            opna.write(1, 0xf0); // key on channel 0
            opna
        }
        let mut full = [0i16; 256];
        chip_with_keyon().generate(&mut full, 128);
        let full_max = i32::from(full.iter().map(|s| s.abs()).max().unwrap());
        assert!(full_max > 0, "baseline must sound");
        // The window (~8.8 periods at ~3 kHz) contains the peak, so the
        // halved peak lands within a rounding step of half the baseline.
        let mut half = [0i16; 256];
        let mut opna = chip_with_keyon();
        opna.set_fm_gain(0, 50);
        opna.generate(&mut half, 128);
        let half_max = i32::from(half.iter().map(|s| s.abs()).max().unwrap());
        assert!((full_max - 2..=full_max + 2).contains(&(half_max * 2)));
        // Gain 0: silent.
        let mut muted = [0i16; 256];
        let mut opna = chip_with_keyon();
        opna.set_fm_gain(0, 0);
        opna.generate(&mut muted, 128);
        assert!(muted.iter().all(|&s| s == 0), "gain 0 must silence the channel");
        // Out-of-range gains clamp to 100 (unity), not overflow.
        opna.set_fm_gain(0, 255);
        assert_eq!(opna.fm_gains[0], 100);
    }

    #[test]
    fn fm_keyon_frequency_is_native() {
        // The key-on patch from `fm_keyon_produces_sound` (block 7, fnum
        // 0x708) must sound at the frequency the FM engine implies: phase
        // step 57600 at the 55466 Hz engine clock (7987200 / (24 * 6))
        // gives 57600 * 55466 / 2^20 ~= 3047 Hz — a G7-ish tone, the right
        // ballpark for block 7. Regression guard for the native-rate
        // resampling: before the fix, generate() ran the engine at the call
        // rate and this tone came out ~135 Hz (22.6x too slow at 44100).
        let mut opna = Opna::new();
        opna.write(0, 0xa4);
        opna.write(1, 0x3f); // block 7, fnum high bits
        opna.write(0, 0xa0);
        opna.write(1, 0x08); // fnum low bits
        for i in 0..4 {
            let off = fm::operator_offset(fm::OPNA_OPERATOR_MAP[0][i] as u32);
            opna.write(0, (0x40 + off) as u8);
            opna.write(1, 0x00); // total level
            opna.write(0, (0x50 + off) as u8);
            opna.write(1, 0x1f); // attack rate
        }
        opna.write(0, 0xb0);
        opna.write(1, 0x00); // algorithm 0, feedback 0
        opna.write(0, 0xb4);
        opna.write(1, 0xc0); // left+right output
        opna.write(0, 0x28);
        opna.write(1, 0xf0); // key on channel 0
        // One second at the default 44100 Hz output rate.
        let mut buf = vec![0i16; 44100 * 2];
        opna.generate(&mut buf, 44100);
        // Dominant frequency via Goertzel over an 8192-sample left-channel
        // window starting 0.19 s in (the attack is over by then), sweeping
        // 100..4000 Hz in 5 Hz steps.
        let seg: Vec<i16> = buf[2 * 8192..2 * 8192 + 2 * 8192]
            .iter()
            .step_by(2)
            .copied()
            .collect();
        let mut best_hz = 0u32;
        let mut best_mag = 0.0f64;
        for hz in (100..4000).step_by(5) {
            let coeff = 2.0 * (2.0 * std::f64::consts::PI * hz as f64 / 44100.0).cos();
            let (mut s1, mut s2) = (0.0f64, 0.0f64);
            for &x in &seg {
                let s0 = x as f64 + coeff * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let mag = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt();
            if mag > best_mag {
                best_mag = mag;
                best_hz = hz;
            }
        }
        assert!(
            (2800..=3300).contains(&best_hz),
            "dominant frequency is {best_hz} Hz, expected ~3047 Hz (block 7)"
        );
    }

    #[test]
    fn write_routing_lower_upper() {
        // verify the offset&3 routing reaches the right subsystems
        let mut opna = Opna::new();
        // SSG write: address 0x00 (port 0), data (port 1)
        opna.write(0, 0x08); // address = 0x08 (SSG envelope period low)
        opna.write(1, 0x34);
        assert_eq!(opna.ssg.regs[0x08], 0x34);
        // FM write: address 0x28 is key-on, but use a plain FM reg e.g. 0x30
        opna.write(0, 0x30);
        opna.write(1, 0x11);
        assert_eq!(opna.fm.regs.regdata[0x30], 0x11);
        // upper address + data: 0x100 region -> ADPCM-B
        opna.write(2, 0x02); // upper address = 0x102
        opna.write(3, 0x7f); // ADPCM-B reg 0x02 (start low)
        assert_eq!(opna.adpcm_b.regs.regdata[0x02], 0x7f);
    }

    #[test]
    fn ssg_write_via_chip() {
        let mut opna = Opna::new();
        // SSG register 0x00 (channel 0 tone period low)
        opna.write(0, 0x00);
        opna.write(1, 0xab);
        assert_eq!(opna.ssg.regs[0x00], 0xab);
    }

    #[test]
    fn ssg_mixes_at_one_tenth_of_ymfm_ratio() {
        // The PC-98 game masters (and libopna's YMF288-captured volume table,
        // max 1020 vs ymfm's 16382) put SSG ~10x quieter relative to FM than
        // ymfm's raw table: generate() scales SSG by 1/10 on top of ssg_gain.
        // One channel at max amplitude: index 31 -> 16382, x2/3 in the
        // 3-channel mix = 10921, so the output must sit at ~1092, not 10921.
        let mut opna = Opna::new();
        opna.write(0, 0x07);
        opna.write(1, 0x09); // ch0 tone+noise enable -> stable full-scale output
        opna.write(0, 0x08);
        opna.write(1, 0x0f); // ch0 amplitude 15, envelope off
        let mut buf = [0i16; 4096];
        opna.generate(&mut buf, 2048);
        let peak = buf.iter().map(|&s| s.abs()).max().unwrap_or(0);
        assert!(
            (900..1300).contains(&peak),
            "SSG peak {peak} outside the 1/10-mix band (expected ~1092)"
        );
    }

    #[test]
    fn generate_fills_interleaved_stereo() {
        // just verify generate writes both channels without panicking and
        // respects the buffer length
        let mut opna = Opna::new();
        let mut buf = [0i16; 10];
        opna.generate(&mut buf, 5); // 5 stereo samples = 10 i16
        // no assertion on values (silent), just no panic
    }

    #[test]
    fn resampler_modes_configure() {
        let mut r = SsgResampler::new();
        r.configure(4, 1);
        assert_eq!(r.mode, SsgResampleMode::N1(4));
        r.configure(1, 3);
        assert_eq!(r.mode, SsgResampleMode::OneN(3));
        r.configure(2, 3);
        assert_eq!(r.mode, SsgResampleMode::R23);
        r.configure(0, 0);
        assert_eq!(r.mode, SsgResampleMode::Nop);
    }

    #[test]
    fn adpcm_sample_memory_accessor() {
        let mut opna = Opna::new();
        opna.sample_memory_mut()[0x0000] = 0x42;
        assert_eq!(opna.sample_memory[0x0000], 0x42);
    }
}