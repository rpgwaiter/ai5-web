//! Emulator-style save states: whole-VM snapshots for debugging.
//!
//! The C engine has no counterpart — it restarts from the script — so this
//! is a port-only debug feature (docs §7). The codec is hand-rolled
//! little-endian, in the port's no-dependency style: every field gets an
//! explicit encode/decode call, and a layout change bumps
//! [`STATE_VERSION`] instead of silently reinterpreting old bytes.
//!
//! What is *not* in the state: the [`crate::vm::GameFiles`] provider and the
//! `now_ms` clock (host-owned; they survive a restore), the font caches
//! (rebuilt from the registered faces), the audio event queue (host-side
//! notifications), the step budget and deadline (host config), and the
//! syscall trace.

use crate::vm::{Pointer, VmError};

/// Save-state format version. [`Vm::load_state`](crate::vm::Vm::load_state)
/// rejects states carrying any other version.
pub const STATE_VERSION: u32 = 2;

/// Magic header of every state: `AI5S` plus the version.
pub const MAGIC: &[u8; 4] = b"AI5S";

/// Little-endian writer for the save-state codec.
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
    pub fn bool(&mut self, v: bool) {
        self.u8(v as u8);
    }
    /// Length-prefixed byte run.
    pub fn bytes(&mut self, v: &[u8]) {
        self.u64(v.len() as u64);
        self.buf.extend_from_slice(v);
    }
    pub fn string(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    pub fn pointer(&mut self, p: Pointer) {
        self.u64(p.code as u64);
        self.u64(p.ptr as u64);
    }
    /// The magic header every state starts with.
    pub fn magic(&mut self) {
        self.buf.extend_from_slice(MAGIC);
        self.u32(STATE_VERSION);
    }
    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

/// Little-endian reader with bounds checks. Every read past the end, a bad
/// magic or version, or trailing bytes is an error, so a truncated or foreign
/// state fails loudly instead of decoding garbage.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], VmError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| short_state())?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn u8(&mut self) -> Result<u8, VmError> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, VmError> {
        let mut b = [0u8; 2];
        b.copy_from_slice(self.take(2)?);
        Ok(u16::from_le_bytes(b))
    }
    pub fn u32(&mut self) -> Result<u32, VmError> {
        let mut b = [0u8; 4];
        b.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(b))
    }
    pub fn u64(&mut self) -> Result<u64, VmError> {
        let mut b = [0u8; 8];
        b.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(b))
    }
    pub fn f32(&mut self) -> Result<f32, VmError> {
        Ok(f32::from_bits(self.u32()?))
    }
    pub fn bool(&mut self) -> Result<bool, VmError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(VmError {
                message: format!("save state byte {} is not 0 or 1", self.pos - 1),
                parked: false,
            }),
        }
    }
    pub fn bytes(&mut self) -> Result<Vec<u8>, VmError> {
        let n = self.u64()?;
        Ok(self.take(n as usize)?.to_vec())
    }
    pub fn string(&mut self) -> Result<String, VmError> {
        let b = self.bytes()?;
        String::from_utf8(b).map_err(|e| VmError {
            message: format!("save state string: {e}"),
            parked: false,
        })
    }
    pub fn pointer(&mut self) -> Result<Pointer, VmError> {
        Ok(Pointer {
            code: self.u64()? as usize,
            ptr: self.u64()? as usize,
        })
    }
    /// Check the magic header and version.
    pub fn check_magic(&mut self) -> Result<(), VmError> {
        if self.take(4)? != MAGIC {
            return Err(VmError {
                message: "not a save state (bad magic)".to_string(),
                parked: false,
            });
        }
        let version = self.u32()?;
        if version != STATE_VERSION {
            return Err(VmError {
                message: format!(
                    "save state version {version} != {}",
                    STATE_VERSION
                ),
                parked: false,
            });
        }
        Ok(())
    }
    /// Every byte consumed and nothing left over.
    pub fn finish(&self) -> Result<(), VmError> {
        if self.pos != self.buf.len() {
            return Err(VmError {
                message: format!(
                    "save state has {} trailing byte(s)",
                    self.buf.len() - self.pos
                ),
                parked: false,
            });
        }
        Ok(())
    }
}

fn short_state() -> VmError {
    VmError {
        message: "save state ended mid-field".to_string(),
        parked: false,
    }
}