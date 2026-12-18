//! Animation engine: S4 animation streams.
//!
//! Ported from `src/anim.c` (the stream state machine, draw dispatch and the
//! frame-gated [`AnimEngine::execute`]) and `subprojects/libai5/src/anim.c`
//! (draw-call parsing). C keeps the streams, the animation format and the
//! clock gate as file-scope globals; the port bundles them into
//! [`AnimEngine`], which the VM owns and pumps from its statement loop and
//! its wait paths the way `vm_exec` pumps `vm_peek` (section 7 of
//! `docs/mes-format.md`).
//!
//! YU-NO is not in `anim_set_game`'s switch
//! (`subprojects/libai5/src/anim.c`), so it uses the default branch:
//! `ANIM_S4` with 33-byte draw calls. The A8 and A formats, the
//! `anim_load_palette` hook (NULL for YU-NO, `src/anim.c`) and
//! `anim_exec_copy_call` (A only) are not ported.

use crate::graphics::GraphicsState;
use crate::memory::{flag, sys16, Memory};

/// Number of animation stream slots (`ANIM_MAX_STREAMS`,
/// `subprojects/libai5/include/ai5/anim.h`).
pub const ANIM_MAX_STREAMS: usize = 100;

/// Animation frame period in ms (`anim_frame_t`, `src/anim.c`).
pub const ANIM_FRAME_T: u32 = 16;

/// Animation format (`enum anim_type`,
/// `subprojects/libai5/include/ai5/anim.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimType {
    #[default]
    S4,
    /// 8-bit `.A`.
    A8,
    /// 16-bit `.A` (typical).
    A,
}

/// Stream state (`enum anim_state`, `include/anim.h`). Halted is 0, so the
/// zeroed static `streams[]` of C starts out halted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimState {
    #[default]
    Halted,
    Running,
    /// Halt on the next CHECK_STOP instruction.
    HaltNext,
    /// Waiting until halted.
    Waiting,
    /// Pause on the next CHECK_STOP instruction.
    PauseNext,
    Paused,
}

/// Animation bytecode opcodes (`enum anim_opcode`,
/// `subprojects/libai5/include/ai5/anim.h`).
pub const ANIM_OP_NOOP: u16 = 0;
pub const ANIM_OP_CHECK_STOP: u16 = 1;
pub const ANIM_OP_STALL: u16 = 2;
pub const ANIM_OP_RESET: u16 = 3;
pub const ANIM_OP_HALT: u16 = 4;
pub const ANIM_OP_LOOP_START: u16 = 5;
pub const ANIM_OP_LOOP_END: u16 = 6;
pub const ANIM_OP_LOOP2_START: u16 = 7;
pub const ANIM_OP_LOOP2_END: u16 = 8;
pub const ANIM_OP_LOAD_PALETTE: u16 = 0x96;

/// S4 draw opcodes (`enum anim_s4_draw_opcode`,
/// `subprojects/libai5/include/ai5/anim.h`).
pub const ANIM_S4_DRAW_OP_COPY: u8 = 0x10;
pub const ANIM_S4_DRAW_OP_COPY_MASKED: u8 = 0x20;
pub const ANIM_S4_DRAW_OP_SWAP: u8 = 0x30;
pub const ANIM_S4_DRAW_OP_SET_COLOR: u8 = 0x40;
pub const ANIM_S4_DRAW_OP_COMPOSE: u8 = 0x50;
pub const ANIM_S4_DRAW_OP_FILL: u8 = 0x60;
pub const ANIM_S4_DRAW_OP_SET_PALETTE: u8 = 0x80;

/// Draw-call opcodes (`enum anim_draw_opcode`,
/// `subprojects/libai5/include/ai5/anim.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimDrawOp {
    Copy,
    CopyMasked,
    CopyMasked2,
    Swap,
    SetColor,
    Compose,
    ComposeWithOffset,
    Fill,
    SetPalette,
    // BE-YOND; parsed by the A format only, not drawn (C: TODO).
    CopyMasked0x60,
    Compose0x61,
    Op0x62,
    CopyMaskedWithXOffset0x63,
    ComposeMasked0x64,
    Compose0x65,
    Op0x66,
}

/// A 4-bit colour (`struct anim_color`,
/// `subprojects/libai5/include/ai5/anim.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnimColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// A draw-call target: surface index plus coordinates
/// (`struct anim_target`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnimTarget {
    pub i: u8,
    pub x: i32,
    pub y: i32,
}

/// A draw-call rectangle (`struct anim_size`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnimSize {
    pub w: i32,
    pub h: i32,
}

/// Draw-call arguments. C stores these in a union
/// (`struct anim_draw_call`).
#[derive(Debug, Clone, PartialEq)]
pub enum AnimDrawArgs {
    Fill {
        dst: AnimTarget,
        dim: AnimSize,
    },
    Copy {
        src: AnimTarget,
        dst: AnimTarget,
        dim: AnimSize,
    },
    Compose {
        fg: AnimTarget,
        bg: AnimTarget,
        dst: AnimTarget,
        dim: AnimSize,
    },
    SetColor {
        i: u8,
        color: AnimColor,
    },
    SetPalette {
        colors: [AnimColor; 16],
    },
}

/// One parsed draw call (`struct anim_draw_call`).
#[derive(Debug, Clone, PartialEq)]
pub struct AnimDrawCall {
    pub op: AnimDrawOp,
    pub args: AnimDrawArgs,
}

/// Animation engine error. C's `VM_ERROR` stops the run (`src/anim.c`); the
/// VM maps this onto its own error type.
#[derive(Debug, Clone)]
pub struct AnimError {
    pub message: String,
}

impl AnimError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for AnimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for AnimError {}

type AnimR<T> = Result<T, AnimError>;

/// `parse_color` in `subprojects/libai5/src/anim.c`: two packed bytes hold
/// three 4-bit components. C's `(b2 << 4)` truncates to the low nibble on
/// assignment, so `g` and `b` duplicate their source nibbles.
pub fn parse_color(b1: u8, b2: u8) -> AnimColor {
    AnimColor {
        r: (b2 & 0xf0) | (b2 >> 4),
        g: (b2 & 0x0f) | ((b2 & 0x0f) << 4),
        b: (b1 & 0x0f) | ((b1 & 0x0f) << 4),
    }
}

fn parse_s4_opcode(op: u8) -> Option<AnimDrawOp> {
    // `parse_s4_opcode` in `subprojects/libai5/src/anim.c`.
    match op & 0xf0 {
        ANIM_S4_DRAW_OP_COPY => Some(AnimDrawOp::Copy),
        ANIM_S4_DRAW_OP_COPY_MASKED => Some(AnimDrawOp::CopyMasked),
        ANIM_S4_DRAW_OP_SWAP => Some(AnimDrawOp::Swap),
        ANIM_S4_DRAW_OP_SET_COLOR => Some(AnimDrawOp::SetColor),
        ANIM_S4_DRAW_OP_COMPOSE => Some(AnimDrawOp::Compose),
        ANIM_S4_DRAW_OP_FILL => Some(AnimDrawOp::Fill),
        ANIM_S4_DRAW_OP_SET_PALETTE => Some(AnimDrawOp::SetPalette),
        _ => None,
    }
}

fn rd8(data: &[u8], off: usize) -> Option<u8> {
    data.get(off).copied()
}

fn rd16(data: &[u8], off: usize) -> Option<u16> {
    data.get(off..off + 2)
        .and_then(|b| <[u8; 2]>::try_from(b).ok())
        .map(u16::from_le_bytes)
}

/// `parse_s4_draw_call` in `subprojects/libai5/src/anim.c`. `data` holds one
/// `anim_draw_call_size`-byte draw call; the C reads go through a buffer of
/// that size, so every read below is checked and a short slice fails instead
/// of reading out of bounds (divergence, docs §7).
///
/// Coordinates are unpacked: x bytes scale by 8, y/height words are
/// inclusive (`(word + 1) - start`).
pub fn parse_s4_draw_call(data: &[u8], src_i: u8) -> Option<AnimDrawCall> {
    let raw = rd8(data, 0)?;
    let op = parse_s4_opcode(raw)?;
    let args = match op {
        AnimDrawOp::Fill => {
            let dst = AnimTarget {
                i: if (raw >> 1) & 1 != 0 { src_i } else { 0 },
                x: rd8(data, 1)? as i32 * 8,
                y: rd16(data, 2)? as i32,
            };
            let dim = AnimSize {
                w: (rd8(data, 4)? as i32 + 1) * 8 - dst.x,
                h: (rd16(data, 5)? as i32 + 1) - dst.y,
            };
            AnimDrawArgs::Fill { dst, dim }
        }
        AnimDrawOp::Copy | AnimDrawOp::CopyMasked | AnimDrawOp::Swap => {
            let src = AnimTarget {
                i: if (raw >> 1) & 1 != 0 { src_i } else { 0 },
                x: rd8(data, 1)? as i32 * 8,
                y: rd16(data, 2)? as i32,
            };
            let dim = AnimSize {
                w: (rd8(data, 4)? as i32 + 1) * 8 - src.x,
                h: (rd16(data, 5)? as i32 + 1) - src.y,
            };
            let dst = AnimTarget {
                i: if raw & 1 != 0 { src_i } else { 0 },
                x: rd8(data, 7)? as i32 * 8,
                y: rd16(data, 8)? as i32,
            };
            AnimDrawArgs::Copy { src, dst, dim }
        }
        AnimDrawOp::Compose => {
            let fg = AnimTarget {
                i: if (raw >> 1) & 1 != 0 { src_i } else { 0 },
                x: rd8(data, 1)? as i32 * 8,
                y: rd16(data, 2)? as i32,
            };
            let dim = AnimSize {
                w: (rd8(data, 4)? as i32 + 1) * 8 - fg.x,
                h: (rd16(data, 5)? as i32 + 1) - fg.y,
            };
            let bg = AnimTarget {
                i: if raw & 1 != 0 { src_i } else { 0 },
                x: rd8(data, 7)? as i32 * 8,
                y: rd16(data, 8)? as i32,
            };
            let dst = AnimTarget {
                i: if (raw >> 2) & 1 != 0 { src_i } else { 0 },
                x: rd8(data, 10)? as i32 * 8,
                y: rd16(data, 11)? as i32,
            };
            AnimDrawArgs::Compose { fg, bg, dst, dim }
        }
        AnimDrawOp::SetColor => {
            // C: `buffer_peek_u8` — the index is also the blue value.
            AnimDrawArgs::SetColor {
                i: rd8(data, 1)?,
                color: parse_color(rd8(data, 2)?, rd8(data, 3)?),
            }
        }
        AnimDrawOp::SetPalette => {
            let mut colors = [AnimColor::default(); 16];
            for (n, c) in colors.iter_mut().enumerate() {
                let b1 = rd8(data, 1 + n * 2)?;
                let b2 = rd8(data, 2 + n * 2)?;
                *c = parse_color(b1, b2);
            }
            AnimDrawArgs::SetPalette { colors }
        }
        // Unreachable: parse_s4_opcode only yields the ops above.
        _ => return None,
    };
    Some(AnimDrawCall { op, args })
}

/// `anim_parse_draw_call` in `subprojects/libai5/src/anim.c`. The A8 and A
/// formats belong to other games and are not ported; YU-NO is ANIM_S4.
pub fn parse_draw_call(data: &[u8], anim_type: AnimType, src_i: u8) -> Option<AnimDrawCall> {
    match anim_type {
        AnimType::S4 => parse_s4_draw_call(data, src_i),
        AnimType::A8 | AnimType::A => None,
    }
}

/// `get_mask_color` in `src/anim.c`. YU-NO is 8bpp and not Shuusaku, so the
/// `sysvar16[mask_color]` branch applies; C truncates to `uint8_t` at the
/// masked-copy entry (`_gfx_indexed_copy_masked` in `src/gfx.c`).
fn mask_color(mem: &Memory) -> u8 {
    mem.sys16(sys16::MASK_COLOR as i64).unwrap_or(0) as u8
}

/// Animation source surface. C derives this from the target game inside
/// `anim_stream_draw` (9 for Doukyuusei, 6/7 for Shuusaku, 1 otherwise);
/// YU-NO takes the default of 1.
pub const SRC_I_YUNO: u8 = 1;

/// Everything stream stepping needs besides the stream itself. C reads these
/// as globals (`memory`, the surface array, `anim_type`,
/// `anim_draw_call_size`, `get_mask_color`); the port passes them explicitly.
pub struct AnimFrame<'a> {
    pub mem: &'a Memory,
    pub gfx: &'a mut GraphicsState,
    pub mask_color: u8,
    pub anim_type: AnimType,
    pub draw_call_size: u32,
    pub src_i: u8,
}

impl<'a> AnimFrame<'a> {
    pub fn new(
        mem: &'a Memory,
        gfx: &'a mut GraphicsState,
        anim_type: AnimType,
        draw_call_size: u32,
        src_i: u8,
    ) -> Self {
        Self {
            mem,
            gfx,
            mask_color: mask_color(mem),
            anim_type,
            draw_call_size,
            src_i,
        }
    }
}

/// One animation stream (`struct anim_stream`, `src/anim.c`). C addresses the
/// animation data and the stream bytecode with pointers into `memory.file_data`;
/// the port stores absolute offsets into [`Memory`] instead.
#[derive(Debug, Clone)]
// The base/loop fields are pub(crate) so the save-state codec in vm.rs can
// snapshot them; nothing outside the crate reads them.
pub struct AnimStream {
    pub state: AnimState,
    /// Absolute address of the animation file (`memory.file_data + off`).
    pub(crate) data_base: u32,
    /// Absolute address of this stream's bytecode.
    pub(crate) bytecode_base: u32,
    pub ip: u32,
    /// Number of cycles left to stall.
    pub stall_count: u32,
    pub(crate) loop_start: u32,
    pub(crate) loop_count: u32,
    pub(crate) loop2_start: u32,
    pub(crate) loop2_count: u32,
    /// Offset added to every destination coordinate (`anim_set_offset`).
    pub off_x: u32,
    pub off_y: u32,
    /// Stream index inside the animation file.
    pub stream: u32,
    pub initialized: bool,
}

impl Default for AnimStream {
    fn default() -> Self {
        // C: `static struct anim_stream streams[ANIM_MAX_STREAMS] = {0}` —
        // zeroed, and state 0 is ANIM_STATE_HALTED.
        Self {
            state: AnimState::Halted,
            data_base: 0,
            bytecode_base: 0,
            ip: 0,
            stall_count: 0,
            loop_start: 0,
            loop_count: 0,
            loop2_start: 0,
            loop2_count: 0,
            off_x: 0,
            off_y: 0,
            stream: 0,
            initialized: false,
        }
    }
}

impl AnimStream {
    /// `read_value` in `src/anim.c`: one byte for S4/A8, little-endian u16
    /// for A. A read past the end of memory yields the END opcode (0xffff),
    /// which halts the stream; C would read adjacent memory instead
    /// (divergence, docs §7).
    pub fn read_value(&mut self, frame: &AnimFrame) -> u16 {
        let off = self.bytecode_base as i64 + self.ip as i64;
        let v = match frame.anim_type {
            AnimType::A => frame.mem.get16(off),
            _ => frame.mem.get8(off).map(|b| b as u16),
        };
        match v {
            Some(v) => {
                self.ip += if frame.anim_type == AnimType::A { 2 } else { 1 };
                v
            }
            None => {
                self.ip += if frame.anim_type == AnimType::A { 2 } else { 1 };
                0xffff
            }
        }
    }

    /// `anim_stream_execute` in `src/anim.c`. Returns whether a draw call ran
    /// (C's return value; the caller ignores it).
    pub fn execute(&mut self, frame: &mut AnimFrame) -> bool {
        if self.stall_count != 0 {
            self.stall_count -= 1;
            return false;
        }
        let op = self.read_value(frame);
        match op {
            ANIM_OP_NOOP => {}
            ANIM_OP_CHECK_STOP => {
                match self.state {
                    AnimState::HaltNext => self.state = AnimState::Halted,
                    AnimState::PauseNext => self.state = AnimState::Paused,
                    _ => {}
                }
            }
            ANIM_OP_STALL => {
                self.stall_count = self.read_value(frame) as u32;
            }
            ANIM_OP_RESET => {
                self.ip = 0;
            }
            ANIM_OP_HALT => {
                self.state = AnimState::Halted;
            }
            ANIM_OP_LOOP_START => {
                self.loop_count = self.read_value(frame) as u32;
                self.loop_start = self.ip;
            }
            ANIM_OP_LOOP_END => {
                // C: `if (anim->loop.count && --anim->loop.count)` — prefix
                // decrement, so the body runs `count` times in total.
                if self.loop_count != 0 {
                    self.loop_count -= 1;
                    if self.loop_count != 0 {
                        self.ip = self.loop_start;
                    }
                }
            }
            ANIM_OP_LOOP2_START => {
                self.loop2_count = self.read_value(frame) as u32;
                self.loop2_start = self.ip;
            }
            ANIM_OP_LOOP2_END => {
                if self.loop2_count != 0 {
                    self.loop2_count -= 1;
                    if self.loop2_count != 0 {
                        self.ip = self.loop2_start;
                    }
                }
            }
            0xff | 0xffff => {
                self.state = AnimState::Halted;
            }
            _ => {
                // C executes ANIM_OP_LOAD_PALETTE as an instruction only when
                // `anim_load_palette` is set; YU-NO leaves it NULL
                // (`src/anim.c`), so the port always takes the draw-call path.
                return self.draw(frame, op as u32);
            }
        }
        false
    }

    /// `anim_stream_draw` in `src/anim.c`. Draw-call opcodes are the bytecode
    /// values >= 20; the call itself lives at
    /// `1 + file_data[0] * 2 + (i - 20) * anim_draw_call_size` for S4.
    fn draw(&mut self, frame: &mut AnimFrame, i: u32) -> bool {
        if i < 20 {
            // C: WARNING "Invalid draw call index".
            return false;
        }
        let off = match frame.anim_type {
            AnimType::S4 => {
                let Some(nr) = frame.mem.get8(self.data_base as i64) else {
                    return false;
                };
                1 + nr as u32 * 2 + (i - 20) * frame.draw_call_size
            }
            AnimType::A8 => 1 + 10 * 2 + (i - 20) * frame.draw_call_size,
            AnimType::A => 2 + 100 * 4 + (i - 20) * frame.draw_call_size,
        };
        let Some(bytes) =
            frame.mem.slice((self.data_base as i64) + off as i64, frame.draw_call_size as usize)
        else {
            // C would parse memory past the animation file; the port refuses.
            return false;
        };
        let Some(call) = parse_draw_call(bytes, frame.anim_type, frame.src_i) else {
            // C: WARNING "Failed to parse draw call".
            return false;
        };
        // Surface indices resolve like C's `gfx_get_surface`
        // (`src/gfx.c`): invalid falls back to surface 0.
        match call.op {
            AnimDrawOp::Fill => {
                let AnimDrawArgs::Fill { dst, dim } = call.args else {
                    return false;
                };
                let i = frame.gfx.resolve_surface(dst.i as usize);
                let (x, y) = (add_off(dst.x, self.off_x), add_off(dst.y, self.off_y));
                // C hard-codes colour 8 for animation fills.
                frame.gfx.fill(i, x, y, dim.w, dim.h, 8)
            }
            AnimDrawOp::Copy => {
                let AnimDrawArgs::Copy { src, dst, dim } = call.args else {
                    return false;
                };
                let src_i = frame.gfx.resolve_surface(src.i as usize);
                let dst_i = frame.gfx.resolve_surface(dst.i as usize);
                let (x, y) = (add_off(dst.x, self.off_x), add_off(dst.y, self.off_y));
                frame.gfx.copy(src.x, src.y, dim.w, dim.h, src_i, x, y, dst_i)
            }
            AnimDrawOp::CopyMasked => {
                let AnimDrawArgs::Copy { src, dst, dim } = call.args else {
                    return false;
                };
                let src_i = frame.gfx.resolve_surface(src.i as usize);
                let dst_i = frame.gfx.resolve_surface(dst.i as usize);
                let (x, y) = (add_off(dst.x, self.off_x), add_off(dst.y, self.off_y));
                frame.gfx.copy_masked(src.x, src.y, dim.w, dim.h, src_i, x, y, dst_i, frame.mask_color)
            }
            AnimDrawOp::CopyMasked2 => {
                // C draws this from the compose fields (src/anim.c).
                let AnimDrawArgs::Compose { fg, dst, dim, .. } = call.args else {
                    return false;
                };
                let fg_i = frame.gfx.resolve_surface(fg.i as usize);
                let dst_i = frame.gfx.resolve_surface(dst.i as usize);
                let (x, y) = (add_off(dst.x, self.off_x), add_off(dst.y, self.off_y));
                frame.gfx.copy_masked(fg.x, fg.y, dim.w, dim.h, fg_i, x, y, dst_i, frame.mask_color)
            }
            AnimDrawOp::Swap => {
                let AnimDrawArgs::Copy { src, dst, dim } = call.args else {
                    return false;
                };
                let src_i = frame.gfx.resolve_surface(src.i as usize);
                let dst_i = frame.gfx.resolve_surface(dst.i as usize);
                let (x, y) = (add_off(dst.x, self.off_x), add_off(dst.y, self.off_y));
                frame.gfx.copy_swap(src.x, src.y, dim.w, dim.h, src_i, x, y, dst_i)
            }
            AnimDrawOp::Compose => {
                let AnimDrawArgs::Compose { fg, bg, dst, dim } = call.args else {
                    return false;
                };
                let fg_i = frame.gfx.resolve_surface(fg.i as usize);
                let bg_i = frame.gfx.resolve_surface(bg.i as usize);
                let dst_i = frame.gfx.resolve_surface(dst.i as usize);
                let (x, y) = (add_off(dst.x, self.off_x), add_off(dst.y, self.off_y));
                frame.gfx.compose(fg.x, fg.y, dim.w, dim.h, fg_i, bg.x, bg.y, bg_i, x, y, dst_i, frame.mask_color)
            }
            // C: SET_COLOR, SET_PALETTE and the BE-YOND ops draw nothing.
            AnimDrawOp::SetColor | AnimDrawOp::SetPalette => true,
            _ => true,
        }
    }
}

/// Destination coordinates get the stream offset added, in C's unsigned
/// arithmetic (`call.dst.x + anim->off.x` promotes to unsigned and wraps).
fn add_off(v: i32, off: u32) -> i32 {
    (v as u32).wrapping_add(off) as i32
}

/// The animation engine: the 100 stream slots plus the format globals
/// (`streams[]`, `anim_type`, `anim_draw_call_size`, `anim_frame_t` in
/// `src/anim.c`). YU-NO uses `anim_set_game`'s default branch: ANIM_S4 with
/// 33-byte draw calls.
#[derive(Debug, Clone)]
pub struct AnimEngine {
    pub(crate) streams: [AnimStream; ANIM_MAX_STREAMS],
    pub anim_type: AnimType,
    pub anim_draw_call_size: u32,
    pub anim_frame_t: u32,
    /// Last frame stamp (`anim_prev_frame_t`, static in `anim_execute`).
    pub(crate) prev_frame_t: u32,
    /// Animation frames pumped since engine start, for the debug HUD.
    pub frames_advanced: u64,
}

impl Default for AnimEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AnimEngine {
    /// New engine with YU-NO's format: `anim_set_game`'s default branch
    /// (`subprojects/libai5/src/anim.c`) — GAME_YUNO is not in the switch.
    pub fn new() -> Self {
        Self {
            streams: std::array::from_fn(|_| AnimStream::default()),
            anim_type: AnimType::S4,
            anim_draw_call_size: 33,
            anim_frame_t: ANIM_FRAME_T,
            prev_frame_t: 0,
            frames_advanced: 0,
        }
    }

    /// `check_slot` in `src/anim.c`.
    fn check_slot(&self, slot: u32) -> AnimR<()> {
        if slot >= ANIM_MAX_STREAMS as u32 {
            Err(AnimError::new(format!(
                "Invalid animation slot index: {}",
                slot
            )))
        } else {
            Ok(())
        }
    }

    /// `_anim_init_stream` in `src/anim.c`: zero the slot, point it at the
    /// animation file at `data_base` and at the stream's bytecode. The caller
    /// passes `FILE_DATA_OFF + sysvar32[data_offset]`, as C reads
    /// `mem_get_sysvar32(mes_sysvar32_data_offset)`.
    fn init_stream_at(
        &mut self,
        slot: u32,
        stream: u32,
        data_base: u32,
        mem: &Memory,
    ) -> AnimR<()> {
        let s = &mut self.streams[slot as usize];
        *s = AnimStream::default();
        s.data_base = data_base;
        // S4/A8: 16-bit stream pointers after the 1-byte stream count;
        // A: 32-bit pointers after the 16-bit draw-call count.
        let ptr = match self.anim_type {
            AnimType::S4 | AnimType::A8 => {
                mem.get16(data_base as i64 + 1 + stream as i64 * 2).map(u32::from)
            }
            AnimType::A => mem.get32(data_base as i64 + 2 + stream as i64 * 4),
        };
        let ptr = ptr.ok_or_else(|| {
            AnimError::new(format!(
                "Animation stream pointer out of range (slot {}, stream {})",
                slot, stream
            ))
        })?;
        // C: `anim->file_data + le_get16(...)` — 32-bit pointer arithmetic.
        s.bytecode_base = data_base.wrapping_add(ptr);
        s.stream = stream;
        s.initialized = true;
        Ok(())
    }

    /// `anim_init_stream` in `src/anim.c`.
    pub fn init_stream(
        &mut self,
        slot: u32,
        stream: u32,
        data_base: u32,
        mem: &Memory,
    ) -> AnimR<()> {
        self.check_slot(slot)?;
        if stream >= ANIM_MAX_STREAMS as u32 {
            return Err(AnimError::new(format!(
                "Invalid animation stream index: {}",
                stream
            )));
        }
        self.init_stream_at(slot, stream, data_base, mem)
    }

    /// `anim_init_stream_from` in `src/anim.c`: same as [`AnimEngine::init_stream`]
    /// but the caller supplies the animation file offset.
    pub fn init_stream_from(
        &mut self,
        slot: u32,
        stream: u32,
        data_base: u32,
        mem: &Memory,
    ) -> AnimR<()> {
        self.check_slot(slot)?;
        if stream >= ANIM_MAX_STREAMS as u32 {
            return Err(AnimError::new(format!(
                "Invalid animation stream index: {}",
                stream
            )));
        }
        self.init_stream_at(slot, stream, data_base, mem)
    }

    /// `anim_get_state` in `src/anim.c`.
    pub fn get_state(&self, slot: u32) -> AnimR<AnimState> {
        self.check_slot(slot)?;
        Ok(self.streams[slot as usize].state)
    }

    /// `anim_start` in `src/anim.c`.
    pub fn start(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        if self.streams[slot as usize].initialized {
            self.streams[slot as usize].state = AnimState::Running;
            self.streams[slot as usize].ip = 0;
        }
        Ok(())
    }

    /// `anim_stop` in `src/anim.c`.
    pub fn stop(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        self.streams[slot as usize].state = AnimState::HaltNext;
        Ok(())
    }

    /// `anim_pause` in `src/anim.c`.
    pub fn pause(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        if self.streams[slot as usize].initialized
            && self.streams[slot as usize].state == AnimState::Running
        {
            self.streams[slot as usize].state = AnimState::PauseNext;
        }
        Ok(())
    }

    /// `anim_pause_sync` in `src/anim.c`. C's guard is
    /// `if (initialized || state != RUNNING) return;` — as written this
    /// always returns for an initialized stream, so the port keeps the same
    /// (effectively no-op) condition. C then spins `vm_peek` until the stream
    /// is paused; the port does not block (divergence, docs §7).
    pub fn pause_sync(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        if self.streams[slot as usize].initialized
            || self.streams[slot as usize].state != AnimState::Running
        {
            return Ok(());
        }
        self.streams[slot as usize].state = AnimState::PauseNext;
        Ok(())
    }

    /// `anim_unpause` in `src/anim.c`.
    pub fn unpause(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        if self.streams[slot as usize].initialized
            && self.streams[slot as usize].state == AnimState::Paused
        {
            self.streams[slot as usize].state = AnimState::Running;
        }
        Ok(())
    }

    /// `anim_halt` in `src/anim.c`.
    pub fn halt(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        self.streams[slot as usize].state = AnimState::Halted;
        self.streams[slot as usize].initialized = false;
        Ok(())
    }

    /// `anim_wait` in `src/anim.c`. C sets WAITING and spins `vm_peek` until
    /// the stream halts; the port sets WAITING and returns — the stream keeps
    /// advancing through [`AnimEngine::execute`] during subsequent execution
    /// (divergence, docs §7).
    pub fn wait(&mut self, slot: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        self.streams[slot as usize].state = AnimState::Waiting;
        Ok(())
    }

    /// `anim_stop_all` in `src/anim.c`.
    pub fn stop_all(&mut self) {
        for s in self.streams.iter_mut() {
            if s.state != AnimState::Halted {
                s.state = AnimState::HaltNext;
            }
        }
    }

    /// `anim_halt_all` in `src/anim.c`.
    pub fn halt_all(&mut self) {
        for s in self.streams.iter_mut() {
            s.state = AnimState::Halted;
            s.initialized = false;
        }
    }

    /// `anim_reset_all` in `src/anim.c`: re-init every non-halted stream from
    /// the current animation file.
    pub fn reset_all(&mut self, data_base: u32, mem: &Memory) -> AnimR<()> {
        for i in 0..ANIM_MAX_STREAMS {
            if self.streams[i].state == AnimState::Halted {
                continue;
            }
            let stream = self.streams[i].stream;
            self.init_stream_at(i as u32, stream, data_base, mem)?;
        }
        Ok(())
    }

    /// `anim_restart_all` in `src/anim.c`: execute each non-halted stream
    /// once, re-init it, then set it running from ip 0.
    pub fn restart_all(
        &mut self,
        data_base: u32,
        mem: &Memory,
        gfx: &mut GraphicsState,
    ) -> AnimR<()> {
        let anim_type = self.anim_type;
        let size = self.anim_draw_call_size;
        for i in 0..ANIM_MAX_STREAMS {
            if self.streams[i].state == AnimState::Halted {
                continue;
            }
            let stream = self.streams[i].stream;
            self.init_stream_at(i as u32, stream, data_base, mem)?;
            {
                let mut frame = AnimFrame::new(mem, gfx, anim_type, size, SRC_I_YUNO);
                self.streams[i].execute(&mut frame);
            }
            self.init_stream_at(i as u32, stream, data_base, mem)?;
            self.streams[i].state = AnimState::Running;
            self.streams[i].ip = 0;
        }
        Ok(())
    }

    /// `anim_wait_all` in `src/anim.c`. C spins `vm_peek` while any stream
    /// runs; the port does not block — streams keep advancing through
    /// [`AnimEngine::execute`] during subsequent execution (divergence,
    /// docs §7).
    pub fn wait_all(&mut self) {}

    /// `anim_range_running` in `src/anim.c`.
    pub fn range_running(&self, start: u32, end: u32) -> bool {
        let end = end.min(ANIM_MAX_STREAMS as u32);
        (start..end).any(|i| {
            let s = self.streams[i as usize].state;
            s != AnimState::Halted && s != AnimState::Paused
        })
    }

    /// `anim_any_running` in `src/anim.c`.
    pub fn any_running(&self) -> bool {
        self.range_running(0, ANIM_MAX_STREAMS as u32)
    }

    /// `anim_pause_range_sync` in `src/anim.c`. C spins `vm_peek` until the
    /// range is paused or halted; the port does not block (divergence,
    /// docs §7).
    pub fn pause_range_sync(&mut self, start: u32, end: u32) {
        let end = end.min(ANIM_MAX_STREAMS as u32);
        for i in start..end {
            if self.streams[i as usize].state == AnimState::Running {
                self.streams[i as usize].state = AnimState::PauseNext;
            }
        }
    }

    /// `anim_pause_all_sync` in `src/anim.c`.
    pub fn pause_all_sync(&mut self) {
        self.pause_range_sync(0, ANIM_MAX_STREAMS as u32);
    }

    /// `anim_unpause_range` in `src/anim.c`.
    pub fn unpause_range(&mut self, start: u32, end: u32) {
        let end = end.min(ANIM_MAX_STREAMS as u32);
        for i in start..end {
            if self.streams[i as usize].state == AnimState::Paused {
                self.streams[i as usize].state = AnimState::Running;
            }
        }
    }

    /// `anim_unpause_all` in `src/anim.c`.
    pub fn unpause_all(&mut self) {
        self.unpause_range(0, ANIM_MAX_STREAMS as u32);
    }

    /// `anim_set_offset` in `src/anim.c`.
    pub fn set_offset(&mut self, slot: u32, x: u32, y: u32) -> AnimR<()> {
        self.check_slot(slot)?;
        self.streams[slot as usize].off_x = x;
        self.streams[slot as usize].off_y = y;
        Ok(())
    }

    /// `anim_stream_running` in `src/anim.c`. C asserts
    /// `stream < ANIM_MAX_STREAMS`; out-of-range reads as not running.
    pub fn stream_running(&self, stream: u32) -> bool {
        self.streams
            .get(stream as usize)
            .map_or(false, |s| s.state != AnimState::Halted)
    }

    /// `anim_running` in `src/anim.c`.
    pub fn running(&self) -> bool {
        self.streams.iter().any(|s| s.state != AnimState::Halted)
    }



    /// `anim_execute` in `src/anim.c`: gated by FLAG_ANIM_ENABLE (a bit of
    /// `sysvar16[FLAGS]`, checked here as in C's `vm_flag_is_on`) and by the
    /// `anim_frame_t` period against `clock_ms` — which the VM passes as its
    /// real clock, because C's `vm_get_ticks()` is `SDL_GetTicks()` (real
    /// time) and the VM's virtual clock runs ahead of it during waits. C
    /// calls this from `vm_peek`, which `vm_exec` runs after every statement
    /// and the spin loops (`vm_delay`, `sys_wait`, palette fades) run between
    /// frames.
    pub fn execute(&mut self, mem: &Memory, gfx: &mut GraphicsState, clock_ms: u32) {
        // C: `if (!vm_flag_is_on(FLAG_ANIM_ENABLE)) return;`
        if mem.sys16(sys16::FLAGS as i64).unwrap_or(0) & flag::ANIM_ENABLE == 0 {
            return;
        }
        if clock_ms.wrapping_sub(self.prev_frame_t) < self.anim_frame_t {
            return;
        }
        self.prev_frame_t = clock_ms;
        self.frames_advanced += 1;
        let anim_type = self.anim_type;
        let size = self.anim_draw_call_size;
        let mut frame = AnimFrame::new(mem, gfx, anim_type, size, SRC_I_YUNO);
        for i in 0..ANIM_MAX_STREAMS {
            if matches!(self.streams[i].state, AnimState::Halted | AnimState::Paused) {
                continue;
            }
            self.streams[i].execute(&mut frame);
        }
    }

    /// Streams that are running (not halted or paused), for the debug HUD.
    pub fn active_streams(&self) -> usize {
        self.streams
            .iter()
            .filter(|s| !matches!(s.state, AnimState::Halted | AnimState::Paused))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Memory, FILE_DATA_OFF};

    // ---- parse_s4_draw_call ----

    // COPY, op 0x12: src.i = (op>>1)&1 = 1, dst.i = op&1 = 0.
    // src = (3*8, 10) = (24, 10); w = (7+1)*8 - 24 = 40; h = (30+1) - 10 = 21;
    // dst = (12*8, 50) = (96, 50).
    #[test]
    fn parse_s4_copy_draw_call() {
        let mut data = [0u8; 33];
        data[0] = 0x12;
        data[1] = 3; // src.x byte -> 24
        data[2..4].copy_from_slice(&10u16.to_le_bytes()); // src.y
        data[4] = 7; // w byte -> (7+1)*8 - 24 = 40
        data[5..7].copy_from_slice(&30u16.to_le_bytes()); // h word -> 31 - 10 = 21
        data[7] = 12; // dst.x byte -> 96
        data[8..10].copy_from_slice(&50u16.to_le_bytes()); // dst.y
        let call = parse_s4_draw_call(&data, 1).unwrap();
        assert_eq!(call.op, AnimDrawOp::Copy);
        assert_eq!(
            call.args,
            AnimDrawArgs::Copy {
                src: AnimTarget { i: 1, x: 24, y: 10 },
                dst: AnimTarget { i: 0, x: 96, y: 50 },
                dim: AnimSize { w: 40, h: 21 },
            }
        );
    }

    // FILL, op 0x62: dst.i = (op>>1)&1 = 1.
    // dst = (2*8, 20) = (16, 20); w = (5+1)*8 - 16 = 32; h = (40+1) - 20 = 21.
    #[test]
    fn parse_s4_fill_draw_call() {
        let mut data = [0u8; 33];
        data[0] = 0x62;
        data[1] = 2; // dst.x byte -> 16
        data[2..4].copy_from_slice(&20u16.to_le_bytes()); // dst.y
        data[4] = 5; // w byte -> 48 - 16 = 32
        data[5..7].copy_from_slice(&40u16.to_le_bytes()); // h word -> 41 - 20 = 21
        let call = parse_s4_draw_call(&data, 1).unwrap();
        assert_eq!(call.op, AnimDrawOp::Fill);
        assert_eq!(
            call.args,
            AnimDrawArgs::Fill {
                dst: AnimTarget { i: 1, x: 16, y: 20 },
                dim: AnimSize { w: 32, h: 21 },
            }
        );
    }

    // SET_PALETTE, op 0x80: 16 colour pairs; all here are (0x12, 0x34).
    #[test]
    fn parse_s4_set_palette_draw_call() {
        let mut data = [0u8; 33];
        data[0] = 0x80;
        for n in 0..16 {
            data[1 + n * 2] = 0x12;
            data[2 + n * 2] = 0x34;
        }
        let call = parse_s4_draw_call(&data, 1).unwrap();
        assert_eq!(call.op, AnimDrawOp::SetPalette);
        let AnimDrawArgs::SetPalette { colors } = call.args else {
            panic!("wrong args");
        };
        // parse_color(0x12, 0x34) = r 0x33, g 0x44, b 0x22 (see test below).
        for c in colors {
            assert_eq!(c, AnimColor { r: 0x33, g: 0x44, b: 0x22 });
        }
    }

    // An unknown opcode (0x70) fails to parse, as C's WARNING + false does.
    #[test]
    fn parse_s4_invalid_opcode_fails() {
        assert!(parse_s4_draw_call(&[0x70; 33], 1).is_none());
    }

    // A short slice fails instead of reading out of bounds.
    #[test]
    fn parse_s4_short_slice_fails() {
        assert!(parse_s4_draw_call(&[0x12, 3, 10, 0, 7], 1).is_none());
    }

    // parse_color(0x12, 0x34): r = (0x34 & 0xf0) | (0x34 >> 4) = 0x33;
    // g = (0x34 & 0x0f) | ((0x34 & 0x0f) << 4) = 0x44;
    // b = (0x12 & 0x0f) | ((0x12 & 0x0f) << 4) = 0x22.
    #[test]
    fn parse_color_unpacks_nibbles() {
        assert_eq!(parse_color(0x12, 0x34), AnimColor { r: 0x33, g: 0x44, b: 0x22 });
        assert_eq!(parse_color(0x00, 0x00), AnimColor { r: 0, g: 0, b: 0 });
        assert_eq!(parse_color(0xff, 0xff), AnimColor { r: 0xff, g: 0xff, b: 0xff });
    }

    // ---- anim_stream_execute ----

    fn stream_at(mem: &mut Memory, off: i64, code: &[u16]) -> AnimStream {
        let bytes: Vec<u8> = code.iter().map(|&v| v as u8).collect();
        mem.slice_mut(off, bytes.len()).unwrap().copy_from_slice(&bytes);
        AnimStream {
            state: AnimState::Running,
            data_base: 0,
            bytecode_base: off as u32,
            ip: 0,
            stall_count: 0,
            loop_start: 0,
            loop_count: 0,
            loop2_start: 0,
            loop2_count: 0,
            off_x: 0,
            off_y: 0,
            stream: 0,
            initialized: true,
        }
    }

    fn frame<'a>(mem: &'a Memory, gfx: &'a mut GraphicsState) -> AnimFrame<'a> {
        AnimFrame::new(mem, gfx, AnimType::S4, 33, SRC_I_YUNO)
    }

    // NOOP -> STALL 2 -> CHECK_STOP -> HALT: the stall eats two execute
    // calls, CHECK_STOP leaves a running stream alone, HALT halts it.
    #[test]
    fn stream_execute_noop_stall_check_stop_halt() {
        let mut mem = Memory::new();
        let mut gfx = GraphicsState::default();
        let code = [ANIM_OP_NOOP, ANIM_OP_STALL, 2, ANIM_OP_CHECK_STOP, ANIM_OP_HALT];
        let mut s = stream_at(&mut mem, FILE_DATA_OFF as i64 + 0x100, &code);

        // NOOP: ip advances, nothing changes.
        assert!(!s.execute(&mut frame(&mem, &mut gfx)));
        assert_eq!(s.ip, 1);
        assert_eq!(s.state, AnimState::Running);

        // STALL 2: stall_count set, ip past the operand.
        assert!(!s.execute(&mut frame(&mem, &mut gfx)));
        assert_eq!(s.ip, 3);
        assert_eq!(s.stall_count, 2);

        // Two stall cycles: execute returns without reading.
        assert!(!s.execute(&mut frame(&mem, &mut gfx)));
        assert_eq!(s.stall_count, 1);
        assert!(!s.execute(&mut frame(&mem, &mut gfx)));
        assert_eq!(s.stall_count, 0);
        assert_eq!(s.ip, 3);

        // CHECK_STOP: still Running (no stop/pause requested).
        assert!(!s.execute(&mut frame(&mem, &mut gfx)));
        assert_eq!(s.ip, 4);
        assert_eq!(s.state, AnimState::Running);

        // HALT.
        assert!(!s.execute(&mut frame(&mem, &mut gfx)));
        assert_eq!(s.state, AnimState::Halted);
        assert_eq!(s.ip, 5);
    }

    // CHECK_STOP honours HaltNext and PauseNext.
    #[test]
    fn check_stop_honors_halt_next_and_pause_next() {
        let mut mem = Memory::new();
        let mut gfx = GraphicsState::default();
        let code = [ANIM_OP_CHECK_STOP];
        let mut s = stream_at(&mut mem, FILE_DATA_OFF as i64 + 0x100, &code);
        s.state = AnimState::HaltNext;
        s.execute(&mut frame(&mem, &mut gfx));
        assert_eq!(s.state, AnimState::Halted);

        let mut s = stream_at(&mut mem, FILE_DATA_OFF as i64 + 0x200, &code);
        s.state = AnimState::PauseNext;
        s.execute(&mut frame(&mem, &mut gfx));
        assert_eq!(s.state, AnimState::Paused);
    }

    // LOOP_START 2 / NOOP / LOOP_END / HALT: the body runs exactly twice
    // (C's prefix-decrement), then the stream halts.
    #[test]
    fn stream_execute_loop_runs_body_twice() {
        let mut mem = Memory::new();
        let mut gfx = GraphicsState::default();
        let code = [ANIM_OP_LOOP_START, 2, ANIM_OP_NOOP, ANIM_OP_LOOP_END, ANIM_OP_HALT];
        let mut s = stream_at(&mut mem, FILE_DATA_OFF as i64 + 0x100, &code);

        s.execute(&mut frame(&mem, &mut gfx)); // LOOP_START 2, start = 2
        assert_eq!(s.loop_count, 2);
        assert_eq!(s.ip, 2);
        s.execute(&mut frame(&mem, &mut gfx)); // NOOP
        assert_eq!(s.ip, 3);
        s.execute(&mut frame(&mem, &mut gfx)); // LOOP_END: 2 -> 1, jump
        assert_eq!(s.ip, 2);
        s.execute(&mut frame(&mem, &mut gfx)); // NOOP
        assert_eq!(s.ip, 3);
        s.execute(&mut frame(&mem, &mut gfx)); // LOOP_END: 1 -> 0, no jump
        assert_eq!(s.ip, 4);
        assert_eq!(s.loop_count, 0);
        s.execute(&mut frame(&mem, &mut gfx)); // HALT
        assert_eq!(s.state, AnimState::Halted);
        assert_eq!(s.ip, 5);
    }

    // The 0xff END opcode halts the stream.
    #[test]
    fn stream_execute_end_opcode_halts() {
        let mut mem = Memory::new();
        let mut gfx = GraphicsState::default();
        let mut s = stream_at(&mut mem, FILE_DATA_OFF as i64 + 0x100, &[0xffff]);
        s.execute(&mut frame(&mem, &mut gfx));
        assert_eq!(s.state, AnimState::Halted);
    }

    // ---- anim_stream_draw through the engine ----

    // A minimal S4 file: 1 stream, one COPY draw call (op 0x14: src surface
    // 0 -> dst surface 0), bytecode that issues the call then ends.
    fn build_s4_file(mem: &mut Memory, base: i64) {
        // byte 0: nr_streams = 1; bytes 1-2: stream 0 pointer = 40.
        mem.put8(base, 1).unwrap();
        mem.put16(base + 1, 40).unwrap();
        // Draw call 0 at offset 3: COPY (0,0) 64x32 -> (96,100), surface 0.
        let mut call = [0u8; 33];
        call[0] = 0x14; // COPY, src.i = 0, dst.i = 0
        call[1] = 0; // src.x byte -> 0
        call[2..4].copy_from_slice(&0u16.to_le_bytes()); // src.y = 0
        call[4] = 7; // w byte -> (7+1)*8 - 0 = 64
        call[5..7].copy_from_slice(&31u16.to_le_bytes()); // h word -> 31 + 1 - 0 = 32
        call[7] = 12; // dst.x byte -> 96
        call[8..10].copy_from_slice(&100u16.to_le_bytes()); // dst.y = 100
        mem.slice_mut(base + 3, call.len()).unwrap().copy_from_slice(&call);
        // Stream bytecode at offset 40: draw call 0 (op 20), then END.
        mem.slice_mut(base + 40, 2).unwrap().copy_from_slice(&[20, 0xff]);
    }

    #[test]
    fn engine_execute_runs_draw_call() {
        let mut mem = Memory::new();
        // init_yuno sets FLAGS = 0x260d, so FLAG_ANIM_ENABLE is on, as in the VM.
        mem.init_yuno((640, 400));
        let mut gfx = GraphicsState::default();
        let base = (FILE_DATA_OFF + 0x20000) as i64;
        build_s4_file(&mut mem, base);

        let mut engine = AnimEngine::new();
        engine
            .init_stream(0, 0, (FILE_DATA_OFF + 0x20000) as u32, &mem)
            .unwrap();
        engine.start(0).unwrap();
        assert_eq!(engine.get_state(0).unwrap(), AnimState::Running);

        // Mark the source pixel so the copy is observable.
        gfx.fill(0, 0, 0, 1, 1, 9);
        assert_eq!(gfx.surfaces[0].pixels[0], 9);

        // clock 16 with prev_frame_t 0 passes the 16 ms frame gate: the
        // draw call runs.
        engine.execute(&mem, &mut gfx, 16);
        assert_eq!(gfx.surfaces[0].pixels[100 * 640 + 96], 9);
        assert_eq!(engine.get_state(0).unwrap(), AnimState::Running);
        // The next frame reads 0xff and ends the stream.
        engine.execute(&mem, &mut gfx, 32);
        assert_eq!(engine.get_state(0).unwrap(), AnimState::Halted);
    }

    #[test]
    fn engine_execute_is_frame_gated_and_flag_gated() {
        let mut mem = Memory::new();
        mem.init_yuno((640, 400));
        let mut gfx = GraphicsState::default();
        let base = (FILE_DATA_OFF + 0x20000) as i64;
        build_s4_file(&mut mem, base);

        let mut engine = AnimEngine::new();
        engine
            .init_stream(0, 0, (FILE_DATA_OFF + 0x20000) as u32, &mem)
            .unwrap();
        engine.start(0).unwrap();
        gfx.fill(0, 0, 0, 1, 1, 9);

        // Below the frame period: nothing runs, the stream stays put.
        engine.execute(&mem, &mut gfx, 15);
        assert_eq!(gfx.surfaces[0].pixels[100 * 640 + 96], 0);
        assert_eq!(engine.get_state(0).unwrap(), AnimState::Running);

        // FLAG_ANIM_ENABLE cleared (bit 2 of sysvar16[FLAGS]): the frame
        // gate would pass, but nothing runs.
        let flags = mem.sys16(sys16::FLAGS as i64).unwrap();
        mem.set_sys16(sys16::FLAGS as i64, flags & !flag::ANIM_ENABLE)
            .unwrap();
        engine.execute(&mem, &mut gfx, 32);
        assert_eq!(gfx.surfaces[0].pixels[100 * 640 + 96], 0);
        assert_eq!(engine.get_state(0).unwrap(), AnimState::Running);
    }

    #[test]
    fn set_offset_shifts_destination() {
        let mut mem = Memory::new();
        mem.init_yuno((640, 400));
        let mut gfx = GraphicsState::default();
        let base = (FILE_DATA_OFF + 0x20000) as i64;
        build_s4_file(&mut mem, base);

        let mut engine = AnimEngine::new();
        engine
            .init_stream(0, 0, (FILE_DATA_OFF + 0x20000) as u32, &mem)
            .unwrap();
        // dst.y = 100 + 8 = 108.
        engine.set_offset(0, 0, 8).unwrap();
        engine.start(0).unwrap();
        gfx.fill(0, 0, 0, 1, 1, 9);
        engine.execute(&mem, &mut gfx, 16);
        assert_eq!(gfx.surfaces[0].pixels[108 * 640 + 96], 9);
    }

    #[test]
    fn slot_bounds_are_errors() {
        let mut engine = AnimEngine::new();
        let mem = Memory::new();
        assert!(engine.start(ANIM_MAX_STREAMS as u32).is_err());
        assert!(engine
            .init_stream(0, ANIM_MAX_STREAMS as u32, 0, &mem)
            .is_err());
        assert!(engine.get_state(100).is_err());
    }

    #[test]
    fn stop_all_and_halt_all() {
        let mut engine = AnimEngine::new();
        engine.init_stream(0, 0, 0, &Memory::new()).unwrap();
        engine.start(0).unwrap();
        engine.stop_all();
        assert_eq!(engine.get_state(0).unwrap(), AnimState::HaltNext);
        assert!(engine.running());
        engine.halt_all();
        assert_eq!(engine.get_state(0).unwrap(), AnimState::Halted);
        assert!(!engine.running());
        assert!(!engine.stream_running(0));
    }
}