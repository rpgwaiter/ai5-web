//! ADPCM sections of the YM2608 (OPNA): ADPCM-A (6 channels, embedded
//! percussion) and ADPCM-B (1 channel).
//!
//! Ported from ymfm (BSD 3-Clause, Aaron Giles): `ymfm_adpcm.cpp` /
//! `ymfm_adpcm.h`.
//!
//! Divergence from ymfm: ymfm reads sample data through a host-provided
//! `ymfm_external_read(ACCESS_ADPCM_A/B, addr)`. This port reads from a fixed
//! internal memory buffer owned by the chip (`Opna::sample_memory_mut`); the
//! integrator loads percussion/sample data into it. Addresses are masked to the
//! buffer length, and ADPCM-A and ADPCM-B share the one address space.

use crate::{bitfield, clamp};

/// ADPCM-A step table (s_steps), from `adpcm_a_channel::clock` in ymfm_adpcm.cpp.
pub const ADPCM_STEPS: [u16; 49] = [
    16, 17, 19, 21, 23, 25, 28,
    31, 34, 37, 41, 45, 50, 55,
    60, 66, 73, 80, 88, 97, 107,
    118, 130, 143, 157, 173, 190, 209,
    230, 253, 279, 307, 337, 371, 408,
    449, 494, 544, 598, 658, 724, 796,
    876, 963, 1060, 1166, 1282, 1411, 1552,
];

/// ADPCM-A step increment (s_step_inc), from `adpcm_a_channel::clock`.
pub const ADPCM_STEP_INC: [i8; 8] = [-1, -1, -1, -1, 2, 5, 7, 9];

/// ADPCM-B step scale (s_step_scale), from `adpcm_b_channel::clock`.
pub const ADPCM_STEP_SCALE: [u8; 8] = [57, 57, 57, 57, 77, 102, 128, 153];

// ADPCM-B constants, from adpcm_b_channel in ymfm_adpcm.h
pub const STEP_MIN: i32 = 127;
pub const STEP_MAX: i32 = 24576;
pub const LATCH_ADDRESS: u32 = 0xffff_ffff;
pub const STATUS_EOS: u32 = 0x01;
pub const STATUS_BRDY: u32 = 0x02;
pub const STATUS_PLAYING: u32 = 0x04;
pub const STATUS_INTERNAL_DRAIN: u32 = 0x08;
pub const STATUS_INTERNAL_PLAYING: u32 = 0x10;
pub const STATUS_INTERNAL_SUPPRESS_WRITE: u32 = 0x20;
pub const STATUS_EXTERNAL: u32 = STATUS_EOS | STATUS_BRDY | STATUS_PLAYING;

pub const ADPCM_A_REGISTERS: usize = 0x30;
pub const ADPCM_A_CHANNELS: usize = 6;
pub const ADPCM_B_REGISTERS: usize = 0x11;

// =====================================================================
// ADPCM-A
// =====================================================================

/// ADPCM-A register file: `adpcm_a_registers` in ymfm_adpcm.h.
pub struct AdpcmaRegisters {
    pub regdata: [u8; ADPCM_A_REGISTERS],
}

impl AdpcmaRegisters {
    pub const fn new() -> Self {
        Self { regdata: [0; ADPCM_A_REGISTERS] }
    }

    /// `adpcm_a_registers::reset` in ymfm_adpcm.cpp: pans on, max instrument
    /// volume by default (some Neogeo homebrews rely on this).
    pub fn reset(&mut self) {
        self.regdata = [0; ADPCM_A_REGISTERS];
        self.regdata[0x08] = 0xdf;
        self.regdata[0x09] = 0xdf;
        self.regdata[0x0a] = 0xdf;
        self.regdata[0x0b] = 0xdf;
        self.regdata[0x0c] = 0xdf;
        self.regdata[0x0d] = 0xdf;
    }

    pub fn write(&mut self, index: u32, data: u8) {
        self.regdata[index as usize] = data;
    }

    pub fn dump(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 7, 1)
    }
    pub fn total_level(&self) -> u32 {
        bitfield(self.regdata[0x01] as u32, 0, 6)
    }
    pub fn ch_pan_left(&self, choffs: u32) -> u32 {
        bitfield(self.regdata[(choffs + 0x08) as usize] as u32, 7, 1)
    }
    pub fn ch_pan_right(&self, choffs: u32) -> u32 {
        bitfield(self.regdata[(choffs + 0x08) as usize] as u32, 6, 1)
    }
    pub fn ch_instrument_level(&self, choffs: u32) -> u32 {
        bitfield(self.regdata[(choffs + 0x08) as usize] as u32, 0, 5)
    }
    pub fn ch_start(&self, choffs: u32) -> u32 {
        self.regdata[(choffs + 0x10) as usize] as u32
            | ((self.regdata[(choffs + 0x18) as usize] as u32) << 8)
    }
    pub fn ch_end(&self, choffs: u32) -> u32 {
        self.regdata[(choffs + 0x20) as usize] as u32
            | ((self.regdata[(choffs + 0x28) as usize] as u32) << 8)
    }
    pub fn write_start(&mut self, choffs: u32, address: u32) {
        self.write(choffs + 0x10, address as u8);
        self.write(choffs + 0x18, (address >> 8) as u8);
    }
    pub fn write_end(&mut self, choffs: u32, address: u32) {
        self.write(choffs + 0x20, address as u8);
        self.write(choffs + 0x28, (address >> 8) as u8);
    }
}

/// ADPCM-A channel state: `adpcm_a_channel` in ymfm_adpcm.cpp.
#[derive(Clone, Copy)]
pub struct AdpcmaChannel {
    pub playing: u32,
    pub curnibble: u32,
    pub curbyte: u32,
    pub curaddress: u32,
    pub accumulator: i32,
    pub step_index: i32,
}

impl AdpcmaChannel {
    pub const fn new() -> Self {
        Self {
            playing: 0,
            curnibble: 0,
            curbyte: 0,
            curaddress: 0,
            accumulator: 0,
            step_index: 0,
        }
    }

    /// `adpcm_a_channel::reset` in ymfm_adpcm.cpp.
    pub fn reset(&mut self) {
        self.playing = 0;
        self.curnibble = 0;
        self.curbyte = 0;
        self.curaddress = 0;
        self.accumulator = 0;
        self.step_index = 0;
    }

    /// `adpcm_a_channel::keyonoff` in ymfm_adpcm.cpp. choffs is fixed per
    /// channel, so the start address is read from regs.
    pub fn keyonoff(&mut self, on: bool, regs: &AdpcmaRegisters, choffs: u32) {
        self.playing = u32::from(on);
        if self.playing != 0 {
            self.curaddress = regs.ch_start(choffs); // address_shift is 0 for OPNA
            self.curnibble = 0;
            self.curbyte = 0;
            self.accumulator = 0;
            self.step_index = 0;
        }
    }

    /// `adpcm_a_channel::clock` in ymfm_adpcm.cpp. Returns true if the sample
    /// finished (end address reached). `memory` is the sample buffer
    /// (divergence: ymfm uses ymfm_external_read).
    pub fn clock(&mut self, regs: &AdpcmaRegisters, memory: &mut [u8], choffs: u32) -> bool {
        // if not playing, just output 0
        if self.playing == 0 {
            self.accumulator = 0;
            return false;
        }

        let data;
        // if we're about to read nibble 0, fetch the data
        if self.curnibble == 0 {
            // end address is inclusive; stop when about to fetch just after it
            let end = regs.ch_end(choffs) + 1; // address_shift is 0 for OPNA
            // only low 20 bits are compared (YM2610 quirk, preserved)
            if ((self.curaddress ^ end) & 0xfffff) == 0 {
                self.playing = 0;
                self.accumulator = 0;
                return true;
            }
            let idx = (self.curaddress as usize) & (memory.len() - 1);
            self.curbyte = memory[idx] as u32;
            self.curaddress = self.curaddress.wrapping_add(1);
            data = self.curbyte >> 4;
            self.curnibble = 1;
        } else {
            // otherwise extract from the previously-fetched byte
            data = self.curbyte & 0xf;
            self.curnibble = 0;
        }

        // compute the ADPCM delta (C computes this in uint32 then stores into
        // int32_t; the value is small so the cast is exact)
        let mul = (2 * bitfield(data, 0, 3) + 1) as i32;
        let mut delta = mul * ADPCM_STEPS[self.step_index as usize] as i32 / 8;
        if bitfield(data, 3, 1) != 0 {
            delta = -delta;
        }

        // the 12-bit accumulator wraps (like the MSM5205)
        self.accumulator = (self.accumulator.wrapping_add(delta)) & 0xfff;

        // adjust ADPCM step
        self.step_index = clamp(self.step_index + ADPCM_STEP_INC[bitfield(data, 0, 3) as usize] as i32, 0, 48);

        false
    }

    /// `adpcm_a_channel::output` (NumOutputs == 2) in ymfm_adpcm.cpp.
    pub fn output(&self, output: &mut crate::fm::FmOutput, regs: &AdpcmaRegisters, choffs: u32) {
        // volume combines instrument and total levels
        let vol = (regs.ch_instrument_level(choffs) ^ 0x1f) + (regs.total_level() ^ 0x3f);
        // if combined is maximum, don't add to outputs
        if vol >= 63 {
            return;
        }
        // convert into a shift and a multiplier
        let mul = 15 - (vol & 7) as i8;
        let shift = 4 + 1 + (vol >> 3);
        // m_accumulator is a 12-bit value; shift up to sign-extend; the
        // downshift is incorporated into 'shift'
        let value = (((self.accumulator << 4) as u16 as i16 as i32).wrapping_mul(mul as i32) >> shift) & !3;
        // apply to left/right as appropriate
        if regs.ch_pan_left(choffs) != 0 {
            output.data[0] = output.data[0].wrapping_add(value);
        }
        if regs.ch_pan_right(choffs) != 0 {
            output.data[1] = output.data[1].wrapping_add(value);
        }
    }
}

/// ADPCM-A engine: `adpcm_a_engine` in ymfm_adpcm.cpp/.h.
pub struct AdpcmaEngine {
    pub regs: AdpcmaRegisters,
    pub channels: [AdpcmaChannel; ADPCM_A_CHANNELS],
}

impl AdpcmaEngine {
    pub fn new() -> Self {
        Self {
            regs: AdpcmaRegisters::new(),
            channels: [AdpcmaChannel::new(); ADPCM_A_CHANNELS],
        }
    }

    /// `adpcm_a_engine::reset` in ymfm_adpcm.cpp.
    pub fn reset(&mut self) {
        self.regs.reset();
        for ch in self.channels.iter_mut() {
            ch.reset();
        }
    }

    /// `adpcm_a_engine::clock` in ymfm_adpcm.cpp. Returns the bitmask of
    /// completed samples.
    pub fn clock(&mut self, chanmask: u32, memory: &mut [u8]) -> u32 {
        let mut result = 0;
        for chnum in 0..ADPCM_A_CHANNELS {
            if bitfield(chanmask, chnum as u32, 1) != 0 {
                if self.channels[chnum].clock(&self.regs, memory, chnum as u32) {
                    result |= 1 << chnum;
                }
            }
        }
        result
    }

    /// `adpcm_a_engine::output` (NumOutputs == 2) in ymfm_adpcm.cpp.
    pub fn output(&self, output: &mut crate::fm::FmOutput, chanmask: u32) {
        for chnum in 0..ADPCM_A_CHANNELS {
            if bitfield(chanmask, chnum as u32, 1) != 0 {
                self.channels[chnum].output(output, &self.regs, chnum as u32);
            }
        }
    }

    /// `adpcm_a_engine::write` in ymfm_adpcm.cpp.
    pub fn write(&mut self, regnum: u32, data: u8) {
        self.regs.write(regnum, data);
        // actively handle writes to the control register
        if regnum == 0x00 {
            for chnum in 0..ADPCM_A_CHANNELS {
                if bitfield(data as u32, chnum as u32, 1) != 0 {
                    // key on unless the dump bit (bit 7) is set
                    self.channels[chnum].keyonoff(bitfield(data as u32, 7, 1) == 0, &self.regs, chnum as u32);
                }
            }
        }
    }

    /// `adpcm_a_engine::set_start_end` in ymfm_adpcm.h (hardcoded YM2608
    /// percussion).
    pub fn set_start_end(&mut self, chnum: u32, start: u32, end: u32) {
        self.regs.write_start(chnum, start);
        self.regs.write_end(chnum, end);
    }
}

// =====================================================================
// ADPCM-B
// =====================================================================

/// ADPCM-B register file: `adpcm_b_registers` in ymfm_adpcm.h.
pub struct AdpcmbRegisters {
    pub regdata: [u8; ADPCM_B_REGISTERS],
}

impl AdpcmbRegisters {
    pub const fn new() -> Self {
        Self { regdata: [0; ADPCM_B_REGISTERS] }
    }

    /// `adpcm_b_registers::reset` in ymfm_adpcm.cpp: limit wide open by default.
    pub fn reset(&mut self) {
        self.regdata = [0; ADPCM_B_REGISTERS];
        self.regdata[0x0c] = 0xff;
        self.regdata[0x0d] = 0xff;
    }

    pub fn read(&self, index: u32) -> u8 {
        self.regdata[index as usize]
    }
    pub fn write(&mut self, index: u32, data: u8) {
        self.regdata[index as usize] = data;
    }

    pub fn execute(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 7, 1)
    }
    pub fn record(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 6, 1)
    }
    pub fn external(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 5, 1)
    }
    pub fn repeat(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 4, 1)
    }
    pub fn speaker(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 3, 1)
    }
    pub fn resetflag(&self) -> u32 {
        bitfield(self.regdata[0x00] as u32, 0, 1)
    }
    pub fn pan_left(&self) -> u32 {
        bitfield(self.regdata[0x01] as u32, 7, 1)
    }
    pub fn pan_right(&self) -> u32 {
        bitfield(self.regdata[0x01] as u32, 6, 1)
    }
    pub fn start(&self) -> u32 {
        self.regdata[0x02] as u32 | ((self.regdata[0x03] as u32) << 8)
    }
    pub fn end(&self) -> u32 {
        self.regdata[0x04] as u32 | ((self.regdata[0x05] as u32) << 8)
    }
    pub fn prescale(&self) -> u32 {
        self.regdata[0x06] as u32 | (bitfield(self.regdata[0x07] as u32, 0, 3) << 8)
    }
    pub fn cpudata(&self) -> u32 {
        self.regdata[0x08] as u32
    }
    pub fn delta_n(&self) -> u32 {
        self.regdata[0x09] as u32 | ((self.regdata[0x0a] as u32) << 8)
    }
    pub fn level(&self) -> u32 {
        self.regdata[0x0b] as u32
    }
    pub fn limit(&self) -> u32 {
        self.regdata[0x0c] as u32 | ((self.regdata[0x0d] as u32) << 8)
    }
    pub fn rom_ram(&self) -> u32 {
        bitfield(self.regdata[0x01] as u32, 0, 1)
    }
    pub fn dram_8bit(&self) -> u32 {
        bitfield(self.regdata[0x01] as u32, 1, 1)
    }
}

/// ADPCM-B channel: `adpcm_b_channel` in ymfm_adpcm.cpp/.h.
#[derive(Clone, Copy)]
pub struct AdpcmbChannel {
    pub status: u32,
    pub buffer: u32,
    pub nibbles: u32,
    pub position: u32,
    pub curaddress: u32,
    pub accumulator: i32,
    pub output: i32,
    pub prev_output: i32,
    pub adpcm_step: i32,
}

impl AdpcmbChannel {
    pub fn new() -> Self {
        Self {
            status: STATUS_BRDY,
            buffer: 0,
            nibbles: 0,
            position: 0,
            curaddress: 0,
            accumulator: 0,
            output: 0,
            prev_output: 0,
            adpcm_step: STEP_MIN,
        }
    }

    /// `adpcm_b_channel::reset` in ymfm_adpcm.cpp.
    pub fn reset(&mut self) {
        self.status = STATUS_BRDY;
        self.buffer = 0;
        self.nibbles = 0;
        self.position = 0;
        self.curaddress = 0;
        self.accumulator = 0;
        self.output = 0;
        self.prev_output = 0;
        self.adpcm_step = STEP_MIN;
    }

    /// `adpcm_b_channel::set_reset_status` in ymfm_adpcm.h.
    pub fn set_reset_status(&mut self, set: u32, reset: u32) {
        self.status = (self.status & !reset) | set;
    }

    /// `adpcm_b_channel::status` in ymfm_adpcm.h.
    pub fn status(&self) -> u8 {
        (self.status & STATUS_EXTERNAL) as u8
    }

    /// `adpcm_b_channel::clear_status` in ymfm_adpcm.h.
    pub fn clear_status(&mut self, status: u8) {
        self.status &= !((status as u32) & STATUS_EXTERNAL);
    }

    /// `adpcm_b_channel::address_shift` in ymfm_adpcm.cpp. addrshift is 0 for
    /// YM2608, so this depends on the rom_ram/dram_8bit register bits.
    pub fn address_shift(&self, regs: &AdpcmbRegisters) -> u32 {
        if regs.rom_ram() != 0 || regs.dram_8bit() != 0 {
            5
        } else {
            2
        }
    }

    /// `adpcm_b_channel::advance_address` in ymfm_adpcm.cpp. Returns true if
    /// the end address was hit.
    pub fn advance_address(&mut self, regs: &AdpcmbRegisters) -> bool {
        let shift = self.address_shift(regs);
        let mask = (1 << shift) - 1;
        // if at the end of a unit, check for end/limit
        if (self.curaddress & mask) == mask {
            let unitaddr = self.curaddress >> shift;
            if unitaddr == regs.end() {
                return true;
            } else if unitaddr == regs.limit() {
                // wrap at the limit address; this does not report any status
                self.curaddress = 0;
                return false;
            }
        }
        self.curaddress = (self.curaddress.wrapping_add(1)) & 0xff_ffff;
        false
    }

    /// `adpcm_b_channel::latch_addresses` in ymfm_adpcm.h.
    pub fn latch_addresses(&mut self, regs: &AdpcmbRegisters) {
        self.curaddress = if regs.external() != 0 {
            regs.start() << self.address_shift(regs)
        } else {
            0
        };
    }

    /// `adpcm_b_channel::append_buffer_byte` in ymfm_adpcm.h.
    pub fn append_buffer_byte(&mut self, data: u8) {
        self.buffer |= (data as u32) << ((24 - 4 * self.nibbles) & 31);
        self.nibbles += 2;
    }

    /// `adpcm_b_channel::consume_nibbles` in ymfm_adpcm.h.
    pub fn consume_nibbles(&mut self, count: u32) -> u32 {
        let result = self.buffer >> (32 - 4 * count);
        self.buffer <<= 4 * count;
        self.nibbles = if self.nibbles > count { self.nibbles - count } else { 0 };
        result
    }

    /// `adpcm_b_channel::request_data` in ymfm_adpcm.cpp. Returns true if the
    /// end was hit. `memory` is the sample buffer (divergence: ymfm uses
    /// ymfm_external_read).
    pub fn request_data(&mut self, regs: &mut AdpcmbRegisters, memory: &mut [u8]) -> bool {
        // pick up the current address if this is the first read
        if self.curaddress == LATCH_ADDRESS {
            self.latch_addresses(regs);
        }
        // if CPU-driven, just set the flag and return false
        if regs.external() == 0 {
            // if data was written, consume it
            if (self.status & STATUS_BRDY) == 0 {
                self.append_buffer_byte(regs.cpudata() as u8);
            }
            self.set_reset_status(STATUS_BRDY, 0);
            return false;
        }
        // append the new byte to our buffer; also write to the cpudata register
        // to match behavior of dummy reads from real chip
        let idx = (self.curaddress as usize) & (memory.len() - 1);
        let data = memory[idx];
        self.append_buffer_byte(data);
        regs.write(0x08, data);
        // advance the address, returning true if we hit the end
        self.advance_address(regs)
    }

    /// `adpcm_b_channel::read_ram` in ymfm_adpcm.cpp.
    pub fn read_ram(&mut self, regs: &mut AdpcmbRegisters, memory: &mut [u8]) -> u8 {
        // if this is the first read, ensure at least 2 bytes are available,
        // padding with the cpudata register if needed
        if self.curaddress == LATCH_ADDRESS {
            self.set_reset_status(0, STATUS_INTERNAL_DRAIN);
            while self.nibbles < 4 {
                self.append_buffer_byte(regs.cpudata() as u8);
            }
        }
        // if we have the nibbles, return them
        let result = self.consume_nibbles(2) as u8;
        self.set_reset_status(STATUS_BRDY, 0);
        // if we previously hit the end and we're draining, see if we're out
        if (self.status & STATUS_INTERNAL_DRAIN) != 0 {
            if self.nibbles == 0 {
                self.set_reset_status(STATUS_EOS, STATUS_INTERNAL_DRAIN);
                if regs.repeat() != 0 {
                    // if repeating, add one dummy sample and fetch the first byte
                    self.append_buffer_byte(regs.cpudata() as u8);
                    self.curaddress = regs.start() << self.address_shift(regs);
                    self.request_data(regs, memory);
                } else {
                    self.curaddress = LATCH_ADDRESS;
                }
            }
        } else if self.request_data(regs, memory) {
            self.set_reset_status(STATUS_INTERNAL_DRAIN, 0);
        }
        result
    }

    /// `adpcm_b_channel::write_ram` in ymfm_adpcm.cpp.
    pub fn write_ram(&mut self, value: u8, regs: &mut AdpcmbRegisters, memory: &mut [u8]) {
        // normal write case, unsuppressed
        if (self.status & STATUS_INTERNAL_SUPPRESS_WRITE) == 0 {
            if self.curaddress == LATCH_ADDRESS {
                self.latch_addresses(regs);
            }
            let idx = (self.curaddress as usize) & (memory.len() - 1);
            memory[idx] = value;
            self.set_reset_status(STATUS_BRDY, 0);
            // advance; if we hit the end, signal EOS and go back to latching
            if self.advance_address(regs) {
                self.set_reset_status(STATUS_EOS, 0);
                self.curaddress = LATCH_ADDRESS;
                if regs.repeat() != 0 {
                    // in the repeat case, suppress further writes
                    self.set_reset_status(STATUS_INTERNAL_SUPPRESS_WRITE, 0);
                }
            }
        }
        // suppressed writes after reaching stop address in repeat mode
        if (self.status & STATUS_INTERNAL_SUPPRESS_WRITE) != 0 {
            // reset the buffer to 4 nibbles with 0 and the value written, then
            // trigger a read cycle
            self.buffer = (value as u32) << 16;
            self.nibbles = 4;
            self.read_ram(regs, memory);
        }
    }

    /// `adpcm_b_channel::clock` in ymfm_adpcm.cpp.
    pub fn clock(&mut self, regs: &mut AdpcmbRegisters, memory: &mut [u8]) {
        // only process if active and not recording (which we don't support)
        if regs.execute() == 0 || regs.record() != 0 || (self.status & STATUS_INTERNAL_PLAYING) == 0 {
            self.prev_output = self.output;
            self.position = 0;
            self.set_reset_status(0, STATUS_INTERNAL_PLAYING);
            return;
        }
        // otherwise, advance the step
        let position = self.position.wrapping_add(regs.delta_n());
        self.position = position & 0xffff;
        if position < 0x10000 {
            return;
        }
        // if we have nibbles available, process them
        if self.nibbles != 0 {
            let data = self.consume_nibbles(1) as u8;
            // forecast to next forecast: 1/8, 3/8, 5/8, 7/8, 9/8, 11/8, 13/8, 15/8
            let mul = (2 * bitfield(data as u32, 0, 3) + 1) as i32;
            let mut delta = mul * self.adpcm_step / 8;
            if bitfield(data as u32, 3, 1) != 0 {
                delta = -delta;
            }
            // add and clamp to 16 bits
            self.accumulator = clamp(self.accumulator.wrapping_add(delta), -32768, 32767);
            // scale the ADPCM step: 0.9, 0.9, 0.9, 0.9, 1.2, 1.6, 2.0, 2.4
            self.adpcm_step = clamp(
                self.adpcm_step.wrapping_mul(ADPCM_STEP_SCALE[bitfield(data as u32, 0, 3) as usize] as i32) / 64,
                STEP_MIN,
                STEP_MAX,
            );
            // make the new output equal to the accumulator
            self.prev_output = self.output;
            self.output = self.accumulator;
            // if we've drained all the nibbles, we're at a repeat point or end
            if self.nibbles == 0 {
                // reset the ADPCM state (but leave output alone)
                self.accumulator = 0;
                self.adpcm_step = STEP_MIN;
                // always set EOS bit, even if repeating
                self.set_reset_status(STATUS_EOS, 0);
                // clear playing flag if we're not repeating
                if regs.repeat() == 0 {
                    self.set_reset_status(0, STATUS_INTERNAL_PLAYING);
                }
            }
        }
        // if we don't have at least 3 nibbles in the buffer, request more data
        if (self.status & STATUS_INTERNAL_PLAYING) != 0 && self.nibbles < 3 {
            // if we hit the end address after this fetch, handle looping/ending
            if self.request_data(regs, memory) {
                // the final 3 samples are not played; chop them from the stream
                self.consume_nibbles(3);
                // if repeating, set the current address back to start
                if regs.repeat() != 0 {
                    self.latch_addresses(regs);
                }
            }
        }
    }

    /// `adpcm_b_channel::output` (NumOutputs == 2) in ymfm_adpcm.cpp.
    pub fn output(&self, output: &mut crate::fm::FmOutput, regs: &AdpcmbRegisters, rshift: u32) {
        // linear interpolation between samples
        let pos = self.position as i32;
        let interp = self
            .prev_output
            .wrapping_mul(((self.position ^ 0xffff).wrapping_add(1)) as i32)
            .wrapping_add(self.output.wrapping_mul(pos))
            >> 16;
        // apply volume (level) in a linear fashion and reduce
        let result = interp.wrapping_mul(regs.level() as i32) >> (8 + rshift);
        // apply to left/right
        if regs.pan_left() != 0 {
            output.data[0] = output.data[0].wrapping_add(result);
        }
        if regs.pan_right() != 0 {
            output.data[1] = output.data[1].wrapping_add(result);
        }
    }

    /// `adpcm_b_channel::read` in ymfm_adpcm.cpp.
    pub fn read(&mut self, regnum: u32, regs: &mut AdpcmbRegisters, memory: &mut [u8]) -> u8 {
        let mut result = 0;
        // register 8 reads over the bus under some conditions
        if regnum == 0x08 && regs.execute() == 0 && regs.record() == 0 && regs.external() != 0 {
            result = self.read_ram(regs, memory);
        }
        result
    }

    /// `adpcm_b_channel::write` in ymfm_adpcm.cpp.
    pub fn write(&mut self, regnum: u32, value: u8, regs: &mut AdpcmbRegisters, memory: &mut [u8]) {
        // register 0 can do a reset; also resets the dummy read counter
        if regnum == 0x00 {
            if regs.resetflag() != 0 {
                // reset flag stops playback and holds output
                self.set_reset_status(
                    STATUS_BRDY | if (self.status & STATUS_INTERNAL_PLAYING) != 0 { STATUS_EOS } else { 0 },
                    STATUS_INTERNAL_PLAYING,
                );
            } else {
                // all other modes set up for an operation
                self.set_reset_status(
                    STATUS_BRDY,
                    STATUS_PLAYING | STATUS_INTERNAL_DRAIN | STATUS_INTERNAL_PLAYING | STATUS_INTERNAL_SUPPRESS_WRITE,
                );
                // flag the address to be latched at the next access
                self.curaddress = LATCH_ADDRESS;
                // if playing, set the playing status
                if regs.execute() != 0 {
                    self.buffer = 0;
                    self.nibbles = 0;
                    self.position = 0;
                    self.accumulator = 0;
                    self.adpcm_step = STEP_MIN;
                    self.output = 0;
                    self.set_reset_status(STATUS_PLAYING | STATUS_INTERNAL_PLAYING, STATUS_EOS);
                }
            }
        } else if regnum == 0x08 {
            // writing during execute
            if regs.execute() != 0 {
                // if writing from the CPU during execute, clear the ready flag
                if regs.record() == 0 && regs.external() == 0 {
                    self.set_reset_status(0, STATUS_BRDY);
                }
            } else if regs.external() != 0 && regs.record() != 0 {
                // record mode: write data to RAM
                self.write_ram(value, regs, memory);
            } else {
                // external non-record: behaves like a read
                self.read_ram(regs, memory);
            }
        }
    }
}

/// ADPCM-B engine: `adpcm_b_engine` in ymfm_adpcm.cpp/.h.
pub struct AdpcmbEngine {
    pub regs: AdpcmbRegisters,
    pub channel: AdpcmbChannel,
}

impl AdpcmbEngine {
    pub fn new() -> Self {
        Self {
            regs: AdpcmbRegisters::new(),
            channel: AdpcmbChannel::new(),
        }
    }

    /// `adpcm_b_engine::reset` in ymfm_adpcm.cpp.
    pub fn reset(&mut self) {
        self.regs.reset();
        self.channel.reset();
    }

    /// `adpcm_b_engine::clock` in ymfm_adpcm.cpp.
    pub fn clock(&mut self, memory: &mut [u8]) {
        self.channel.clock(&mut self.regs, memory);
    }

    /// `adpcm_b_engine::output` (NumOutputs == 2) in ymfm_adpcm.cpp.
    pub fn output(&self, output: &mut crate::fm::FmOutput, rshift: u32) {
        self.channel.output(output, &self.regs, rshift);
    }

    /// `adpcm_b_engine::read` in ymfm_adpcm.h.
    pub fn read(&mut self, regnum: u32, memory: &mut [u8]) -> u8 {
        self.channel.read(regnum, &mut self.regs, memory)
    }

    /// `adpcm_b_engine::write` in ymfm_adpcm.cpp.
    pub fn write(&mut self, regnum: u32, data: u8, memory: &mut [u8]) {
        self.regs.write(regnum, data);
        self.channel.write(regnum, data, &mut self.regs, memory);
    }

    /// `adpcm_b_engine::status` in ymfm_adpcm.h.
    pub fn status(&self) -> u8 {
        self.channel.status()
    }

    /// `adpcm_b_engine::clear_status` in ymfm_adpcm.h.
    pub fn clear_status(&mut self, status: u8) {
        self.channel.clear_status(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adpcm_a_step_table() {
        assert_eq!(ADPCM_STEPS[0], 16);
        assert_eq!(ADPCM_STEPS[48], 1552);
        assert_eq!(ADPCM_STEP_INC[0], -1);
        assert_eq!(ADPCM_STEP_INC[7], 9);
    }

    #[test]
    fn adpcm_b_step_scale() {
        assert_eq!(ADPCM_STEP_SCALE[0], 57);
        assert_eq!(ADPCM_STEP_SCALE[7], 153);
    }

    #[test]
    fn adpcm_a_reset_mutes_output() {
        // after reset, instrument level is max (0x1f), so vol >= 63 -> silent
        let mut eng = AdpcmaEngine::new();
        eng.reset();
        assert_eq!(eng.regs.ch_instrument_level(0), 0x1f);
        assert_eq!(eng.regs.total_level(), 0);
        // vol = (0x1f ^ 0x1f) + (0 ^ 0x3f) = 0 + 0x3f = 63 -> muted
        let mut out = crate::fm::FmOutput::default();
        eng.channels[0].output(&mut out, &eng.regs, 0);
        assert_eq!(out.data, [0, 0]);
    }

    #[test]
    fn adpcm_a_keyon_sets_address() {
        let mut eng = AdpcmaEngine::new();
        eng.reset();
        // channel 0 start = 0x0100
        eng.regs.write_start(0, 0x0100);
        eng.channels[0].keyonoff(true, &eng.regs, 0);
        assert_eq!(eng.channels[0].curaddress, 0x0100);
        assert_eq!(eng.channels[0].playing, 1);
    }

    #[test]
    fn adpcm_a_predictor_wraps_12bit() {
        // feed a known byte sequence and check the accumulator stays 12-bit
        let mut mem = [0u8; 16];
        mem[0] = 0x71; // nibble 7 -> delta positive
        let mut eng = AdpcmaEngine::new();
        eng.reset();
        eng.regs.write_start(0, 0);
        eng.regs.write_end(0, 15);
        eng.channels[0].keyonoff(true, &eng.regs, 0);
        // clock a few times
        for _ in 0..4 {
            eng.channels[0].clock(&eng.regs, &mut mem, 0);
        }
        assert!(eng.channels[0].accumulator <= 0xfff);
    }

    #[test]
    fn adpcm_b_reset_status() {
        let eng = AdpcmbEngine::new();
        // initial status is BRDY
        assert_eq!(eng.channel.status(), STATUS_BRDY as u8);
    }

    #[test]
    fn adpcm_b_limit_wide_open() {
        let mut eng = AdpcmbEngine::new();
        eng.reset();
        assert_eq!(eng.regs.limit(), 0xffff);
    }

    #[test]
    fn adpcm_b_consume_nibbles() {
        let mut ch = AdpcmbChannel::new();
        // append two bytes: 0xAB, 0xCD -> buffer left-justified
        ch.append_buffer_byte(0xab);
        ch.append_buffer_byte(0xcd);
        assert_eq!(ch.nibbles, 4);
        // consume 1 nibble -> 0xa
        assert_eq!(ch.consume_nibbles(1), 0xa);
        assert_eq!(ch.nibbles, 3);
    }
}