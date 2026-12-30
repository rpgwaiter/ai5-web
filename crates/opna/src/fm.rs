//! FM section of the YM2608 (OPNA): 6 channels x 4 operators.
//!
//! Ported from ymfm (BSD 3-Clause, Aaron Giles): `ymfm_fm.ipp` and the
//! OPNA register file in `ymfm_opn.cpp` (`opn_registers_base<true>`).
//! Intentional divergences from ymfm are noted at each site.

use crate::{bitfield, clamp};

// OPNA constants, from ymfm_opn.h `opn_registers_base<true>` and
// ymfm_fm.h `fm_engine_base`/`fm_registers_base`.
pub const CHANNELS: usize = 6;
pub const OPERATORS: usize = CHANNELS * 4; // 24
pub const ALL_CHANNELS: u32 = (1 << CHANNELS) - 1; // 0x3f
pub const REGISTERS: usize = 0x200;
pub const REG_MODE: u32 = 0x27;
pub const DEFAULT_PRESCALE: u8 = 6;
pub const EG_CLOCK_DIVIDER: u32 = 3;
pub const WAVEFORM_LENGTH: usize = 0x400;
pub const PHASE_STEP_DYNAMIC: u32 = 1; // opdata_cache::PHASE_STEP_DYNAMIC

pub const EG_MAX: u16 = 0x3ff;
pub const EG_QUIET: u16 = 0x380;
pub const EG_ATTACK_FULL: u32 = 62;

pub const STATUS_TIMERA: u8 = 0x01;
pub const STATUS_TIMERB: u8 = 0x02;
pub const STATUS_BUSY: u8 = 0x80;
pub const STATUS_IRQ: u8 = 0; // OPN has no IRQ status bit
pub const CSM_TRIGGER_MASK: u32 = 1 << 2;

// envelope_state, from ymfm.h (EG_DEPRESS/EG_REVERB are other chips only)
pub const EG_ATTACK: u32 = 1;
pub const EG_DECAY: u32 = 2;
pub const EG_SUSTAIN: u32 = 3;
pub const EG_RELEASE: u32 = 4;

// keyon_type, from ymfm.h
pub const KEYON_NORMAL: u32 = 0;
pub const KEYON_RHYTHM: u32 = 1;
pub const KEYON_CSM: u32 = 2;

/// s_sin_table, from `abs_sin_attenuation` in ymfm_fm.ipp. Die-extracted
/// 4.8 log values for 1/4 phase.
pub const SIN_TABLE: [u16; 256] = [
    0x859,0x6c3,0x607,0x58b,0x52e,0x4e4,0x4a6,0x471,0x443,0x41a,0x3f5,0x3d3,0x3b5,0x398,0x37e,0x365,
    0x34e,0x339,0x324,0x311,0x2ff,0x2ed,0x2dc,0x2cd,0x2bd,0x2af,0x2a0,0x293,0x286,0x279,0x26d,0x261,
    0x256,0x24b,0x240,0x236,0x22c,0x222,0x218,0x20f,0x206,0x1fd,0x1f5,0x1ec,0x1e4,0x1dc,0x1d4,0x1cd,
    0x1c5,0x1be,0x1b7,0x1b0,0x1a9,0x1a2,0x19b,0x195,0x18f,0x188,0x182,0x17c,0x177,0x171,0x16b,0x166,
    0x160,0x15b,0x155,0x150,0x14b,0x146,0x141,0x13c,0x137,0x133,0x12e,0x129,0x125,0x121,0x11c,0x118,
    0x114,0x10f,0x10b,0x107,0x103,0x0ff,0x0fb,0x0f8,0x0f4,0x0f0,0x0ec,0x0e9,0x0e5,0x0e2,0x0de,0x0db,
    0x0d7,0x0d4,0x0d1,0x0cd,0x0ca,0x0c7,0x0c4,0x0c1,0x0be,0x0bb,0x0b8,0x0b5,0x0b2,0x0af,0x0ac,0x0a9,
    0x0a7,0x0a4,0x0a1,0x09f,0x09c,0x099,0x097,0x094,0x092,0x08f,0x08d,0x08a,0x088,0x086,0x083,0x081,
    0x07f,0x07d,0x07a,0x078,0x076,0x074,0x072,0x070,0x06e,0x06c,0x06a,0x068,0x066,0x064,0x062,0x060,
    0x05e,0x05c,0x05b,0x059,0x057,0x055,0x053,0x052,0x050,0x04e,0x04d,0x04b,0x04a,0x048,0x046,0x045,
    0x043,0x042,0x040,0x03f,0x03e,0x03c,0x03b,0x039,0x038,0x037,0x035,0x034,0x033,0x031,0x030,0x02f,
    0x02e,0x02d,0x02b,0x02a,0x029,0x028,0x027,0x026,0x025,0x024,0x023,0x022,0x021,0x020,0x01f,0x01e,
    0x01d,0x01c,0x01b,0x01a,0x019,0x018,0x017,0x017,0x016,0x015,0x014,0x014,0x013,0x012,0x011,0x011,
    0x010,0x00f,0x00f,0x00e,0x00d,0x00d,0x00c,0x00c,0x00b,0x00a,0x00a,0x009,0x009,0x008,0x008,0x007,
    0x007,0x007,0x006,0x006,0x005,0x005,0x005,0x004,0x004,0x004,0x003,0x003,0x003,0x002,0x002,0x002,
    0x002,0x001,0x001,0x001,0x001,0x001,0x001,0x001,0x000,0x000,0x000,0x000,0x000,0x000,0x000,0x000,
];

/// s_power_table, from `attenuation_to_volume` in ymfm_fm.ipp. The implicit
/// 0x400 bit is pre-incorporated and values left-shifted by 2 (`X(a) =
/// ((a | 0x400) << 2)`), order reversed so a simple right shift suffices.
pub const POWER_TABLE: [u16; 256] = [
    8168, 8148, 8124, 8104, 8080, 8060, 8040, 8016,
    7996, 7972, 7952, 7932, 7908, 7888, 7864, 7844,
    7824, 7804, 7780, 7760, 7740, 7720, 7696, 7676,
    7656, 7636, 7616, 7592, 7572, 7552, 7532, 7512,
    7492, 7472, 7452, 7432, 7412, 7392, 7372, 7352,
    7332, 7312, 7292, 7272, 7252, 7232, 7212, 7192,
    7176, 7156, 7136, 7116, 7096, 7076, 7060, 7040,
    7020, 7000, 6984, 6964, 6944, 6928, 6908, 6888,
    6868, 6852, 6832, 6816, 6796, 6776, 6760, 6740,
    6724, 6704, 6688, 6668, 6652, 6632, 6616, 6596,
    6580, 6560, 6544, 6524, 6508, 6492, 6472, 6456,
    6436, 6420, 6404, 6384, 6368, 6352, 6336, 6316,
    6300, 6284, 6264, 6248, 6232, 6216, 6200, 6180,
    6164, 6148, 6132, 6116, 6100, 6080, 6064, 6048,
    6032, 6016, 6000, 5984, 5968, 5952, 5936, 5920,
    5904, 5888, 5872, 5856, 5840, 5824, 5808, 5792,
    5776, 5760, 5744, 5732, 5716, 5700, 5684, 5668,
    5652, 5636, 5624, 5608, 5592, 5576, 5564, 5548,
    5532, 5516, 5504, 5488, 5472, 5456, 5444, 5428,
    5412, 5400, 5384, 5368, 5356, 5340, 5328, 5312,
    5296, 5284, 5268, 5256, 5240, 5228, 5212, 5200,
    5184, 5168, 5156, 5144, 5128, 5116, 5100, 5088,
    5072, 5060, 5044, 5032, 5020, 5004, 4992, 4976,
    4964, 4952, 4936, 4924, 4912, 4896, 4884, 4872,
    4856, 4844, 4832, 4820, 4804, 4792, 4780, 4768,
    4752, 4740, 4728, 4716, 4704, 4688, 4676, 4664,
    4652, 4640, 4628, 4616, 4600, 4588, 4576, 4564,
    4552, 4540, 4528, 4516, 4504, 4492, 4480, 4468,
    4456, 4444, 4432, 4420, 4408, 4396, 4384, 4372,
    4360, 4348, 4336, 4324, 4312, 4300, 4288, 4276,
    4264, 4256, 4244, 4232, 4220, 4208, 4196, 4184,
    4176, 4164, 4152, 4140, 4128, 4120, 4108, 4096,
];

/// s_increment_table, from `attenuation_increment` in ymfm_fm.ipp.
pub const INCREMENT_TABLE: [u32; 64] = [
    0x00000000, 0x00000000, 0x10101010, 0x10101010,
    0x10101010, 0x10101010, 0x11101110, 0x11101110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x10101010, 0x10111010, 0x11101110, 0x11111110,
    0x11111111, 0x21112111, 0x21212121, 0x22212221,
    0x22222222, 0x42224222, 0x42424242, 0x44424442,
    0x44444444, 0x84448444, 0x84848484, 0x88848884,
    0x88888888, 0x88888888, 0x88888888, 0x88888888,
];

/// s_detune_adjustment, from `detune_adjustment` in ymfm_fm.ipp.
pub const DETUNE_ADJUSTMENT: [[u8; 4]; 32] = [
    [0,0,1,2],[0,0,1,2],[0,0,1,2],[0,0,1,2],
    [0,1,2,2],[0,1,2,3],[0,1,2,3],[0,1,2,3],
    [0,1,2,4],[0,1,3,4],[0,1,3,4],[0,1,3,5],
    [0,2,4,5],[0,2,4,6],[0,2,4,6],[0,2,5,7],
    [0,2,5,8],[0,3,6,8],[0,3,6,9],[0,3,7,10],
    [0,4,8,11],[0,4,8,12],[0,4,9,13],[0,5,10,14],
    [0,5,11,16],[0,6,12,17],[0,6,13,19],[0,7,14,20],
    [0,8,16,22],[0,8,16,22],[0,8,16,22],[0,8,16,22],
];

/// s_lfo_pm_shifts, from `opn_lfo_pm_phase_adjustment` in ymfm_fm.ipp.
pub const LFO_PM_SHIFTS: [[u8; 8]; 8] = [
    [0x77,0x77,0x77,0x77,0x77,0x77,0x77,0x77],
    [0x77,0x77,0x77,0x77,0x72,0x72,0x72,0x72],
    [0x77,0x77,0x77,0x72,0x72,0x72,0x17,0x17],
    [0x77,0x77,0x72,0x72,0x17,0x17,0x12,0x12],
    [0x77,0x77,0x72,0x17,0x17,0x17,0x12,0x07],
    [0x77,0x77,0x17,0x12,0x07,0x07,0x02,0x01],
    [0x77,0x77,0x17,0x12,0x07,0x07,0x02,0x01],
    [0x77,0x77,0x17,0x12,0x07,0x07,0x02,0x01],
];

/// s_algorithm_ops, from `output_4op` in ymfm_fm.ipp.
/// ALGORITHM(op2in,op3in,op4in,op1out,op2out,op3out)
///   = op2in | (op3in<<1) | (op4in<<4) | (op1out<<7) | (op2out<<8) | (op3out<<9)
pub const ALGORITHM_OPS: [u16; 12] = [
    53, 58, 100, 113, 305, 787, 769, 896, // 0-7 (OPN/OPM)
    53, 180, 305, 644,                    // 8-11 (OPL-only; unused by OPNA)
];

/// lfo_max_count, from `clock_noise_and_lfo` in ymfm_opn.cpp.
pub const LFO_MAX_COUNT: [u8; 8] = [109, 78, 72, 68, 63, 45, 9, 6];

/// Fixed OPNA operator map, from `opn_registers_base<true>::operator_map` in
/// ymfm_opn.cpp. Order per channel: carrier1, carrier2, modulator1, modulator2.
pub const OPNA_OPERATOR_MAP: [[u8; 4]; 6] = [
    [0, 6, 3, 9],
    [1, 7, 4, 10],
    [2, 8, 5, 11],
    [12, 18, 15, 21],
    [13, 19, 16, 22],
    [14, 20, 17, 23],
];

/// Map channel number to register offset. `opn_registers_base::channel_offset`.
pub const fn channel_offset(chnum: u32) -> u32 {
    (chnum % 3) + 0x100 * (chnum / 3)
}

/// Map operator number to register offset. `opn_registers_base::operator_offset`.
pub const fn operator_offset(opnum: u32) -> u32 {
    (opnum % 12) + ((opnum % 12) / 3) + 0x100 * (opnum / 12)
}

/// `abs_sin_attenuation` in ymfm_fm.ipp: |sin(phase)| as 4.8 log attenuation.
pub const fn abs_sin_attenuation(input: u32) -> u32 {
    let mut input = input;
    if bitfield(input, 8, 1) != 0 {
        input = !input;
    }
    SIN_TABLE[(input & 0xff) as usize] as u32
}

/// `attenuation_to_volume` in ymfm_fm.ipp: 5.8 log attenuation -> 13-bit linear.
pub const fn attenuation_to_volume(input: u32) -> u32 {
    (POWER_TABLE[(input & 0xff) as usize] as u32) >> (input >> 8)
}

/// `attenuation_increment` in ymfm_fm.ipp.
pub const fn attenuation_increment(rate: u32, index: u32) -> u32 {
    bitfield(INCREMENT_TABLE[rate as usize], 4 * index, 4)
}

/// `detune_adjustment` in ymfm_fm.ipp.
pub const fn detune_adjustment(detune: u32, keycode: u32) -> i32 {
    let result = DETUNE_ADJUSTMENT[keycode as usize][bitfield(detune, 0, 2) as usize] as i32;
    if bitfield(detune, 2, 1) != 0 {
        -result
    } else {
        result
    }
}

/// `effective_rate` in ymfm_fm.h: apply KSR, ignoring it when raw rate is 0.
pub const fn effective_rate(rawrate: u32, ksr: u32) -> u32 {
    if rawrate == 0 {
        0
    } else {
        let r = rawrate + ksr;
        if r > 63 {
            63
        } else {
            r
        }
    }
}

/// `opn_lfo_pm_phase_adjustment` in ymfm_fm.ipp.
pub fn opn_lfo_pm_phase_adjustment(fnum_bits: u32, pm_sensitivity: u32, lfo_raw_pm: i32) -> i32 {
    let abs_pm = if lfo_raw_pm < 0 { -lfo_raw_pm } else { lfo_raw_pm };
    let shifts = LFO_PM_SHIFTS[pm_sensitivity as usize][bitfield(abs_pm as u32, 0, 3) as usize] as u32;
    // the C computes this in uint32 then stores into int32_t (wraps); the
    // value is small (fnum_bits is 7 bits) so the cast is exact
    let mut adjust =
        ((fnum_bits >> bitfield(shifts, 0, 4)) + (fnum_bits >> bitfield(shifts, 4, 4))) as i32;
    if pm_sensitivity > 5 {
        adjust <<= (pm_sensitivity - 5) as u32;
    }
    adjust >>= 2;
    if lfo_raw_pm < 0 {
        -adjust
    } else {
        adjust
    }
}

/// The 1024-entry waveform, built in `opn_registers_base`'s constructor in
/// ymfm_opn.cpp (`abs_sin_attenuation(index) | (bitfield(index, 9) << 15)`).
/// ymfm builds it per-instance; the result is invariant, so it is a const here.
pub const fn build_waveform() -> [u32; WAVEFORM_LENGTH] {
    let mut w = [0u32; WAVEFORM_LENGTH];
    let mut i = 0usize;
    while i < WAVEFORM_LENGTH {
        w[i] = abs_sin_attenuation(i as u32) | (bitfield(i as u32, 9, 1) << 15);
        i += 1;
    }
    w
}

pub const WAVEFORM: [u32; WAVEFORM_LENGTH] = build_waveform();

/// `opdata_cache` from ymfm_fm.h. The `waveform` pointer is replaced by the
/// global [`WAVEFORM`] table (divergence: ymfm stores a pointer per operator).
#[derive(Clone, Copy)]
pub struct OpDataCache {
    pub phase_step: u32,
    pub total_level: u32,
    pub block_freq: u32,
    pub detune: i32,
    pub multiple: u32,
    pub eg_sustain: u32,
    pub eg_rate: [u8; 6], // indexed by envelope_state (1..=4 used)
    pub eg_shift: u8,
}

impl OpDataCache {
    pub const fn new() -> Self {
        Self {
            phase_step: 0,
            total_level: 0,
            block_freq: 0,
            detune: 0,
            multiple: 0,
            eg_sustain: 0,
            eg_rate: [0; 6],
            eg_shift: 0,
        }
    }
}

/// OPNA register file: `opn_registers_base<true>` from ymfm_opn.cpp/.h.
pub struct FmRegisters {
    pub regdata: [u8; REGISTERS],
    pub lfo_counter: u32,
    pub lfo_am: u8,
}

impl FmRegisters {
    pub const fn new() -> Self {
        Self {
            regdata: [0; REGISTERS],
            lfo_counter: 0,
            lfo_am: 0,
        }
    }

    /// `opn_registers_base::reset` in ymfm_opn.cpp.
    pub fn reset(&mut self) {
        self.regdata = [0; REGISTERS];
        // enable output on both channels by default
        self.regdata[0xb4] = 0xc0;
        self.regdata[0xb5] = 0xc0;
        self.regdata[0xb6] = 0xc0;
        self.regdata[0x1b4] = 0xc0;
        self.regdata[0x1b5] = 0xc0;
        self.regdata[0x1b6] = 0xc0;
    }

    /// `opn_registers_base::byte`.
    pub const fn byte(&self, offset: u32, start: u32, count: u32, extra_offset: u32) -> u32 {
        bitfield(self.regdata[(offset + extra_offset) as usize] as u32, start, count)
    }

    /// `opn_registers_base::word`: two bytes, MSBs listed first.
    pub const fn word(
        &self,
        offset1: u32,
        start1: u32,
        count1: u32,
        offset2: u32,
        start2: u32,
        count2: u32,
        extra_offset: u32,
    ) -> u32 {
        (self.byte(offset1, start1, count1, extra_offset) << count2)
            | self.byte(offset2, start2, count2, extra_offset)
    }

    pub fn lfo_enable(&self) -> u32 {
        self.byte(0x22, 3, 1, 0)
    }
    pub fn lfo_rate(&self) -> u32 {
        self.byte(0x22, 0, 3, 0)
    }
    pub fn timer_a_value(&self) -> u32 {
        self.word(0x24, 0, 8, 0x25, 0, 2, 0)
    }
    pub fn timer_b_value(&self) -> u32 {
        self.byte(0x26, 0, 8, 0)
    }
    pub fn csm(&self) -> u32 {
        u32::from(self.byte(0x27, 6, 2, 0) == 2)
    }
    pub fn multi_freq(&self) -> u32 {
        u32::from(self.byte(0x27, 6, 2, 0) != 0)
    }
    pub fn reset_timer_b(&self) -> u32 {
        self.byte(0x27, 5, 1, 0)
    }
    pub fn reset_timer_a(&self) -> u32 {
        self.byte(0x27, 4, 1, 0)
    }
    pub fn enable_timer_b(&self) -> u32 {
        self.byte(0x27, 3, 1, 0)
    }
    pub fn enable_timer_a(&self) -> u32 {
        self.byte(0x27, 2, 1, 0)
    }
    pub fn load_timer_b(&self) -> u32 {
        self.byte(0x27, 1, 1, 0)
    }
    pub fn load_timer_a(&self) -> u32 {
        self.byte(0x27, 0, 1, 0)
    }
    pub fn multi_block_freq(&self, num: u32) -> u32 {
        self.word(0xac, 0, 6, 0xa8, 0, 8, num)
    }
    pub fn ch_block_freq(&self, choffs: u32) -> u32 {
        self.word(0xa4, 0, 6, 0xa0, 0, 8, choffs)
    }
    pub fn ch_feedback(&self, choffs: u32) -> u32 {
        self.byte(0xb0, 3, 3, choffs)
    }
    pub fn ch_algorithm(&self, choffs: u32) -> u32 {
        self.byte(0xb0, 0, 3, choffs)
    }
    pub fn ch_output_any(&self, choffs: u32) -> u32 {
        self.byte(0xb4, 6, 2, choffs)
    }
    pub fn ch_output_0(&self, choffs: u32) -> u32 {
        self.byte(0xb4, 7, 1, choffs)
    }
    pub fn ch_output_1(&self, choffs: u32) -> u32 {
        self.byte(0xb4, 6, 1, choffs)
    }
    pub fn ch_lfo_am_sens(&self, choffs: u32) -> u32 {
        self.byte(0xb4, 4, 2, choffs)
    }
    pub fn ch_lfo_pm_sens(&self, choffs: u32) -> u32 {
        self.byte(0xb4, 0, 3, choffs)
    }
    pub fn op_detune(&self, opoffs: u32) -> u32 {
        self.byte(0x30, 4, 3, opoffs)
    }
    pub fn op_multiple(&self, opoffs: u32) -> u32 {
        self.byte(0x30, 0, 4, opoffs)
    }
    pub fn op_total_level(&self, opoffs: u32) -> u32 {
        self.byte(0x40, 0, 7, opoffs)
    }
    pub fn op_ksr(&self, opoffs: u32) -> u32 {
        self.byte(0x50, 6, 2, opoffs)
    }
    pub fn op_attack_rate(&self, opoffs: u32) -> u32 {
        self.byte(0x50, 0, 5, opoffs)
    }
    pub fn op_decay_rate(&self, opoffs: u32) -> u32 {
        self.byte(0x60, 0, 5, opoffs)
    }
    pub fn op_lfo_am_enable(&self, opoffs: u32) -> u32 {
        self.byte(0x60, 7, 1, opoffs)
    }
    pub fn op_sustain_rate(&self, opoffs: u32) -> u32 {
        self.byte(0x70, 0, 5, opoffs)
    }
    pub fn op_sustain_level(&self, opoffs: u32) -> u32 {
        self.byte(0x80, 4, 4, opoffs)
    }
    pub fn op_release_rate(&self, opoffs: u32) -> u32 {
        self.byte(0x80, 0, 4, opoffs)
    }
    pub fn op_ssg_eg_enable(&self, opoffs: u32) -> u32 {
        self.byte(0x90, 3, 1, opoffs)
    }
    pub fn op_ssg_eg_mode(&self, opoffs: u32) -> u32 {
        self.byte(0x90, 0, 3, opoffs)
    }

    // OPNA-specific: noise/rhythm/IRQ-reset/status-mask are all inert.
    pub const fn noise_state(&self) -> u32 {
        0
    }
    pub const fn status_mask(&self) -> u32 {
        0
    }
    pub const fn irq_reset(&self) -> u32 {
        0
    }
    pub const fn rhythm_enable(&self) -> u32 {
        0
    }

    /// `opn_registers_base::write` in ymfm_opn.cpp. Returns whether a key-on
    /// was signalled, plus the channel and operator mask.
    pub fn write(&mut self, index: u32, data: u8) -> (bool, u32, u32) {
        // writes in the 0xa0-af/0x1a0-af region are handled as latched pairs;
        // borrow unused registers 0xb8-bf as temporary holding locations
        if (index & 0xf0) == 0xa0 {
            if bitfield(index, 0, 2) == 3 {
                return (false, 0, 0);
            }
            let latchindex = 0xb8 | bitfield(index, 3, 1);
            // writes to the upper half just latch (only low 6 bits matter)
            if bitfield(index, 2, 1) != 0 {
                self.regdata[latchindex as usize] = data & 0x3f;
            } else {
                // writes to the lower half also apply said latch
                self.regdata[index as usize] = data;
                self.regdata[(index | 4) as usize] = self.regdata[latchindex as usize];
            }
            return (false, 0, 0);
        } else if (index & 0xf8) == 0xb8 {
            // registers 0xb8-0xbf are used internally
            return (false, 0, 0);
        }

        self.regdata[index as usize] = data;

        // handle writes to the key on register
        if index == 0x28 {
            let mut channel = bitfield(data as u32, 0, 2);
            if channel == 3 {
                return (false, 0, 0);
            }
            channel += bitfield(data as u32, 2, 1) * 3;
            let opmask = bitfield(data as u32, 4, 4);
            return (true, channel, opmask);
        }
        (false, 0, 0)
    }

    /// `opn_registers_base::clock_noise_and_lfo` in ymfm_opn.cpp.
    pub fn clock_noise_and_lfo(&mut self) -> i32 {
        // OPN has no noise generation.
        if self.lfo_enable() == 0 {
            self.lfo_counter = 0;
            // LFO disabled keeps counter at 0; position 0 gives AM 0x3f.
            self.lfo_am = 0x3f;
            return 0;
        }

        let subcount = (self.lfo_counter as u8) as u32;
        self.lfo_counter = self.lfo_counter.wrapping_add(1);

        if subcount >= LFO_MAX_COUNT[self.lfo_rate() as usize] as u32 {
            // off-by-one vs published values, preserved (see ymfm comment)
            self.lfo_counter = self.lfo_counter.wrapping_add(0x101 - subcount);
        }

        // AM value is 7 bits starting at bit 8; grab the low 6 directly
        self.lfo_am = bitfield(self.lfo_counter, 8, 6) as u8;

        // first half of the AM period (bit 14 == 0) is inverted
        if bitfield(self.lfo_counter, 14, 1) == 0 {
            self.lfo_am ^= 0x3f;
        }

        // PM value is 5 bits starting at bit 10; grab the low 3 directly
        let mut pm = bitfield(self.lfo_counter, 10, 3) as i32;

        // PM is reflected based on bit 13
        if bitfield(self.lfo_counter, 13, 1) != 0 {
            pm ^= 7;
        }

        // PM is negated based on bit 14
        if bitfield(self.lfo_counter, 14, 1) != 0 {
            -pm
        } else {
            pm
        }
    }

    /// `opn_registers_base::lfo_am_offset` in ymfm_opn.cpp.
    pub fn lfo_am_offset(&self, choffs: u32) -> u32 {
        let am_shift = (1 << (self.ch_lfo_am_sens(choffs) ^ 3)) - 1;
        // raw LFO AM is 0-0x3f, scale up by 2 before applying the shift
        ((self.lfo_am as u32) << 1) >> am_shift
    }

    /// `opn_registers_base::cache_operator_data` in ymfm_opn.cpp.
    pub fn cache_operator_data(&self, choffs: u32, opoffs: u32, cache: &mut OpDataCache) {
        // get frequency from the channel
        let mut block_freq = self.ch_block_freq(choffs);
        cache.block_freq = block_freq;

        // if multi-frequency mode is enabled and this is channel 2,
        // fetch one of the special frequencies
        if self.multi_freq() != 0 && choffs == 2 {
            if opoffs == 2 {
                block_freq = self.multi_block_freq(1);
            } else if opoffs == 10 {
                block_freq = self.multi_block_freq(2);
            } else if opoffs == 6 {
                block_freq = self.multi_block_freq(0);
            }
            cache.block_freq = block_freq;
        }

        // compute the 5-bit keycode from block_freq
        let mut keycode = bitfield(block_freq, 10, 4) << 1;
        // lowest bit from the YM2608 manual formula, via the 0xfe80 constant
        keycode |= bitfield(0xfe80, bitfield(block_freq, 7, 4), 1);

        // detune adjustment
        cache.detune = detune_adjustment(self.op_detune(opoffs), keycode);

        // multiple value, as an x.1 value (0 means 0.5)
        let mut multiple = self.op_multiple(opoffs) * 2;
        if multiple == 0 {
            multiple = 1;
        }
        cache.multiple = multiple;

        // phase step, or PHASE_STEP_DYNAMIC if PM is active
        if self.lfo_enable() == 0 || self.ch_lfo_pm_sens(choffs) == 0 {
            cache.phase_step = self.compute_phase_step(choffs, opoffs, cache, 0);
        } else {
            cache.phase_step = PHASE_STEP_DYNAMIC;
        }

        // total level, scaled by 8
        cache.total_level = self.op_total_level(opoffs) << 3;

        // 4-bit sustain level, but 15 means 31 so effectively 5 bits
        let mut eg_sustain = self.op_sustain_level(opoffs);
        eg_sustain |= (eg_sustain + 1) & 0x10;
        eg_sustain <<= 5;
        cache.eg_sustain = eg_sustain;

        // determine KSR adjustment for envelope rates
        let ksrval = keycode >> (self.op_ksr(opoffs) ^ 3);
        cache.eg_rate[EG_ATTACK as usize] = effective_rate(self.op_attack_rate(opoffs) * 2, ksrval) as u8;
        cache.eg_rate[EG_DECAY as usize] = effective_rate(self.op_decay_rate(opoffs) * 2, ksrval) as u8;
        cache.eg_rate[EG_SUSTAIN as usize] = effective_rate(self.op_sustain_rate(opoffs) * 2, ksrval) as u8;
        cache.eg_rate[EG_RELEASE as usize] = effective_rate(self.op_release_rate(opoffs) * 4 + 2, ksrval) as u8;
    }

    /// `opn_registers_base::compute_phase_step` in ymfm_opn.cpp.
    pub fn compute_phase_step(
        &self,
        choffs: u32,
        _opoffs: u32,
        cache: &OpDataCache,
        lfo_raw_pm: i32,
    ) -> u32 {
        // extract frequency number (low 11 bits of block_freq)
        let mut fnum = bitfield(cache.block_freq, 0, 11) << 1;

        // if there's a non-zero PM sensitivity, compute the adjustment
        let pm_sensitivity = self.ch_lfo_pm_sens(choffs);
        if pm_sensitivity != 0 {
            fnum = fnum.wrapping_add(opn_lfo_pm_phase_adjustment(
                bitfield(cache.block_freq, 4, 7),
                pm_sensitivity,
                lfo_raw_pm,
            ) as u32);
            // keep fnum to 12 bits
            fnum &= 0xfff;
        }

        // apply block shift to compute phase step
        let block = bitfield(cache.block_freq, 11, 3);
        let mut phase_step = (fnum << block) >> 2;

        // apply detune based on the keycode (wrapping, as in C)
        phase_step = phase_step.wrapping_add(cache.detune as u32);

        // clamp to 17 bits in case detune overflows
        phase_step &= 0x1ffff;

        // apply frequency multiplier (cached as an x.1 value)
        (phase_step.wrapping_mul(cache.multiple)) >> 1
    }
}

/// FM output slot: `ymfm_output<2>` from ymfm.h.
#[derive(Clone, Copy, Default)]
pub struct FmOutput {
    pub data: [i32; 2],
}

impl FmOutput {
    pub fn clear(&mut self) {
        self.data = [0; 2];
    }
    pub fn clamp16(&mut self) {
        for i in 0..2 {
            self.data[i] = clamp(self.data[i], -32768, 32767);
        }
    }
}

/// A single FM operator: `fm_operator` in ymfm_fm.ipp.
#[derive(Clone, Copy)]
pub struct FmOperator {
    pub choffs: u32,
    pub opoffs: u32,
    pub phase: u32,
    pub env_attenuation: u16,
    pub env_state: u32,
    pub ssg_inverted: bool,
    pub key_state: u8,
    pub keyon_live: u8,
    pub cache: OpDataCache,
}

impl FmOperator {
    pub const fn new() -> Self {
        Self {
            choffs: 0,
            opoffs: 0,
            phase: 0,
            env_attenuation: EG_MAX,
            env_state: EG_RELEASE,
            ssg_inverted: false,
            key_state: 0,
            keyon_live: 0,
            cache: OpDataCache::new(),
        }
    }

    /// `fm_operator::reset` in ymfm_fm.ipp.
    pub fn reset(&mut self) {
        self.phase = 0;
        self.env_attenuation = EG_MAX;
        self.env_state = EG_RELEASE;
        self.ssg_inverted = false;
        self.key_state = 0;
        self.keyon_live = 0;
    }

    /// `fm_operator::phase`.
    pub const fn phase(&self) -> u32 {
        self.phase >> 10
    }

    /// `fm_operator::keyonoff` in ymfm_fm.ipp.
    ///
    /// Divergence: a normal key-off is applied here (key state cleared, release
    /// started) instead of being deferred to the next engine-clock `prepare()`.
    /// The M86 driver writes a note's key-off and the next note's key-on back to
    /// back with no FM-engine clock between them; if the key-off is deferred,
    /// `clock_keystate` never sees a 1->0->1 transition and the envelope never
    /// re-attacks, so repeated notes collapse into silence (YUNO_18 FM2's
    /// hi-hats played one note then went quiet). Applying the key-off immediately
    /// makes the following key-on a detectable state change.
    pub fn keyonoff(&mut self, on: u32, keyon_type: u32) {
        let mask = 1u8 << keyon_type;
        self.keyon_live = (self.keyon_live & !mask) | (((on & 1) as u8) << keyon_type);
        if keyon_type == KEYON_NORMAL && (on & 1) == 0 && self.keyon_live == 0 {
            self.key_state = 0;
            self.start_release();
        }
    }

    /// `fm_operator::prepare` in ymfm_fm.ipp.
    pub fn prepare(&mut self, regs: &FmRegisters) -> bool {
        regs.cache_operator_data(self.choffs, self.opoffs, &mut self.cache);
        self.clock_keystate(regs, u32::from(self.keyon_live != 0));
        self.keyon_live &= !(1 << KEYON_CSM) as u8;
        // active until quiet after the release (EG_HAS_REVERB is false)
        self.env_state != EG_RELEASE || self.env_attenuation < EG_QUIET
    }

    /// `fm_operator::clock` in ymfm_fm.ipp.
    pub fn clock(&mut self, regs: &FmRegisters, env_counter: u32, lfo_raw_pm: i32) {
        if regs.op_ssg_eg_enable(self.opoffs) != 0 {
            self.clock_ssg_eg_state(regs);
        } else {
            self.ssg_inverted = false;
        }
        // clock the envelope if on an envelope cycle; env_counter is a x.2 value
        if bitfield(env_counter, 0, 2) == 0 {
            self.clock_envelope(regs, env_counter >> 2);
        }
        // EG_HAS_DEPRESS is false for OPNA
        self.clock_phase(regs, lfo_raw_pm);
    }

    /// `fm_operator::compute_volume` in ymfm_fm.ipp.
    pub fn compute_volume(&self, regs: &FmRegisters, phase: u32, am_offset: u32) -> i32 {
        // early out if the envelope is effectively off
        if self.env_attenuation > EG_QUIET {
            return 0;
        }
        // |sin| as 4.8 log attenuation
        let sin_attenuation = WAVEFORM[(phase & (WAVEFORM_LENGTH as u32 - 1)) as usize];
        // envelope attenuation as 4.6, shifted up to 4.8
        let env_attenuation = self.envelope_attenuation(regs, am_offset) << 2;
        // combine into 5.8, convert to 13-bit linear volume
        let mut result = attenuation_to_volume((sin_attenuation & 0x7fff) + env_attenuation) as i32;
        // negate if in the negative part of the sin wave
        if bitfield(sin_attenuation, 15, 1) != 0 {
            result = -result;
        }
        result
    }

    /// `fm_operator::envelope_attenuation` in ymfm_fm.ipp.
    pub fn envelope_attenuation(&self, regs: &FmRegisters, am_offset: u32) -> u32 {
        let mut result = self.env_attenuation as u32 >> self.cache.eg_shift;
        // invert if necessary due to SSG-EG
        if self.ssg_inverted {
            result = (0x200 - result) & 0x3ff;
        }
        // add in LFO AM modulation
        if regs.op_lfo_am_enable(self.opoffs) != 0 {
            result += am_offset;
        }
        // add in total level and KSL from the cache
        result += self.cache.total_level;
        // clamp to max
        if result > EG_MAX as u32 {
            result = EG_MAX as u32;
        }
        result
    }

    /// `fm_operator::start_attack` in ymfm_fm.ipp.
    pub fn start_attack(&mut self, regs: &FmRegisters, is_restart: bool) {
        if self.env_state == EG_ATTACK {
            return;
        }
        self.env_state = EG_ATTACK;
        // generally not inverted at start, except if SSG-EG is enabled and
        // one of the inverted modes is specified; leave alone on a restart
        if !is_restart {
            self.ssg_inverted =
                regs.op_ssg_eg_enable(self.opoffs) != 0
                    && bitfield(regs.op_ssg_eg_mode(self.opoffs), 2, 1) != 0;
        }
        // reset the phase when we start an attack due to a key on
        if !is_restart {
            self.phase = 0;
        }
        // if the attack rate >= EG_ATTACK_FULL then immediately go to max attenuation
        if self.cache.eg_rate[EG_ATTACK as usize] as u32 >= EG_ATTACK_FULL {
            self.env_attenuation = 0;
        }
    }

    /// `fm_operator::start_release` in ymfm_fm.ipp.
    pub fn start_release(&mut self) {
        if self.env_state >= EG_RELEASE {
            return;
        }
        self.env_state = EG_RELEASE;
        // if attenuation is inverted due to SSG-EG, snap the inverted value
        if self.ssg_inverted {
            self.env_attenuation = ((0x200 - self.env_attenuation as u32) & 0x3ff) as u16;
            self.ssg_inverted = false;
        }
    }

    /// `fm_operator::clock_keystate` in ymfm_fm.ipp.
    pub fn clock_keystate(&mut self, regs: &FmRegisters, keystate: u32) {
        if (keystate ^ self.key_state as u32) != 0 {
            self.key_state = keystate as u8;
            if keystate != 0 {
                // EG_HAS_DEPRESS is false for OPNA
                self.start_attack(regs, false);
            } else {
                self.start_release();
            }
        }
    }

    /// `fm_operator::clock_ssg_eg_state` in ymfm_fm.ipp.
    pub fn clock_ssg_eg_state(&mut self, regs: &FmRegisters) {
        // work only happens once the attenuation crosses above 0x200
        if bitfield(self.env_attenuation as u32, 9, 1) == 0 {
            return;
        }
        let mode = regs.op_ssg_eg_mode(self.opoffs);
        // hold modes (1/3/5/7)
        if bitfield(mode, 0, 1) != 0 {
            // set the inverted flag to the end state
            self.ssg_inverted =
                (bitfield(mode, 2, 1) != 0) ^ (bitfield(mode, 1, 1) != 0);
            // if holding, force the attenuation once past the attack phase
            if self.env_state != EG_ATTACK {
                self.env_attenuation = if self.ssg_inverted { 0x200 } else { 0x3ff };
            }
        } else {
            // continuous modes (0/2/4/6)
            // toggle invert in alternating mode (even in attack state)
            self.ssg_inverted ^= bitfield(mode, 1, 1) != 0;
            // restart attack if in decay/sustain states
            if self.env_state == EG_DECAY || self.env_state == EG_SUSTAIN {
                self.start_attack(regs, true);
            }
            // phase is reset to 0 in modes 0/4
            if bitfield(mode, 1, 1) == 0 {
                self.phase = 0;
            }
        }
        // in all modes, once we hit release state, attenuation is forced to max
        if self.env_state == EG_RELEASE {
            self.env_attenuation = 0x3ff;
        }
    }

    /// `fm_operator::clock_envelope` in ymfm_fm.ipp.
    pub fn clock_envelope(&mut self, regs: &FmRegisters, mut env_counter: u32) {
        // handle attack->decay transitions
        if self.env_state == EG_ATTACK && self.env_attenuation == 0 {
            self.env_state = EG_DECAY;
        }
        // handle decay->sustain transitions
        if self.env_state == EG_DECAY && self.env_attenuation as u32 >= self.cache.eg_sustain {
            self.env_state = EG_SUSTAIN;
        }

        // fetch the appropriate 6-bit rate value from the cache
        let rate = self.cache.eg_rate[self.env_state as usize] as u32;

        // compute the rate shift value
        let rate_shift = rate >> 2;
        env_counter = env_counter.wrapping_shl(rate_shift);

        // see if the fractional part is 0; if not, it's not time to clock
        if bitfield(env_counter, 0, 11) != 0 {
            return;
        }

        // determine the increment based on the non-fractional part
        let relevant_bits = bitfield(
            env_counter,
            if rate_shift <= 11 { 11 } else { rate_shift },
            3,
        );
        let increment = attenuation_increment(rate, relevant_bits);

        // attack is the only one that increases
        if self.env_state == EG_ATTACK {
            if rate < EG_ATTACK_FULL {
                // C: env += (~env * increment) >> 4, with uint32 semantics
                let inv = u32::MAX - self.env_attenuation as u32;
                let delta = (inv.wrapping_mul(increment)) >> 4;
                self.env_attenuation = self.env_attenuation.wrapping_add(delta as u16);
            }
        } else {
            // non-SSG-EG cases just apply the increment
            if regs.op_ssg_eg_enable(self.opoffs) == 0 {
                self.env_attenuation = self.env_attenuation.wrapping_add(increment as u16);
            } else if self.env_attenuation < 0x200 {
                // SSG-EG only applies if less than mid-point, and then at 4x
                self.env_attenuation =
                    self.env_attenuation.wrapping_add(increment.wrapping_mul(4) as u16);
            }
            // clamp the final attenuation
            if self.env_attenuation >= 0x400 {
                self.env_attenuation = 0x3ff;
            }
            // EG_HAS_REVERB is false for OPNA
        }
    }

    /// `fm_operator::clock_phase` in ymfm_fm.ipp.
    pub fn clock_phase(&mut self, regs: &FmRegisters, lfo_raw_pm: i32) {
        let mut phase_step = self.cache.phase_step;
        if phase_step == PHASE_STEP_DYNAMIC {
            phase_step = regs.compute_phase_step(self.choffs, self.opoffs, &self.cache, lfo_raw_pm);
        }
        self.phase = self.phase.wrapping_add(phase_step);
    }
}

/// An FM channel: `fm_channel` in ymfm_fm.ipp. Operators are stored by number
/// (0xff = none); the engine owns the operator array.
#[derive(Clone, Copy)]
pub struct FmChannel {
    pub choffs: u32,
    pub feedback: [i16; 2],
    pub feedback_in: i16,
    pub ops: [u8; 4],
}

impl FmChannel {
    pub const fn new() -> Self {
        Self {
            choffs: 0,
            feedback: [0, 0],
            feedback_in: 0,
            ops: [0xff; 4],
        }
    }

    /// `fm_channel::reset` in ymfm_fm.ipp.
    pub fn reset(&mut self) {
        self.feedback = [0, 0];
        self.feedback_in = 0;
    }

    /// `fm_channel::prepare` in ymfm_fm.ipp.
    pub fn prepare(&self, regs: &FmRegisters, operators: &mut [FmOperator; OPERATORS]) -> bool {
        let mut active_mask = 0u32;
        for i in 0..4 {
            let opnum = self.ops[i] as usize;
            if opnum != 0xff as usize {
                if operators[opnum].prepare(regs) {
                    active_mask |= 1 << i;
                }
            }
        }
        active_mask != 0
    }

    /// `fm_channel::clock` in ymfm_fm.ipp.
    pub fn clock(
        &mut self,
        regs: &FmRegisters,
        operators: &mut [FmOperator; OPERATORS],
        env_counter: u32,
        lfo_raw_pm: i32,
    ) {
        // clock the feedback through
        self.feedback[0] = self.feedback[1];
        self.feedback[1] = self.feedback_in;
        for i in 0..4 {
            let opnum = self.ops[i] as usize;
            if opnum != 0xff as usize {
                operators[opnum].clock(regs, env_counter, lfo_raw_pm);
            }
        }
    }

    /// `fm_channel::keyonoff` in ymfm_fm.ipp.
    pub fn keyonoff(
        &mut self,
        states: u32,
        keyon_type: u32,
        operators: &mut [FmOperator; OPERATORS],
    ) {
        for i in 0..4 {
            let opnum = self.ops[i] as usize;
            if opnum != 0xff as usize {
                operators[opnum].keyonoff(bitfield(states, i as u32, 1), keyon_type);
            }
        }
    }

    /// `fm_channel::is4op`: OPNA is always 4-op (OPERATORS / CHANNELS == 4).
    pub const fn is4op(&self) -> bool {
        true
    }

    /// `fm_channel::add_to_output` (OUTPUTS == 2 for OPNA FM).
    fn add_to_output(&self, regs: &FmRegisters, output: &mut FmOutput, value: i32) {
        if regs.ch_output_0(self.choffs) != 0 {
            output.data[0] = output.data[0].wrapping_add(value);
        }
        if regs.ch_output_1(self.choffs) != 0 {
            output.data[1] = output.data[1].wrapping_add(value);
        }
    }

    /// `fm_channel::output_2op` in ymfm_fm.ipp. (OPNA uses 4-op, but kept for
    /// completeness; MODULATOR_DELAY is false.)
    #[allow(dead_code)]
    pub fn output_2op(
        &mut self,
        output: &mut FmOutput,
        regs: &FmRegisters,
        operators: &[FmOperator; OPERATORS],
        rshift: u32,
        clipmax: i32,
    ) {
        let am_offset = regs.lfo_am_offset(self.choffs);
        let mut opmod: i32 = 0;
        let feedback = regs.ch_feedback(self.choffs);
        if feedback != 0 {
            opmod = (self.feedback[0] as i32 + self.feedback[1] as i32) >> (10 - feedback);
        }
        let op1value = {
            let op = &operators[self.ops[0] as usize];
            let v = op.compute_volume(regs, op.phase().wrapping_add(opmod as u32), am_offset);
            self.feedback_in = v as i16;
            v
        };
        if regs.ch_output_any(self.choffs) == 0 {
            return;
        }
        let mut result: i32;
        if bitfield(regs.ch_algorithm(self.choffs), 0, 1) == 0 {
            opmod = op1value >> 1;
            let op2 = &operators[self.ops[1] as usize];
            result = op2.compute_volume(regs, op2.phase().wrapping_add(opmod as u32), am_offset)
                >> rshift;
        } else {
            result = op1value >> rshift;
            let op2 = &operators[self.ops[1] as usize];
            result = result.wrapping_add(
                op2.compute_volume(regs, op2.phase(), am_offset) >> rshift,
            );
            let clipmin = -clipmax - 1;
            result = clamp(result, clipmin, clipmax);
        }
        self.add_to_output(regs, output, result);
    }

    /// `fm_channel::output_4op` in ymfm_fm.ipp.
    pub fn output_4op(
        &mut self,
        output: &mut FmOutput,
        regs: &FmRegisters,
        operators: &[FmOperator; OPERATORS],
        rshift: u32,
        clipmax: i32,
    ) {
        let am_offset = regs.lfo_am_offset(self.choffs);
        let mut opmod: i32 = 0;
        let feedback = regs.ch_feedback(self.choffs);
        if feedback != 0 {
            opmod = (self.feedback[0] as i32 + self.feedback[1] as i32) >> (10 - feedback);
        }
        let op1value = {
            let op = &operators[self.ops[0] as usize];
            let v = op.compute_volume(regs, op.phase().wrapping_add(opmod as u32), am_offset);
            self.feedback_in = v as i16;
            v
        };
        if regs.ch_output_any(self.choffs) == 0 {
            return;
        }

        let algorithm_ops = ALGORITHM_OPS[regs.ch_algorithm(self.choffs) as usize] as u32;
        let mut opout: [i16; 8] = [0; 8];
        opout[0] = 0;
        opout[1] = op1value as i16;

        // operator 2
        opmod = opout[bitfield(algorithm_ops, 0, 1) as usize] as i32 >> 1;
        let op2 = &operators[self.ops[1] as usize];
        opout[2] = op2.compute_volume(regs, op2.phase().wrapping_add(opmod as u32), am_offset) as i16;
        opout[5] = opout[1].wrapping_add(opout[2]);

        // operator 3
        opmod = opout[bitfield(algorithm_ops, 1, 3) as usize] as i32 >> 1;
        let op3 = &operators[self.ops[2] as usize];
        opout[3] = op3.compute_volume(regs, op3.phase().wrapping_add(opmod as u32), am_offset) as i16;
        opout[6] = opout[1].wrapping_add(opout[3]);
        opout[7] = opout[2].wrapping_add(opout[3]);

        // operator 4 (noise_enable() is 0 for OPNA, so always compute_volume)
        let op4 = &operators[self.ops[3] as usize];
        let mut result =
            op4.compute_volume(regs, op4.phase().wrapping_add((opout[bitfield(algorithm_ops, 4, 3) as usize] as i32 >> 1) as u32), am_offset);
        result >>= rshift;

        // optionally add OP1, OP2, OP3
        let clipmin = -clipmax - 1;
        if bitfield(algorithm_ops, 7, 1) != 0 {
            result = clamp(result + (opout[1] as i32 >> rshift), clipmin, clipmax);
        }
        if bitfield(algorithm_ops, 8, 1) != 0 {
            result = clamp(result + (opout[2] as i32 >> rshift), clipmin, clipmax);
        }
        if bitfield(algorithm_ops, 9, 1) != 0 {
            result = clamp(result + (opout[3] as i32 >> rshift), clipmin, clipmax);
        }

        self.add_to_output(regs, output, result);
    }

    /// `fm_channel::output_rhythm_ch6` in ymfm_fm.ipp. OPL-only (rhythm mode);
    /// inert for OPNA (rhythm_enable() == 0, CHANNELS < 9). Kept per the port
    /// brief; never called.
    #[allow(dead_code)]
    pub fn output_rhythm_ch6(
        &mut self,
        output: &mut FmOutput,
        regs: &FmRegisters,
        operators: &[FmOperator; OPERATORS],
        rshift: u32,
        _clipmax: i32,
    ) {
        let am_offset = regs.lfo_am_offset(self.choffs);
        let mut opmod: i32 = 0;
        let feedback = regs.ch_feedback(self.choffs);
        if feedback != 0 {
            opmod = (self.feedback[0] as i32 + self.feedback[1] as i32) >> (10 - feedback);
        }
        let opout1 = {
            let op = &operators[self.ops[0] as usize];
            let v = op.compute_volume(regs, op.phase().wrapping_add(opmod as u32), am_offset);
            self.feedback_in = v as i16;
            v
        };
        opmod = if bitfield(regs.ch_algorithm(self.choffs), 0, 1) != 0 {
            0
        } else {
            opout1 >> 1
        };
        let op2 = &operators[self.ops[1] as usize];
        let result = op2.compute_volume(regs, op2.phase().wrapping_add(opmod as u32), am_offset)
            >> rshift;
        self.add_to_output(regs, output, result.wrapping_mul(2));
    }

    /// `fm_channel::output_rhythm_ch7` in ymfm_fm.ipp. OPL-only; inert for OPNA.
    #[allow(dead_code)]
    pub fn output_rhythm_ch7(
        &mut self,
        phase_select: u32,
        output: &mut FmOutput,
        regs: &FmRegisters,
        operators: &[FmOperator; OPERATORS],
        rshift: u32,
        clipmax: i32,
    ) {
        let am_offset = regs.lfo_am_offset(self.choffs);
        let noise_state = bitfield(regs.noise_state(), 0, 1);
        // High Hat
        let phase = (phase_select << 9) | (0xd0 >> (2 * (noise_state ^ phase_select)));
        let op1 = &operators[self.ops[0] as usize];
        let mut result = op1.compute_volume(regs, phase, am_offset) >> rshift;
        // Snare Drum
        let op13phase = op1.phase();
        let phase = (0x100 << bitfield(op13phase, 8, 1)) ^ (noise_state << 8);
        let op2 = &operators[self.ops[1] as usize];
        result += op2.compute_volume(regs, phase, am_offset) >> rshift;
        result = clamp(result, -clipmax - 1, clipmax);
        self.add_to_output(regs, output, result.wrapping_mul(2));
    }

    /// `fm_channel::output_rhythm_ch8` in ymfm_fm.ipp. OPL-only; inert for OPNA.
    #[allow(dead_code)]
    pub fn output_rhythm_ch8(
        &mut self,
        phase_select: u32,
        output: &mut FmOutput,
        regs: &FmRegisters,
        operators: &[FmOperator; OPERATORS],
        rshift: u32,
        clipmax: i32,
    ) {
        let am_offset = regs.lfo_am_offset(self.choffs);
        // Tom Tom
        let op1 = &operators[self.ops[0] as usize];
        let mut result = op1.compute_volume(regs, op1.phase(), am_offset) >> rshift;
        // Top Cymbal
        let phase = 0x100 | (phase_select << 9);
        let op2 = &operators[self.ops[1] as usize];
        result += op2.compute_volume(regs, phase, am_offset) >> rshift;
        result = clamp(result, -clipmax - 1, clipmax);
        self.add_to_output(regs, output, result.wrapping_mul(2));
    }
}

/// The FM engine: `fm_engine_base` in ymfm_fm.ipp, specialized for OPNA.
///
/// Divergences from ymfm:
/// - ymfm routes timer/mode/IRQ work through a `ymfm_interface`; here the
///   timers are self-contained countdowns in FM-sample units (1 FM sample ==
///   OPERATORS * prescale master ticks, so ymfm's `period * OPERATORS *
///   prescale` master ticks == `period` FM samples).
/// - `assign_operators` runs once at construction (OPNA mapping is static;
///   DYNAMIC_OPS is false).
pub struct FmEngine {
    pub regs: FmRegisters,
    pub channels: [FmChannel; CHANNELS],
    pub operators: [FmOperator; OPERATORS],
    pub env_counter: u32,
    pub status: u8,
    pub clock_prescale: u8,
    pub irq_mask: u8,
    pub irq_state: u8,
    pub timer_running: [bool; 2],
    pub timer_count: [i32; 2],
    pub total_clocks: u8,
    pub active_channels: u32,
    pub modified_channels: u32,
    pub prepare_count: u32,
}

impl FmEngine {
    pub fn new() -> Self {
        let mut regs = FmRegisters::new();
        let _ = &mut regs;
        let mut operators = [FmOperator::new(); OPERATORS];
        for opnum in 0..OPERATORS {
            operators[opnum].opoffs = operator_offset(opnum as u32);
        }
        let mut channels = [FmChannel::new(); CHANNELS];
        for chnum in 0..CHANNELS {
            channels[chnum].choffs = channel_offset(chnum as u32);
        }
        let mut eng = Self {
            regs,
            channels,
            operators,
            env_counter: 0,
            status: 0,
            clock_prescale: DEFAULT_PRESCALE,
            irq_mask: STATUS_TIMERA | STATUS_TIMERB,
            irq_state: 0,
            timer_running: [false, false],
            timer_count: [0, 0],
            total_clocks: 0,
            active_channels: ALL_CHANNELS,
            modified_channels: ALL_CHANNELS,
            prepare_count: 0,
        };
        eng.assign_operators();
        eng
    }

    /// `fm_engine_base::assign_operators` in ymfm_fm.ipp, using the fixed OPNA
    /// map from `opn_registers_base<true>::operator_map`.
    pub fn assign_operators(&mut self) {
        for chnum in 0..CHANNELS {
            for index in 0..4 {
                let opnum = OPNA_OPERATOR_MAP[chnum][index] as usize;
                self.channels[chnum].ops[index] = opnum as u8;
                self.operators[opnum].choffs = channel_offset(chnum as u32);
            }
        }
    }

    /// `fm_engine_base::reset` in ymfm_fm.ipp.
    pub fn reset(&mut self) {
        self.set_reset_status(0, 0xff);
        self.regs.reset();
        // explicitly write to the mode register since it has side-effects
        self.write(REG_MODE, 0);
        for ch in self.channels.iter_mut() {
            ch.reset();
        }
        for op in self.operators.iter_mut() {
            op.reset();
        }
    }

    /// `fm_engine_base::clock` in ymfm_fm.ipp. Returns the envelope counter,
    /// used to clock ADPCM-A.
    pub fn clock(&mut self, chanmask: u32) -> u32 {
        self.total_clocks = self.total_clocks.wrapping_add(1);

        // run timers first so a CSM key-on is prepared below in the same call
        self.clock_timers();

        // if something was modified, prepare; also prepare every 4k samples
        let mut trigger = self.modified_channels != 0;
        if !trigger {
            let old = self.prepare_count;
            self.prepare_count = self.prepare_count.wrapping_add(1);
            trigger = old >= 4096;
        }
        if trigger {
            // DYNAMIC_OPS is false for OPNA: no operator reassignment
            self.active_channels = 0;
            for chnum in 0..CHANNELS {
                if bitfield(chanmask, chnum as u32, 1) != 0 {
                    if self.channels[chnum].prepare(&self.regs, &mut self.operators) {
                        self.active_channels |= 1 << chnum;
                    }
                }
            }
            self.modified_channels = 0;
            self.prepare_count = 0;
        }

        // envelope clock divider is 3 (not 1): increment by 1 and wrap
        self.env_counter = self.env_counter.wrapping_add(1);
        if bitfield(self.env_counter, 0, 2) == EG_CLOCK_DIVIDER {
            self.env_counter = self.env_counter.wrapping_add(4 - EG_CLOCK_DIVIDER);
        }

        // clock the noise generator / LFO
        let lfo_raw_pm = self.regs.clock_noise_and_lfo();

        // now update the state of all the channels and operators
        for chnum in 0..CHANNELS {
            if bitfield(chanmask, chnum as u32, 1) != 0 {
                self.channels[chnum].clock(
                    &self.regs,
                    &mut self.operators,
                    self.env_counter,
                    lfo_raw_pm,
                );
            }
        }

        self.env_counter
    }

    /// Self-contained timer countdown (divergence: ymfm uses interface timers).
    /// Periods are in FM-sample units, matching ymfm's `period * OPERATORS *
    /// prescale` master ticks.
    fn clock_timers(&mut self) {
        for tnum in 0..2 {
            if self.timer_running[tnum] {
                self.timer_count[tnum] = self.timer_count[tnum].wrapping_sub(1);
                if self.timer_count[tnum] <= 0 {
                    self.engine_timer_expired(tnum as u32);
                }
            }
        }
    }

    /// `fm_engine_base::engine_timer_expired` in ymfm_fm.ipp.
    pub fn engine_timer_expired(&mut self, tnum: u32) {
        if tnum > 1 {
            return;
        }
        let tnum_i = tnum as usize;
        // update status
        if tnum == 0 && self.regs.enable_timer_a() != 0 {
            self.set_reset_status(STATUS_TIMERA, 0);
        } else if tnum == 1 && self.regs.enable_timer_b() != 0 {
            self.set_reset_status(STATUS_TIMERB, 0);
        }
        // if timer A fired in CSM mode, trigger CSM on all relevant channels
        if tnum == 0 && self.regs.csm() != 0 {
            for chnum in 0..CHANNELS {
                if bitfield(CSM_TRIGGER_MASK, chnum as u32, 1) != 0 {
                    self.channels[chnum].keyonoff(0xf, KEYON_CSM, &mut self.operators);
                    self.modified_channels |= 1 << chnum;
                }
            }
        }
        // reset
        self.timer_running[tnum_i] = false;
        self.update_timer(tnum, true, 0);
    }

    /// `fm_engine_base::update_timer` in ymfm_fm.ipp (FM-sample units).
    pub fn update_timer(&mut self, tnum: u32, enable: bool, delta_clocks: i32) {
        if enable && !self.timer_running[tnum as usize] {
            // period comes from the registers, and is different for each
            let mut period: i32 = if tnum == 0 {
                1024 - self.regs.timer_a_value() as i32
            } else {
                16 * (256 - self.regs.timer_b_value() as i32)
            };
            // caller can also specify a delta to account for other effects
            period += delta_clocks;
            if period < 0 {
                period = 0;
            }
            self.timer_count[tnum as usize] = period;
            self.timer_running[tnum as usize] = true;
        } else if !enable {
            self.timer_running[tnum as usize] = false;
        }
    }

    /// `fm_engine_base::engine_check_interrupts` in ymfm_fm.ipp. OPNA's
    /// STATUS_IRQ is 0, so the status register never changes here.
    pub fn engine_check_interrupts(&mut self) {
        let old_state = self.irq_state;
        self.irq_state = u8::from((self.status & self.irq_mask & !self.regs.status_mask() as u8) != 0);
        // STATUS_IRQ == 0: no status bit to set/clear
        let _ = old_state;
    }

    /// `fm_engine_base::engine_mode_write` in ymfm_fm.ipp.
    pub fn engine_mode_write(&mut self, data: u8) {
        // mark all channels as modified
        self.modified_channels = ALL_CHANNELS;
        // actually write the mode register now
        let (_, _, _) = self.regs.write(REG_MODE, data);
        // reset IRQ status -- irq_reset() is 0 for OPNA
        // reset timer status
        let mut reset_mask = 0u8;
        if self.regs.reset_timer_b() != 0 {
            reset_mask |= STATUS_TIMERB;
        }
        if self.regs.reset_timer_a() != 0 {
            reset_mask |= STATUS_TIMERA;
        }
        self.set_reset_status(0, reset_mask);
        // load timers; timer B gets a small negative adjustment
        self.update_timer(1, self.regs.load_timer_b() != 0, -(self.total_clocks as i32 & 15));
        self.update_timer(0, self.regs.load_timer_a() != 0, 0);
    }

    /// `fm_engine_base::set_reset_status` in ymfm_fm.h.
    pub fn set_reset_status(&mut self, set: u8, reset: u8) -> u8 {
        self.status = (self.status | set) & !(reset | STATUS_BUSY);
        self.engine_check_interrupts();
        self.status & !self.regs.status_mask() as u8
    }

    /// `fm_engine_base::set_irq_mask` in ymfm_fm.h.
    pub fn set_irq_mask(&mut self, mask: u8) {
        self.irq_mask = mask;
        self.engine_check_interrupts();
    }

    /// `fm_engine_base::set_clock_prescale` in ymfm_fm.h.
    pub fn set_clock_prescale(&mut self, prescale: u8) {
        self.clock_prescale = prescale;
    }

    /// `fm_engine_base::status` in ymfm_fm.ipp.
    pub fn status(&self) -> u8 {
        self.status & !STATUS_BUSY & !self.regs.status_mask() as u8
    }

    /// `fm_engine_base::output` in ymfm_fm.ipp. OPNA: rhythm_enable() == 0 and
    /// every channel is 4-op, so this is the plain 4-op loop.
    pub fn output(&mut self, output: &mut FmOutput, rshift: u32, clipmax: i32, chanmask: u32) {
        // mask out inactive channels
        let chanmask = chanmask & self.active_channels;
        for chnum in 0..CHANNELS {
            if bitfield(chanmask, chnum as u32, 1) != 0 {
                if self.channels[chnum].is4op() {
                    self.channels[chnum].output_4op(
                        output,
                        &self.regs,
                        &self.operators,
                        rshift,
                        clipmax,
                    );
                } else {
                    self.channels[chnum].output_2op(
                        output,
                        &self.regs,
                        &self.operators,
                        rshift,
                        clipmax,
                    );
                }
            }
        }
    }

    /// `fm_engine_base::write` in ymfm_fm.ipp.
    pub fn write(&mut self, regnum: u32, data: u8) {
        // special case: writes to the mode register impact timers/IRQs
        if regnum == REG_MODE {
            self.engine_mode_write(data);
            return;
        }
        // for now just mark all channels as modified
        self.modified_channels = ALL_CHANNELS;
        // most writes are passive, consumed only when needed
        let (is_keyon, keyon_channel, keyon_opmask) = self.regs.write(regnum, data);
        if is_keyon && keyon_channel < CHANNELS as u32 {
            // normal channel on/off
            self.channels[keyon_channel as usize]
                .keyonoff(keyon_opmask, KEYON_NORMAL, &mut self.operators);
        }
        // rhythm channels (CHANNELS >= 9) are N/A for OPNA
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sin_table_spot_values() {
        // die-extracted values from ymfm_fm.ipp
        assert_eq!(SIN_TABLE[0], 0x859);
        assert_eq!(SIN_TABLE[1], 0x6c3);
        assert_eq!(SIN_TABLE[255], 0x000);
    }

    #[test]
    fn power_table_spot_values() {
        // X(a) = (a | 0x400) << 2; first entry X(0x3fa) = 0x1fe8 = 8168
        assert_eq!(POWER_TABLE[0], 8168);
        assert_eq!(POWER_TABLE[0], (0x3fa | 0x400) << 2);
        // last entry X(0x000) = 0x400 << 2 = 0x1000 = 4096
        assert_eq!(POWER_TABLE[255], 4096);
        // attenuation_to_volume(0) is the max volume (shift 0)
        assert_eq!(attenuation_to_volume(0), 8168);
    }

    #[test]
    fn abs_sin_attenuation_mirror() {
        // bit 8 set inverts the index (mirror image)
        assert_eq!(abs_sin_attenuation(0x000), SIN_TABLE[0] as u32);
        assert_eq!(abs_sin_attenuation(0x100), SIN_TABLE[((!0x100u32) & 0xff) as usize] as u32);
    }

    #[test]
    fn effective_rate_ignores_zero_and_clamps() {
        assert_eq!(effective_rate(0, 7), 0);
        assert_eq!(effective_rate(10, 5), 15);
        assert_eq!(effective_rate(60, 10), 63);
    }

    #[test]
    fn detune_adjustment_sign() {
        // keycode 0, detune 0 -> 0; detune bit2 set negates
        assert_eq!(detune_adjustment(0, 0), 0);
        assert_eq!(detune_adjustment(1, 0), 0); // detune=1 -> table[0][1]=0
        assert_eq!(detune_adjustment(2, 0), 1); // detune=2 -> table[0][2]=1
        assert_eq!(detune_adjustment(4 | 2, 0), -1); // bit2 set -> negate
    }

    #[test]
    fn waveform_sign_bit() {
        // bit 9 of the index becomes the sign bit (bit 15) of the waveform
        assert_eq!(WAVEFORM[0] & 0x8000, 0);
        assert_eq!(WAVEFORM[0x200] & 0x8000, 0x8000);
    }

    #[test]
    fn register_reset_defaults() {
        let mut regs = FmRegisters::new();
        regs.reset();
        assert_eq!(regs.regdata[0xb4], 0xc0);
        assert_eq!(regs.regdata[0x1b6], 0xc0);
        assert_eq!(regs.regdata[0x00], 0x00);
    }

    #[test]
    fn latched_fnum_write() {
        // writes to 0xa0-0xaf are latched pairs; the upper half (bit 2 set,
        // i.e. 0xa4-0xa7) latches into 0xb8, and the next lower-half write
        // (0xa0-0xa3) applies it to index|4
        let mut regs = FmRegisters::new();
        regs.write(0xa4, 0x3f);
        assert_eq!(regs.regdata[0xb8], 0x3f); // latch register
        // write lower half: index 0xa0 applies the latch
        regs.write(0xa0, 0x11);
        assert_eq!(regs.regdata[0xa0], 0x11);
        assert_eq!(regs.regdata[0xa4], 0x3f); // 0xa0|4 = 0xa4 gets the latch
        // channel bits == 3 (0xa3) is ignored entirely
        regs.write(0xa3, 0x2a);
        assert_eq!(regs.regdata[0xa3], 0);
    }

    #[test]
    fn keyon_write_decoding() {
        let mut regs = FmRegisters::new();
        // channel 0, all operators on: data = 0x00 | (0<<2) | (0xf<<4) = 0xf0
        let (is_keyon, ch, opmask) = regs.write(0x28, 0xf0);
        assert!(is_keyon);
        assert_eq!(ch, 0);
        assert_eq!(opmask, 0xf);
        // channel 3 is invalid
        let (is_keyon, _, _) = regs.write(0x28, 0x03);
        assert!(!is_keyon);
    }

    #[test]
    fn compute_phase_step_basic() {
        let regs = FmRegisters::new();
        // block_freq with block=0, fnum=0x100 -> phase_step = (0x100<<0)>>2 = 0x40
        let mut cache = OpDataCache::new();
        cache.block_freq = 0x100; // block=0, fnum bits = 0x100
        cache.detune = 0;
        cache.multiple = 2; // multiple x.1 = 1.0
        // fnum = bitfield(0x100,0,11)<<1 = 0x100<<1 = 0x200; (0x200<<0)>>2 = 0x80; *2 >>1 = 0x80
        let ps = regs.compute_phase_step(0, 0, &cache, 0);
        assert_eq!(ps, 0x80);
    }

    #[test]
    fn envelope_attack_reaches_max() {
        // cache_operator_data doubles the raw attack rate, so a raw rate of
        // 0x1f (31) becomes 62 == EG_ATTACK_FULL: start_attack snaps the
        // attenuation to 0 (full volume) immediately instead of stepping.
        let mut eng = FmEngine::new();
        eng.reset();
        eng.regs.regdata[0x40] = 0x00; // total level 0
        eng.regs.regdata[0x50] = 0x1f; // attack rate 31 -> 62 after *2 scaling
        // key on channel 0; prepare() applies the pending key-on during clock
        eng.write(0x28, 0xf0);
        eng.clock(ALL_CHANNELS);
        let op = &eng.operators[0];
        assert_eq!(op.env_attenuation, 0);
        assert_eq!(op.env_state, EG_ATTACK);
    }

    #[test]
    fn envelope_attack_steps_attenuation_down() {
        // a slower attack rate (raw 15 -> 30 after *2 scaling) steps the
        // attenuation down from EG_MAX toward 0 over thousands of FM clocks
        let mut eng = FmEngine::new();
        eng.reset();
        eng.regs.regdata[0x50] = 0x0f;
        eng.write(0x28, 0xf0);
        assert_eq!(eng.operators[0].env_attenuation, EG_MAX);
        for _ in 0..2000 {
            eng.clock(ALL_CHANNELS);
        }
        assert!(eng.operators[0].env_attenuation < EG_MAX);
    }

    #[test]
    fn reattack_same_chunk_off_on() {
        // M86 driver pattern: a note's key-off and the next note's key-on land
        // in the same render chunk (no FM-engine clock between). The envelope
        // must still re-attack (immediate key-off makes clock_keystate see the
        // 0->1 transition).
        let mut eng = FmEngine::new();
        eng.reset();
        eng.regs.regdata[0x40] = 0x00; // total level 0
        eng.regs.regdata[0x50] = 0x1f; // AR 31 -> 62 == EG_ATTACK_FULL: instant attack
        eng.regs.regdata[0x80] = 0x0f; // RR 15 -> fast release (drive att up)
        // note 1: key on, instant attack
        eng.write(0x28, 0xf0);
        eng.clock(ALL_CHANNELS);
        assert_eq!(eng.operators[0].env_attenuation, 0);
        // key off; let the release run so att rises above 0
        eng.write(0x28, 0x00);
        for _ in 0..100 {
            eng.clock(ALL_CHANNELS);
        }
        let att_before = eng.operators[0].env_attenuation;
        assert!(att_before > 0, "release should raise att, got {att_before}");
        // note 2: key-off and key-on in the same chunk (no clock between)
        eng.write(0x28, 0x00);
        eng.write(0x28, 0xf0);
        eng.clock(ALL_CHANNELS);
        assert_eq!(
            eng.operators[0].env_attenuation, 0,
            "same-chunk OFF+ON must re-attack (att was {att_before})"
        );
        assert_eq!(eng.operators[0].key_state, 1);
    }

    #[test]
    fn reattack_diff_chunk_off_on() {
        // hardware-rip pattern: key-off, engine clocks (release runs), then
        // key-on. Must also re-attack.
        let mut eng = FmEngine::new();
        eng.reset();
        eng.regs.regdata[0x40] = 0x00;
        eng.regs.regdata[0x50] = 0x1f;
        eng.regs.regdata[0x80] = 0x0f;
        eng.write(0x28, 0xf0);
        eng.clock(ALL_CHANNELS);
        eng.write(0x28, 0x00);
        for _ in 0..100 {
            eng.clock(ALL_CHANNELS);
        }
        let att_before = eng.operators[0].env_attenuation;
        assert!(att_before > 0);
        eng.write(0x28, 0xf0);
        eng.clock(ALL_CHANNELS);
        assert_eq!(
            eng.operators[0].env_attenuation, 0,
            "different-chunk OFF..ON must re-attack (att was {att_before})"
        );
        assert_eq!(eng.operators[0].key_state, 1);
    }

    #[test]
    fn generate_silence_when_quiet() {
        // with no key-ons and LFO disabled, output should be silent
        let mut eng = FmEngine::new();
        eng.reset();
        let mut out = FmOutput::default();
        for _ in 0..100 {
            eng.clock(ALL_CHANNELS);
        }
        eng.output(&mut out, 1, 32767, ALL_CHANNELS);
        assert_eq!(out.data, [0, 0]);
    }
}