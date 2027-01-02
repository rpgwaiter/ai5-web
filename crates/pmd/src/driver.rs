//! Faithful port of the PLAY6/FMP sound driver that interprets YU-NO's M86
//! modules.
//!
//! The behavioural reference is 98fmplayer's `fmdriver_fmp.c` (consulted like
//! a datasheet; no code copied — every routine below is re-expressed in Rust
//! from the C's control flow). The driver is a set of per-part byte-stream
//! interpreters clocked by OPNA Timer B:
//!
//! - notes are `0x00..=0x60` (`0x61` = rest): low form `< 0x80` carries an
//!   explicit length byte, high form `0x80..=0xe1` uses the part's default
//!   length;
//! - `0x62..=0x7f` are per-part commands (tempo, volume, tone/patch, loops,
//!   LFOs, pitch bend, sync, wait, ...); `0xe2/0xe3` adjust per-operator
//!   relative volume (FM parts only, any other `0xe4..=0xff` ends the part);
//! - the rhythm part has its own dialect (ADPCM-A drum key-on masks);
//! - parts loop via the per-part loop pointer (command `0x74`, also injected
//!   at end-of-stream) and via self-modifying repeat constructs
//!   (commands `0x64/0x65`).
//!
//! Divergences from the C reference (all recorded in docs/m86-format.md):
//! - PDZF/PPZ8 (PC-88 waveform) support is omitted: every PDZF code path in
//!   the reference is gated on its PPZ8 backend, which does not exist here,
//!   so no chip write differs.
//! - The ADPCM melody part and the FM_EX parts never exist in the PLAY6
//!   dialect (the reference hardcodes their pointers to 0xffff); their init
//!   writes are still performed, but they are not interpreted.
//! - Out-of-bounds stream reads return 0 instead of reading adjacent memory
//!   (the reference trusts its data; a malformed module must not panic).
//! - Track-status/visualizer bookkeeping (display-only counters) is omitted.

use opna::Opna;

use crate::header::Header;

// OPNA register groups the driver addresses (fmdriver_fmp.c constants).
const OPNA_DTMUL: u16 = 0x30;
const OPNA_TL: u16 = 0x40;
const OPNA_SLRR: u16 = 0x80;
const OPNA_FNUM1: u16 = 0xa0;
const OPNA_BLKFNUM2: u16 = 0xa4;
const OPNA_FBALG: u16 = 0xb0;
const OPNA_LRAMSPMS: u16 = 0xb4;

/// FM frequency table: fnum at block 0 per note-within-octave (fmp_fm_freq).
const FM_FREQTAB: [u16; 12] = [
    0x026a, 0x028f, 0x02b6, 0x02df, 0x030b, 0x0339, 0x036a, 0x039e, 0x03d5,
    0x0410, 0x044e, 0x048f,
];

/// SSG tone table: 16-bit period base per note-within-octave
/// (fmp_part_ssg_freq); the octave shift divides it by 2^octave.
const SSG_FREQTAB: [u16; 12] = [
    0x0ee8, 0x0e12, 0x0d48, 0x0c89, 0x0bd5, 0x0b2b, 0x0a8a, 0x09f3, 0x0964,
    0x08dd, 0x085e, 0x07e6,
];

/// PPZ8 (PC-88) frequency table (fmp_ppz_freq); only used when the SSG mixer
/// puts a part in PPZ mode.
#[allow(dead_code)]
const PPZ_FREQTAB: [u16; 12] = [
    0x8000, 0x87a6, 0x8fb3, 0x9838, 0xa146, 0xaade, 0xb4ff, 0xbfcc, 0xcb34,
    0xd747, 0xe418, 0xf1a5,
];

/// cmd 0x69 (FM volume index) table (fmp_cmd69_vol_fm).
const VOLTBL: [u8; 16] = [
    64, 59, 56, 52, 48, 42, 40, 37, 34, 32, 29, 26, 24, 21, 18, 16,
];

/// Per-slot volume mask by algorithm (fmp_cmd71_tone_fm `alg_vol_tbl`).
const ALG_VOL_TBL: [u8; 8] = [0x8, 0x8, 0x8, 0x8, 0xc, 0xe, 0xe, 0xf];

/// FM3-family per-operator fnum write addresses / index map
/// (fmp_part_fm, timer_ch3 bit 6 set).
const CH3_FNUM_ADDR: [u16; 4] = [0xad, 0xac, 0xae, 0xa6];
const CH3_INDEX: [usize; 4] = [0, 2, 1, 3];

/// Write one OPNA register (address port then data port; upper bank for
/// addresses >= 0x100). Mirrors the work->opna_writereg backend of the
/// reference player on the 4-port YM2608 interface.
fn wr(chip: &mut Opna, addr: u16, data: u8) {
    if addr < 0x100 {
        chip.write(0, addr as u8);
        chip.write(1, data);
    } else {
        chip.write(2, (addr & 0xff) as u8);
        chip.write(3, data);
    }
}

/// FM part register write with the part's channel banking applied
/// (`fmp_part_fm_reg_write`).
fn fm_reg_write(chip: &mut Opna, part: &Part, addr: u16, data: u8) {
    let mut out = (part.keyon_out & 0x03) as u16;
    if part.keyon_out & 0x04 != 0 {
        out += 0x100;
    }
    wr(chip, out.wrapping_add(addr), data);
}

/// LFO flag word (fmp_part.lfo_f).
#[derive(Default, Clone, Copy)]
pub struct LfoF {
    /// Never set by the reference driver (kept for parity).
    pub mask: bool,
    pub lfo: bool,
    pub e: bool,
    pub w: bool,
    pub a: bool,
    pub r: bool,
    pub q: bool,
    pub p: bool,
}

/// One P/Q/R LFO (struct fmp_lfo).
#[derive(Default, Clone, Copy)]
pub struct FmpLfo {
    pub delay: u8,
    pub speed: u8,
    pub delay_cnt: u8,
    pub speed_cnt: u8,
    pub depth: u8,
    pub depth_cnt: u8,
    pub rate: u16,
    pub rate2: u16,
    pub waveform: u8,
}

/// Pitch-bend state (fmp_part.pit).
#[derive(Default, Clone, Copy)]
pub struct Pit {
    target_note: u8,
    target_freq: u16,
    delay: u8,
    speed: u8,
    speed_cnt: u8,
    rate: u8,
}

/// Per-part note status flags (fmp_part.status, audio-relevant subset).
#[derive(Default, Clone, Copy)]
pub struct Status {
    pub tie: bool,
    pub slur: bool,
    pub tie_cont: bool,
    pub rest: bool,
    pub keyon: bool,
    pub pitchbend: bool,
    pub lfo_sync: bool,
    pub off: bool,
}

/// FM-part state (fmp_part.u.fm + wlfo/hlfo/alfo).
#[derive(Default, Clone, Copy)]
pub struct FmState {
    tone_tl: [u8; 4],
    slot_rel_vol: [u8; 4],
    slot_mask: u8,
    slot_vol_mask: u8,
    pan_ams_pms: u8,
    wlfo_delay: u8,
    wlfo_delay_cnt: u8,
    wlfo_speed: u8,
    wlfo_speed_cnt: u8,
    wlfo_rate: u8,
    wlfo_rate_orig: u8,
    wlfo_rate_curr: u8,
    wlfo_depth: u8,
    wlfo_depth_cnt: u8,
    wlfo_sync: u8,
    alfo_delay: u8,
    alfo_delay_cnt: u8,
    alfo_speed: u8,
    alfo_speed_cnt: u8,
    alfo_rate: u8,
    alfo_rate_orig: u8,
    alfo_depth: u8,
    alfo_depth_cnt: u8,
    hlfo_delay: u8,
    hlfo_delay_cnt: u8,
    hlfo_freq: u8,
    hlfo_apms: u8,
}

/// SSG-part state (fmp_part.u.ssg). Envelope arrays are indexed
/// startvol, attack, decay, sustain_lv, sustain_rate, release.
#[derive(Default, Clone, Copy)]
pub struct SsgState {
    envbak: [u8; 6],
    env: [u8; 6],
    env_decay: bool,
    env_sustain: bool,
    env_release: bool,
    env_attack: bool,
    env_portamento: bool,
    env_noise: bool,
    env_ppz: bool,
    octave: u8,
    /// Volume scaled to the 0-255 envelope space: ((cv-1) << 8) / cv.
    vol: u8,
    /// Last volume written to the chip (for change detection).
    curr_vol: u8,
}

/// One interpreted part (struct fmp_part, audio-relevant fields).
#[derive(Clone, Copy)]
pub struct Part {
    /// true = SSG part, false = FM part.
    pub ssg: bool,
    /// FM3-family part (shares chip channel 2, slot-masked).
    pub fm_3: bool,
    /// Channel select word written to the key-on register (opna_keyon_out).
    pub keyon_out: u8,
    /// Part bit in the playing/loop bookkeeping.
    pub part_bit: u16,
    /// Stream position; 0xffff = end of stream.
    pub current_ptr: u16,
    pub loop_ptr: u16,
    pub sync: u8,
    pub tonelen_cnt: u8,
    pub tonelen: u8,
    pub gate_cmp: u8,
    pub gate_cnt: u8,
    pub keyon_delay: u8,
    pub keyon_delay_cnt: u8,
    pub default_len: u8,
    pub current_vol: u8,
    pub actual_vol: u8,
    pub tone: u8,
    pub detune: u16,
    pub note_diff: u8,
    pub prev_note: u8,
    pub prev_freq: u16,
    pub actual_freq: u16,
    pub status: Status,
    pub pit: Pit,
    pub lfo_f: LfoF,
    pub lfo: [FmpLfo; 3],
    pub fm: FmState,
    pub ssg_state: SsgState,
    /// SE-effect channel override (never set; kept for parity).
    pub eff_chan: u8,
}

impl Part {
    fn new(ssg: bool, keyon_out: u8, part_bit: u16) -> Part {
        Part {
            ssg,
            fm_3: false,
            keyon_out,
            part_bit,
            current_ptr: 0,
            loop_ptr: 0xffff,
            sync: 0,
            tonelen_cnt: 0,
            tonelen: 0,
            gate_cmp: 1,
            gate_cnt: 8,
            keyon_delay: 0,
            keyon_delay_cnt: 0,
            default_len: 0,
            current_vol: 0,
            actual_vol: 0,
            tone: 0,
            detune: 0,
            note_diff: 0,
            prev_note: 0,
            prev_freq: 0,
            actual_freq: 0,
            status: Status::default(),
            pit: Pit::default(),
            lfo_f: LfoF::default(),
            lfo: [FmpLfo::default(); 3],
            fm: FmState::default(),
            ssg_state: SsgState::default(),
            eff_chan: 0,
        }
    }
}

/// Rhythm part state (struct fmp_rhythm).
#[derive(Clone, Copy)]
struct Rhythm {
    part: Part,
    /// 0 = running, 1 = finished.
    status: u8,
    sync: u8,
    len_cnt: u8,
    default_len: u8,
    mask: u8,
    tl_volume: u8,
    volumes: [u8; 6],
    pans: [u8; 6],
}

/// The whole driver: module data, shared state, parts, rhythm.
pub struct Driver {
    data: Vec<u8>,
    datalen: usize,
    hdr: Header,
    /// PLAY6 sets data_version 7; the FM volume path adds tone TL for >= 6.
    data_version: u8,
    flags_q: bool,
    flags_octave_fix: bool,
    ssg_mix: u8,
    ssg_noise_freq: u8,
    /// OPNA FM output is ~6 dB lower than OPN: the driver trims 8 off TL.
    fm_vol: i8,
    timerb: u8,
    #[allow(dead_code)]
    timerb_bak: u8,
    timer_ch3: u8,
    ch3_se_freqdiff: [i8; 4],
    fm3_slot_keyon: u8,
    fm3_alg: u8,
    adpcm_c1: u8,
    part_playing_bit: u16,
    part_loop_bit: u16,
    loop_dec: u8,
    loop_cnt: u8,
    stopped: bool,
    looped: bool,
    rand71: u8,
    /// FM1-6 (indices 0-5), SSG1-3 (indices 6-8).
    parts: Vec<Part>,
    rhythm: Rhythm,
    total_clocks: u32,
    clock_divider: u8,
    /// Fractional Timer B tick accumulator (FM-sample units) for render().
    fm_acc: f64,
    /// Init chip writes not yet applied (lazy attach in render()).
    init_pending: bool,
    /// Diagnostic counters (harness reporting only).
    /// Note events per part (FM1-6 = 0-5, SSG1-3 = 6-8), rests excluded.
    pub notes: [u32; 9],
    /// Rhythm drum key-ons.
    pub drum_keys: u32,
    /// FM samples elapsed since attach (calibration clock).
    pub fm_time: f64,
    /// Key-on trace for A/B against hardware rips: (fm_time, chip channel,
    /// combined fnum+block value). FM parts only.
    pub keyon_trace: Vec<(f64, u8, u16)>,
    /// Debug: record every stream byte read per part: (fm_time, part, pc,
    /// byte). Gated by [`Driver::trace_stream`].
    pub stream_trace: Vec<(f64, u8, u16, u8)>,
    pub trace_stream: bool,
    /// Debug event trace: (fm_time, part, kind, a, b). Kinds: 2 = note event
    /// (a = note, b = length), 3 = rest (b = length), 4 = 0x74 loop jump
    /// (a/b = loop pointer lo/hi), 5 = part stopped, 6 = tie decision (a =
    /// flags: bit0 tied, bit1 pitch changed, bit2 slur; b = note), 7 = tone
    /// of the preceding kind-6 record (a = tone). Gated by
    /// [`Driver::trace_events`].
    pub event_trace: Vec<(f64, u8, u8, u8, u8)>,
    pub trace_events: bool,
    /// Frequency-write trace: (fm_time, part, combined fnum+block). Every FM
    /// fnum register write (mid-voice LFO/pitch updates included). Gated by
    /// [`Driver::trace_freq`].
    pub freq_trace: Vec<(f64, u8, u16)>,
    pub trace_freq: bool,
    /// SSG amplitude-write trace: (fm_time, SSG channel, outvol byte). Every
    /// write to the chip's 0x08+ch SSG amplitude register. Gated by
    /// [`Driver::trace_ssg`].
    pub ssg_trace: Vec<(f64, u8, u8)>,
    pub trace_ssg: bool,
}

impl Driver {
    /// Load and initialize a module's state (fmp_load + fmp_init_parts).
    /// Chip writes are deferred to the first [`Driver::render`] (or an
    /// explicit [`Driver::attach`]).
    pub fn load(module: &[u8]) -> Result<Driver, String> {
        let hdr = Header::parse(module)?;
        let data = module.to_vec();
        let datalen = data.len();

        // Part table: FM1-6 = 0-5, SSG1-3 = 6-8. Key-on words and part bits
        // from fmp_struct_init.
        let mut parts = Vec::with_capacity(9);
        const FM_KEYON: [u8; 6] = [0x00, 0x01, 0x02, 0x04, 0x05, 0x06];
        const FM_BIT: [u16; 6] = [0x0001, 0x0002, 0x0004, 0x0008, 0x0010, 0x0020];
        const SSG_KEYON: [u8; 3] = [0, 1, 2];
        const SSG_BIT: [u16; 3] = [0x0040, 0x0080, 0x0100];
        for i in 0..6 {
            parts.push(Part::new(false, FM_KEYON[i], FM_BIT[i]));
        }
        for i in 0..3 {
            parts.push(Part::new(true, SSG_KEYON[i], SSG_BIT[i]));
        }
        parts[2].fm_3 = true; // FM3 is the FM3-family part

        let deflen = hdr.bar >> 2;
        for p in parts.iter_mut() {
            p.default_len = deflen;
            p.gate_cmp = 1;
            p.gate_cnt = 8;
            if p.ssg {
                p.current_vol = 0x0e;
                // fmp_init_parts: env/envbak = startvol/attack/decay/sustain_lv
                // = 0xff, release = 0x0a; sustain_rate stays 0.
                p.ssg_state.envbak = [0xff, 0xff, 0xff, 0xff, 0x00, 0x0a];
                p.ssg_state.env = p.ssg_state.envbak;
            } else {
                p.current_vol = 0x1a;
                p.actual_vol = 0x1a;
            }
        }
        // Part/loop pointers from the header.
        for i in 0..6 {
            parts[i].current_ptr = hdr.partptr[i] as u16;
            parts[i].loop_ptr = hdr.loopptr[i] as u16;
        }
        for i in 0..3 {
            parts[6 + i].current_ptr = hdr.partptr[6 + i] as u16;
            parts[6 + i].loop_ptr = hdr.loopptr[6 + i] as u16;
        }

        let mut d = Driver {
            data,
            datalen,
            hdr,
            data_version: 0x07,
            flags_q: false,
            flags_octave_fix: false,
            ssg_mix: 0x38,
            ssg_noise_freq: 0,
            fm_vol: -8,
            timerb: 0xca,
            timerb_bak: 0xca,
            timer_ch3: 0,
            ch3_se_freqdiff: [0; 4],
            fm3_slot_keyon: 0,
            fm3_alg: 0,
            adpcm_c1: 0x02,
            // Part bits: FM1-6 = 0-5, SSG1-3 = 6-8, RHYTHM = 9 (0x3ff). The
            // C reference also has ADPCM-melody / FM_EX parts, but this
            // dialect hardcodes their pointers to 0xffff (docs/m86-format.md),
            // so their bits must not be in the mask — an orphaned bit never
            // clears and `stopped` (part_playing_bit == 0) would never fire for
            // a finite module. Nonexistent parts here auto-end on the first
            // tick (cmdload injects 0x74 at end-of-stream) and clear their bit.
            part_playing_bit: 0x03ff,
            part_loop_bit: 0x03ff,
            loop_dec: 0,
            loop_cnt: 0,
            stopped: false,
            looped: false,
            rand71: 0,
            parts,
            rhythm: Rhythm {
                part: Part::new(false, 0, 0x0200),
                status: 0,
                sync: 0,
                len_cnt: 1,
                default_len: deflen,
                mask: 0x3f,
                tl_volume: 0x3c,
                volumes: [0x1c; 6],
                pans: [0xc0; 6],
            },
            total_clocks: 0,
            clock_divider: 10,
            fm_acc: 0.0,
            init_pending: true,
            notes: [0; 9],
            drum_keys: 0,
            fm_time: 0.0,
            keyon_trace: Vec::new(),
            stream_trace: Vec::new(),
            trace_stream: false,
            event_trace: Vec::new(),
            trace_events: false,
            freq_trace: Vec::new(),
            trace_freq: false,
            ssg_trace: Vec::new(),
            trace_ssg: false,
        };
        d.flags_q = d.hdr.flags & 0x01 != 0;
        d.flags_octave_fix = d.hdr.flags & 0x04 != 0;
        d.rhythm.part.current_ptr = d.hdr.partptr[9] as u16;
        d.rhythm.part.loop_ptr = d.hdr.loopptr[9] as u16;
        d.rhythm.part.default_len = deflen;
        Ok(d)
    }

    /// Apply the driver's init-time chip writes (fmp_struct_init +
    /// fmp_init_parts + fmp_set_tempo), in reference order.
    pub fn attach(&mut self, chip: &mut Opna) {
        if !self.init_pending {
            return;
        }
        self.init_pending = false;
        // fmp_struct_init
        wr(chip, 0x07, self.ssg_mix);
        wr(chip, 0x29, 0x83); // "enable OPNA 4-6" (IRQ mask)
        wr(chip, 0x10, 0xbf); // stop rhythm
        wr(chip, 0x100, 0x21); // reset ADPCM-B
        wr(chip, 0x101, self.adpcm_c1);
        wr(chip, 0x27, 0x30);
        // fmp_init_parts: rhythm total level + per-drum pan/volume
        wr(chip, 0x11, self.rhythm.tl_volume);
        for i in 0..6 {
            wr(chip, 0x18 + i as u16, self.rhythm.pans[i] | self.rhythm.volumes[i]);
        }
        // ADPCM melody part init (dead in PLAY6, writes kept for parity)
        wr(chip, 0x10b, 0x80);
        wr(chip, 0x101, 0xc0 | self.adpcm_c1);
        // fmp_set_tempo
        self.set_tempo(chip);
    }

    /// The module's header (title, section pointers) for diagnostics.
    pub fn header(&self) -> &Header {
        &self.hdr
    }

    /// Force the next [`Driver::render`] to re-apply the init-time chip
    /// writes (the inverse of `attach`'s one-shot latch). Hardware
    /// passthrough uses it when capture starts mid-track, so the device
    /// receives the patch/tempo register state even though it missed the
    /// writes at module load. The writes are idempotent driver state, so
    /// re-applying them mid-song is safe (rhythm blips off for a tick or
    /// two at most).
    pub fn detach(&mut self) {
        self.init_pending = true;
    }

    /// True while the song has not finished (all parts looped/running).
    pub fn playing(&self) -> bool {
        !self.stopped
    }

    /// True once the whole song ended (no part left with a loop).
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Number of module loops completed (cmd 0x74 loop bookkeeping).
    pub fn loop_count(&self) -> u8 {
        self.loop_cnt
    }

    /// Current Timer B tempo byte (drives the tick rate).
    pub fn tempo(&self) -> u8 {
        self.timerb
    }

    /// Timer B period in FM-sample units (`fm_engine_base::update_timer`).
    fn timerb_period(&self) -> f64 {
        16.0 * (256 - self.timerb as u16) as f64
    }

    /// FM-engine clocks per output sample at `sample_rate` (the driver's
    /// clock unit; the FM engine runs at NATIVE_RATE / 18).
    fn fm_per_frame(&self, sample_rate: u32) -> f64 {
        const FM_SAMPLES_PER_OUTPUT: f64 = 18.0;
        opna::NATIVE_RATE as f64 / FM_SAMPLES_PER_OUTPUT / sample_rate as f64
    }

    /// Output samples until the next Timer B tick fires — lets the host
    /// interleave driver ticks and chip rendering sample-accurately instead of
    /// firing every tick of a big block at the block boundary (which quantized
    /// note onsets to ~93 ms and put notes on the wrong beat). At least 1.
    pub fn samples_until_next_tick(&self, sample_rate: u32) -> u32 {
        let remaining = self.timerb_period() - self.fm_acc;
        if remaining <= 0.0 {
            return 1;
        }
        let s = (remaining / self.fm_per_frame(sample_rate)).ceil() as u32;
        s.max(1)
    }

    /// Render `frames` stereo frames of audio: advance the interpreter by the
    /// Timer B ticks that elapse over that many native-rate samples, applying
    /// chip writes as they occur. The caller then renders the same number of
    /// frames from the chip.
    pub fn render(&mut self, chip: &mut Opna, frames: u32, sample_rate: u32) {
        self.attach(chip);
        if self.stopped {
            return;
        }
        // The Timer B period counts FM-engine clocks, and the FM engine runs
        // at NATIVE_RATE / fm_samples_per_output (18 at the PC-98 default
        // prescale 6; the driver never changes the prescale). Advance the
        // accumulator in FM clocks, not native samples.
        self.fm_acc += frames as f64 * self.fm_per_frame(sample_rate);
        // Fire whole ticks. Guard against pathological accumulation (tiny
        // tempo byte + huge block) by dropping the remainder.
        let mut guard: u64 = 0;
        loop {
            let period = self.timerb_period();
            if self.fm_acc < period || guard > 1_000_000 {
                break;
            }
            self.fm_acc -= period;
            self.timerb_tick(chip);
            guard += 1;
        }
        if guard > 1_000_000 {
            self.fm_acc = 0.0;
        }
    }

    // ---- stream access ----------------------------------------------------

    /// Read one stream byte; at end of stream, park the pointer and inject
    /// the part's end command (0x74 normal / 0x93 rhythm).
    /// (`fmp_part_cmdload` / `fmp_part_cmdload_rhythm`.)
    fn cmdload(&mut self, pi: usize, rhythm: bool) -> u8 {
        let part = if rhythm {
            &mut self.rhythm.part
        } else {
            &mut self.parts[pi]
        };
        if part.current_ptr as usize >= self.datalen {
            part.current_ptr = 0xffff;
            return if rhythm { 0x93 } else { 0x74 };
        }
        let pc = part.current_ptr;
        let b = self.data[part.current_ptr as usize];
        part.current_ptr = part.current_ptr.wrapping_add(1);
        if self.trace_stream {
            self.stream_trace.push((self.fm_time, pi as u8, pc, b));
        }
        b
    }

    fn cmdload16(&mut self, pi: usize, rhythm: bool) -> u16 {
        let lo = self.cmdload(pi, rhythm) as u16;
        let hi = self.cmdload(pi, rhythm) as u16;
        lo | (hi << 8)
    }

    /// Bounds-checked module data read (divergence: OOB yields 0).
    fn rd(&self, idx: usize) -> u8 {
        *self.data.get(idx).unwrap_or(&0)
    }

    // ---- frequency tables ---------------------------------------------------

    /// `fmp_fm_freq`: fnum at block 0 + block = note/12 in bits 11-13.
    fn fm_freq(&self, note: u8) -> u16 {
        FM_FREQTAB[(note % 12) as usize].wrapping_add(((note / 12) as u16) << 11)
    }

    /// `fmp_part_ssg_freq`: tone-table period + detune (PPZ table when the
    /// part is in PPZ mode).
    fn ssg_freq(&self, part: &Part, note: u8) -> u16 {
        let base = if part.ssg_state.env_ppz {
            PPZ_FREQTAB[(note % 12) as usize]
        } else {
            SSG_FREQTAB[(note % 12) as usize]
        };
        part.detune.wrapping_add(base)
    }

    // ---- key-on / key-off ---------------------------------------------------

    /// `fmp_part_keyon_fm`.
    fn keyon_fm(&mut self, pi: usize, chip: &mut Opna) {
        let part = self.parts[pi];
        if part.lfo_f.mask {
            return;
        }
        let mut out = part.keyon_out;
        if part.fm_3 {
            self.fm3_slot_keyon |= (!part.fm.slot_mask) & 0xf0;
            out |= self.fm3_slot_keyon;
        } else {
            out |= 0xf0;
        }
        wr(chip, 0x28, out);
    }

    /// `fmp_part_keyoff` (full note end).
    fn keyoff(&mut self, pi: usize, chip: &mut Opna) {
        let part = self.parts[pi];
        self.parts[pi].status.tie_cont = false;
        if part.ssg {
            self.parts[pi].ssg_state.curr_vol = 0xff;
            if part.ssg_state.env[5] == 0 {
                // release_rate == 0: cut immediately
                self.parts[pi].actual_vol = 0;
            }
            self.parts[pi].ssg_state.env_portamento = true;
            self.parts[pi].ssg_state.env_attack = false;
        } else {
            self.keyoff_fm(pi, chip);
        }
    }

    /// `fmp_part_keyoff_fm`.
    fn keyoff_fm(&mut self, pi: usize, chip: &mut Opna) {
        let part = self.parts[pi];
        let mut out = part.keyon_out;
        if part.fm_3 {
            self.fm3_slot_keyon &= part.fm.slot_mask | 0x0f;
            out |= self.fm3_slot_keyon;
        }
        wr(chip, 0x28, out);
    }

    /// `fmp_part_keyoff_q` (gate cut): same chip effect as keyoff for
    /// FM/SSG parts.
    fn keyoff_q(&mut self, pi: usize, chip: &mut Opna) {
        self.keyoff(pi, chip);
    }

    /// `fmp_part_keyon_pre`: prepare the pending key-on (gate maths, SSG
    /// envelope reset).
    fn keyon_pre(&mut self, pi: usize) {
        let q = self.flags_q;
        let (gate_cnt, tonelen_cnt) = (self.parts[pi].gate_cnt, self.parts[pi].tonelen_cnt);
        if q {
            let mut tonelen = tonelen_cnt;
            let shift = if tonelen < 0x10 { 3 } else { 0 };
            tonelen = (tonelen << shift) >> 3;
            tonelen = tonelen.wrapping_mul(gate_cnt);
            tonelen >>= shift;
            self.parts[pi].gate_cmp = tonelen_cnt.wrapping_sub(tonelen);
        }
        self.parts[pi].status.keyon = true;
        let part = self.parts[pi];
        if part.ssg && !part.status.tie_cont && !part.ssg_state.env_ppz && !part.lfo_f.mask {
            self.parts[pi].ssg_state.env_portamento = false;
            self.ssg_env_reset(pi);
        }
    }

    /// `fmp_part_keyon`: perform the pending key-on.
    fn keyon(&mut self, pi: usize, chip: &mut Opna) {
        self.parts[pi].status.keyon = false;
        let ssg = self.parts[pi].ssg;
        if !ssg {
            if self.parts[pi].lfo_f.lfo {
                let note = self.parts[pi].prev_note;
                self.parts[pi].actual_freq = self.fm_freq(note);
                self.parts[pi].prev_freq = 0;
                self.parts[pi].lfo_f.lfo = false;
            }
            self.keyon_fm(pi, chip);
        } else {
            if self.parts[pi].lfo_f.lfo {
                let note = self.parts[pi].prev_note;
                self.parts[pi].ssg_state.octave = note / 12;
                let f = self.ssg_freq(&self.parts[pi], note);
                self.parts[pi].actual_freq = f;
                self.parts[pi].prev_freq = 0;
                self.parts[pi].lfo_f.lfo = false;
            }
            if self.parts[pi].lfo_f.mask {
                self.parts[pi].ssg_state.env_attack = false;
                self.parts[pi].ssg_state.env_portamento = true;
                return;
            }
            if self.parts[pi].ssg_state.env_ppz {
                // PPZ8 path: no backend here, and the reference only acts
                // through the PPZ8 function table — nothing to write.
                return;
            }
            self.parts[pi].ssg_state.env_attack = true;
        }
    }

    // ---- FM volume ----------------------------------------------------------

    /// `fmp_part_fm_vol`: rewrite the volume-masked slots' TL from the part
    /// volume + patch TL.
    fn fm_vol_write(&mut self, pi: usize, chip: &mut Opna) {
        let part = self.parts[pi];
        let mut pvol = (part.actual_vol as i32 + self.fm_vol as i32) as u8;
        if pvol & 0x80 != 0 {
            pvol = if (self.fm_vol as u8) & 0x80 != 0 { 0 } else { 0x7f };
        }
        let (slot_vol_mask, slot_mask) = (part.fm.slot_vol_mask, part.fm.slot_mask);
        for s in 0..4usize {
            if slot_vol_mask & (1 << s) == 0 {
                continue;
            }
            let rel = part.fm.slot_rel_vol[s];
            let mut svol = pvol.wrapping_sub(rel);
            if svol & 0x80 != 0 {
                svol = if rel & 0x80 != 0 { 0x7f } else { 0 };
            }
            if self.data_version >= 6 {
                svol = svol.wrapping_add(part.fm.tone_tl[s]);
                if svol & 0x80 != 0 {
                    svol = 0x7f;
                }
            }
            if slot_mask & (1 << s) == 0 {
                let part = self.parts[pi];
                fm_reg_write(chip, &part, OPNA_TL + 4 * s as u16, svol);
            }
        }
    }

    /// `fmp_update_slot_rel_vol` (after cmd 0xe2/0xe3).
    fn update_slot_rel_vol(&mut self, pi: usize, chip: &mut Opna) {
        let part = self.parts[pi];
        let mut pvol = (part.actual_vol as i32 + self.fm_vol as i32) as u8;
        if pvol & 0x80 != 0 {
            pvol = if (self.fm_vol as u8) & 0x80 != 0 { 0 } else { 0x7f };
        }
        for s in 0..4usize {
            let rel = part.fm.slot_rel_vol[s];
            let mut svol;
            if part.fm.slot_vol_mask & (1 << s) == 0 {
                svol = part.fm.tone_tl[s].wrapping_sub(rel);
                if svol & 0x80 != 0 {
                    svol = if rel & 0x80 != 0 { 0x7f } else { 0 };
                }
            } else {
                svol = pvol.wrapping_sub(rel);
                if svol & 0x80 != 0 {
                    svol = if rel & 0x80 != 0 { 0x7f } else { 0 };
                }
                svol = svol.wrapping_add(part.fm.tone_tl[s]);
                if svol & 0x80 != 0 {
                    svol = 0x7f;
                }
            }
            if part.fm.slot_mask & (1 << s) == 0 {
                let part = self.parts[pi];
                fm_reg_write(chip, &part, OPNA_TL + 4 * s as u16, svol);
            }
        }
    }

    /// `fmp_part_fm_relvol` (relative volume change, FM).
    fn fm_relvol(&mut self, pi: usize, vol: u8, chip: &mut Opna) {
        let mut newvol = self.parts[pi].current_vol.wrapping_sub(vol);
        if newvol & 0x80 != 0 {
            newvol = if vol & 0x80 != 0 { 0x7f } else { 0 };
        }
        self.parts[pi].current_vol = newvol;
        self.parts[pi].actual_vol = newvol;
        self.fm_vol_write(pi, chip);
    }

    // ---- SSG volume / envelope ----------------------------------------------

    /// `fmp_part_ssg_vol`: rescale current_vol into the envelope space.
    fn ssg_vol(&mut self, pi: usize) {
        let cv = self.parts[pi].current_vol;
        self.parts[pi].ssg_state.vol = (((cv as u32).wrapping_sub(1) << 8) / cv as u32) as u8;
    }

    /// `fmp_part_ssg_env_reset`.
    fn ssg_env_reset(&mut self, pi: usize) {
        let s = self.parts[pi].ssg_state;
        self.parts[pi].ssg_state.env = s.envbak;
        self.parts[pi].ssg_state.env_decay = false;
        self.parts[pi].ssg_state.env_sustain = false;
        self.parts[pi].ssg_state.env_release = false;
        let mut vol = s.envbak[0];
        let scaled = s.vol;
        if vol >= scaled {
            self.parts[pi].ssg_state.env_decay = true;
            vol = scaled;
        }
        self.parts[pi].actual_vol = vol;
        if s.envbak[3] >= scaled {
            self.parts[pi].ssg_state.env_sustain = true;
        }
    }

    /// `fmp_part_ssg_env_adsr`.
    fn ssg_env_adsr(&mut self, pi: usize) {
        let scaled = self.parts[pi].ssg_state.vol;
        if !self.parts[pi].ssg_state.env_decay {
            let nv = self.parts[pi].actual_vol as u16
                + self.parts[pi].ssg_state.env[1] as u16;
            if nv < 0x100 && u16::from(scaled) > nv {
                self.parts[pi].actual_vol = nv as u8;
                return;
            }
            self.parts[pi].actual_vol = scaled;
            self.parts[pi].ssg_state.env_decay = true;
        }
        if !self.parts[pi].ssg_state.env_sustain {
            let nv = self.parts[pi].actual_vol as i32 - self.parts[pi].ssg_state.env[2] as i32;
            if nv >= 0 && nv < 0x100 && self.parts[pi].ssg_state.env[3] < nv as u8 {
                self.parts[pi].actual_vol = nv as u8;
                return;
            }
            self.parts[pi].actual_vol = self.parts[pi].ssg_state.env[3];
            self.parts[pi].ssg_state.env_sustain = true;
        }
        if self.parts[pi].ssg_state.env_release {
            return;
        }
        let nv = self.parts[pi].actual_vol as i32 - self.parts[pi].ssg_state.env[4] as i32;
        if nv >= 0 && nv < 0x100 {
            self.parts[pi].actual_vol = nv as u8;
            return;
        }
        self.parts[pi].actual_vol = 0;
        self.parts[pi].ssg_state.env_release = true;
        self.parts[pi].ssg_state.env_attack = false;
    }

    /// `fmp_part_ssg_env`: advance the SSG envelope and write the volume.
    fn ssg_env(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].ssg_state.env_attack {
            self.ssg_env_adsr(pi);
        } else if self.parts[pi].ssg_state.env_portamento {
            if !self.parts[pi].ssg_state.env_release {
                let nv =
                    self.parts[pi].actual_vol as i32 - self.parts[pi].ssg_state.env[5] as i32;
                if nv >= 0 && nv < 0x100 {
                    self.parts[pi].actual_vol = nv as u8;
                } else {
                    self.parts[pi].actual_vol = 0;
                    self.parts[pi].ssg_state.env_release = true;
                    self.parts[pi].ssg_state.env_portamento = false;
                }
            }
        } else {
            return; // no volume write in this state (reference returns early)
        }
        let outvol =
            ((self.parts[pi].actual_vol as u16 * self.parts[pi].current_vol as u16) >> 8) as u8;
        if outvol == self.parts[pi].ssg_state.curr_vol {
            return;
        }
        self.parts[pi].ssg_state.curr_vol = outvol;
        if self.trace_ssg {
            self.ssg_trace
                .push((self.fm_time, self.parts[pi].keyon_out, outvol));
        }
        wr(chip, 0x08 + self.parts[pi].keyon_out as u16, outvol);
    }

    // ---- LFO ----------------------------------------------------------------

    /// `fmp_rand71`: 8253-timer-derived pseudo-random byte.
    fn rand71(&mut self) -> u8 {
        let val = self.rand71;
        let bit = ((val >> 7) ^ (val >> 5) ^ (val >> 4) ^ (val >> 3) ^ 1) & 1;
        self.rand71 = (val >> 1) | (bit << 7);
        val
    }

    /// `fmp_init_lfo`.
    fn init_lfo(&self, lfo: &FmpLfo) -> FmpLfo {
        let mut out = *lfo;
        out.delay_cnt = lfo.delay;
        // speed_cnt=0 so the first post-delay call steps immediately; the
        // gate reloads speed-1 after each step (see `lfo_calc`).
        out.speed_cnt = 0;
        out.depth_cnt = lfo.depth >> 1;
        let mut rate2 = lfo.rate as i16;
        if lfo.waveform != 0 {
            // TRIANGLE = 0
            rate2 = (rate2 as i32 * lfo.depth as i32) as i16;
            if lfo.waveform == 4 {
                // STAIRCASE
                rate2 >>= 1;
                out.depth_cnt = 1;
            }
        }
        if lfo.waveform == 6 {
            // RANDOM
            rate2 = 0;
        }
        out.rate2 = rate2 as u16;
        out
    }

    /// `fmp_part_init_lfo_pqr`.
    fn init_lfo_pqr(&mut self, pi: usize) {
        let (p, q, r) = (
            self.parts[pi].lfo_f.p,
            self.parts[pi].lfo_f.q,
            self.parts[pi].lfo_f.r,
        );
        if p {
            let l = self.init_lfo(&self.parts[pi].lfo[0]);
            self.parts[pi].lfo[0] = l;
        }
        if q {
            let l = self.init_lfo(&self.parts[pi].lfo[1]);
            self.parts[pi].lfo[1] = l;
        }
        if r {
            let l = self.init_lfo(&self.parts[pi].lfo[2]);
            self.parts[pi].lfo[2] = l;
        }
    }

    /// `fmp_part_lfo_calc`.
    fn lfo_calc(&mut self, pi: usize, num: usize) {
        let waveform = {
            let w = self.parts[pi].lfo[num].waveform;
            if w > 6 {
                0
            } else {
                w
            }
        };
        // Shared delay/speed gating. The YUNO "Search" FM1 rip (delay=8,
        // speed=1) pins this down: the first step fires exactly `delay`
        // ticks after init, then one step every `speed` ticks. Reloading
        // delay_cnt=1 / speed_cnt=speed after each gate stretched a speed=1
        // LFO to one step per 4 ticks.
        if self.parts[pi].lfo[num].delay == 0 {
            return;
        }
        if self.parts[pi].lfo[num].delay_cnt != 0 {
            self.parts[pi].lfo[num].delay_cnt = self.parts[pi].lfo[num].delay_cnt.wrapping_sub(1);
            return;
        }
        if self.parts[pi].lfo[num].speed_cnt != 0 {
            self.parts[pi].lfo[num].speed_cnt =
                self.parts[pi].lfo[num].speed_cnt.wrapping_sub(1);
            return;
        }
        self.parts[pi].lfo[num].speed_cnt = self.parts[pi].lfo[num].speed.wrapping_sub(1);

        match waveform {
            0 | 5 => {
                // TRIANGLE / TRIANGLE2: flip direction BEFORE the step when
                // depth_cnt runs out. The rip's vibrato runs in groups of
                // `depth` steps per direction (depth=3: U DDD UUU DDD...);
                // flipping after the step gave groups of depth+1.
                if self.parts[pi].lfo[num].depth_cnt != 0 {
                    self.parts[pi].lfo[num].depth_cnt =
                        self.parts[pi].lfo[num].depth_cnt.wrapping_sub(1);
                } else {
                    self.parts[pi].lfo[num].rate2 =
                        self.parts[pi].lfo[num].rate2.wrapping_neg();
                    self.parts[pi].lfo[num].depth_cnt =
                        self.parts[pi].lfo[num].depth.wrapping_sub(1);
                }
                let rate2 = self.parts[pi].lfo[num].rate2;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_add(rate2);
            }
            1 => {
                // SAWTOOTH
                let rate = self.parts[pi].lfo[num].rate;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_add(rate);
                if self.parts[pi].lfo[num].depth_cnt != 0 {
                    self.parts[pi].lfo[num].depth_cnt =
                        self.parts[pi].lfo[num].depth_cnt.wrapping_sub(1);
                    return;
                }
                self.parts[pi].lfo[num].depth_cnt = self.parts[pi].lfo[num].depth;
                let rate2 = self.parts[pi].lfo[num].rate2;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_sub(rate2);
            }
            2 => {
                // SQUARE
                let rate2 = self.parts[pi].lfo[num].rate2;
                let shift = if self.parts[pi].lfo[num].depth_cnt != 0 { 0 } else { 1 };
                let d = ((rate2 as i16) >> shift) as u16;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_add(d);
                self.parts[pi].lfo[num].depth_cnt = 0;
                self.parts[pi].lfo[num].rate2 = rate2.wrapping_neg();
            }
            3 => {
                // LINEAR
                if self.parts[pi].lfo[num].depth_cnt == 0 {
                    return;
                }
                let rate = self.parts[pi].lfo[num].rate;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_add(rate);
                self.parts[pi].lfo[num].depth_cnt =
                    self.parts[pi].lfo[num].depth_cnt.wrapping_sub(1);
            }
            4 => {
                // STAIRCASE
                let rate2 = self.parts[pi].lfo[num].rate2;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_add(rate2);
                if self.parts[pi].lfo[num].depth_cnt != 0 {
                    self.parts[pi].lfo[num].depth_cnt =
                        self.parts[pi].lfo[num].depth_cnt.wrapping_sub(1);
                    return;
                }
                self.parts[pi].lfo[num].depth_cnt = 2;
                self.parts[pi].lfo[num].rate2 = rate2.wrapping_neg();
            }
            _ => {
                // RANDOM (6)
                let rand = self.rand71();
                let rate = self.parts[pi].lfo[num].rate;
                let a = if rate == 0 {
                    0
                } else {
                    ((rate as i32 >> 1) - ((rand as i32 * self.parts[pi].lfo[num].depth_cnt as i32) % rate as i32))
                        as u16
                };
                self.parts[pi].lfo[num].depth_cnt = rand;
                let rate2 = self.parts[pi].lfo[num].rate2;
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_sub(rate2);
                self.parts[pi].actual_freq = self.parts[pi].actual_freq.wrapping_add(a);
                self.parts[pi].lfo[num].rate2 = a;
            }
        }
    }

    /// `fmp_part_wlfo` (volume LFO on FM slots).
    fn wlfo(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].fm.wlfo_delay == 0 {
            return;
        }
        if self.parts[pi].fm.wlfo_delay_cnt != 0 {
            self.parts[pi].fm.wlfo_delay_cnt =
                self.parts[pi].fm.wlfo_delay_cnt.wrapping_sub(1);
            return;
        }
        self.parts[pi].fm.wlfo_delay_cnt = 1;
        if self.parts[pi].fm.wlfo_speed_cnt != 0 {
            self.parts[pi].fm.wlfo_speed_cnt = self.parts[pi].fm.wlfo_speed_cnt.wrapping_sub(1);
            return;
        }
        self.parts[pi].fm.wlfo_speed_cnt = self.parts[pi].fm.wlfo_speed;
        self.parts[pi].fm.wlfo_rate_curr =
            self.parts[pi].fm.wlfo_rate_curr.wrapping_add(self.parts[pi].fm.wlfo_rate);
        let sync = self.parts[pi].fm.wlfo_sync;
        for s in 0..4usize {
            if sync & (1 << s) == 0 {
                continue;
            }
            let tl = self.parts[pi].fm.tone_tl[s]
                .wrapping_add(self.parts[pi].fm.wlfo_rate_curr);
            let tl = if tl & 0x80 != 0 {
                if self.parts[pi].fm.wlfo_rate_curr & 0x80 != 0 {
                    0
                } else {
                    0x7f
                }
            } else {
                tl
            };
            let part = self.parts[pi];
            fm_reg_write(chip, &part, OPNA_TL + 4 * s as u16, tl);
        }
        if self.parts[pi].fm.wlfo_depth_cnt != 0 {
            self.parts[pi].fm.wlfo_depth_cnt = self.parts[pi].fm.wlfo_depth_cnt.wrapping_sub(1);
            return;
        }
        self.parts[pi].fm.wlfo_depth_cnt = self.parts[pi].fm.wlfo_depth;
        self.parts[pi].fm.wlfo_rate = self.parts[pi].fm.wlfo_rate.wrapping_neg();
    }

    /// `fmp_part_hlfo`.
    fn hlfo(&mut self, pi: usize, chip: &mut Opna) {
        wr(chip, 0x22, self.parts[pi].fm.hlfo_freq);
        self.parts[pi].fm.pan_ams_pms &= 0xc0;
        self.parts[pi].fm.pan_ams_pms |= self.parts[pi].fm.hlfo_apms;
        let part = self.parts[pi];
        fm_reg_write(chip, &part, OPNA_LRAMSPMS, part.fm.pan_ams_pms);
    }

    /// `fmp_part_init_wlfo`.
    fn init_wlfo(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].fm.wlfo_sync & 0x80 == 0 {
            return;
        }
        for s in 0..4usize {
            if self.parts[pi].fm.wlfo_sync & (1 << s) == 0 {
                continue;
            }
            let part = self.parts[pi];
            fm_reg_write(chip, &part, OPNA_TL + 4 * s as u16, part.fm.tone_tl[s]);
        }
        self.parts[pi].fm.wlfo_delay_cnt = self.parts[pi].fm.wlfo_delay;
        self.parts[pi].fm.wlfo_depth_cnt = self.parts[pi].fm.wlfo_depth;
        self.parts[pi].fm.wlfo_rate_curr = 0;
        self.parts[pi].fm.wlfo_rate = self.parts[pi].fm.wlfo_rate_orig;
    }

    /// `fmp_part_init_lfo_awe`.
    fn init_lfo_awe(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].lfo_f.w {
            self.init_wlfo(pi, chip);
        }
        let need_vol = self.parts[pi].lfo_f.a
            || self.parts[pi].lfo_f.e
            || self.parts[pi].current_vol != self.parts[pi].actual_vol;
        if need_vol {
            self.parts[pi].actual_vol = self.parts[pi].current_vol;
            let mut pvol = (self.parts[pi].actual_vol as i32 + self.fm_vol as i32) as u8;
            if pvol & 0x80 != 0 {
                pvol = if (self.fm_vol as u8) & 0x80 != 0 { 0 } else { 0x7f };
            }
            for s in 0..4usize {
                let mut svol;
                if self.parts[pi].fm.slot_vol_mask & (1 << s) == 0 {
                    svol = self.parts[pi].fm.tone_tl[s]
                        .wrapping_sub(self.parts[pi].fm.slot_rel_vol[s]);
                    if svol & 0x80 != 0 {
                        svol = if self.parts[pi].fm.slot_rel_vol[s] & 0x80 != 0 {
                            0x7f
                        } else {
                            0x00
                        };
                    }
                } else {
                    svol = pvol;
                    if self.data_version >= 0x06 {
                        svol = svol.wrapping_sub(self.parts[pi].fm.slot_rel_vol[s]);
                        if svol & 0x80 != 0 {
                            svol = if self.parts[pi].fm.slot_rel_vol[s] & 0x80 != 0 {
                                0x7f
                            } else {
                                0x00
                            };
                        }
                        svol = svol.wrapping_add(self.parts[pi].fm.tone_tl[s]);
                        if svol & 0x80 != 0 {
                            svol = 0x7f;
                        }
                    }
                }
                if self.parts[pi].fm.slot_mask & (1 << s) == 0 {
                    let part = self.parts[pi];
                    fm_reg_write(chip, &part, OPNA_TL + 4 * s as u16, svol);
                }
            }
        }
        self.parts[pi].fm.alfo_delay_cnt = self.parts[pi].fm.alfo_delay;
        self.parts[pi].fm.alfo_depth_cnt = self.parts[pi].fm.alfo_depth;
        self.parts[pi].fm.alfo_speed_cnt = self.parts[pi].fm.alfo_speed;
        self.parts[pi].fm.alfo_rate = self.parts[pi].fm.alfo_rate_orig;
        if self.parts[pi].fm.hlfo_freq & 0x80 != 0 {
            wr(chip, 0x22, 0x00);
            self.parts[pi].fm.hlfo_delay_cnt = self.parts[pi].fm.hlfo_delay;
            if self.parts[pi].fm.hlfo_delay_cnt == 0 {
                self.hlfo(pi, chip);
            }
        }
    }

    /// `fmp_part_lfo`: per-tick LFO updates.
    fn part_lfo(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].lfo_f.p {
            self.lfo_calc(pi, 0);
        }
        if self.parts[pi].lfo_f.q {
            self.lfo_calc(pi, 1);
        }
        if self.parts[pi].lfo_f.r {
            self.lfo_calc(pi, 2);
        }
        // FM-only blocks.
        if self.parts[pi].fm.hlfo_freq & 0x04 != 0 && self.parts[pi].fm.hlfo_delay_cnt != 0 {
            self.parts[pi].fm.hlfo_delay_cnt = self.parts[pi].fm.hlfo_delay_cnt.wrapping_sub(1);
            if self.parts[pi].fm.hlfo_delay_cnt == 0 {
                self.hlfo(pi, chip);
            }
        }
        if self.parts[pi].lfo_f.w {
            self.wlfo(pi, chip);
        }
        if self.parts[pi].lfo_f.a || self.parts[pi].lfo_f.e {
            if self.parts[pi].fm.alfo_delay == 0 {
                return;
            }
            if self.parts[pi].fm.alfo_delay_cnt != 0 {
                self.parts[pi].fm.alfo_delay_cnt =
                    self.parts[pi].fm.alfo_delay_cnt.wrapping_sub(1);
                return;
            }
            self.parts[pi].fm.alfo_delay_cnt = 1;
            if self.parts[pi].fm.alfo_speed_cnt != 0 {
                self.parts[pi].fm.alfo_speed_cnt =
                    self.parts[pi].fm.alfo_speed_cnt.wrapping_sub(1);
                return;
            }
            self.parts[pi].fm.alfo_speed_cnt = self.parts[pi].fm.alfo_speed;
            let mut vol = self.parts[pi].actual_vol.wrapping_add(self.parts[pi].fm.alfo_rate);
            if vol & 0x80 != 0 {
                vol = if self.parts[pi].fm.alfo_rate & 0x80 != 0 {
                    0x00
                } else {
                    0x7f
                };
            }
            self.parts[pi].actual_vol = vol;
            if !self.parts[pi].lfo_f.e {
                self.fm_vol_write(pi, chip);
                if self.parts[pi].fm.alfo_depth_cnt != 0 {
                    self.parts[pi].fm.alfo_depth_cnt =
                        self.parts[pi].fm.alfo_depth_cnt.wrapping_sub(1);
                    return;
                }
                self.parts[pi].fm.alfo_depth_cnt = self.parts[pi].fm.alfo_depth;
                self.parts[pi].fm.alfo_rate = self.parts[pi].fm.alfo_rate.wrapping_neg();
            } else {
                self.keyoff_fm(pi, chip);
                self.fm_vol_write(pi, chip);
                self.keyon_fm(pi, chip);
                self.parts[pi].fm.alfo_speed_cnt = self.parts[pi].fm.alfo_depth_cnt;
                if self.parts[pi].fm.alfo_speed == self.parts[pi].fm.alfo_speed_cnt {
                    self.parts[pi].fm.alfo_depth_cnt = self.parts[pi].fm.alfo_depth;
                } else {
                    self.parts[pi].fm.alfo_depth_cnt = self.parts[pi].fm.alfo_speed;
                }
            }
        }
    }

    // ---- pitch bend ----------------------------------------------------------

    /// `fmp_part_pit_end_fm`.
    fn pit_end_fm(&mut self, pi: usize) {
        let (p, q, r) = (
            self.parts[pi].lfo[0].delay_cnt,
            self.parts[pi].lfo[1].delay_cnt,
            self.parts[pi].lfo[2].delay_cnt,
        );
        self.init_lfo_pqr(pi);
        self.parts[pi].lfo[0].delay_cnt = p;
        self.parts[pi].lfo[1].delay_cnt = q;
        self.parts[pi].lfo[2].delay_cnt = r;
        self.parts[pi].actual_freq = self.parts[pi].pit.target_freq;
        self.parts[pi].pit.rate = 0;
        self.parts[pi].status.pitchbend = false;
        self.parts[pi].prev_note = self.parts[pi].pit.target_note;
    }

    /// `fmp_part_pit_end_ssg`.
    fn pit_end_ssg(&mut self, pi: usize) {
        let note = self.parts[pi].pit.target_note;
        self.parts[pi].ssg_state.octave = note / 12;
        let f = self.ssg_freq(&self.parts[pi], note);
        self.parts[pi].actual_freq = f;
        self.parts[pi].pit.rate = 0;
        self.parts[pi].status.pitchbend = false;
        self.parts[pi].prev_note = note;
    }

    /// `fmp_part_pit`.
    fn pit(&mut self, pi: usize) {
        // C: `if (--part->pit.delay) return;` — decrement FIRST, then test.
        // With delay=1 this falls through every tick (0 -> step -> reload 1),
        // so a speed=1 bend steps once per tick. The check-then-decrement form
        // instead made delay=1 step only every second tick (the rip's FM1
        // glissando in YUNO_13 runs at one step per tick, ours lagged 2x).
        self.parts[pi].pit.delay = self.parts[pi].pit.delay.wrapping_sub(1);
        if self.parts[pi].pit.delay != 0 {
            return;
        }
        self.parts[pi].pit.delay = 1;
        self.parts[pi].pit.speed_cnt = self.parts[pi].pit.speed_cnt.wrapping_sub(1);
        if self.parts[pi].pit.speed_cnt != 0 {
            return;
        }
        self.parts[pi].pit.speed_cnt = self.parts[pi].pit.speed;
        let rate0 = self.parts[pi].pit.rate as u16;
        let rate = if rate0 & 0x80 != 0 { rate0 | 0xff00 } else { rate0 };
        if rate == 0 {
            return;
        }
        let freq = self.parts[pi].actual_freq.wrapping_add(rate);
        let ssg = self.parts[pi].ssg;
        if rate & 0x8000 == 0 {
            // positive bend
            if ssg {
                let shifted = freq >> self.parts[pi].ssg_state.octave;
                if shifted <= self.parts[pi].pit.target_freq {
                    self.parts[pi].actual_freq = freq;
                } else {
                    self.pit_end_ssg(pi);
                }
            } else if freq < self.parts[pi].pit.target_freq {
                self.parts[pi].actual_freq = freq;
            } else {
                self.pit_end_fm(pi);
            }
        } else if ssg {
            let shifted = freq >> self.parts[pi].ssg_state.octave;
            if shifted >= self.parts[pi].pit.target_freq {
                self.parts[pi].actual_freq = freq;
            } else {
                self.pit_end_ssg(pi);
            }
        } else if freq > self.parts[pi].pit.target_freq {
            self.parts[pi].actual_freq = freq;
        } else {
            self.pit_end_fm(pi);
        }
    }

    // ---- part rendering ------------------------------------------------------

    /// `fmp_part_fm`: per-tick FM part update (frequency + key-on + LFO).
    fn part_fm(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].status.lfo_sync {
            self.init_lfo_pqr(pi);
            self.init_lfo_awe(pi, chip);
            let note = self.parts[pi].prev_note;
            self.parts[pi].actual_freq = self.fm_freq(note);
            self.parts[pi].status.lfo_sync = false;
        }
        // The LFO runs BEFORE the frequency write: the Search rip shows the
        // stepped (and octave-wrapped) fnum landing in the same tick as the
        // step, with the first step exactly `delay` ticks after key-on.
        // Writing first (and stepping last) shifted every LFO write one tick
        // late.
        self.part_lfo(pi, chip);
        if self.parts[pi].status.pitchbend || self.flags_octave_fix {
            // lfo octave fix: keep the 11-bit fnum inside the table window.
            let fnum = self.parts[pi].actual_freq & 0x7ff;
            if fnum > 0x4d3 {
                self.parts[pi].actual_freq =
                    self.parts[pi].actual_freq.wrapping_add(0x800).wrapping_sub(0x269);
            } else if fnum < 0x26a {
                self.parts[pi].actual_freq =
                    self.parts[pi].actual_freq.wrapping_sub(0x800).wrapping_add(0x269);
                if self.parts[pi].actual_freq & 0x8000 != 0 {
                    self.parts[pi].actual_freq = 0x200;
                }
            }
        }
        let combined = self.parts[pi].actual_freq.wrapping_add(self.parts[pi].detune);
        if combined != self.parts[pi].prev_freq {
            self.parts[pi].prev_freq = combined;
            if self.parts[pi].fm_3 && self.timer_ch3 & 0x40 != 0 {
                for i in 0..4usize {
                    if self.parts[pi].fm.slot_mask & (1 << i) != 0 {
                        continue;
                    }
                    let diff = self.ch3_se_freqdiff[CH3_INDEX[i]] as i32;
                    let freq =
                        (self.parts[pi].prev_freq as i32 + diff) as u16;
                    wr(chip, CH3_FNUM_ADDR[i], (freq >> 8) as u8);
                    wr(chip, CH3_FNUM_ADDR[i] - 4, (freq & 0xff) as u8);
                }
            } else {
                let part = self.parts[pi];
                fm_reg_write(chip, &part, OPNA_BLKFNUM2, (combined >> 8) as u8);
                fm_reg_write(chip, &part, OPNA_FNUM1, (combined & 0xff) as u8);
                if self.trace_freq {
                    self.freq_trace.push((self.fm_time, pi as u8, combined));
                }
            }
        }
        if self.parts[pi].status.keyon {
            // Calibration trace: (time, chip channel, combined freq).
            let chip_ch = (self.parts[pi].keyon_out & 3)
                + if self.parts[pi].keyon_out & 4 != 0 { 3 } else { 0 };
            self.keyon_trace.push((self.fm_time, chip_ch, combined));
            self.keyon(pi, chip);
        }
    }

    /// `fmp_part_ssg`: per-tick SSG part update.
    fn part_ssg(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].status.lfo_sync {
            self.init_lfo_pqr(pi);
            let note = self.parts[pi].prev_note;
            self.parts[pi].ssg_state.octave = note / 12;
            let f = self.ssg_freq(&self.parts[pi], note);
            self.parts[pi].actual_freq = f;
            self.parts[pi].status.lfo_sync = false;
        }
        if self.parts[pi].status.keyon {
            self.keyon(pi, chip);
        }
        if self.parts[pi].ssg_state.env_ppz {
            return;
        }
        self.ssg_env(pi, chip);
        let freq = self.parts[pi].actual_freq >> self.parts[pi].ssg_state.octave;
        if freq == self.parts[pi].prev_freq {
            if self.parts[pi].status.keyon {
                self.keyon(pi, chip);
            }
        } else {
            self.parts[pi].prev_freq = freq;
            if self.parts[pi].eff_chan == 0 {
                let reg = self.parts[pi].keyon_out as u16 * 2;
                wr(chip, reg, (freq & 0xff) as u8);
                wr(chip, reg | 1, (freq >> 8) as u8);
            }
        }
        self.part_lfo(pi, chip);
    }

    // ---- commands -------------------------------------------------------------

    /// `fmp_set_tempo`.
    fn set_tempo(&mut self, chip: &mut Opna) {
        wr(chip, 0x26, self.timerb);
        wr(chip, 0x27, self.timer_ch3 | 0x2a);
    }

    /// `fmp_set_timer_ch3`.
    fn set_timer_ch3(&mut self, chip: &mut Opna) {
        wr(chip, 0x27, self.timer_ch3 | 0x2a);
    }

    /// Command dispatch for one part (fmp_part_cmd_exec). Returns false when
    /// the part stops parsing (wait / loop end / invalid high command).
    fn cmd_exec(&mut self, pi: usize, cmd: u8, chip: &mut Opna) -> bool {
        match cmd {
            0x62 => {
                // tempo
                let tempo = self.cmdload(pi, false);
                self.timerb_bak = tempo;
                self.timerb = tempo;
                self.set_tempo(chip);
                true
            }
            0x63 => {
                if self.parts[pi].ssg {
                    self.cmd63_mix_ssg(pi, chip)
                } else {
                    let vol = self.cmdload(pi, false);
                    self.parts[pi].current_vol = vol;
                    self.parts[pi].actual_vol = vol;
                    self.fm_vol_write(pi, chip);
                    true
                }
            }
            0x64 => self.cmd64_loop(pi),
            0x65 => self.cmd65_loopend(pi),
            0x66 => {
                // tie
                self.parts[pi].status.tie = true;
                self.parts[pi].status.slur = false;
                true
            }
            0x67 => {
                // q / gate
                if self.flags_q {
                    self.parts[pi].gate_cnt = self.cmdload(pi, false);
                } else {
                    self.parts[pi].gate_cmp = self.cmdload(pi, false);
                }
                true
            }
            0x68 => {
                if self.parts[pi].ssg {
                    self.cmd68_pitchbend(pi)
                } else {
                    self.cmd68_pitchbend(pi)
                }
            }
            0x69 => {
                if self.parts[pi].ssg {
                    // volume (SSG): value + 1, 1-based
                    let v = self.cmdload(pi, false).wrapping_add(1);
                    self.parts[pi].current_vol = if v == 0 { 1 } else { v };
                    self.ssg_vol(pi);
                    true
                } else {
                    let index = self.cmdload(pi, false);
                    let vol = if index < 16 { VOLTBL[index as usize] } else { 0x7f };
                    self.parts[pi].current_vol = vol;
                    self.parts[pi].actual_vol = vol;
                    self.fm_vol_write(pi, chip);
                    true
                }
            }
            0x6a => {
                if self.parts[pi].ssg {
                    if self.parts[pi].current_vol > 1 {
                        self.parts[pi].current_vol =
                            self.parts[pi].current_vol.wrapping_sub(1);
                    }
                    if self.parts[pi].current_vol == 0 {
                        self.parts[pi].current_vol = 1;
                    }
                    self.ssg_vol(pi);
                    true
                } else {
                    self.fm_relvol(pi, 0xfd, chip); // -3
                    true
                }
            }
            0x6b => {
                if self.parts[pi].ssg {
                    if self.parts[pi].current_vol < 0x10 {
                        self.parts[pi].current_vol =
                            self.parts[pi].current_vol.wrapping_add(1);
                    }
                    self.ssg_vol(pi);
                    true
                } else {
                    self.fm_relvol(pi, 3, chip);
                    true
                }
            }
            0x6c => {
                // key-on delay
                self.parts[pi].keyon_delay = self.cmdload(pi, false);
                true
            }
            0x6d => {
                // detune: single signed byte (reference reads two; the rip
                // shows one — with two, the following PAN command desyncs).
                let detune = self.cmdload(pi, false) as u16;
                self.parts[pi].detune =
                    if detune & 0x80 != 0 { detune | 0xff00 } else { detune };
                true
            }
            0x6e => {
                // poke: raw OPNA register write. The reference loads the port
                // with a single `fmp_part_cmdload` into a `uint16_t` — one
                // byte, not two. Reading two desyncs the stream: the data byte
                // lands in the port high half, the next command byte is eaten
                // as data, and the following byte parses as a bogus note.
                let mut port = self.cmdload(pi, false) as u16;
                let data = self.cmdload(pi, false);
                if self.parts[pi].keyon_out & 0x04 != 0 {
                    port |= 0x100;
                }
                wr(chip, port, data);
                true
            }
            0x6f => {
                // sync other parts
                let val = self.cmdload(pi, false);
                if val & 0x80 == 0 {
                    for i in 0..3 {
                        if val & (1 << i) != 0 {
                            self.part_sync(i);
                        }
                    }
                    for i in 0..3 {
                        if val & (1 << (i + 3)) != 0 {
                            self.part_sync(6 + i);
                        }
                    }
                } else {
                    for i in 0..3 {
                        if val & (1 << i) != 0 {
                            self.part_sync(3 + i);
                        }
                    }
                    if val & (1 << 3) != 0 {
                        // ADPCM part — dead in PLAY6
                    }
                    if val & (1 << 4) != 0 && self.rhythm.sync != 1 {
                        self.rhythm.sync = 0;
                    }
                }
                true
            }
            0x70 => {
                // wait
                self.parts[pi].sync = 2;
                false
            }
            0x71 => {
                if self.parts[pi].ssg {
                    self.cmdload(pi, false);
                    self.ssg_env_reset(pi);
                    true
                } else {
                    self.cmd71_tone_fm(pi, chip)
                }
            }
            0x72 => {
                // default length
                self.parts[pi].default_len = self.cmdload(pi, false);
                true
            }
            0x73 => {
                if self.parts[pi].ssg {
                    self.cmd73_noise_ssg(pi, chip)
                } else {
                    let vol = self.cmdload(pi, false);
                    self.fm_relvol(pi, vol, chip);
                    true
                }
            }
            0x74 => self.cmd74_loop(pi, chip),
            0x75 => self.cmd75_lfo(pi, chip),
            0x76 | 0x77 | 0x78 => self.cmd_lfo_param(pi, cmd),
            0x79 => {
                if self.parts[pi].ssg {
                    self.cmd79_env_ssg(pi, chip)
                } else {
                    self.cmd79_lfo_a_fm(pi)
                }
            }
            0x7a => {
                // tie (slur variant)
                self.parts[pi].status.tie = true;
                self.parts[pi].status.slur = true;
                true
            }
            0x7b => {
                // transpose
                let val = self.cmdload(pi, false);
                if val != 0 {
                    self.parts[pi].note_diff = self.parts[pi].note_diff.wrapping_add(val);
                } else {
                    self.parts[pi].note_diff = 0;
                }
                true
            }
            0x7c => {
                if self.parts[pi].ssg {
                    self.cmd7c_tone_ssg(pi, chip)
                } else {
                    self.cmd7c_lfo_pan_fm(pi, chip)
                }
            }
            0x7d => {
                // sync (MML): consume the operand, no chip effect
                self.cmdload(pi, false);
                true
            }
            0x7e => {
                // loop det / detune relative
                let val1 = self.cmdload(pi, false);
                if val1 != 0 {
                    self.loop_dec = val1;
                } else {
                    let det = self.cmdload(pi, false) as i8;
                    self.parts[pi].detune =
                        self.parts[pi].detune.wrapping_add(det as u16);
                }
                true
            }
            0x7f => {
                // LFO delay
                let val1 = self.cmdload(pi, false);
                let delay = self.cmdload(pi, false);
                if val1 < 3 {
                    self.parts[pi].lfo[val1 as usize].delay = delay;
                } else if val1 == 3 {
                    self.parts[pi].fm.alfo_delay = delay;
                }
                true
            }
            _ => true,
        }
    }

    /// `fmp_part_sync` (wake a waiting part).
    fn part_sync(&mut self, pi: usize) {
        if self.parts[pi].sync != 1 {
            self.parts[pi].sync = 0;
        }
    }

    /// cmd 0x63 for SSG parts (mixer word).
    fn cmd63_mix_ssg(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let val = self.cmdload(pi, false);
        if val & 0x80 != 0 {
            self.ssg_mix &= val;
            let val2 = self.cmdload(pi, false);
            self.ssg_mix |= val2;
            self.ssg_ppz_update(pi);
            wr(chip, 0x07, self.ssg_mix);
        } else {
            // PPZ8 variant: consume the operands (no backend).
            self.cmdload(pi, false);
            self.cmdload16(pi, false);
        }
        true
    }

    /// `fmp_ssg_ppz8_pdzf_mode_update` (PPZ mode bit only).
    fn ssg_ppz_update(&mut self, pi: usize) {
        let mask = 9u8 << self.parts[pi].keyon_out;
        self.parts[pi].ssg_state.env_ppz = (self.ssg_mix & mask) == mask;
    }

    /// cmd 0x68 pitch bend.
    fn cmd68_pitchbend(&mut self, pi: usize) -> bool {
        let mut note = self.cmdload(pi, false);
        note = note.wrapping_add(self.parts[pi].note_diff);
        if note > 0x60 {
            note = 0;
        }
        self.parts[pi].pit.target_note = note;
        let freq = if self.parts[pi].ssg {
            self.ssg_freq(&self.parts[pi], note) >> (note / 12)
        } else {
            self.fm_freq(note)
        };
        self.parts[pi].pit.target_freq = freq;
        self.parts[pi].pit.delay = self.cmdload(pi, false);
        self.parts[pi].pit.speed = self.cmdload(pi, false);
        self.parts[pi].pit.speed_cnt = self.parts[pi].pit.speed;
        let rate = self.cmdload(pi, false);
        // SSG parts bend in the opposite direction (reference negates).
        self.parts[pi].pit.rate = if self.parts[pi].ssg {
            rate.wrapping_neg()
        } else {
            rate
        };
        self.parts[pi].status.pitchbend = true;
        true
    }

    /// cmd 0x64: counted-repeat loop start (self-modifying).
    fn cmd64_loop(&mut self, pi: usize) -> bool {
        let loop_n = self.cmdload(pi, false);
        let n = loop_n.wrapping_sub(1);
        if n != 0 {
            // Rewrite the count byte in place and jump back by the delta.
            let idx = self.parts[pi].current_ptr as usize;
            if idx >= 1 && idx < self.data.len() + 1 {
                let at = idx.wrapping_sub(1);
                if at < self.data.len() {
                    self.data[at] = n;
                }
            }
            let ptr_diff = self.cmdload16(pi, false);
            self.parts[pi].current_ptr = self.parts[pi].current_ptr.wrapping_sub(ptr_diff);
        } else {
            self.parts[pi].current_ptr = self.parts[pi].current_ptr.wrapping_add(3);
            let cp = self.parts[pi].current_ptr as usize;
            if cp < self.data.len() {
                let src = cp.wrapping_sub(1);
                let dst = cp.wrapping_sub(4);
                if src < self.data.len() && dst < self.data.len() {
                    let v = self.data[src];
                    self.data[dst] = v;
                }
            }
        }
        true
    }

    /// cmd 0x65: counted-repeat loop end (self-modifying).
    fn cmd65_loopend(&mut self, pi: usize) -> bool {
        let ptr_diff = self.cmdload16(pi, false);
        let target = self.parts[pi].current_ptr as i32 + ptr_diff as i32 - 4;
        if target < 0 || target as usize >= self.datalen {
            self.parts[pi].current_ptr = 0xffff;
        } else if self.data[target as usize] == 1 {
            self.parts[pi].current_ptr =
                self.parts[pi].current_ptr.wrapping_add(ptr_diff);
            let cp = self.parts[pi].current_ptr as usize;
            if cp >= 4 && cp < self.data.len() + 1 {
                let src = cp.wrapping_sub(1);
                let dst = cp.wrapping_sub(4);
                if src < self.data.len() && dst < self.data.len() {
                    let v = self.data[src];
                    self.data[dst] = v;
                }
            }
        }
        true
    }

    /// cmd 0x74: loop-point jump / part end.
    fn cmd74_loop(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let part_bit = self.parts[pi].part_bit;
        self.part_loop_bit &= !part_bit;
        if self.part_loop_bit == 0 {
            self.loop_dec = self.loop_dec.wrapping_sub(1);
            if self.loop_dec == 0 {
                self.looped = true;
            }
            self.loop_cnt = self.loop_cnt.wrapping_add(1);
            self.part_loop_bit = self.part_playing_bit;
        }
        let ptr = self.parts[pi].loop_ptr;
        if ptr != 0xffff {
            if self.trace_events {
                self.event_trace.push((
                    self.fm_time,
                    pi as u8,
                    4,
                    (ptr & 0xff) as u8,
                    (ptr >> 8) as u8,
                ));
            }
            self.parts[pi].current_ptr = ptr;
            return true;
        }
        // Part finished: drop it from the playing set.
        if self.trace_events {
            self.event_trace.push((self.fm_time, pi as u8, 5, 0, 0));
        }
        self.part_loop_bit &= !part_bit;
        self.part_playing_bit &= !part_bit;
        if self.part_playing_bit == 0 {
            self.stopped = true;
            self.looped = true;
        }
        self.parts[pi].prev_note = 0x61;
        self.parts[pi].status.off = true;
        if self.parts[pi].ssg {
            self.parts[pi].actual_vol = 0;
        }
        self.keyoff(pi, chip);
        false
    }

    /// cmd 0x75: LFO on/off (bit 6 sets) or FM3 EON/EOFF.
    fn cmd75_lfo(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let val = self.cmdload(pi, false);
        if val & 0x80 != 0 {
            let set = val & 0x40 != 0;
            if val & 0x01 != 0 {
                self.parts[pi].lfo_f.e = set;
            }
            if val & 0x02 != 0 {
                self.parts[pi].lfo_f.w = set;
            }
            if val & 0x04 != 0 {
                self.parts[pi].lfo_f.a = set;
            }
            if val & 0x08 != 0 {
                self.parts[pi].lfo_f.r = set;
            }
            if val & 0x10 != 0 {
                self.parts[pi].lfo_f.q = set;
            }
            if val & 0x20 != 0 {
                self.parts[pi].lfo_f.p = set;
            }
            if !set {
                let note = self.parts[pi].prev_note;
                self.parts[pi].actual_freq = if self.parts[pi].ssg {
                    self.ssg_freq(&self.parts[pi], note)
                } else {
                    self.fm_freq(note)
                };
                self.parts[pi].prev_freq = 0;
            } else if self.parts[pi].lfo_f.e {
                self.parts[pi].lfo_f.a = false;
            }
        } else {
            // FM3 EON/EOFF + per-operator SE frequency offsets.
            if val & 0x40 != 0 {
                self.timer_ch3 |= 0x40;
                if val & 0x20 != 0 {
                    for i in 0..4 {
                        self.ch3_se_freqdiff[i] = self.cmdload(pi, false) as i8;
                    }
                }
            } else {
                self.timer_ch3 &= 0x3f;
            }
            self.set_timer_ch3(chip);
        }
        true
    }

    /// `fmp_cmd_lfo` shared body for commands 0x76-0x78.
    ///
    /// Five single-byte operands: delay, speed, rate (signed), depth,
    /// waveform. The hardware rip pins the layout down: FM1 of YUNO "Search"
    /// (`76 08 01 12 03 05`) is delay=8, speed=1, rate=0x12, depth=3,
    /// waveform=5, so `init_lfo` derives `rate2 = rate * depth = 54` and FM1
    /// gets the rip's gentle block1/block2 vibrato. Reading rate as a 16-bit
    /// value instead (0x0312 = 786) drove the LFO ~14x too wide, and the
    /// octave fix then ratcheted FM1 two octaves up on sustained notes.
    /// Unlike an earlier port that only stored the parameters and relied on
    /// command 0x75 to enable the LFO, this matches the reference: C's
    /// `fmp_cmd76_lfo_p` sets `part->lfo_f.p = true` and the shared
    /// `fmp_cmd_lfo` reloads the counters via `fmp_part_init_lfo_pqr`.
    /// YUNO_13's FM1-6 configure the pitch LFO with `76` alone (no preceding
    /// `75`), so without the enable here the vibrato never started until a
    /// later `75 e0` happened to set `lfo_f.p` via bit 5.
    fn cmd_lfo_param(&mut self, pi: usize, cmd: u8) -> bool {
        let idx = match cmd {
            0x76 => 0,
            0x77 => 1,
            _ => 2,
        };
        let delay = self.cmdload(pi, false);
        let speed = self.cmdload(pi, false);
        let rate_b = self.cmdload(pi, false);
        let mut rate = if rate_b & 0x80 != 0 {
            (rate_b as u16) | 0xff00
        } else {
            rate_b as u16
        };
        let depth = self.cmdload(pi, false);
        let waveform = self.cmdload(pi, false);
        if waveform == 6 {
            // `fmp_cmd_lfo`: RANDOM scales rate into the low-byte*depth range.
            rate = (rate & 0xff) * depth as u16;
        }
        self.parts[pi].lfo[idx] = FmpLfo {
            delay,
            speed,
            rate,
            rate2: rate,
            depth,
            waveform,
            ..FmpLfo::default()
        };
        // `fmp_cmd76_lfo_p`/`fmp_cmd77_lfo_q`/`fmp_cmd78_lfo_r` enable the
        // LFO directly; `fmp_cmd_lfo` then marks a pending fnum reset for the
        // next key-on (`lfo_f.lfo`, consumed in `keyon`) and reloads the
        // counters.
        match idx {
            0 => self.parts[pi].lfo_f.p = true,
            1 => self.parts[pi].lfo_f.q = true,
            _ => self.parts[pi].lfo_f.r = true,
        }
        self.parts[pi].lfo_f.lfo = true;
        self.init_lfo_pqr(pi);
        true
    }

    /// cmd 0x79 (FM): amplitude/volume LFO parameters.
    fn cmd79_lfo_a_fm(&mut self, pi: usize) -> bool {
        self.parts[pi].lfo_f.a = true;
        self.parts[pi].lfo_f.e = false;
        let v = self.cmdload(pi, false);
        self.parts[pi].fm.alfo_delay = v;
        self.parts[pi].fm.alfo_delay_cnt = v;
        let v = self.cmdload(pi, false);
        self.parts[pi].fm.alfo_speed = v;
        self.parts[pi].fm.alfo_speed_cnt = v;
        let v = self.cmdload(pi, false);
        self.parts[pi].fm.alfo_rate = v;
        self.parts[pi].fm.alfo_rate_orig = v;
        let v = self.cmdload(pi, false);
        self.parts[pi].fm.alfo_depth = v;
        self.parts[pi].fm.alfo_depth_cnt = v;
        true
    }

    /// cmd 0x79 (SSG): envelope parameters.
    fn cmd79_env_ssg(&mut self, pi: usize, chip: &mut Opna) -> bool {
        for i in 0..6 {
            self.parts[pi].ssg_state.envbak[i] = self.cmdload(pi, false);
        }
        self.ssg_env_reset(pi);
        self.ssg_ppz_update(pi);
        let _ = chip;
        true
    }

    /// cmd 0x71 (FM): load a 25-byte tone (patch) from the tone table.
    fn cmd71_tone_fm(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let tone = self.cmdload(pi, false);
        self.parts[pi].tone = tone;
        let slot_mask = self.parts[pi].fm.slot_mask;
        for i in 0..4usize {
            if slot_mask & (1 << i) != 0 {
                continue;
            }
            let part = self.parts[pi];
            fm_reg_write(chip, &part, OPNA_SLRR + 4 * i as u16, 0x0f);
        }
        for i in 0..4 {
            self.parts[pi].fm.slot_rel_vol[i] = 0;
        }
        let base = (self.hdr.fmtoneptr as usize).wrapping_add((tone as usize) * 25);
        for i in 0..4 {
            self.parts[pi].fm.tone_tl[i] = self.rd(base + 4 + i);
        }
        for p in 0..6usize {
            for s in 0..4usize {
                if slot_mask & (1 << s) != 0 {
                    continue;
                }
                let v = self.rd(base + p * 4 + s);
                let part = self.parts[pi];
                fm_reg_write(chip, &part, OPNA_DTMUL + (p as u16) * 0x10 + 4 * s as u16, v);
            }
        }
        let mut fbalg = self.rd(base + 0x18);
        if self.parts[pi].fm_3 && slot_mask & 1 != 0 {
            fbalg = (fbalg & 0x38) | (self.fm3_alg & 0x07);
        }
        {
            let part = self.parts[pi];
            fm_reg_write(chip, &part, OPNA_FBALG, fbalg);
        }
        if self.parts[pi].fm_3 {
            self.fm3_alg = fbalg & 0x07;
        }
        let alg = (fbalg & 0x7) as usize;
        self.parts[pi].fm.slot_vol_mask = ALG_VOL_TBL[alg];
        self.fm_vol_write(pi, chip);
        true
    }

    /// cmd 0x73 (SSG): noise frequency.
    fn cmd73_noise_ssg(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let val = self.cmdload(pi, false);
        self.parts[pi].ssg_state.env_noise = true;
        if val & 0x80 != 0 {
            self.parts[pi].ssg_state.env_noise = false;
        } else {
            self.ssg_noise_freq = val;
            wr(chip, 0x06, val);
        }
        let _ = pi;
        true
    }

    /// cmd 0x7c (SSG): load SSG tone (envelope backup).
    fn cmd7c_tone_ssg(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let tone = self.cmdload(pi, false);
        self.parts[pi].tone = tone;
        let ssgtoneptr = self.hdr.ssgtoneptr;
        if ssgtoneptr != 0xffff {
            let base = (ssgtoneptr as usize).wrapping_add((tone as usize) * 6);
            if self.datalen >= base + 6 {
                for i in 0..6 {
                    self.parts[pi].ssg_state.envbak[i] = self.rd(base + i);
                }
            }
        }
        self.ssg_ppz_update(pi);
        self.ssg_env_reset(pi);
        let _ = chip;
        true
    }

    /// cmd 0x7c (FM): LFO/HLFO/slot-mask/pan commands.
    fn cmd7c_lfo_pan_fm(&mut self, pi: usize, chip: &mut Opna) -> bool {
        let val1 = self.cmdload(pi, false);
        if val1 & 0x01 != 0 {
            // HLFO
            let val2 = self.cmdload(pi, false);
            let val3 = self.cmdload(pi, false);
            if val3 & 0x80 != 0 {
                if val3 & 0x20 != 0 {
                    // HLFO delay
                    self.parts[pi].fm.hlfo_delay = val2;
                } else {
                    // HLFO on/off
                    let v = ((val3 & 0x7f) >> 3) & 0x07;
                    self.parts[pi].fm.hlfo_freq &= 0xf7;
                    self.parts[pi].fm.hlfo_freq |= v;
                    wr(chip, 0x22, self.parts[pi].fm.hlfo_freq);
                    if v == 0 {
                        self.parts[pi].fm.pan_ams_pms &= 0xc0;
                        let part = self.parts[pi];
                        fm_reg_write(chip, &part, OPNA_LRAMSPMS, part.fm.pan_ams_pms);
                    }
                }
            } else {
                // HLFO parameters. Divergence from the reference: it also
                // loads a fourth operand (hlfo_apms) here, but the hardware
                // rip shows the real driver consumes only val1/val2/val3 in
                // this branch — YUNO_22B FM1's `7c 07 72 06` is followed by
                // a rest-24 + note-61 that the rip plays; loading a fourth
                // operand swallows the rest marker and desyncs the stream
                // (FM1 then plays note 24 instead of 61).
                self.parts[pi].fm.hlfo_delay = val2;
                self.parts[pi].fm.hlfo_freq = val3 | 0x08;
            }
        } else if val1 & 0x02 != 0 {
            // W (volume) LFO settings
            self.parts[pi].lfo_f.w = true;
            let val = self.cmdload(pi, false);
            self.parts[pi].fm.wlfo_delay = val;
            self.parts[pi].fm.wlfo_delay_cnt = val;
            let val = self.cmdload(pi, false);
            self.parts[pi].fm.wlfo_speed = val;
            self.parts[pi].fm.wlfo_speed_cnt = val;
            let val = self.cmdload(pi, false);
            self.parts[pi].fm.wlfo_rate = val;
            self.parts[pi].fm.wlfo_rate_orig = val;
            self.parts[pi].fm.wlfo_rate_curr = 0;
            let val = self.cmdload(pi, false);
            self.parts[pi].fm.wlfo_depth = val;
            self.parts[pi].fm.wlfo_depth_cnt = val;
            let val = self.cmdload(pi, false);
            self.parts[pi].fm.wlfo_sync = val;
        } else if val1 & 0x04 != 0 {
            // Slot mask (FM3 family)
            let val = self.cmdload(pi, false);
            self.timer_ch3 |= 0x40;
            if val == 0xff {
                self.keyoff(pi, chip);
                self.timer_ch3 &= 0x3f;
            }
            self.parts[pi].fm.slot_mask = val;
        } else {
            // PAN
            self.parts[pi].fm.pan_ams_pms &= 0x3f;
            self.parts[pi].fm.pan_ams_pms |= val1;
            if self.parts[pi].fm_3 {
                // FM3-family parts share the pan word (reference updates all
                // EX parts too; here only FM3 itself exists).
                for q in [2usize] {
                    self.parts[q].fm.pan_ams_pms &= 0x3f;
                    self.parts[q].fm.pan_ams_pms |= val1;
                }
            }
            let part = self.parts[pi];
            fm_reg_write(chip, &part, OPNA_LRAMSPMS, part.fm.pan_ams_pms);
        }
        true
    }

    /// cmd 0xe2/0xe3: per-operator relative volume set/add (FM only).
    /// (`fmp_part_cmd_exec2`.)
    fn cmd_exec2(&mut self, pi: usize, cmd: u8, chip: &mut Opna) -> bool {
        if self.parts[pi].ssg || cmd > 0xe3 {
            self.parts[pi].current_ptr = 0xffff;
            return false;
        }
        let val = self.cmdload(pi, false);
        let mask = self.cmdload(pi, false);
        if cmd == 0xe2 {
            for i in 0..4 {
                if mask & (1 << i) != 0 {
                    self.parts[pi].fm.slot_rel_vol[i] = val;
                }
            }
        } else {
            for i in 0..4 {
                if mask & (1 << i) == 0 {
                    continue;
                }
                let mut svol = self.parts[pi].fm.slot_rel_vol[i] as i32 + val as i32;
                if svol > 0x7f {
                    svol = if val & 0x80 != 0 { 0 } else { 0x7f };
                }
                self.parts[pi].fm.slot_rel_vol[i] = svol as u8;
            }
        }
        self.update_slot_rel_vol(pi, chip);
        true
    }

    // ---- part stream interpreter ---------------------------------------------

    /// `fmp_part_cmd`: advance one part's stream (sync state machine).
    fn part_cmd(&mut self, pi: usize, chip: &mut Opna) {
        if self.parts[pi].sync > 1 {
            return;
        }
        if self.parts[pi].sync == 1 {
            if self.parts[pi].keyon_delay_cnt != 0 {
                self.parts[pi].keyon_delay_cnt =
                    self.parts[pi].keyon_delay_cnt.wrapping_sub(1);
                if self.parts[pi].keyon_delay_cnt == 0 {
                    self.keyon_pre(pi);
                }
            }
            if !self.parts[pi].status.tie && !self.parts[pi].status.rest {
                if self.parts[pi].tonelen_cnt != 0
                    && self.parts[pi].tonelen_cnt == self.parts[pi].gate_cmp
                {
                    self.keyoff_q(pi, chip);
                }
            }
            if self.parts[pi].status.pitchbend {
                self.pit(pi);
            }
            // C: `if (--tonelen_cnt) return;` — decrement first, then check.
            // A zero length wraps to 255 and runs a full 256 ticks before
            // ending (confirmed by the rip: a len-0 tied note lasts 256).
            self.parts[pi].tonelen_cnt = self.parts[pi].tonelen_cnt.wrapping_sub(1);
            if self.parts[pi].tonelen_cnt != 0 {
                return;
            }
            if !self.parts[pi].status.tie {
                self.keyoff(pi, chip);
                self.parts[pi].status.pitchbend = false;
            } else {
                self.parts[pi].status.slur = false;
                self.parts[pi].status.tie = false;
                self.parts[pi].status.tie_cont = true;
            }
        }
        self.parts[pi].sync = 1;
        loop {
            let cmd = self.cmdload(pi, false);
            if cmd & 0x80 == 0 {
                if cmd >= 0x62 {
                    if !self.cmd_exec(pi, cmd, chip) {
                        return;
                    }
                    continue;
                }
                let len = self.cmdload(pi, false);
                self.note_event(pi, cmd, len, chip);
                return;
            }
            let masked = cmd & 0x7f;
            if masked >= 0x62 {
                if !self.cmd_exec2(pi, masked | 0x80, chip) {
                    return;
                }
                continue;
            }
            let len = self.parts[pi].default_len;
            self.note_event(pi, masked, len, chip);
            return;
        }
    }

    /// Note/rest handling shared by both stream forms (the tail of
    /// `fmp_part_cmd`'s parse loop).
    fn note_event(&mut self, pi: usize, cmd: u8, len: u8, chip: &mut Opna) {
        self.parts[pi].tonelen_cnt = len;
        self.parts[pi].tonelen = len;
        if cmd == 0x61 {
            // rest
            if self.trace_events {
                self.event_trace.push((self.fm_time, pi as u8, 3, 0x61, len));
            }
            self.parts[pi].status.tie = false;
            self.parts[pi].status.pitchbend = false;
            self.parts[pi].status.tie_cont = false;
            self.parts[pi].status.rest = true;
            self.keyoff(pi, chip);
            return;
        }
        let note = cmd.wrapping_add(self.parts[pi].note_diff);
        self.parts[pi].status.rest = false;
        if self.trace_events {
            self.event_trace
                .push((self.fm_time, pi as u8, 2, note, len));
        }
        // Divergence from the reference: the reference calls keyon_pre
        // unconditionally, but the hardware rip shows a tied continuation
        // (tie_cont) continues the running voice WITHOUT re-keying — even
        // when the pitch changes. YUNO152B FM1's tied 24->25->32 sequence
        // is one key-on with mid-voice fnum updates (6+6+12 = 24 ticks),
        // not three key-ons. The frequency still updates via lfo_sync.
        let tied = self.parts[pi].status.tie_cont;
        let pitch_changed = note != self.parts[pi].prev_note;
        if self.trace_events {
            // Kind 6: tie decision for this note. a = flags: bit0 tied
            // (tie_cont), bit1 pitch changed vs prev_note, bit2 slur.
            // b = note. Kind 7 immediately follows with a = tone.
            let mut flags = 0u8;
            if tied {
                flags |= 1;
            }
            if pitch_changed {
                flags |= 2;
            }
            if self.parts[pi].status.slur {
                flags |= 4;
            }
            self.event_trace
                .push((self.fm_time, pi as u8, 6, flags, note));
            self.event_trace
                .push((self.fm_time, pi as u8, 7, self.parts[pi].tone, 0));
        }
        if !tied || pitch_changed {
            self.parts[pi].status.lfo_sync = true;
            self.parts[pi].status.tie_cont = false;
            if self.parts[pi].status.slur {
                self.keyoff(pi, chip);
            }
            if !tied {
                self.parts[pi].keyon_delay_cnt = self.parts[pi].keyon_delay;
                if self.parts[pi].keyon_delay == 0 {
                    self.keyon_pre(pi);
                }
            }
        }
        self.parts[pi].prev_note = note;
        self.notes[pi] = self.notes[pi].wrapping_add(1);
    }

    // ---- rhythm part ------------------------------------------------------------

    /// `fmp_part_cmd_rhythm`: rhythm-part stream (drum key-ons + commands).
    fn part_cmd_rhythm(&mut self, chip: &mut Opna) {
        if self.rhythm.sync > 1 {
            return;
        }
        if self.rhythm.sync == 1 {
            // C: `if (--rhythm->len_cnt) return;` — decrement first, then
            // check (fmp_part_cmd_rhythm). Checking first and decrementing
            // after runs one extra tick per drum, dragging the whole rhythm
            // part (a len-6 note became 7 ticks: 0.1696s vs the rip's 0.145s).
            self.rhythm.len_cnt = self.rhythm.len_cnt.wrapping_sub(1);
            if self.rhythm.len_cnt != 0 {
                return;
            }
        }
        loop {
            self.rhythm.sync = 1;
            let cmd = self.cmdload(0, true);
            if cmd & 0x80 != 0 {
                if cmd & 0x40 != 0 {
                    // total level
                    self.rhythm.tl_volume = cmd & 0x3f;
                    wr(chip, 0x11, self.rhythm.tl_volume);
                } else if cmd & 0x20 != 0 {
                    // pan
                    let pan = (cmd & 0x18) << 3;
                    let ch = (cmd & 0x07) as usize;
                    self.rhythm.pans[ch] = pan;
                    wr(chip, 0x18 + ch as u16, self.rhythm.pans[ch] | self.rhythm.volumes[ch]);
                } else if cmd == 0x90 {
                    self.rhythm.default_len = self.cmdload(0, true);
                } else if cmd == 0x91 {
                    if !self.cmd64_loop_rhythm() {
                        return;
                    }
                } else if cmd == 0x92 {
                    self.cmd65_loopend_rhythm();
                } else if cmd == 0x93 {
                    if !self.cmd74_loop_rhythm(chip) {
                        return;
                    }
                } else if cmd == 0x94 {
                    if self.rhythm.tl_volume < 0x3f {
                        self.rhythm.tl_volume = self.rhythm.tl_volume.wrapping_add(1);
                        wr(chip, 0x11, self.rhythm.tl_volume);
                    }
                } else if cmd == 0x95 {
                    if self.rhythm.tl_volume != 0 {
                        self.rhythm.tl_volume = self.rhythm.tl_volume.wrapping_sub(1);
                        wr(chip, 0x11, self.rhythm.tl_volume);
                    }
                } else {
                    match cmd & 0xf8 {
                        0x88 => {
                            let ch = (cmd & 0x07) as usize;
                            let mut vol = self.rhythm.volumes[ch].wrapping_add(1);
                            if vol & 0xe0 != 0 {
                                vol = 0x1f;
                            }
                            self.rhythm.volumes[ch] = vol;
                            wr(chip, 0x18 + ch as u16, self.rhythm.pans[ch] | vol);
                        }
                        0x98 => {
                            let ch = (cmd & 0x07) as usize;
                            let mut vol = self.rhythm.volumes[ch].wrapping_sub(1);
                            if vol & 0xe0 != 0 {
                                vol = 0;
                            }
                            self.rhythm.volumes[ch] = vol;
                            wr(chip, 0x18 + ch as u16, self.rhythm.pans[ch] | vol);
                        }
                        _ => {
                            // 0x80 family (and the 0x96/0x97/0xa0+ leftovers):
                            // per-drum volume
                            let ch = (cmd & 0x07) as usize;
                            let vol = self.cmdload(0, true);
                            self.rhythm.volumes[ch] = vol;
                            wr(chip, 0x18 + ch as u16, self.rhythm.pans[ch] | vol);
                        }
                    }
                }
                continue;
            }
            // Drum key-on: ADPCM-A register 0x10, channel bitmask.
            wr(chip, 0x10, cmd & self.rhythm.mask);
            self.drum_keys = self.drum_keys.wrapping_add(1);
            self.rhythm.len_cnt = if cmd & 0x40 != 0 {
                self.rhythm.default_len
            } else {
                self.cmdload(0, true)
            };
            if self.trace_events {
                self.event_trace
                    .push((self.fm_time, 9, 8, cmd & 0x3f, self.rhythm.len_cnt));
            }
            return;
        }
    }

    /// cmd 0x64 on the rhythm part.
    fn cmd64_loop_rhythm(&mut self) -> bool {
        let loop_n = self.cmdload(0, true);
        let n = loop_n.wrapping_sub(1);
        if n != 0 {
            let idx = self.rhythm.part.current_ptr as usize;
            let at = idx.wrapping_sub(1);
            if at < self.data.len() {
                self.data[at] = n;
            }
            let ptr_diff = self.cmdload16(0, true);
            self.rhythm.part.current_ptr =
                self.rhythm.part.current_ptr.wrapping_sub(ptr_diff);
        } else {
            self.rhythm.part.current_ptr = self.rhythm.part.current_ptr.wrapping_add(3);
            let cp = self.rhythm.part.current_ptr as usize;
            if cp < self.data.len() {
                let src = cp.wrapping_sub(1);
                let dst = cp.wrapping_sub(4);
                if src < self.data.len() && dst < self.data.len() {
                    let v = self.data[src];
                    self.data[dst] = v;
                }
            }
        }
        true
    }

    /// cmd 0x65 on the rhythm part.
    fn cmd65_loopend_rhythm(&mut self) {
        let ptr_diff = self.cmdload16(0, true);
        let target = self.rhythm.part.current_ptr as i32 + ptr_diff as i32 - 4;
        if target < 0 || target as usize >= self.datalen {
            self.rhythm.part.current_ptr = 0xffff;
        } else if self.data[target as usize] == 1 {
            self.rhythm.part.current_ptr =
                self.rhythm.part.current_ptr.wrapping_add(ptr_diff);
            let cp = self.rhythm.part.current_ptr as usize;
            let src = cp.wrapping_sub(1);
            let dst = cp.wrapping_sub(4);
            if src < self.data.len() && dst < self.data.len() {
                let v = self.data[src];
                self.data[dst] = v;
            }
        }
    }

    /// cmd 0x74 on the rhythm part.
    fn cmd74_loop_rhythm(&mut self, chip: &mut Opna) -> bool {
        let part_bit = self.rhythm.part.part_bit;
        self.part_loop_bit &= !part_bit;
        if self.part_loop_bit == 0 {
            self.loop_dec = self.loop_dec.wrapping_sub(1);
            if self.loop_dec == 0 {
                self.looped = true;
            }
            self.loop_cnt = self.loop_cnt.wrapping_add(1);
            self.part_loop_bit = self.part_playing_bit;
        }
        let ptr = self.rhythm.part.loop_ptr;
        if ptr != 0xffff {
            self.rhythm.part.current_ptr = ptr;
            return true;
        }
        self.part_loop_bit &= !part_bit;
        self.part_playing_bit &= !part_bit;
        if self.part_playing_bit == 0 {
            self.stopped = true;
            self.looped = true;
        }
        self.rhythm.status = 1;
        let _ = chip;
        false
    }

    // ---- tick engine ------------------------------------------------------------

    /// `fmp_timerb`: one Timer B interrupt.
    fn timerb_tick(&mut self, chip: &mut Opna) {
        self.fm_time += self.timerb_period();
        self.set_tempo(chip);
        if self.clock_divider == 1 {
            self.clock_divider = 10;
            self.total_clocks = self.total_clocks.wrapping_add(1);
        } else {
            self.clock_divider = self.clock_divider.wrapping_sub(1);
        }
        for pi in 0..6 {
            if self.parts[pi].status.off {
                continue;
            }
            self.part_cmd(pi, chip);
            self.part_fm(pi, chip);
        }
        for pi in 6..9 {
            if self.parts[pi].status.off {
                continue;
            }
            self.part_cmd(pi, chip);
            self.part_ssg(pi, chip);
        }
        if self.rhythm.status == 0 {
            self.part_cmd_rhythm(chip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freq_tables_match_reference() {
        // Spot values from fmp_fm_freq / fmp_part_ssg_freq in the reference.
        assert_eq!(FM_FREQTAB[0], 0x026a);
        assert_eq!(FM_FREQTAB[11], 0x048f);
        assert_eq!(SSG_FREQTAB[0], 0x0ee8);
        assert_eq!(SSG_FREQTAB[11], 0x07e6);
    }

    #[test]
    fn fm_freq_note_48_is_c4() {
        // note 48 = C, octave 4: fnum 0x26a, block 4 -> the opna chip's
        // formula gives ~261.8 Hz (verified in the chip regression test).
        let d = Driver::load(&synth_module()).unwrap();
        let f = d.fm_freq(48);
        assert_eq!(f & 0x7ff, 0x26a);
        assert_eq!((f >> 11) & 7, 4);
    }

    #[test]
    fn lfo_gate_and_triangle_match_hardware_rip() {
        // YUNO_36.M86 ("Search") FM1: `76 08 01 12 03 05` = delay 8,
        // speed 1, rate 0x12, depth 3, waveform 5. The hardware rip writes
        // a new fnum every tick after the delay, and the triangle runs in
        // groups of `depth` steps per direction (first group depth>>1):
        // from 4714 the rip-driven ramp is +54 -54 -54 -54 +54 +54 +54 -54.
        let mut d = Driver::load(&synth_module()).unwrap();
        d.parts[0].lfo[0] = FmpLfo {
            delay: 8,
            speed: 1,
            rate: 0x12,
            depth: 3,
            waveform: 5,
            ..FmpLfo::default()
        };
        d.parts[0].lfo[0] = d.init_lfo(&d.parts[0].lfo[0]);
        d.parts[0].actual_freq = 4714;
        let mut got = Vec::new();
        for _ in 0..16 {
            d.lfo_calc(0, 0);
            got.push(d.parts[0].actual_freq);
        }
        // Calls 1-8 are the delay; steps start at call 9.
        assert_eq!(&got[..8], &[4714u16; 8]);
        assert_eq!(&got[8..], &[4768, 4714, 4660, 4606, 4660, 4714, 4768, 4714]);
    }

    #[test]
    fn lfo_speed_gates_steps() {
        // speed=2 steps once every 2 ticks after the delay (the gate reloads
        // speed-1; speed=1 — pinned by the Search rip — steps every tick).
        let mut d = Driver::load(&synth_module()).unwrap();
        d.parts[0].lfo[0] = FmpLfo {
            delay: 1,
            speed: 2,
            rate: 0x12,
            depth: 3,
            waveform: 5,
            ..FmpLfo::default()
        };
        d.parts[0].lfo[0] = d.init_lfo(&d.parts[0].lfo[0]);
        d.parts[0].actual_freq = 0;
        let mut prev = 0u16;
        let mut step_ticks = Vec::new();
        for t in 1..=12u32 {
            d.lfo_calc(0, 0);
            let f = d.parts[0].actual_freq;
            if f != prev {
                step_ticks.push(t);
            }
            prev = f;
        }
        assert_eq!(step_ticks, vec![2, 4, 6, 8, 10, 12]);
    }

    #[test]
    fn pitch_bend_speed_one_steps_every_tick() {
        // YUNO_13 "14 Activation" FM1 glissando: `68 note delay=0x0e speed=1
        // rate=0xce` ramps the fnum down by 50 once per Timer B tick (the rip
        // writes 0xa0 every ~17.9 ms). C's `fmp_part_pit` decrements the delay
        // FIRST (`if (--pit.delay) return;`), so delay=1 falls through every
        // tick. The check-then-decrement port made delay=1 step only every
        // second tick, halving the ramp's write count.
        let mut d = Driver::load(&synth_module()).unwrap();
        d.parts[0].pit = Pit {
            target_note: 0x0c,
            target_freq: d.fm_freq(0x0c),
            delay: 1,
            speed: 1,
            speed_cnt: 1,
            rate: 0xce, // -50
        };
        d.parts[0].actual_freq = 0x14a1;
        d.parts[0].status.pitchbend = true;
        let mut steps = Vec::new();
        for _ in 0..6 {
            let before = d.parts[0].actual_freq;
            d.pit(0);
            if d.parts[0].actual_freq != before {
                steps.push(d.parts[0].actual_freq);
            }
        }
        // delay=1, speed=1: a step on every one of the 6 ticks.
        assert_eq!(steps.len(), 6, "speed=1 bend must step every tick");
        // Each step is exactly -50 (0xce sign-extended) until the target.
        assert_eq!(steps[0], 0x14a1u16.wrapping_sub(50));
        assert_eq!(steps[1], 0x14a1u16.wrapping_sub(100));
    }

    #[test]
    fn part_fm_lfo_write_lands_in_step_tick() {
        // Full-path check of the Search FM1 vibrato: the stepped fnum must
        // be written in the SAME tick as the step (part_lfo runs before the
        // write), and the octave fix must wrap it (4660 -> 3229 at f10 <
        // 0x26a). Rip: key-on 4714, then after delay=8 ticks
        // 4768 4714 3229 3175 3229 3283 4768 ... one write per tick.
        let mut d = Driver::load(&synth_module()).unwrap();
        let mut chip = Opna::new();
        d.flags_octave_fix = true;
        d.trace_freq = true;
        d.parts[0].lfo[0] = FmpLfo {
            delay: 8,
            speed: 1,
            rate: 0x12,
            depth: 3,
            waveform: 5,
            ..FmpLfo::default()
        };
        d.parts[0].lfo_f.p = true;
        d.parts[0].prev_note = 24;
        d.parts[0].status.lfo_sync = true;
        d.part_fm(0, &mut chip); // key-on tick: init + write 4714
        assert_eq!(d.freq_trace.last().map(|e| e.2), Some(4714));
        d.freq_trace.clear();
        for _ in 0..7 {
            d.part_fm(0, &mut chip); // delay drains: no writes
        }
        assert!(d.freq_trace.is_empty(), "delay ticks wrote fnum");
        let expected = [4768u16, 4714, 3229, 3175, 3229, 3283, 4768, 4714];
        for want in expected {
            d.part_fm(0, &mut chip);
            assert_eq!(d.freq_trace.last().map(|e| e.2), Some(want));
        }
    }

    #[test]
    fn bare_lfo_param_command_starts_vibrato() {
        // YUNO_13/YUNO_06-style stream: FM1 configures the pitch LFO with a
        // bare `76` (no preceding `75`). The old port only stored the
        // parameters, so `lfo_f.p` stayed false and the LFO never stepped —
        // the hardware rip shows per-tick fnum writes for such parts (e.g.
        // "14 Activation" reg 0x1a0 every ~18 ms). C's `fmp_cmd76_lfo_p`
        // enables `lfo_f.p`, and `fmp_cmd_lfo` reloads the counters.
        let mut data = synth_module();
        // FM1 stream at 0x60: `76 delay=4 speed=1 rate=3 depth=3 wf=5`,
        // tone 0, note C (0x0c) len 64, then loop back to the note.
        data[0x60..0x6b].copy_from_slice(&[
            0x76, 0x04, 0x01, 0x03, 0x03, 0x05, // P-LFO params (bare enable)
            0x71, 0x00, // tone 0
            0x0c, 0x40, // note C, 64 ticks
            0x74, // loop
        ]);
        data[0x16..0x18].copy_from_slice(&0x68u16.to_le_bytes()); // loop -> note
        let mut d = Driver::load(&data).unwrap();
        let mut chip = Opna::new();
        d.trace_freq = true;
        // Default tempo (~64 ticks/s at timerb 0xca); render 2 s so the
        // 64-tick note loops at least once.
        let rate = 22050u32;
        d.render(&mut chip, rate * 2, rate);
        assert!(d.parts[0].lfo_f.p, "bare `76` must enable the pitch LFO");
        // speed=1 steps every tick after the 4-tick delay: the note spans
        // 64 ticks, so expect dozens of vibrato fnum writes per loop. The
        // parameter-storing-only port produced one write per note.
        assert!(
            d.freq_trace.len() >= 40,
            "expected per-tick vibrato writes, got {}",
            d.freq_trace.len()
        );
    }

    #[test]
    fn lfo_param_random_waveform_rescales_rate() {
        // `fmp_cmd_lfo`: waveform 6 (RANDOM) rescales `rate = (rate & 0xff)
        // * depth`, sets `lfo_f.lfo` (pending fnum reset consumed by the next
        // key-on), and reloads the P/Q/R counters via `fmp_part_init_lfo_pqr`.
        let mut data = synth_module();
        data[0x80..0x85].copy_from_slice(&[0x04, 0x01, 0x81, 0x03, 0x06]);
        let mut d = Driver::load(&data).unwrap();
        d.parts[0].current_ptr = 0x80;
        d.cmd_lfo_param(0, 0x76);
        assert!(d.parts[0].lfo_f.p, "`76` must enable the P LFO");
        assert!(
            d.parts[0].lfo_f.lfo,
            "fmp_cmd_lfo sets the pending fnum reset"
        );
        let lfo = d.parts[0].lfo[0];
        assert_eq!(lfo.delay, 4);
        assert_eq!(lfo.speed, 1);
        assert_eq!(lfo.rate, 0x81u16 * 3, "RANDOM rescales rate by depth");
        assert_eq!(lfo.depth, 3);
        assert_eq!(lfo.waveform, 6);
        // init_lfo: RANDOM zeroes rate2; the delay counter reloads.
        assert_eq!(lfo.rate2, 0);
        assert_eq!(lfo.delay_cnt, 4);
        assert_eq!(lfo.depth_cnt, 3 >> 1);
    }

    /// Minimal playable module for tests: FM1 with a tone + a long looping
    /// note. The tone table is 6 rows x 4 slots (DT, TL, KS, AM, SR, SL)
    /// plus a feedback/algorithm byte — see `cmd71_tone_fm`.
    fn synth_module() -> Vec<u8> {
        let mut d = vec![0u8; 0x100];
        // unused parts absent
        for i in 1..10 {
            d[2 + 2 * i..4 + 2 * i].copy_from_slice(&0xffffu16.to_le_bytes());
        }
        // tone 0 at 0x2e: DT/MULT 4 (x2.0), TL 0x10, KS/AR 0x1f (fast
        // attack), AM/DR 0, SR 0, SL/RR 0x0f, alg 0 / feedback 6.
        d[0x2e..0x32].copy_from_slice(&[0x04; 4]); // DT
        d[0x32..0x36].copy_from_slice(&[0x10; 4]); // TL
        d[0x36..0x3a].copy_from_slice(&[0x1f; 4]); // KS/AR
        d[0x3a..0x3e].copy_from_slice(&[0x00; 4]); // AM/DR
        d[0x3e..0x42].copy_from_slice(&[0x00; 4]); // SR
        d[0x42..0x46].copy_from_slice(&[0x0f; 4]); // SL/RR
        d[0x46] = 0x30; // FB/ALG
        // FM1 stream at 0x60: tone 0, note C (0x0c) len 0x40, then 0x74
        // (loops back to the note byte at 0x62).
        d[0x60] = 0x71; // tone command
        d[0x61] = 0x00; // tone 0
        d[0x62] = 0x0c; // note: C
        d[0x63] = 0x40; // length 64 ticks (~1 s at the default tempo)
        d[0x64] = 0x74; // end -> loop_ptr
        // header
        let magic = 0xf0usize;
        d[0..2].copy_from_slice(&(magic as u16).to_le_bytes());
        d[2..4].copy_from_slice(&0x60u16.to_le_bytes()); // FM1
        d[0x16..0x18].copy_from_slice(&0x62u16.to_le_bytes()); // loop -> note
        d[0x2a] = 0x40;
        d[magic..magic + 4].copy_from_slice(b"ELF ");
        d
    }

    #[test]
    fn synth_module_plays_a_note() {
        let mut d = Driver::load(&synth_module()).unwrap();
        let mut chip = Opna::new();
        // Interleave render and generate in 100 ms blocks: the driver's chip
        // writes only reach the envelope generator when generate() clocks the
        // chip, so a key-on and its key-off must not share a block.
        let rate = 22050u32;
        let blk = 2205u32;
        let mut buf = [0i16; 22050 * 2];
        let mut pos = 0usize;
        let mut peak = 0i32;
        while pos + blk as usize <= buf.len() / 2 {
            d.render(&mut chip, blk, rate);
            chip.generate(&mut buf[pos * 2..(pos + blk as usize) * 2], blk);
            let b = buf[pos * 2..(pos + blk as usize) * 2]
                .iter()
                .map(|s| s.abs())
                .max()
                .unwrap_or(0);
            peak = peak.max(b as i32);
            pos += blk as usize;
        }
        assert!(peak > 0, "synth note produced silence");
    }

    /// The `0x6e` "poke" command loads a one-byte register port followed by a
    /// one-byte data value (`fmp_cmd6e_poke` reads two `fmp_part_cmdload`s).
    /// Reading the port as a 16-bit word desyncs the stream: the data byte is
    /// swallowed into the port and the *following command byte* parses as a
    /// bogus note. That was the YUNO_13 FM1 "repeated wrong note" bug — the
    /// poke's port byte (e.g. `0x48` = note 72) kept surfacing as a note.
    #[test]
    fn poke_consumes_one_byte_port() {
        let mut data = synth_module();
        // FM1 stream @0x60: tone 0, poke reg 0x40 <- 0x00, then note C len 0x40.
        data[0x60] = 0x71; // tone command
        data[0x61] = 0x00; // tone 0
        data[0x62] = 0x6e; // poke
        data[0x63] = 0x40; // port (one byte)
        data[0x64] = 0x00; // data
        data[0x65] = 0x0c; // note: C
        data[0x66] = 0x40; // length
        data[0x67] = 0x74; // end -> loop_ptr
        data[0x16..0x18].copy_from_slice(&0x65u16.to_le_bytes()); // loop -> note
        let mut d = Driver::load(&data).unwrap();
        let mut chip = Opna::new();
        let rate = 44100u32;
        let blk = rate / 4;
        let mut buf = [0i16; 44100 * 2];
        for i in 0..4 {
            d.render(&mut chip, blk, rate);
            chip.generate(&mut buf[i as usize * blk as usize * 2..(i as usize + 1) * blk as usize * 2], blk);
        }
        // Note C (12): fm_freq(12) = FM_FREQTAB[0] + 1<<11 = 0x26a + 0x800.
        // A two-byte port read would desync here and key on note 64 instead
        // (fm_freq = 0x2b0b), because the data byte 0x00 and the command byte
        // 0x0c get mis-consumed.
        let freq = d.keyon_trace.first().map(|e| e.2);
        assert_eq!(freq, Some(0xa6a), "poke desynced the stream");
    }

    /// Rhythm `len_cnt` decrements BEFORE the check (`fmp_part_cmd_rhythm`:
    /// `if (--rhythm->len_cnt) return;`). A len-6 drum note therefore spans
    /// exactly 6 ticks; checking first and decrementing after runs one extra
    /// tick per drum and drags the whole rhythm part off beat (YUNO_07B/11:
    /// drum spacing 0.1454s vs the rip's 0.1448s after the fix, 0.1696s
    /// before).
    #[test]
    fn rhythm_len_counts_down_before_next_hit() {
        let mut data = synth_module();
        // Rhythm part (header slot 9) stream @0x70: hit (mask 0x02) len 6,
        // hit (mask 0x01) len 6, end.
        data[0x14..0x16].copy_from_slice(&0x70u16.to_le_bytes()); // partptr[9]
        data[0x28..0x2a].copy_from_slice(&0x70u16.to_le_bytes()); // loopptr[9]
        data[0x70] = 0x02; // drum key-on, mask 0x02
        data[0x71] = 0x06; // length 6 ticks
        data[0x72] = 0x01; // drum key-on, mask 0x01
        data[0x73] = 0x06; // length 6 ticks
        data[0x74] = 0x93; // end
        let mut d = Driver::load(&data).unwrap();
        let mut chip = Opna::new();
        chip.set_trace_writes(true);

        // Tick 1: first hit; port 0x10 gets `cmd & mask` = 0x02.
        d.part_cmd_rhythm(&mut chip);
        assert_eq!(d.drum_keys, 1);
        assert_eq!(d.rhythm.len_cnt, 6);
        let keyon = chip
            .take_write_log()
            .iter()
            .find(|(_, a, _)| *a == 0x10)
            .map(|e| e.2);
        assert_eq!(keyon, Some(0x02), "drum key-on wrote the wrong mask");

        // Ticks 2-6: len_cnt counts 6 -> 1, no retrigger.
        for tick in 2..=6 {
            d.part_cmd_rhythm(&mut chip);
            assert_eq!(d.drum_keys, 1, "drum retriggered on tick {tick}");
        }
        assert_eq!(d.rhythm.len_cnt, 1);

        // Tick 7: --len_cnt hits 0, the next stream command parses.
        d.part_cmd_rhythm(&mut chip);
        assert_eq!(d.drum_keys, 2, "second drum did not fire 6 ticks later");
        assert_eq!(d.rhythm.len_cnt, 6);
    }

    /// Real-module smoke test (game data is git-ignored; env-gated).
    #[test]
    fn real_module_runs_without_panic() {
        let dir = match std::env::var("PMD_GAME_DIR") {
            Ok(d) => d,
            Err(_) => return,
        };
        let data = std::fs::read(format!("{dir}/YUNO152B.M86")).expect("read");
        let mut d = Driver::load(&data).unwrap();
        let mut chip = Opna::new();
        // 10 seconds — exercises every part dialect present in the module.
        d.render(&mut chip, 44100 * 10, 44100);
        let mut buf = [0i16; 44100 * 2];
        chip.generate(&mut buf, 44100);
        let peak = buf.iter().map(|s| s.abs()).max().unwrap_or(0);
        eprintln!(
            "YUNO152B: peak={peak} stopped={} loops={} tempo={}",
            d.stopped(),
            d.loop_count(),
            d.tempo()
        );
        assert!(peak > 100, "real module rendered silence (peak {peak})");
    }
}