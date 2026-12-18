//! Flat 32-bit address space the MES bytecode reads and writes.
//!
//! Ported from `include/memory.h` (`struct memory`, `struct memory_ptr`) and
//! the YU-NO layout in `src/yuno.c` (`VAR4_OFF` .. `HEAP_OFF`,
//! `yuno_mem_init`, `yuno_mem_restore`). Every pointer a script can form is a
//! byte offset into this one buffer, exactly like `memory_raw` in the C engine.
//!
//! Layout (offsets in bytes):
//!
//! ```text
//! 0x0000  mes_name            [128]   NUL-terminated upper-case MES name
//! 0x0080  var4                [4096]  1-byte flags (script "cflags")
//! 0x1080  sysvar16_ptr        u32     = SYSVAR16_OFF (pointer table entry)
//! 0x1084  var16               [26]    u16 script variables
//! 0x10B8  sysvar16            [26]    u16 system variables (see `sys16`)
//! 0x10EC  var32               [26]    u32 script variables
//! 0x1154  sysvar32            [161]   u32 system variables (see `sys32`)
//! 0x13D8  heap                ...     free space; sysvar16[0] points here
//! 0x2000  file_data           [0x630D40]  loaded MES / DATA / CG bytes
//! 0x632D40 palette            [0x400]     256 x BGR0
//! 0x633140 saved_palette      [0x400]
//! 0x633540 menu_entry_addresses [200 x u32]
//! 0x633860 menu_entry_numbers   [200 x u32]
//! 0x633B80 backlog            [2048 x 64]
//! 0x653B80 map_data           [52]
//! 0x653BB4 end
//! ```
//!
//! Only the `sysvar16` / `sysvar32` indices in this module are the CLASSICS
//! table indices used by scripts (`codes.c` `CLASSICS_INT_TO_SYSVAR16`), not
//! the enum order in `ai5/mes.h`.

/// Size of the mes_name header (`MES_NAME_SIZE` in `yuno.c`).
pub const MES_NAME_SIZE: usize = 128;
/// Start of the 4 KiB flag area (`VAR4_OFF` in `yuno.c`).
pub const VAR4_OFF: usize = MES_NAME_SIZE;
/// Size of the flag area (`VAR4_SIZE` in `yuno.c`).
pub const VAR4_SIZE: usize = 4096;
/// Pointer slot holding the address of `sysvar16` (`SV16_PTR_OFF`).
pub const SV16_PTR_OFF: usize = VAR4_OFF + VAR4_SIZE;
/// Start of `var16[26]` (`VAR16_OFF`).
pub const VAR16_OFF: usize = SV16_PTR_OFF + 4;
/// Start of `sysvar16[26]` (`SYSVAR16_OFF`).
pub const SYSVAR16_OFF: usize = VAR16_OFF + 26 * 2;
/// Start of `var32[26]` (`VAR32_OFF`).
pub const VAR32_OFF: usize = SYSVAR16_OFF + 26 * 2;
/// Start of `sysvar32[161]` (`SYSVAR32_OFF`).
pub const SYSVAR32_OFF: usize = VAR32_OFF + 26 * 4;
/// First byte of the heap (`HEAP_OFF`). Asserted to equal 0x13d8 in `yuno.c`.
pub const HEAP_OFF: usize = SYSVAR32_OFF + 161 * 4;
/// Size of the 16-bit address space area (`MEMORY_MEM16_MAX_SIZE` in
/// `memory.h`); `file_data` starts right after it.
pub const MEM16_SIZE: usize = 0x2000;
/// Start of the 16-bit address space's tail: the `file_data` buffer.
pub const FILE_DATA_OFF: usize = MEM16_SIZE;
/// Size of the file buffer (`MEMORY_FILE_DATA_SIZE` in `memory.h`).
pub const FILE_DATA_SIZE: usize = 0x630d40;
/// Start of the palette (`offsetof(struct memory, palette)`).
pub const PALETTE_OFF: usize = FILE_DATA_OFF + FILE_DATA_SIZE;
/// Size of the palette: 256 entries of 4 bytes.
pub const PALETTE_SIZE: usize = 0x400;
/// Start of the saved palette.
pub const SAVED_PALETTE_OFF: usize = PALETTE_OFF + PALETTE_SIZE;
/// Number of menu entry slots (`MEMORY_MENU_ENTRY_MAX`).
pub const MENU_ENTRY_MAX: usize = 200;
/// Start of `menu_entry_addresses[200]` (u32 each).
pub const MENU_ADDR_OFF: usize = SAVED_PALETTE_OFF + PALETTE_SIZE;
/// Start of `menu_entry_numbers[200]` (u32 each).
pub const MENU_NUM_OFF: usize = MENU_ADDR_OFF + MENU_ENTRY_MAX * 4;
/// Backlog size: 64 entries of 2048 bytes (`MEMORY_BACKLOG_*`).
pub const BACKLOG_OFF: usize = MENU_NUM_OFF + MENU_ENTRY_MAX * 4;
/// Start of `map_data[52]`.
pub const MAP_DATA_OFF: usize = BACKLOG_OFF + 2048 * 64;
/// Total size of the address space (`sizeof(struct memory)`).
pub const MEMORY_SIZE: usize = MAP_DATA_OFF + 52;

/// Indices into `sysvar16` (CLASSICS script numbering, `codes.c`).
pub mod sys16 {
    pub const HEAP: u32 = 0;
    pub const DST_SURFACE: u32 = 1;
    pub const FLAGS: u32 = 2;
    pub const CURSOR_X: u32 = 3;
    pub const CURSOR_Y: u32 = 4;
    pub const TEXT_START_X: u32 = 5;
    pub const TEXT_START_Y: u32 = 6;
    pub const TEXT_END_X: u32 = 7;
    pub const TEXT_END_Y: u32 = 8;
    pub const TEXT_CURSOR_X: u32 = 9;
    pub const TEXT_CURSOR_Y: u32 = 10;
    pub const DISPLAY_NUMBER_FLAGS: u32 = 11;
    pub const FONT_WIDTH: u32 = 12;
    pub const FONT_HEIGHT: u32 = 13;
    pub const FONT_WEIGHT: u32 = 14;
    pub const CHAR_SPACE: u32 = 15;
    pub const LINE_SPACE: u32 = 16;
    pub const CG_X: u32 = 17;
    pub const CG_Y: u32 = 18;
    pub const CG_W: u32 = 19;
    pub const CG_H: u32 = 20;
    pub const NR_MENU_ENTRIES: u32 = 21;
    pub const MENU_NO: u32 = 22;
    pub const MASK_COLOR: u32 = 23;
}

/// Indices into `sysvar32` (CLASSICS script numbering, `codes.c`).
pub mod sys32 {
    pub const MEMORY: u32 = 0;
    pub const CG_OFFSET: u32 = 1;
    pub const DATA_OFFSET: u32 = 2;
    pub const PALETTE: u32 = 5;
    pub const FILE_DATA: u32 = 7;
    pub const MENU_ENTRY_ADDRESSES: u32 = 8;
    pub const MENU_ENTRY_NUMBERS: u32 = 9;
}

/// Flag bits stored in `sysvar16[FLAGS]` (`game->flags[]` in `yuno.c`).
pub mod flag {
    pub const REFLECTOR: u16 = 0x0002;
    pub const ANIM_ENABLE: u16 = 0x0004;
    pub const MENU_RETURN: u16 = 0x0008;
    pub const RETURN: u16 = 0x0010;
    pub const LOAD_PALETTE: u16 = 0x2000;
    pub const SKIP_KEYUP: u16 = 0x4000;
    pub const PALETTE_ONLY: u16 = 0x8000;
}

/// The 32-bit address space. Reads and writes return `None` when the
/// requested range falls outside the buffer, which the VM reports as an
/// out-of-bounds error (the C engine's `mem_ptr_valid` checks).
#[derive(Clone)]
pub struct Memory {
    bytes: Vec<u8>,
}

impl std::fmt::Debug for Memory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Memory({} bytes)", self.bytes.len())
    }
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Memory {
    /// Replace the address space (save-state restore, `state.rs`).
    pub fn set_bytes(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes;
    }

    /// Zeroed address space of `MEMORY_SIZE` bytes.
    pub fn new() -> Self {
        Self { bytes: vec![0; MEMORY_SIZE] }
    }

    /// Byte range `[off, off + size)` if it lies inside the buffer.
    /// Mirrors `mem_ptr_valid` in `include/memory.h`.
    pub fn range(&self, off: i64, size: usize) -> Option<std::ops::Range<usize>> {
        if off < 0 {
            return None;
        }
        let start = off as usize;
        let end = start.checked_add(size)?;
        if end > self.bytes.len() {
            return None;
        }
        Some(start..end)
    }

    pub fn get8(&self, off: i64) -> Option<u8> {
        self.range(off, 1).map(|r| self.bytes[r][0])
    }

    pub fn get16(&self, off: i64) -> Option<u16> {
        self.range(off, 2)
            .map(|r| u16::from_le_bytes([self.bytes[r.start], self.bytes[r.start + 1]]))
    }

    pub fn get32(&self, off: i64) -> Option<u32> {
        self.range(off, 4).map(|r| {
            u32::from_le_bytes([
                self.bytes[r.start],
                self.bytes[r.start + 1],
                self.bytes[r.start + 2],
                self.bytes[r.start + 3],
            ])
        })
    }

    pub fn put8(&mut self, off: i64, v: u8) -> Option<()> {
        let r = self.range(off, 1)?;
        self.bytes[r.start] = v;
        Some(())
    }

    pub fn put16(&mut self, off: i64, v: u16) -> Option<()> {
        let r = self.range(off, 2)?;
        self.bytes[r].copy_from_slice(&v.to_le_bytes());
        Some(())
    }

    pub fn put32(&mut self, off: i64, v: u32) -> Option<()> {
        let r = self.range(off, 4)?;
        self.bytes[r].copy_from_slice(&v.to_le_bytes());
        Some(())
    }

    /// Borrow `size` bytes at `off`, if in range.
    pub fn slice(&self, off: i64, size: usize) -> Option<&[u8]> {
        self.range(off, size).map(|r| &self.bytes[r])
    }

    /// Mutably borrow `size` bytes at `off`, if in range.
    pub fn slice_mut(&mut self, off: i64, size: usize) -> Option<&mut [u8]> {
        self.range(off, size).map(move |r| &mut self.bytes[r])
    }

    /// Whole buffer, read-only (used by farcall and string reads).
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Element accessors. Index arithmetic is done in i64 so that a wrapped
    /// C index (for example `var - 1` with `var == 0`) lands far outside the
    /// buffer and is rejected, rather than aliasing a valid slot.
    pub fn var4(&self, i: i64) -> Option<u8> {
        self.get8(VAR4_OFF as i64 + i)
    }

    pub fn var16(&self, i: i64) -> Option<u16> {
        self.get16(VAR16_OFF as i64 + i * 2)
    }

    pub fn sys16(&self, i: i64) -> Option<u16> {
        self.get16(SYSVAR16_OFF as i64 + i * 2)
    }

    pub fn var32(&self, i: i64) -> Option<u32> {
        self.get32(VAR32_OFF as i64 + i * 4)
    }

    pub fn sys32(&self, i: i64) -> Option<u32> {
        self.get32(SYSVAR32_OFF as i64 + i * 4)
    }

    pub fn set_var4(&mut self, i: i64, v: u8) -> Option<()> {
        self.put8(VAR4_OFF as i64 + i, v)
    }

    pub fn set_var16(&mut self, i: i64, v: u16) -> Option<()> {
        self.put16(VAR16_OFF as i64 + i * 2, v)
    }

    pub fn set_sys16(&mut self, i: i64, v: u16) -> Option<()> {
        self.put16(SYSVAR16_OFF as i64 + i * 2, v)
    }

    pub fn set_var32(&mut self, i: i64, v: u32) -> Option<()> {
        self.put32(VAR32_OFF as i64 + i * 4, v)
    }

    pub fn set_sys32(&mut self, i: i64, v: u32) -> Option<()> {
        self.put32(SYSVAR32_OFF as i64 + i * 4, v)
    }

    /// NUL-terminated MES name stored at offset 0 (`mem_mes_name`).
    pub fn mes_name(&self) -> String {
        let raw = &self.bytes[..MES_NAME_SIZE];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(MES_NAME_SIZE);
        String::from_utf8_lossy(&raw[..end]).into_owned()
    }

    /// Store the MES name (`vm_load_mes`): upper-cased, truncated to fit.
    pub fn set_mes_name(&mut self, name: &str) {
        let slot = &mut self.bytes[..MES_NAME_SIZE];
        slot.fill(0);
        let upper = name.to_ascii_uppercase();
        let n = upper.len().min(MES_NAME_SIZE - 1);
        slot[..n].copy_from_slice(&upper.as_bytes()[..n]);
    }

    /// Engine defaults for YU-NO (`yuno_mem_init` in `yuno.c`).
    ///
    /// `text_end` is `game_yuno.surface_sizes[0]` (640x400).
    pub fn init_yuno(&mut self, text_end: (u16, u16)) {
        self.set_sys16(sys16::FLAGS as i64, 0x260d);
        self.set_sys16(sys16::TEXT_START_X as i64, 0);
        self.set_sys16(sys16::TEXT_START_Y as i64, 0);
        self.set_sys16(sys16::TEXT_END_X as i64, text_end.0);
        self.set_sys16(sys16::TEXT_END_Y as i64, text_end.1);
        self.set_sys16(sys16::FONT_WIDTH as i64, 16);
        self.set_sys16(sys16::FONT_HEIGHT as i64, 16);
        self.set_sys16(sys16::CHAR_SPACE as i64, 16);
        self.set_sys16(sys16::LINE_SPACE as i64, 16);
        self.set_sys16(sys16::MASK_COLOR as i64, 0);
        self.set_sys32(sys32::CG_OFFSET as i64, 0x20000);
        self.restore_yuno();
    }

    /// Re-point the system tables (`yuno_mem_restore` in `yuno.c`).
    pub fn restore_yuno(&mut self) {
        self.put32(SV16_PTR_OFF as i64, SYSVAR16_OFF as u32).expect("static layout");
        self.set_sys32(sys32::MEMORY as i64, 0).expect("static layout");
        self.set_sys32(sys32::PALETTE as i64, PALETTE_OFF as u32).expect("static layout");
        self.set_sys32(sys32::FILE_DATA as i64, FILE_DATA_OFF as u32).expect("static layout");
        self.set_sys32(sys32::MENU_ENTRY_ADDRESSES as i64, MENU_ADDR_OFF as u32)
            .expect("static layout");
        self.set_sys32(sys32::MENU_ENTRY_NUMBERS as i64, MENU_NUM_OFF as u32)
            .expect("static layout");
        self.set_sys16(sys16::HEAP as i64, HEAP_OFF as u16).expect("static layout");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_yuno_c() {
        assert_eq!(HEAP_OFF, 0x13d8);
        assert_eq!(FILE_DATA_OFF, 0x2000);
        assert_eq!(PALETTE_OFF, 0x632d40);
        assert_eq!(MEMORY_SIZE, 0x653bb4);
    }

    #[test]
    fn out_of_range_access_is_none() {
        let m = Memory::new();
        assert!(m.get8(-1).is_none());
        assert!(m.get8(MEMORY_SIZE as i64).is_none());
        assert!(m.get32(MEMORY_SIZE as i64 - 3).is_none());
        assert!(m.get32(MEMORY_SIZE as i64 - 4).is_some());
    }

    #[test]
    fn indexed_accessors_round_trip() {
        let mut m = Memory::new();
        m.set_var16(5, 0xbeef).unwrap();
        assert_eq!(m.var16(5), Some(0xbeef));
        assert_eq!(m.get16((VAR16_OFF + 10) as i64), Some(0xbeef));
        m.set_sys32(7, 0x2000).unwrap();
        assert_eq!(m.sys32(7), Some(0x2000));
    }

    #[test]
    fn init_sets_flags_and_restore_points_heap() {
        let mut m = Memory::new();
        m.init_yuno((640, 400));
        assert_eq!(m.sys16(sys16::FLAGS as i64), Some(0x260d));
        assert_eq!(m.sys16(sys16::TEXT_END_X as i64), Some(640));
        assert_eq!(m.sys16(sys16::HEAP as i64), Some(HEAP_OFF as u16));
        assert_eq!(m.sys32(sys32::FILE_DATA as i64), Some(FILE_DATA_OFF as u32));
    }

    #[test]
    fn mes_name_is_uppercased_and_nul_terminated() {
        let mut m = Memory::new();
        m.set_mes_name("start.mes");
        assert_eq!(m.mes_name(), "START.MES");
        assert_eq!(m.get8(0), Some(b'S'));
        assert_eq!(m.get8(9), Some(0));
    }
}
