//! Script Virtual Machine for YU-NO MES scripts.
//!
//! Ported from `libai5/src/vm.c` with YU-NO-specific handlers from `yuno.c`.

use std::cell::RefCell;
use std::collections::HashMap;
use crate::graphics::GraphicsState;
use crate::mes::{BinOp, Expr, Param, Statement};

/// Number of slots in the engine's system call table (`GAME_MAX_SYS`).
///
/// Ported from `include/game.h:26`.
pub const GAME_MAX_SYS: u32 = 256;

/// Number of slots in the engine's utility call table (`GAME_MAX_UTIL`).
///
/// Ported from `include/game.h:25`.
pub const GAME_MAX_UTIL: u32 = 601;

/// YU-NO utility call table, indexed by the UTIL statement number.
///
/// Ported from the `.util` initializer in `src/yuno.c` (lines 1029-1059),
/// dispatched by `vm_stmt_util` in `src/vm.c`. Empty and NULL slots have no
/// variant and are rejected by [`YunoUtil::from_number`]. Slots 27, 100, 101
/// and 213 point at `util_warn_unimplemented` in `src/sys.c` and are also
/// left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YunoUtil {
    /// `classics_get_text_colors` (`yuno.c` slot 1)
    GetTextColors,
    /// `util_noop` (`yuno.c` slot 3)
    Noop,
    /// `util_blink_fade` (`yuno.c` slot 5)
    BlinkFade,
    /// `util_scale_h` (`yuno.c` slot 6)
    ScaleH,
    /// `util_invert_colors` (`yuno.c` slot 8)
    InvertColors,
    /// `util_fade` (`yuno.c` slot 10)
    Fade,
    /// `util_savedata_stash_name` (`yuno.c` slot 11)
    SavedataStashName,
    /// `util_pixelate` (`yuno.c` slot 12)
    Pixelate,
    /// `util_get_time` (`yuno.c` slot 14)
    GetTime,
    /// `util_check_cursor` (`yuno.c` slot 15)
    CheckCursor,
    /// `util_delay` (`yuno.c` slot 16)
    Delay,
    /// `util_save_animation` (`yuno.c` slot 17)
    SaveAnimation,
    /// `util_restore_animation` (`yuno.c` slot 18)
    RestoreAnimation,
    /// `util_anim_save_running` (`yuno.c` slot 19)
    AnimSaveRunning,
    /// `util_copy_progressive` (`yuno.c` slot 20)
    CopyProgressive,
    /// `util_fade_progressive` (`yuno.c` slot 21)
    FadeProgressive,
    /// `util_anim_running` (`yuno.c` slot 22)
    AnimRunning,
    /// `util_yume` (`yuno.c` slot 26)
    Yume,
    /// `util_copy` (`yuno.c` slot 200)
    Copy,
    /// `util_bgm_play` (`yuno.c` slot 201)
    BgmPlay,
    /// `util_bgm_is_playing` (`yuno.c` slot 202)
    BgmIsPlaying,
    /// `util_se_is_playing` (`yuno.c` slot 203)
    SeIsPlaying,
    /// `util_get_ticks` (`yuno.c` slot 210)
    GetTicks,
    /// `util_wait_until` (`yuno.c` slot 211)
    WaitUntil,
    /// `util_wait_until2` (`yuno.c` slot 212)
    WaitUntil2,
    /// `util_bgm_is_fading` (`yuno.c` slot 214)
    BgmIsFading,
}

impl YunoUtil {
    /// Look up a UTIL number in the YU-NO table. Returns `None` for empty, NULL
    /// and warn-only slots.
    pub fn from_number(no: u32) -> Option<YunoUtil> {
        Some(match no {
            1 => YunoUtil::GetTextColors,
            3 => YunoUtil::Noop,
            5 => YunoUtil::BlinkFade,
            6 => YunoUtil::ScaleH,
            8 => YunoUtil::InvertColors,
            10 => YunoUtil::Fade,
            11 => YunoUtil::SavedataStashName,
            12 => YunoUtil::Pixelate,
            14 => YunoUtil::GetTime,
            15 => YunoUtil::CheckCursor,
            16 => YunoUtil::Delay,
            17 => YunoUtil::SaveAnimation,
            18 => YunoUtil::RestoreAnimation,
            19 => YunoUtil::AnimSaveRunning,
            20 => YunoUtil::CopyProgressive,
            21 => YunoUtil::FadeProgressive,
            22 => YunoUtil::AnimRunning,
            26 => YunoUtil::Yume,
            200 => YunoUtil::Copy,
            201 => YunoUtil::BgmPlay,
            202 => YunoUtil::BgmIsPlaying,
            203 => YunoUtil::SeIsPlaying,
            210 => YunoUtil::GetTicks,
            211 => YunoUtil::WaitUntil,
            212 => YunoUtil::WaitUntil2,
            214 => YunoUtil::BgmIsFading,
            _ => return None,
        })
    }

    /// C function name this entry dispatches to in `src/yuno.c`.
    pub fn c_name(self) -> &'static str {
        match self {
            YunoUtil::GetTextColors => "classics_get_text_colors",
            YunoUtil::Noop => "util_noop",
            YunoUtil::BlinkFade => "util_blink_fade",
            YunoUtil::ScaleH => "util_scale_h",
            YunoUtil::InvertColors => "util_invert_colors",
            YunoUtil::Fade => "util_fade",
            YunoUtil::SavedataStashName => "util_savedata_stash_name",
            YunoUtil::Pixelate => "util_pixelate",
            YunoUtil::GetTime => "util_get_time",
            YunoUtil::CheckCursor => "util_check_cursor",
            YunoUtil::Delay => "util_delay",
            YunoUtil::SaveAnimation => "util_save_animation",
            YunoUtil::RestoreAnimation => "util_restore_animation",
            YunoUtil::AnimSaveRunning => "util_anim_save_running",
            YunoUtil::CopyProgressive => "util_copy_progressive",
            YunoUtil::FadeProgressive => "util_fade_progressive",
            YunoUtil::AnimRunning => "util_anim_running",
            YunoUtil::Yume => "util_yume",
            YunoUtil::Copy => "util_copy",
            YunoUtil::BgmPlay => "util_bgm_play",
            YunoUtil::BgmIsPlaying => "util_bgm_is_playing",
            YunoUtil::SeIsPlaying => "util_se_is_playing",
            YunoUtil::GetTicks => "util_get_ticks",
            YunoUtil::WaitUntil => "util_wait_until",
            YunoUtil::WaitUntil2 => "util_wait_until2",
            YunoUtil::BgmIsFading => "util_bgm_is_fading",
        }
    }
}

/// YU-NO system call table, indexed by the SYS statement number.
///
/// Ported from the `.sys` initializer in `src/yuno.c` (lines 1007-1028),
/// dispatched by `_vm_stmt_sys` in `src/vm.c`. Empty and NULL slots (6, 16,
/// 17, 19, 20) have no variant and are rejected by [`YunoSys::from_number`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YunoSys {
    /// `sys_set_font_size` (`yuno.c` slot 0)
    SetFontSize,
    /// `sys_display_number` (`yuno.c` slot 1)
    DisplayNumber,
    /// `classics_cursor` (`yuno.c` slot 2)
    Cursor,
    /// `yuno_anim` (`yuno.c` slot 3)
    Anim,
    /// `yuno_savedata` (`yuno.c` slot 4)
    Savedata,
    /// `classics_audio` (`yuno.c` slot 5)
    Audio,
    /// `sys_file` (`yuno.c` slot 7)
    File,
    /// `yuno_load_image` (`yuno.c` slot 8)
    LoadImage,
    /// `classics_palette` (`yuno.c` slot 9)
    Palette,
    /// `yuno_graphics` (`yuno.c` slot 10)
    Graphics,
    /// `sys_wait` (`yuno.c` slot 11)
    Wait,
    /// `sys_set_text_colors_indexed` (`yuno.c` slot 12)
    SetTextColorsIndexed,
    /// `sys_farcall` (`yuno.c` slot 13)
    Farcall,
    /// `classics_get_cursor_segment` (`yuno.c` slot 14)
    GetCursorSegment,
    /// `sys_menu_get_no` (`yuno.c` slot 15)
    MenuGetNo,
    /// `sys_check_input` (`yuno.c` slot 18)
    CheckInput,
    /// `sys_strlen` (`yuno.c` slot 21)
    Strlen,
    /// `sys_22` (`yuno.c` slot 22)
    Sys22,
    /// `yuno_set_screen_surface` (`yuno.c` slot 23)
    SetScreenSurface,
}

impl YunoSys {
    /// Look up a SYS number in the YU-NO table. Returns `None` for empty or NULL slots.
    pub fn from_number(no: u32) -> Option<YunoSys> {
        Some(match no {
            0 => YunoSys::SetFontSize,
            1 => YunoSys::DisplayNumber,
            2 => YunoSys::Cursor,
            3 => YunoSys::Anim,
            4 => YunoSys::Savedata,
            5 => YunoSys::Audio,
            7 => YunoSys::File,
            8 => YunoSys::LoadImage,
            9 => YunoSys::Palette,
            10 => YunoSys::Graphics,
            11 => YunoSys::Wait,
            12 => YunoSys::SetTextColorsIndexed,
            13 => YunoSys::Farcall,
            14 => YunoSys::GetCursorSegment,
            15 => YunoSys::MenuGetNo,
            18 => YunoSys::CheckInput,
            21 => YunoSys::Strlen,
            22 => YunoSys::Sys22,
            23 => YunoSys::SetScreenSurface,
            _ => return None,
        })
    }

    /// C function name this entry dispatches to in `src/yuno.c`.
    pub fn c_name(self) -> &'static str {
        match self {
            YunoSys::SetFontSize => "sys_set_font_size",
            YunoSys::DisplayNumber => "sys_display_number",
            YunoSys::Cursor => "classics_cursor",
            YunoSys::Anim => "yuno_anim",
            YunoSys::Savedata => "yuno_savedata",
            YunoSys::Audio => "classics_audio",
            YunoSys::File => "sys_file",
            YunoSys::LoadImage => "yuno_load_image",
            YunoSys::Palette => "classics_palette",
            YunoSys::Graphics => "yuno_graphics",
            YunoSys::Wait => "sys_wait",
            YunoSys::SetTextColorsIndexed => "sys_set_text_colors_indexed",
            YunoSys::Farcall => "sys_farcall",
            YunoSys::GetCursorSegment => "classics_get_cursor_segment",
            YunoSys::MenuGetNo => "sys_menu_get_no",
            YunoSys::CheckInput => "sys_check_input",
            YunoSys::Strlen => "sys_strlen",
            YunoSys::Sys22 => "sys_22",
            YunoSys::SetScreenSurface => "yuno_set_screen_surface",
        }
    }
}

/// Virtual Machine error.
#[derive(Debug, Clone)]
pub struct VmError {
    pub message: String,
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for VmError {}

/// System flags (stored in flags variable).
#[derive(Debug, Default)]
pub struct Flags {
    /// Flag 1: First visit to a scene?
    pub flag_1_scene_visited: bool,
    /// Flag 2: Has the user accepted terms?
    pub flag_2_terms_accepted: bool,
}

/// Script execution state.
#[derive(Debug)]
pub struct Vm {
    /// Current script statements
    pub statements: Vec<Statement>,
    /// Current statement index
    pub pc: usize,
    /// Flags storage (flags variable)
    pub flags: Flags,
    /// Variables storage
    pub variables: HashMap<u16, u16>,
    /// Jump targets (address -> instruction offset)
    pub jump_table: HashMap<usize, usize>,
    /// Graphics state
    pub graphics: GraphicsState,
    /// Syscall trace log, newest last. Surfaced by the frontend debug window.
    trace: RefCell<Vec<String>>,
}

impl Default for Vm {
    fn default() -> Self {
        Self {
            statements: Vec::new(),
            pc: 0,
            flags: Flags::default(),
            variables: HashMap::new(),
            jump_table: HashMap::new(),
            graphics: GraphicsState::default(),
            trace: RefCell::new(Vec::new()),
        }
    }
}

/// Build the error for a SYS or UTIL call that cannot run.
///
/// Ported from the range check and slot lookup in `_vm_stmt_sys` and
/// `vm_stmt_util` in `src/vm.c`. `no` at or above `max` is an invalid number.
/// Any other `no` is unimplemented, with `name` when the slot is known.
fn unimplemented_slot(kind: &str, no: u32, max: u32, name: Option<&str>) -> VmError {
    if no >= max {
        return VmError {
            message: format!("Invalid {} number {}", kind, no),
        };
    }
    let message = match name {
        Some(name) => format!("Unimplemented {} {} ({})", kind, no, name),
        None => format!("Unimplemented {} {}", kind, no),
    };
    VmError { message }
}

impl Vm {
    /// Create a new VM from parsed script.
    pub fn new(statements: Vec<Statement>) -> Self {
        let mut vm = Vm {
            statements,
            pc: 0,
            flags: Flags::default(),
            variables: HashMap::new(),
            jump_table: HashMap::new(),
            graphics: GraphicsState::default(),
            trace: RefCell::new(Vec::new()),
        };

        // Build jump table for forward jumps
        vm.build_jump_table();

        vm
    }

    /// Build the jump target table.
    fn build_jump_table(&mut self) {
        for (_offset, stmt) in self.statements.iter().enumerate() {
            match stmt {
                Statement::Jmp { addr } | Statement::Jz { addr, .. } => {
                    // The address is an offset from script start
                    let target = *addr;
                    // Find the instruction offset that matches this target
                    if let Some(idx) = self.find_instruction_offset(target as usize) {
                        self.jump_table.insert(target, idx);
                    }
                }
                Statement::DefMenu { skip_addr, .. } | Statement::DefProc { skip_addr, .. } => {
                    let target = *skip_addr;
                    if let Some(idx) = self.find_instruction_offset(target as usize) {
                        self.jump_table.insert(target, idx);
                    }
                }
                _ => {}
            }
        }
    }

    /// Find the instruction offset that contains a given address.
    fn find_instruction_offset(&self, addr: usize) -> Option<usize> {
        self.statements.iter()
            .enumerate()
            .find(|(_, stmt)| matches!(stmt, Statement::Jmp { addr: stored } if *stored == addr))
            .map(|(i, _)| i)
    }

    /// Execute the next statement.
    pub fn execute(&mut self) -> Result<(), VmError> {
        if self.pc >= self.statements.len() {
            return Err(VmError {
                message: "Script ended unexpectedly".to_string(),
            });
        }

        // Extract current statement to avoid holding borrows while matching
        let (_stmt_idx, stmt) = if let Some((idx, s)) = self.statements.iter().enumerate().nth(self.pc) {
            (idx, s)
        } else {
            return Err(VmError {
                message: "Script ended unexpectedly".to_string(),
            });
        };

        match stmt {
            Statement::End => {}

            // Text output statements - draw to framebuffer (message window)
            Statement::Zenkaku { text: _, .. } | Statement::Hankaku { text: _, .. } => {
                // Text output is handled here in a full implementation.
                // For now, we just continue execution.
            }

            // Flag assignment with constant index (u16)
            Statement::SetFlagConst { var_no: _, .. } => {
                self.trace(format!("stmt[{}]: SET_FLAG_CONST not implemented", self.pc));
            }

            // Variable assignment (16-bit, u8 index)
            Statement::SetVar16 { var_no, .. } |
            Statement::SetVar32 { var_no, .. } => {
                self.assign_var(*var_no);
            }

            // Flag assignment with expression index
            Statement::SetFlagExpr { .. } => {
                self.trace(format!("stmt[{}]: SET_FLAG_EXPR not implemented", self.pc));
            }

            // Pointer set operations
            Statement::Ptr16Set8 { .. } |
            Statement::Ptr16Set16 { .. } |
            Statement::Ptr32Set32 { .. } |
            Statement::Ptr32Set16 { .. } |
            Statement::Ptr32Set8 { .. } => {
                // Not fully implemented - YU-NO uses these for special variables
                self.trace(format!("stmt[{}]: PTR set operation not fully implemented", self.pc));
            }

            // Conditional jump
            Statement::Jz { addr, expr } => {
                let idx = self.eval_expr(expr).ok();
                if let Some(idx) = idx {
                    if idx == 0 {
                        if let Some(&target_pc) = self.jump_table.get(addr) {
                            self.pc = target_pc;
                            return Ok(());
                        }
                    }
                }
            }

            // Unconditional jump
            Statement::Jmp { addr } => {
                if let Some(&target_pc) = self.jump_table.get(addr) {
                    self.pc = target_pc;
                } else {
                    return Err(VmError {
                        message: format!("Jump target 0x{:08x} not found", addr),
                    });
                }
            }

            // System calls
            Statement::Sys { expr, params } => {
                // Ported from `_vm_stmt_sys` in `src/vm.c`
                let no = self.eval_expr(expr)?;
                self.call_sys(no, params)?;
            }

            Statement::JmpMes { .. } | Statement::CallMes { .. } => {
                return Err(VmError {
                    message: "MES script call not implemented".to_string(),
                });
            }

            Statement::DefMenu { .. } | Statement::CallProc { .. } => {
                // Procedures and menu calls are stubbed as no-ops for the title screen
            }

            // Utility calls
            Statement::Util { params } => {
                // Ported from `vm_stmt_util` in `src/vm.c`
                let no = self.util_number(params)?;
                self.call_util(no, params)?;
            }

            Statement::Line { arg: _ } => {
                // YU-NO specific: set text color/style - ignored for title screen
            }

            Statement::DefProc { .. } | Statement::MenuExec => {
                // Menu exec is not needed for the title screen
            }

            // End of statement execution loop - all statements handled above
        }

        self.pc += 1;
        Ok(())
    }

    /// Append a line to the syscall trace log.
    fn trace(&self, line: String) {
        self.trace.borrow_mut().push(line);
    }

    /// Take (and clear) the syscall trace log. Called by the frontend debug
    /// window after each script run.
    pub fn take_trace(&self) -> Vec<String> {
        std::mem::take(&mut *self.trace.borrow_mut())
    }

    /// Format a syscall parameter list for the trace log: strings as
    /// `"str(...)"`, expressions evaluated to hex.
    fn format_params(&self, params: &[Param]) -> String {
        let mut out = Vec::with_capacity(params.len());
        for p in params {
            match p {
                Param::Str(bytes) => {
                    out.push(format!("\"{}\"", String::from_utf8_lossy(bytes)));
                }
                Param::Expr(expr) => match self.eval_expr(expr) {
                    Ok(v) => out.push(format!("0x{:x}", v)),
                    Err(e) => out.push(format!("<err: {}>", e.message)),
                },
            }
        }
        format!("[{}]", out.join(", "))
    }

    /// Dispatch a SYS call number through the YU-NO table.
    ///
    /// Ported from `_vm_stmt_sys` in `src/vm.c`. Out-of-range numbers are errors.
    /// Known slots are stubbed as no-ops for now, but return an error indicating
    /// they are unimplemented.
    fn call_sys(&self, no: u32, params: &[Param]) -> Result<(), VmError> {
        let name = YunoSys::from_number(no).map(|s| s.c_name());
        let desc = match &name {
            Some(n) => format!("SYS {} ({})", no, n),
            None => format!("SYS {}", no),
        };

        if no >= GAME_MAX_SYS {
            self.trace(format!("{} {} -> INVALID", desc, self.format_params(params)));
            return Err(VmError {
                message: format!("Invalid SYS number {}", no),
            });
        }

        // Check if this is a known slot
        if let Some(sys_variant) = YunoSys::from_number(no) {
            // All known syscalls are stubbed for now
            self.trace(format!("{} {} -> UNIMPLEMENTED", desc, self.format_params(params)));
            return Err(VmError {
                message: format!("Unimplemented SYS {} ({})", no, sys_variant.c_name()),
            });
        }

        // Unknown/empty slot
        self.trace(format!("{} {} -> UNKNOWN SLOT", desc, self.format_params(params)));
        Err(VmError {
            message: format!("Unimplemented SYS {}", no),
        })
    }

    /// Read the UTIL number from the first parameter.
    ///
    /// Ported from `vm_stmt_util` in `src/vm.c`, which reads `vm_expr_param(&params, 0)`.
    /// The UTIL statement has no separate expression, so `params[0]` must be an
    /// expression. A string first parameter is an error. A missing parameter is also
    /// a hard error here, a deliberate and stricter divergence: C only warns and
    /// continues with 0.
    fn util_number(&self, params: &[Param]) -> Result<u32, VmError> {
        match params.first() {
            None => Err(VmError {
                message: "Util without parameters".to_string(),
            }),
            Some(Param::Str(_)) => Err(VmError {
                message: "Util number parameter is a string".to_string(),
            }),
            Some(Param::Expr(expr)) => self.eval_expr(expr),
        }
    }

    /// Dispatch a UTIL call number through the YU-NO table.
    ///
    /// Ported from `vm_stmt_util` in `src/vm.c`. Out-of-range numbers and
    /// empty or NULL slots are errors. Every known slot is also an error
    /// until its body is ported, so the VM stops instead of running on with
    /// wrong state. Params are not read yet; the body is not ported.
    fn call_util(&self, no: u32, params: &[Param]) -> Result<(), VmError> {
        let name = YunoUtil::from_number(no).map(|u| u.c_name());
        let desc = match &name {
            Some(n) => format!("UTIL {} ({})", no, n),
            None => format!("UTIL {}", no),
        };

        if no >= GAME_MAX_UTIL {
            self.trace(format!("{} {} -> INVALID", desc, self.format_params(params)));
        } else {
            self.trace(format!("{} {} -> UNIMPLEMENTED", desc, self.format_params(params)));
        }
        Err(unimplemented_slot(
            "UTIL",
            no,
            GAME_MAX_UTIL,
            YunoUtil::from_number(no).map(YunoUtil::c_name),
        ))
    }

    /// Assign a variable with value (placeholder - full implementation pending).
    fn assign_var(&mut self, var_no: u8) {
        // Placeholder - actual implementation will depend on expression values
        self.trace(format!("stmt: assign_var({}) placeholder", var_no));
    }

    /// Evaluate an expression and return its result.
    pub fn eval_expr(&self, expr: &Expr) -> Result<u32, VmError> {
        match expr {
            Expr::Imm(v) => Ok(*v as u32),
            Expr::Imm16(v) => Ok(*v as u32),
            Expr::Imm32(v) => Ok(*v),
            Expr::Var16(var_no) => {
                Ok(self.variables.get(&(*var_no as u16)).copied().unwrap_or(0) as u32)
            }
            Expr::Var32(_) => {
                // 32-bit vars not implemented in YU-NO VM
                Ok(0)
            }
            Expr::FlagConst(flag_no) => Ok(*flag_no as u32),
            Expr::FlagExpr(e) => self.eval_expr(e),
            Expr::Ptr16 { .. } | Expr::Ptr32 { .. } => {
                // Pointer operations - not implemented
                Ok(0)
            }
            Expr::Binary { op, lhs, rhs } => {
                let left = self.eval_expr(lhs)?;
                match op {
                    BinOp::Plus => Ok(left.wrapping_add(rhs.value())),
                    BinOp::Minus => Ok(left.wrapping_sub(rhs.value())),
                    BinOp::Mul => Ok(left.wrapping_mul(rhs.value())),
                    BinOp::Div => {
                        let r = rhs.value();
                        if r == 0 { Err(VmError { message: "Division by zero".into() }) }
                        else { Ok(left / r) }
                    }
                    BinOp::Mod => {
                        let r = rhs.value();
                        if r == 0 { Err(VmError { message: "Modulo by zero".into() }) }
                        else { Ok(left % r) }
                    }
                    BinOp::And => Ok(left & rhs.value()),
                    BinOp::Or => Ok(left | rhs.value()),
                    BinOp::BitAnd => Ok(left & rhs.value()),
                    BinOp::BitIor => Ok(left | rhs.value()),
                    BinOp::BitXor => Ok(left ^ rhs.value()),
                    BinOp::Lt => Ok((left < rhs.value()) as u32),
                    BinOp::Gt => Ok((left > rhs.value()) as u32),
                    BinOp::Lte => Ok((left <= rhs.value()) as u32),
                    BinOp::Gte => Ok((left >= rhs.value()) as u32),
                    BinOp::Eq => Ok((left == rhs.value()) as u32),
                    BinOp::Neq => Ok((left != rhs.value()) as u32),
                }
            }
            Expr::Rand(e) => self.eval_expr(e),
        }
    }

    /// Evaluate expression and return first operand (for flag indexing).
    fn eval_expr_first(&self, expr: &Expr) -> Option<u16> {
        match expr {
            Expr::Imm(v) => Some(*v as u16),
            Expr::Imm16(v) => Some(*v as u16),
            Expr::Var16(var_no) => {
                self.variables.get(&(*var_no as u16)).copied()
            }
            Expr::FlagConst(f) => Some(*f as u16),
            _ => None,
        }
    }

    /// Get value from variable by index.
    pub fn get_var(&self, var_no: u8) -> Option<u16> {
        self.variables.get(&(var_no as u16)).copied()
    }

    /// Get flags value (bits 0-7).
    pub fn get_flags(&self) -> u32 {
        // For now, return 0; implement actual flag storage later
        0
    }

    /// Set a flag at bit position.
    pub fn set_flag_bit(&mut self, _bit: u8, _value: bool) {
        // Not yet implemented
    }

    /// Check if all flags are zero.
    pub fn flags_are_zero(&self) -> bool {
        false
    }
}

impl Expr {
    /// Get a numeric value from expression (for binary ops).
    fn value(&self) -> u32 {
        match self {
            Expr::Imm(v) => *v as u32,
            Expr::Imm16(v) => *v as u32,
            Expr::Imm32(v) => *v,
            Expr::Var16(_var_no) => 0, // Would need VM instance to evaluate
            Expr::Var32(_) => 0,
            Expr::FlagConst(f) => *f as u32,
            Expr::FlagExpr(_) => 0,
            Expr::Ptr16 { .. } | Expr::Ptr32 { .. } => 0,
            Expr::Binary { op: _, lhs: _, rhs: _ } => {
                // This needs recursion - handled by VM.eval_expr()
                0
            }
            Expr::Rand(_) => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys_stmt(no: Expr) -> Statement {
        Statement::Sys { expr: Box::new(no), params: Vec::new() }
    }

    #[test]
    fn syscall_dispatch_is_traced() {
        let mut vm = Vm::new(vec![sys_stmt(Expr::Imm(11))]);
        let err = vm.execute().expect_err("SYS 11 is unimplemented");
        assert_eq!(err.message, "Unimplemented SYS 11 (sys_wait)");
        let trace = vm.take_trace();
        assert_eq!(trace.len(), 1);
        assert!(trace[0].starts_with("SYS 11 (sys_wait)"), "got: {}", trace[0]);
        assert!(trace[0].ends_with("-> UNIMPLEMENTED"), "got: {}", trace[0]);
        // take_trace clears the log
        assert!(vm.take_trace().is_empty());
    }

    #[test]
    fn traced_params_show_values() {
        let stmt = Statement::Sys {
            expr: Box::new(Expr::Imm(11)),
            params: vec![
                Param::Expr(Expr::Imm32(0x1234)),
                Param::Str(b"hi".to_vec()),
            ],
        };
        let mut vm = Vm::new(vec![stmt]);
        let _ = vm.execute();
        let trace = vm.take_trace();
        assert_eq!(trace.len(), 1);
        assert!(trace[0].contains("0x1234"), "got: {}", trace[0]);
        assert!(trace[0].contains("\"hi\""), "got: {}", trace[0]);
    }

    #[test]
    fn sys_known_number_is_unimplemented() {
        let mut vm = Vm::new(vec![sys_stmt(Expr::Imm(11))]);
        let err = vm.execute().expect_err("SYS 11 (sys_wait) is not ported yet");
        assert_eq!(err.message, "Unimplemented SYS 11 (sys_wait)");
        assert_eq!(vm.pc, 0);
        assert_eq!(YunoSys::from_number(11), Some(YunoSys::Wait));
    }

    #[test]
    fn sys_last_slot_empty_is_unimplemented() {
        let mut vm = Vm::new(vec![sys_stmt(Expr::Imm32(255))]);
        let err = vm.execute().expect_err("SYS 255 is an empty slot");
        assert_eq!(err.message, "Unimplemented SYS 255");
    }

    #[test]
    fn sys_expr_error_propagates() {
        let div_by_zero = Expr::Binary {
            op: BinOp::Div,
            lhs: Box::new(Expr::Imm(1)),
            rhs: Box::new(Expr::Imm(0)),
        };
        let mut vm = Vm::new(vec![sys_stmt(div_by_zero)]);
        let err = vm.execute().expect_err("SYS expr dividing by zero must fail");
        assert_eq!(err.message, "Division by zero");
        assert_eq!(vm.pc, 0);
    }

    #[test]
    fn sys_unknown_number_is_error() {
        let mut vm = Vm::new(vec![sys_stmt(Expr::Imm(16))]);
        let err = vm.execute().expect_err("SYS 16 is an empty slot");
        assert_eq!(err.message, "Unimplemented SYS 16");
    }

    #[test]
    fn sys_null_slot_is_error() {
        let mut vm = Vm::new(vec![sys_stmt(Expr::Imm(6))]);
        let err = vm.execute().expect_err("SYS 6 is a NULL slot");
        assert_eq!(err.message, "Unimplemented SYS 6");
    }

    #[test]
    fn sys_out_of_range_is_error() {
        let mut vm = Vm::new(vec![sys_stmt(Expr::Imm32(GAME_MAX_SYS))]);
        let err = vm.execute().expect_err("SYS 256 exceeds GAME_MAX_SYS");
        assert_eq!(err.message, "Invalid SYS number 256");
    }

    fn util_stmt(no: Expr) -> Statement {
        Statement::Util { params: vec![Param::Expr(no)] }
    }

    #[test]
    fn util_known_number_is_unimplemented() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm(1))]);
        let err = vm.execute().expect_err("UTIL 1 (classics_get_text_colors) is not ported yet");
        assert_eq!(err.message, "Unimplemented UTIL 1 (classics_get_text_colors)");
        assert_eq!(vm.pc, 0);
        assert_eq!(YunoUtil::from_number(1), Some(YunoUtil::GetTextColors));
    }

    #[test]
    fn util_warn_slot_is_unimplemented() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm32(27))]);
        let err = vm.execute().expect_err("UTIL 27 is a warn-only slot");
        assert_eq!(err.message, "Unimplemented UTIL 27");
    }

    #[test]
    fn util_warn_slot_100_is_unimplemented() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm32(100))]);
        let err = vm.execute().expect_err("UTIL 100 is a warn-only slot");
        assert_eq!(err.message, "Unimplemented UTIL 100");
    }

    #[test]
    fn util_warn_slot_101_is_unimplemented() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm32(101))]);
        let err = vm.execute().expect_err("UTIL 101 is a warn-only slot");
        assert_eq!(err.message, "Unimplemented UTIL 101");
    }

    #[test]
    fn util_warn_slot_213_is_unimplemented() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm32(213))]);
        let err = vm.execute().expect_err("UTIL 213 is a warn-only slot");
        assert_eq!(err.message, "Unimplemented UTIL 213");
    }

    #[test]
    fn util_empty_slot_is_error() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm(2))]);
        let err = vm.execute().expect_err("UTIL 2 is an empty slot");
        assert_eq!(err.message, "Unimplemented UTIL 2");
    }

    #[test]
    fn util_out_of_range_is_error() {
        let mut vm = Vm::new(vec![util_stmt(Expr::Imm32(GAME_MAX_UTIL))]);
        let err = vm.execute().expect_err("UTIL 601 exceeds GAME_MAX_UTIL");
        assert_eq!(err.message, "Invalid UTIL number 601");
    }

    #[test]
    fn util_expr_error_propagates() {
        let div_by_zero = Expr::Binary {
            op: BinOp::Div,
            lhs: Box::new(Expr::Imm(1)),
            rhs: Box::new(Expr::Imm(0)),
        };
        let mut vm = Vm::new(vec![util_stmt(div_by_zero)]);
        let err = vm.execute().expect_err("UTIL expr dividing by zero must fail");
        assert_eq!(err.message, "Division by zero");
        assert_eq!(vm.pc, 0);
    }

    #[test]
    fn util_without_params_is_error() {
        let mut vm = Vm::new(vec![Statement::Util { params: Vec::new() }]);
        let err = vm.execute().expect_err("UTIL without parameters must fail");
        assert_eq!(err.message, "Util without parameters");
    }

    #[test]
    fn util_string_param_is_error() {
        let mut vm = Vm::new(vec![Statement::Util { params: vec![Param::Str(b"x".to_vec())] }]);
        let err = vm.execute().expect_err("UTIL with a string number must fail");
        assert_eq!(err.message, "Util number parameter is a string");
    }
}
