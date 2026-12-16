//! MES bytecode interpreter.
//!
//! Ported from `src/vm.c` (statement and expression handlers, `vm_exec`,
//! `vm_eval`, `vm_read_params`, `vm_call_procedure`, `menu_define`), with the
//! YU-NO opcode table from `include/classics.h` and `src/yuno.c`. Syscall
//! bodies follow `src/sys.c`, `src/classics.c` and `src/yuno.c`.
//!
//! Scripts run straight from bytes in [`Memory`]. There is no pre-parse. The
//! format is documented in `docs/mes-format.md`.
//!
//! Steps that need host services the port does not have yet are recorded as
//! `STUB` in the trace and continue. Steps the port cannot honour return an
//! error and stop the run. The trace is the record of which is which.

use crate::gp8;
use crate::graphics::GraphicsState;
use crate::input::InputState;
use crate::memory::{
    flag, sys16, sys32, Memory, FILE_DATA_OFF, FILE_DATA_SIZE, MEMORY_SIZE, MENU_ADDR_OFF,
    MENU_ENTRY_MAX, MENU_NUM_OFF, MES_NAME_SIZE, PALETTE_OFF, SYSVAR16_OFF, SYSVAR32_OFF,
    VAR4_OFF, VAR4_SIZE, VAR16_OFF, VAR32_OFF,
};
use crate::tables::{YunoSys, YunoUtil, GAME_MAX_SYS, GAME_MAX_UTIL};

/// Size of the expression stack (`VM_STACK_SIZE`, `include/vm.h`).
pub const VM_STACK_SIZE: usize = 1024;
/// Number of procedure slots (`VM_MAX_PROCEDURES`, `include/vm.h`).
pub const VM_MAX_PROCEDURES: usize = 150;
/// Depth of the MES call stack (`vm.mes_call_stack[128]`, `include/vm.h`).
pub const VM_MAX_MES_CALL_DEPTH: usize = 128;
/// Parameters per SYS/UTIL call (`MAX_PARAMS`, `include/vm_private.h`).
pub const MAX_PARAMS: usize = 30;
/// Maximum characters in a string parameter (`STRING_PARAM_SIZE`).
pub const STRING_PARAM_SIZE: usize = 64;
/// Statement terminator for AI5/YU-NO (`VM_AI5.end_code`, `include/game.h`).
pub const END_CODE: u8 = 0x00;
/// Default cap on executed statements, so a looping script cannot hang the host.
pub const DEFAULT_STEP_LIMIT: u64 = 50_000_000;
/// Text-cell size used by YU-NO text output (`yuno_draw_text` calls `vm_draw_text(text, 8)`).
const YUNO_TEXT_MULT: u16 = 8;

type R<T> = Result<T, VmError>;

/// Virtual-machine error. Carries a message only, like the rest of this crate.
///
/// `parked` marks the control-flow "error" the VM uses to hand control back to
/// the host at a blocking point (waiting for input). It is not a failure: the
/// host resumes with [`Vm::tick`] after pushing input.
#[derive(Debug, Clone)]
pub struct VmError {
    pub message: String,
    pub parked: bool,
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for VmError {}

/// Why the VM parked. The C engine blocks inside `sys_wait` (`src/sys.c`) and
/// inside the `menu_exec` loop (`src/menu.c`); the port yields to the host at
/// the same two points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParkReason {
    /// `sys_wait` with no (or a zero) argument: C blocks until CTRL or
    /// ACTIVATE. The port waits for a queued press.
    WaitKey,
    /// The `menu_exec` input loop: C spins on `vm_delay(16)` until input; the
    /// port waits for a queued press.
    Menu,
}

/// Where the VM stopped: the statement-start ip to re-execute on resume, and
/// why. The statement start is recorded by `exec_statement` so the whole
/// blocking statement re-runs after resume, exactly as C resumes inside it.
#[derive(Debug, Clone)]
struct Park {
    reason: ParkReason,
    ip: Pointer,
}

/// One pending call, kept so the VM can resume across a park.
///
/// During normal execution the Rust call stack mirrors these frames (each call
/// site pushes before `exec` and pops after); when the VM parks, the Rust stack
/// unwinds but the frames stay, and [`Vm::tick`] walks them.
#[derive(Debug, Clone)]
enum CallFrame {
    /// CALL_PROC / FARCALL: resume the script at this ip when the callee's
    /// code stream ends (`vm_call_procedure` restores `vm.ip`).
    Proc(Pointer),
    /// A procedure called by the `menu_exec` loop: when its stream ends, the
    /// menu loop continues. Carries the ip after the 0x15 statement, used when
    /// the loop ends on FLAG_MENU_RETURN/FLAG_RETURN.
    MenuLoop(Pointer),
    /// MESCALL: restore caller state when the callee's stream ends
    /// (`_vm_stmt_mescall` in `src/vm.c`).
    Mes {
        ip: Pointer,
        mes_name: String,
        procedures: Vec<Option<Pointer>>,
    },
}

fn err<T>(message: impl Into<String>) -> R<T> {
    Err(VmError { message: message.into(), parked: false })
}

/// The control-flow error that parks the VM. Never traced as `ERROR:`.
fn park_err<T>(reason: ParkReason) -> R<T> {
    Err(VmError {
        message: match reason {
            ParkReason::WaitKey => "PARK: waiting for input (sys_wait)",
            ParkReason::Menu => "PARK: waiting for menu input",
        }
        .into(),
        parked: true,
    })
}

fn oob<T>() -> R<T> {
    err("Out of bounds memory access")
}

fn oob_err() -> VmError {
    VmError { message: "Out of bounds memory access".to_string(), parked: false }
}

/// Effective address `base + off` in the 32-bit engine: wraps modulo 2^32.
/// The result is returned as `i64` so out-of-range values fail the memory check.
fn ea(base: u32, off: i64) -> i64 {
    base.wrapping_add(off as u32) as i64
}

/// Host services the VM needs to read game data. Implementations return the
/// decompressed bytes of the named entry, or `None` if it does not exist.
pub trait GameFiles {
    /// Decompressed MES script from `MES.ARC` (`asset_mes_load`).
    fn mes(&mut self, name: &str) -> Option<Vec<u8>>;
    /// Entry from `DATA.ARC` (`asset_data_load`).
    fn data(&mut self, name: &str) -> Option<Vec<u8>>;
    /// Raw entry from `BG.ARC` (`_asset_cg_load`). Still GP8-encoded.
    fn cg(&mut self, name: &str) -> Option<Vec<u8>>;
    /// Save file contents, e.g. `FLAG00` (`savedata_read`).
    fn save(&mut self, name: &str) -> Option<Vec<u8>>;
}

/// Instruction pointer. `code` is the memory offset the bytecode starts at
/// (C: `vm.ip.code`), and `ptr` is the offset within it (C: `vm.ip.ptr`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pointer {
    pub code: usize,
    pub ptr: usize,
}

/// An argument to a SYS or UTIL call, already evaluated (`struct param`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmParam {
    Str(Vec<u8>),
    Expr(u32),
}

/// Parameter list of one call (`struct param_list`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParamList {
    pub params: Vec<VmParam>,
}

/// Statement opcodes that YU-NO maps to a handler (`CLASSICS_STMT_OP` plus the
/// YU-NO overrides for 0x03, 0x05 and 0x0f in `src/yuno.c`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stmt {
    Zenkaku,
    Hankaku,
    SetFlagConst,
    SetVar16,
    SetFlagExpr,
    Ptr16Set8,
    Ptr16Set16,
    Ptr32Set32,
    Ptr32Set16,
    Ptr32Set8,
    Jz,
    Jmp,
    Sys,
    MesJmp,
    MesCall,
    DefMenu,
    CallProc,
    Util,
    Line,
    DefProc,
    MenuExec,
    SetVar32,
}

fn stmt_from_opcode(op: u8) -> Option<Stmt> {
    Some(match op {
        0x01 => Stmt::Zenkaku,
        0x02 => Stmt::Hankaku,
        0x03 => Stmt::SetFlagConst,
        0x04 => Stmt::SetVar16,
        0x05 => Stmt::SetFlagExpr,
        0x06 => Stmt::Ptr16Set8,
        0x07 => Stmt::Ptr16Set16,
        0x08 => Stmt::Ptr32Set32,
        0x09 => Stmt::Ptr32Set16,
        0x0a => Stmt::Ptr32Set8,
        0x0b => Stmt::Jz,
        0x0c => Stmt::Jmp,
        0x0d => Stmt::Sys,
        0x0e => Stmt::MesJmp,
        0x0f => Stmt::MesCall,
        0x10 => Stmt::DefMenu,
        0x11 => Stmt::CallProc,
        0x12 => Stmt::Util,
        0x13 => Stmt::Line,
        0x14 => Stmt::DefProc,
        0x15 => Stmt::MenuExec,
        0x16 => Stmt::SetVar32,
        _ => return None,
    })
}

/// `mes_char_is_hankaku` (`libai5/src/mes/parse.c`).
pub fn is_hankaku(b: u8) -> bool {
    !(0x81..=0x9f).contains(&b) && !(0xe0..=0xef).contains(&b)
}

/// `mes_char_is_zenkaku` (`libai5/src/mes/parse.c`).
pub fn is_zenkaku(b: u8) -> bool {
    (0x81..=0x9f).contains(&b) || (0xe0..=0xef).contains(&b) || (0xfa..=0xfc).contains(&b)
}

/// `char_is_opener` in `src/vm.c`: full-width opening brackets.
fn is_opener(ch: &[u8]) -> bool {
    const OPENERS: [u8; 9] = [0x69, 0x6b, 0x6d, 0x6f, 0x71, 0x73, 0x75, 0x77, 0x79];
    ch.len() >= 2 && ch[0] == 0x81 && (0x69..=0x79).contains(&ch[1]) && OPENERS.contains(&ch[1])
}

/// `char_is_closer` in `src/vm.c`: full-width closing punctuation.
fn is_closer(ch: &[u8]) -> bool {
    const CLOSERS: [u8; 14] =
        [0x41, 0x42, 0x45, 0x48, 0x49, 0x6a, 0x6c, 0x6e, 0x70, 0x72, 0x74, 0x76, 0x78, 0x7a];
    ch.len() >= 2 && ch[0] == 0x81 && (0x41..=0x7a).contains(&ch[1]) && CLOSERS.contains(&ch[1])
}

/// Saved state of a MES call (`struct vm_mes_call`).
#[derive(Debug, Clone)]
struct MesFrame {
    ip: Pointer,
    mes_name: String,
    procedures: Vec<Option<Pointer>>,
}

/// Menu bookkeeping (`src/menu.c` statics).
#[derive(Debug, Clone)]
struct MenuState {
    initialized: bool,
    index: usize,
    no_to_index: Vec<u32>,
    /// True while the `menu_exec` input loop is running (across parks).
    /// Guards the one-time init call of procedure 38.
    in_loop: bool,
    /// Start of the 0x15 statement currently being menu-executed; menu parks
    /// resume here so the loop re-enters without re-running the init.
    exec_ip: Pointer,
}

/// The script VM. Owns the address space, the expression stack and the
/// graphics state the syscalls draw into.
pub struct Vm {
    pub mem: Memory,
    pub graphics: GraphicsState,
    ip: Pointer,
    stack: Vec<u32>,
    scope: u32,
    procedures: Vec<Option<Pointer>>,
    mes_stack: Vec<MesFrame>,
    /// Pending calls, kept across parks (see [`CallFrame`]).
    call_stack: Vec<CallFrame>,
    menu: MenuState,
    input: InputState,
    park: Option<Park>,
    /// `ip.ptr` of the statement being executed; set by `exec_statement`,
    /// used as the park/resume point.
    stmt_start: usize,
    files: Box<dyn GameFiles>,
    stashed_mes_name: Option<Vec<u8>>,
    rng_state: u32,
    clock_ms: u32,
    steps: u64,
    /// Maximum statements to execute before failing with an error.
    pub step_limit: u64,
    trace: Vec<String>,
}

impl std::fmt::Debug for Vm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vm")
            .field("ip", &self.ip)
            .field("scope", &self.scope)
            .field("steps", &self.steps)
            .finish_non_exhaustive()
    }
}

impl Vm {
    /// Create a VM with YU-NO defaults (`yuno_mem_init`) and a 640x400 framebuffer.
    pub fn new(files: Box<dyn GameFiles>) -> Self {
        let mut mem = Memory::new();
        mem.init_yuno((640, 400));
        Self {
            mem,
            graphics: GraphicsState::default(),
            ip: Pointer::default(),
            stack: Vec::with_capacity(VM_STACK_SIZE),
            scope: 0,
            procedures: vec![None; VM_MAX_PROCEDURES],
            mes_stack: Vec::new(),
            call_stack: Vec::new(),
            menu: MenuState {
                initialized: false,
                index: 0,
                no_to_index: vec![u32::MAX; MENU_ENTRY_MAX],
                in_loop: false,
                exec_ip: Pointer::default(),
            },
            input: InputState::new(),
            park: None,
            stmt_start: 0,
            files,
            stashed_mes_name: None,
            rng_state: 1,
            clock_ms: 0,
            steps: 0,
            step_limit: DEFAULT_STEP_LIMIT,
            trace: Vec::new(),
        }
    }

    /// Load `name` from `MES.ARC` and run it from the top (`vm_init` + `vm_exec`).
    ///
    /// An `Err` with `parked == true` means the VM stopped at a blocking point
    /// (waiting for input); resume with [`Vm::tick`] after [`Vm::push_input`].
    pub fn run_mes(&mut self, name: &str) -> R<()> {
        self.ip = Pointer { code: FILE_DATA_OFF, ptr: 0 };
        let result = self.load_mes(name).and_then(|()| self.exec());
        if let Err(e) = &result {
            if !e.parked {
                self.trace(format!("STOPPED in {}: {}", name, e.message));
            }
        }
        result
    }

    /// Queue a key press for the VM to consume at its next blocking point.
    /// Types are the [`crate::input`] constants (ACTIVATE, CANCEL, ...).
    pub fn push_input(&mut self, input: u32) {
        self.input.push(input);
    }

    /// True while the VM is parked at a blocking point.
    pub fn is_parked(&self) -> bool {
        self.park.is_some()
    }

    /// Why the VM is parked, if it is.
    pub fn park_reason(&self) -> Option<ParkReason> {
        self.park.as_ref().map(|p| p.reason)
    }

    /// Resume a parked VM and run until it parks again or the script ends.
    ///
    /// A no-op (Ok) when the VM is not parked. The parked statement re-executes
    /// from its start; when the code stream ends, pending [`CallFrame`]s unwind
    /// like C call returns, so control reaches the right caller.
    pub fn tick(&mut self) -> R<()> {
        let Some(park) = self.park.take() else {
            return Ok(());
        };
        self.ip = park.ip;
        self.run_trampolined()
    }

    /// Drive resumed execution: run the current code stream, and when it ends,
    /// pop one [`CallFrame`] and continue the caller — the trampoline equivalent
    /// of C's native call stack unwinding after a park.
    fn run_trampolined(&mut self) -> R<()> {
        loop {
            match self.exec() {
                Ok(()) => {
                    // The current code stream ended; unwind one call frame.
                    match self.call_stack.pop() {
                        None => return Ok(()),
                        Some(CallFrame::Proc(ip)) => self.ip = ip,
                        Some(CallFrame::MenuLoop(after)) => {
                            match self.menu_exec_body() {
                                Ok(()) => self.ip = after,
                                Err(e) if e.parked => return Ok(()),
                                Err(e) => return Err(e),
                            }
                        }
                        Some(CallFrame::Mes { ip, mes_name, procedures }) => {
                            self.ip.code = ip.code;
                            if !self.flag_on(flag::RETURN) {
                                self.ip.ptr = ip.ptr;
                                self.procedures = procedures;
                                self.load_mes(&mes_name)?;
                            }
                        }
                    }
                }
                Err(e) if e.parked => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    /// Take (and clear) the syscall trace. One line per SYS/UTIL call, plus
    /// warnings.
    pub fn take_trace(&mut self) -> Vec<String> {
        std::mem::take(&mut self.trace)
    }

    /// Virtual milliseconds advanced by timed waits (no real clock yet).
    pub fn clock_ms(&self) -> u32 {
        self.clock_ms
    }

    /// A snapshot of the key VM state for debugging: ip, step count, parked
    /// reason, call stack, menu/input state and the text cursor. Used by the
    /// `debug_run` example; can also be surfaced to the frontend debug window
    /// over wasm.
    pub fn debug_state(&self) -> String {
        let park = match &self.park {
            Some(p) => format!("{:?} at code=0x{:x} ptr=0x{:x}", p.reason, p.ip.code, p.ip.ptr),
            None => "none".to_string(),
        };
        let frames: Vec<String> = self
            .call_stack
            .iter()
            .map(|f| match f {
                CallFrame::Proc(ip) => format!("Proc(code=0x{:x},ptr=0x{:x})", ip.code, ip.ptr),
                CallFrame::MenuLoop(ip) => format!("MenuLoop(code=0x{:x},ptr=0x{:x})", ip.code, ip.ptr),
                CallFrame::Mes { ip, mes_name, .. } => {
                    format!("Mes({} code=0x{:x},ptr=0x{:x})", mes_name, ip.code, ip.ptr)
                }
            })
            .collect();
        format!(
            "ip: code=0x{:x} ptr=0x{:x}\n\
             steps: {}  clock_ms: {}\n\
             parked: {}\n\
             call_stack ({}): {}\n\
             menu: in_loop={} index={} initialized={}\n\
             input_queue: {}\n\
             text cursor: ({}, {})",
            self.ip.code, self.ip.ptr,
            self.steps, self.clock_ms,
            park,
            self.call_stack.len(), frames.join(", "),
            self.menu.in_loop, self.menu.index, self.menu.initialized,
            self.input.len(),
            self.graphics.cursor_x, self.graphics.cursor_y,
        )
    }

    fn trace(&mut self, line: String) {
        self.trace.push(line);
    }

    fn warn(&mut self, msg: impl Into<String>) {
        self.trace.push(format!("WARNING: {}", msg.into()));
    }

    // ---- file loading (vm.c: vm_load_file, vm_load_data_file, vm_load_mes) ----

    fn load_file(&mut self, data: &[u8], off: usize) -> R<()> {
        if off.checked_add(data.len()).map_or(true, |e| e > FILE_DATA_SIZE) {
            return err("Tried to read file beyond end of buffer");
        }
        let dst = self
            .mem
            .slice_mut((FILE_DATA_OFF + off) as i64, data.len())
            .ok_or_else(oob_err)?;
        dst.copy_from_slice(data);
        Ok(())
    }

    /// `vm_load_mes`: store the upper-cased name and load the script at file_data+0.
    fn load_mes(&mut self, name: &str) -> R<()> {
        self.mem.set_mes_name(name);
        let data = match self.files.mes(name) {
            Some(d) => d,
            None => return err(format!("Failed to load MES file \"{}\"", name)),
        };
        self.load_file(&data, 0)
    }

    /// `vm_load_data_file`: missing files and overflows only warn, as in C.
    fn load_data_file(&mut self, name: &str, off: usize) {
        let Some(data) = self.files.data(name) else {
            self.warn(format!("Failed to read data file \"{}\"", name));
            return;
        };
        if off + data.len() > FILE_DATA_SIZE {
            self.warn("Tried to read file beyond end of buffer");
            return;
        }
        if let Err(e) = self.load_file(&data, off) {
            self.warn(e.message);
        }
    }

    // ---- instruction fetch (vm.c: vm_read_byte, vm_read_word, ...) ----

    fn code_addr(&self) -> i64 {
        (self.ip.code + self.ip.ptr) as i64
    }

    fn peek_u8(&self) -> R<u8> {
        self.mem.get8(self.code_addr()).ok_or_else(oob_err)
    }

    fn read_u8(&mut self) -> R<u8> {
        let v = self.peek_u8()?;
        self.ip.ptr += 1;
        Ok(v)
    }

    fn read_u16(&mut self) -> R<u16> {
        let v = self.mem.get16(self.code_addr()).ok_or_else(oob_err)?;
        self.ip.ptr += 2;
        Ok(v)
    }

    fn read_u32(&mut self) -> R<u32> {
        let v = self.mem.get32(self.code_addr()).ok_or_else(oob_err)?;
        self.ip.ptr += 4;
        Ok(v)
    }

    // ---- expression stack (vm.c: vm_stack_push, vm_stack_pop) ----

    fn push(&mut self, v: u32) -> R<()> {
        if self.stack.len() + 1 >= VM_STACK_SIZE {
            return err("Stack overflow");
        }
        self.stack.push(v);
        Ok(())
    }

    fn pop(&mut self) -> R<u32> {
        match self.stack.pop() {
            Some(v) => Ok(v),
            None => err("Tried to pop from empty stack"),
        }
    }

    // ---- engine flags (vm.h: vm_flag_is_on / on / off) ----
    //
    // Engine flags live in the script-visible sysvar16[FLAGS] word.

    fn flag_on(&self, f: u16) -> bool {
        self.sv16(sys16::FLAGS) & f != 0
    }

    fn flag_set(&mut self, f: u16) {
        let v = self.sv16(sys16::FLAGS) | f;
        self.set_sv16(sys16::FLAGS, v);
    }

    fn flag_clear(&mut self, f: u16) {
        let v = self.sv16(sys16::FLAGS) & !f;
        self.set_sv16(sys16::FLAGS, v);
    }

    /// Static sysvar indices are in range by construction, so a missing slot reads as 0.
    fn sv16(&self, i: u32) -> u16 {
        self.mem.sys16(i as i64).unwrap_or(0)
    }

    fn set_sv16(&mut self, i: u32, v: u16) {
        let _ = self.mem.set_sys16(i as i64, v);
    }

    fn var16_at(&self, i: i64) -> R<u16> {
        self.mem.var16(i).ok_or_else(oob_err)
    }

    fn var32_at(&self, i: i64) -> R<u32> {
        self.mem.var32(i).ok_or_else(oob_err)
    }

    /// `mem_get_var32(var - 1)` as the 32-bit engine computes it. `var - 1` is
    /// converted to `unsigned` (so 0 becomes 0xFFFFFFFF), and the element
    /// address wraps modulo 2^32. For var 0 that is `VAR32_OFF - 4`, which is
    /// inside memory, so it reads the tail of sysvar16 as the pointer.
    fn var32_minus1(&self, var: u8) -> R<u32> {
        let idx = (var as u32).wrapping_sub(1);
        let addr = (VAR32_OFF as u32).wrapping_add(idx.wrapping_mul(4));
        self.mem.get32(addr as i64).ok_or_else(oob_err)
    }

    // ---- expressions (vm.c: vm_eval and the vm_expr_* handlers) ----

    /// Evaluate one RPN expression up to its 0xFF terminator (`vm_eval`).
    fn eval(&mut self) -> R<u32> {
        loop {
            let op = self.read_u8()?;
            match op {
                0xff => return self.expr_end(),
                // vm_expr_var16
                0x80 => {
                    let i = self.read_u8()?;
                    let v = self.var16_at(i as i64)?;
                    self.push(v as u32)?;
                }
                // vm_expr_ptr16_get16: var==0 selects sysvar16
                0xa0 => {
                    let i = self.pop()? as i32;
                    let var = self.read_u8()?;
                    let base = if var == 0 {
                        SYSVAR16_OFF as u32
                    } else {
                        self.var16_at(var as i64 - 1)? as u32
                    };
                    let v = self.mem.get16(ea(base, i as i64 * 2)).ok_or_else(oob_err)?;
                    self.push(v as u32)?;
                }
                // vm_expr_ptr16_get8: note the index is var16[var] with no -1
                0xc0 => {
                    let i = self.pop()?;
                    let var = self.read_u8()?;
                    let base = self.var16_at(var as i64)? as u32;
                    let v = self.mem.get8(ea(base, i as i64)).ok_or_else(oob_err)?;
                    self.push(v as u32)?;
                }
                // vm_expr_rand: rand() % range
                0xe5 => {
                    let range = self.pop()?;
                    let r = self.next_random();
                    if range == 0 {
                        return err("Modulo by zero in rand");
                    }
                    self.push(r % range)?;
                }
                0xe0..=0xf0 => {
                    let b = self.pop()?;
                    let a = self.pop()?;
                    let v = binop(op, a, b)?;
                    self.push(v)?;
                }
                // vm_expr_imm16
                0xf1 => {
                    let v = self.read_u16()?;
                    self.push(v as u32)?;
                }
                // vm_expr_imm32
                0xf2 => {
                    let v = self.read_u32()?;
                    self.push(v)?;
                }
                // vm_expr_cflag: var4 indexed by an immediate word
                0xf3 => {
                    let i = self.read_u16()?;
                    let v = self.mem.var4(i as i64).ok_or_else(oob_err)?;
                    self.push(v as u32)?;
                }
                // vm_expr_eflag: var4 indexed by the stack
                0xf4 => {
                    let i = self.pop()? as i64;
                    let v = self.mem.var4(i).ok_or_else(oob_err)?;
                    self.push(v as u32)?;
                }
                // vm_expr_ptr32_get32: var==0 selects sysvar32
                0xf5 => {
                    let i = self.pop()? as i32;
                    let var = self.read_u8()?;
                    let base = if var == 0 {
                        SYSVAR32_OFF as u32
                    } else {
                        self.var32_at(var as i64 - 1)?
                    };
                    let v = self.mem.get32(ea(base, i as i64 * 4)).ok_or_else(oob_err)?;
                    self.push(v)?;
                }
                // vm_expr_ptr32_get16: always var32[var-1]
                0xf6 => {
                    let i = self.pop()? as i32;
                    let var = self.read_u8()?;
                    let base = self.var32_minus1(var)?;
                    let v = self.mem.get16(ea(base, i as i64 * 2)).ok_or_else(oob_err)?;
                    self.push(v as u32)?;
                }
                // vm_expr_ptr32_get8: always var32[var-1]
                0xf7 => {
                    let i = self.pop()? as i32;
                    let var = self.read_u8()?;
                    let base = self.var32_minus1(var)?;
                    let v = self.mem.get8(ea(base, i as i64)).ok_or_else(oob_err)?;
                    self.push(v as u32)?;
                }
                // vm_expr_var32
                0xf8 => {
                    let i = self.read_u8()?;
                    let v = self.var32_at(i as i64)?;
                    self.push(v)?;
                }
                // Anything else is pushed as a literal. In C, `vm_eval` pushes
                // any opcode without a handler (0x00-0x7f, 0x81-0x9f, ...).
                _ => self.push(op as u32)?,
            }
        }
    }

    fn expr_end(&mut self) -> R<u32> {
        let r = self.pop()?;
        if !self.stack.is_empty() {
            return err("Stack pointer is non-zero at end of expression");
        }
        Ok(r)
    }

    /// Deterministic stand-in for C `rand()`. Scripts that depend on the
    /// exact sequence will differ from the original.
    fn next_random(&mut self) -> u32 {
        self.rng_state = self.rng_state.wrapping_mul(1103515245).wrapping_add(12345);
        (self.rng_state >> 16) & 0x7fff
    }

    // ---- parameters (vm.c: vm_read_params, read_string_param) ----

    fn read_string_param(&mut self) -> R<Vec<u8>> {
        let mut s = Vec::new();
        loop {
            let c = self.read_u8()?;
            if c == 0 {
                return Ok(s);
            }
            if s.len() >= STRING_PARAM_SIZE {
                return err("String parameter overflowed buffer");
            }
            s.push(c);
        }
    }

    /// Read `type` bytes until a zero type byte. Type 2 is an expression, and
    /// anything else is a NUL-terminated string.
    fn read_params(&mut self) -> R<ParamList> {
        let mut list = ParamList::default();
        loop {
            let b = self.read_u8()?;
            if b == 0 {
                break;
            }
            if list.params.len() >= MAX_PARAMS {
                return err("Too many parameters");
            }
            if b == 2 {
                let v = self.eval()?;
                list.params.push(VmParam::Expr(v));
            } else {
                let s = self.read_string_param()?;
                list.params.push(VmParam::Str(s));
            }
        }
        Ok(list)
    }

    /// `vm_expr_param`: a missing parameter warns and yields 0.
    fn expr_param(&mut self, p: &ParamList, i: usize) -> R<u32> {
        match p.params.get(i) {
            None => {
                self.warn(format!("Too few parameters at index {}", i));
                Ok(0)
            }
            Some(VmParam::Expr(v)) => Ok(*v),
            Some(VmParam::Str(_)) => err(format!(
                "Expected expression parameter {} / {}",
                i,
                p.params.len()
            )),
        }
    }

    /// `vm_string_param`.
    fn str_param(&self, p: &ParamList, i: usize) -> R<String> {
        match p.params.get(i) {
            None => err("Too few parameters"),
            Some(VmParam::Str(s)) => Ok(String::from_utf8_lossy(s).into_owned()),
            Some(VmParam::Expr(_)) => err("Expected string parameter"),
        }
    }

    fn format_params(p: &ParamList) -> String {
        let items: Vec<String> = p
            .params
            .iter()
            .map(|v| match v {
                VmParam::Str(s) => format!("\"{}\"", String::from_utf8_lossy(s)),
                VmParam::Expr(v) => format!("0x{:x}", v),
            })
            .collect();
        format!("[{}]", items.join(", "))
    }

    // ---- execution (vm.c: vm_exec, vm_exec_statement) ----

    /// `vm_exec`: run statements until END or a `RETURN` at the outermost scope.
    fn exec(&mut self) -> R<()> {
        self.scope += 1;
        let r = self.exec_loop();
        self.scope -= 1;
        r
    }

    fn exec_loop(&mut self) -> R<()> {
        loop {
            if self.flag_on(flag::RETURN) {
                // C: `if (vm.scope_counter != 1) break;` — a FLAG_RETURN set
                // inside a procedure unwinds one call level per nested vm_exec,
                // until the outermost loop clears it and restarts the script.
                // During a resumed (trampolined) run the scope is always 1, so
                // the pending-call stack is the depth indicator there.
                if self.scope != 1 || !self.call_stack.is_empty() {
                    break;
                }
                self.flag_clear(flag::RETURN);
                self.ip.ptr = 0;
            }
            if !self.exec_statement()? {
                break;
            }
        }
        Ok(())
    }

    /// `vm_exec_statement`. Returns `false` at the statement terminator.
    fn exec_statement(&mut self) -> R<bool> {
        self.steps += 1;
        if self.steps > self.step_limit {
            return err(format!("Step limit of {} statements exceeded", self.step_limit));
        }
        // Park/resume point: the start of this statement (C resumes inside the
        // blocking call, so the whole statement re-runs after a park).
        self.stmt_start = self.ip.ptr;
        let op = self.peek_u8()?;
        if op == END_CODE {
            return Ok(false);
        }
        match stmt_from_opcode(op) {
            Some(stmt) => {
                self.read_u8()?;
                self.run_stmt(stmt)?;
            }
            None if op == 0xff => {
                return err("Breakpoint opcode 0xFF is not supported");
            }
            // Unprefixed text: the opcode byte is the first character.
            None if is_hankaku(op) => {
                let s = self.read_hankaku()?;
                self.draw_text(&s)?;
            }
            None => {
                let s = self.read_zenkaku()?;
                self.draw_text(&s)?;
            }
        }
        Ok(true)
    }

    fn run_stmt(&mut self, stmt: Stmt) -> R<()> {
        match stmt {
            Stmt::Zenkaku => {
                let s = self.read_zenkaku()?;
                self.draw_text(&s)
            }
            Stmt::Hankaku => {
                let s = self.read_hankaku()?;
                self.draw_text(&s)
            }
            Stmt::SetFlagConst => self.stmt_set_flag_const(),
            Stmt::SetVar16 => self.stmt_set_var16(),
            Stmt::SetFlagExpr => self.stmt_set_flag_expr(),
            Stmt::Ptr16Set8 => self.stmt_ptr16_set8(),
            Stmt::Ptr16Set16 => self.stmt_ptr16_set16(),
            Stmt::Ptr32Set32 => self.stmt_ptr32_set32(),
            Stmt::Ptr32Set16 => self.stmt_ptr32_set16(),
            Stmt::Ptr32Set8 => self.stmt_ptr32_set8(),
            Stmt::Jz => {
                let val = self.eval()?;
                let target = self.read_u32()?;
                if val != 1 {
                    self.ip.ptr = target as usize;
                }
                Ok(())
            }
            Stmt::Jmp => {
                self.ip.ptr = self.read_u32()? as usize;
                Ok(())
            }
            Stmt::Sys => {
                let no = self.eval()?;
                let params = self.read_params()?;
                self.call_sys(no, &params)
            }
            Stmt::MesJmp => {
                let params = self.read_params()?;
                let name = self.str_param(&params, 0)?;
                self.load_mes(&name)?;
                self.flag_set(flag::RETURN);
                Ok(())
            }
            Stmt::MesCall => self.stmt_mescall(),
            Stmt::DefMenu => {
                let params = self.read_params()?;
                let addr = self.read_u32()?;
                let menu_no = self.expr_param(&params, 0)?;
                let empty = addr as usize == self.ip.ptr + 1;
                self.menu_define(menu_no, empty)?;
                self.ip.ptr = addr as usize;
                Ok(())
            }
            Stmt::CallProc => {
                let params = self.read_params()?;
                let no = self.expr_param(&params, 0)?;
                self.call_procedure(no)
            }
            Stmt::Util => {
                let params = self.read_params()?;
                if params.params.is_empty() {
                    return err("Util without parameters");
                }
                let no = self.expr_param(&params, 0)?;
                self.call_util(no, &params)
            }
            Stmt::Line => self.stmt_line(),
            Stmt::DefProc => {
                let i = self.eval()?;
                if i as usize >= VM_MAX_PROCEDURES {
                    return err(format!("Invalid procedure number: {}", i));
                }
                let mut p = self.ip;
                p.ptr += 4;
                self.procedures[i as usize] = Some(p);
                self.ip.ptr = self.read_u32()? as usize;
                Ok(())
            }
            Stmt::MenuExec => self.menu_exec(),
            Stmt::SetVar32 => self.stmt_set_var32(),
        }
    }

    /// `vm_stmt_mescall_save_procedures`: run another MES as a subroutine,
    /// then restore the caller, including its procedure table.
    fn stmt_mescall(&mut self) -> R<()> {
        let params = self.read_params()?;
        let name = self.str_param(&params, 0)?;

        if self.mes_stack.len() >= VM_MAX_MES_CALL_DEPTH {
            return err("MES call stack overflow");
        }
        self.mes_stack.push(MesFrame {
            ip: self.ip,
            mes_name: self.mem.mes_name(),
            procedures: self.procedures.clone(),
        });
        // Park/resume record: if the callee parks, the Rust frames are gone and
        // this is what `tick` uses to restore the caller.
        self.call_stack.push(CallFrame::Mes {
            ip: self.ip,
            mes_name: self.mem.mes_name(),
            procedures: self.procedures.clone(),
        });

        self.ip = Pointer { code: FILE_DATA_OFF, ptr: 0 };
        self.load_mes(&name)?;
        let r = self.exec();
        if r.is_ok() {
            self.call_stack.pop();
        }
        r?;

        let frame = match self.mes_stack.pop() {
            Some(f) => f,
            None => return err("MES call stack underflow"),
        };
        self.ip.code = frame.ip.code;
        if !self.flag_on(flag::RETURN) {
            self.ip.ptr = frame.ip.ptr;
            self.procedures = frame.procedures;
            self.load_mes(&frame.mes_name)?;
        }
        Ok(())
    }

    fn stmt_line(&mut self) -> R<()> {
        // C: `if (vm_read_byte()) return;`
        if self.read_u8()? != 0 {
            return Ok(());
        }
        let start_x = self.sv16(sys16::TEXT_START_X);
        let cur_y = self.sv16(sys16::TEXT_CURSOR_Y);
        let line_space = self.sv16(sys16::LINE_SPACE);
        self.set_sv16(sys16::TEXT_CURSOR_X, start_x);
        self.set_sv16(sys16::TEXT_CURSOR_Y, cur_y.wrapping_add(line_space));
        Ok(())
    }

    /// `vm_call_procedure`: run a defined procedure, then restore the ip.
    fn call_procedure(&mut self, no: u32) -> R<()> {
        if no as usize >= VM_MAX_PROCEDURES {
            return err(format!("Invalid procedure number: {}", no));
        }
        let Some(p) = self.procedures[no as usize] else {
            return err(format!("Procedure {} is not defined", no));
        };
        let saved = self.ip;
        self.ip = p;
        self.call_stack.push(CallFrame::Proc(saved));
        let r = self.exec();
        if r.is_ok() {
            self.call_stack.pop();
        }
        r?;
        self.ip = saved;
        Ok(())
    }

    // ---- statement handlers with stores (vm.c: vm_stmt_set_* / vm_stmt_ptr*_set*) ----

    /// `vm_stmt_set_flag_const16_4bit_wrap`: var4[word + k] = expr & 0xf.
    fn stmt_set_flag_const(&mut self) -> R<()> {
        let mut i = self.read_u16()?;
        loop {
            self.need_var4(i as i64)?;
            let v = self.eval()? & 0xf;
            self.mem.set_var4(i as i64, v as u8).ok_or_else(oob_err)?;
            i = i.wrapping_add(1);
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_set_flag_expr_4bit_wrap`.
    fn stmt_set_flag_expr(&mut self) -> R<()> {
        let mut i = self.eval()? as i32 as i64;
        loop {
            self.need_var4(i)?;
            let v = self.eval()? & 0xf;
            self.mem.set_var4(i, v as u8).ok_or_else(oob_err)?;
            i += 1;
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// Flag indices must be non-negative and inside memory (`CHECK_FLAG`).
    fn need_var4(&self, i: i64) -> R<()> {
        if i < 0 || self.mem.range(VAR4_OFF as i64 + i, 1).is_none() {
            return oob();
        }
        Ok(())
    }

    /// `vm_stmt_set_var16_const8`. The index is a byte and wraps like C `uint8_t`.
    fn stmt_set_var16(&mut self) -> R<()> {
        let mut i = self.read_u8()?;
        loop {
            if self.mem.range(VAR16_OFF as i64 + i as i64 * 2, 2).is_none() {
                return oob();
            }
            let v = self.eval()? as u16;
            self.mem.set_var16(i as i64, v).ok_or_else(oob_err)?;
            i = i.wrapping_add(1);
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_set_var32_const8`.
    fn stmt_set_var32(&mut self) -> R<()> {
        let mut i = self.read_u8()? as i64;
        loop {
            if i < 0 || self.mem.range(VAR32_OFF as i64 + i * 4, 4).is_none() {
                return oob();
            }
            let v = self.eval()?;
            self.mem.set_var32(i, v).ok_or_else(oob_err)?;
            i += 1;
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_ptr16_set8`: base is var16[var] (no -1), as in C.
    fn stmt_ptr16_set8(&mut self) -> R<()> {
        let i = self.eval()? as i32 as i64;
        let var = self.read_u8()?;
        let mut dst = ea(self.var16_at(var as i64)? as u32, i);
        loop {
            if self.mem.range(dst, 1).is_none() {
                return oob();
            }
            let v = self.eval()? as u8;
            self.mem.put8(dst, v).ok_or_else(oob_err)?;
            dst = ea(dst as u32, 1);
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_ptr16_set16`: var==0 selects sysvar16, otherwise var16[var-1].
    fn stmt_ptr16_set16(&mut self) -> R<()> {
        let mut i = self.eval()? as i32 as i64;
        let var = self.read_u8()?;
        let base = if var == 0 {
            SYSVAR16_OFF as u32
        } else {
            self.var16_at(var as i64 - 1)? as u32
        };
        loop {
            if self.mem.range(ea(base, i * 2), 2).is_none() {
                return oob();
            }
            let v = self.eval()? as u16;
            self.mem.put16(ea(base, i * 2), v).ok_or_else(oob_err)?;
            i += 1;
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_ptr32_set32`: var==0 selects sysvar32, otherwise var32[var-1].
    fn stmt_ptr32_set32(&mut self) -> R<()> {
        let mut i = self.eval()? as i32 as i64;
        let var = self.read_u8()?;
        let base = if var == 0 {
            SYSVAR32_OFF as u32
        } else {
            self.var32_at(var as i64 - 1)?
        };
        loop {
            if self.mem.range(ea(base, i * 4), 4).is_none() {
                return oob();
            }
            let v = self.eval()?;
            self.mem.put32(ea(base, i * 4), v).ok_or_else(oob_err)?;
            i += 1;
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_ptr32_set16`: always var32[var-1], with no sysvar branch.
    fn stmt_ptr32_set16(&mut self) -> R<()> {
        let mut i = self.eval()? as i32 as i64;
        let var = self.read_u8()?;
        let base = self.var32_minus1(var)?;
        loop {
            if self.mem.range(ea(base, i * 2), 2).is_none() {
                return oob();
            }
            let v = self.eval()? as u16;
            self.mem.put16(ea(base, i * 2), v).ok_or_else(oob_err)?;
            i += 1;
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    /// `vm_stmt_ptr32_set8`: always var32[var-1] + i.
    fn stmt_ptr32_set8(&mut self) -> R<()> {
        let i = self.eval()? as i32 as i64;
        let var = self.read_u8()?;
        let mut dst = ea(self.var32_minus1(var)?, i);
        loop {
            if self.mem.range(dst, 1).is_none() {
                return oob();
            }
            let v = self.eval()? as u8;
            self.mem.put8(dst, v).ok_or_else(oob_err)?;
            dst = ea(dst as u32, 1);
            if self.read_u8()? == 0 {
                return Ok(());
            }
        }
    }

    // ---- text (vm.c: read_zenkaku, read_hankaku, vm_draw_text) ----

    /// Read zenkaku characters until a zero byte (consumed). A non-zenkaku
    /// byte ends the string without being consumed.
    fn read_zenkaku(&mut self) -> R<Vec<u8>> {
        let mut s = Vec::new();
        loop {
            let c = self.peek_u8()?;
            if c == 0 {
                self.read_u8()?;
                return Ok(s);
            }
            if !is_zenkaku(c) {
                return Ok(s);
            }
            s.push(self.read_u8()?);
            s.push(self.read_u8()?);
        }
    }

    fn read_hankaku(&mut self) -> R<Vec<u8>> {
        let mut s = Vec::new();
        loop {
            let c = self.peek_u8()?;
            if c == 0 {
                self.read_u8()?;
                return Ok(s);
            }
            if !is_hankaku(c) {
                return Ok(s);
            }
            s.push(self.read_u8()?);
        }
    }

    /// `vm_draw_text`: advance the text cursor for each character, with
    /// line-breaking and bracket rules. Glyph rasterization is not ported yet.
    /// The cursor math is exact, so the text layout matches the original.
    fn draw_text(&mut self, text: &[u8]) -> R<()> {
        let mult = YUNO_TEXT_MULT;
        let start_x = self.sv16(sys16::TEXT_START_X);
        let end_x = self.sv16(sys16::TEXT_END_X) as u32;
        let char_space = self.sv16(sys16::CHAR_SPACE);
        let line_space = self.sv16(sys16::LINE_SPACE);
        let mut x = self.sv16(sys16::TEXT_CURSOR_X);
        let mut y = self.sv16(sys16::TEXT_CURSOR_Y);
        let mut last_close = false;
        let mut i = 0usize;
        while i < text.len() {
            let zen = is_zenkaku(text[i]);
            let this_space = if zen { char_space / mult } else { char_space / (mult * 2) };
            let this_x = x;
            // yuno sets han_line_breaks, so the wrap test uses this_space
            if x as u32 + this_space as u32 > end_x {
                x = start_x;
                y = y.wrapping_add(line_space);
            }
            if x as u32 + this_space as u32 * 2 > end_x && is_opener(&text[i..]) {
                x = start_x;
                y = y.wrapping_add(line_space);
            }
            if x == start_x && !last_close && is_closer(&text[i..]) {
                x = this_x;
                y = y.wrapping_sub(line_space);
                last_close = true;
            } else {
                last_close = false;
            }
            i += if zen { 2 } else { 1 };
            x = x.wrapping_add(this_space);
        }
        self.set_sv16(sys16::TEXT_CURSOR_X, x);
        self.set_sv16(sys16::TEXT_CURSOR_Y, y);
        Ok(())
    }

    // ---- menus (src/menu.c) ----

    fn count_menu_entries(&self) -> usize {
        for i in 0..MENU_ENTRY_MAX {
            if self.mem.get32((MENU_ADDR_OFF + i * 4) as i64) == Some(0) {
                return i;
            }
        }
        MENU_ENTRY_MAX
    }

    /// `menu_define`: record a menu entry at the current ip.
    fn menu_define(&mut self, menu_no: u32, empty: bool) -> R<()> {
        if !self.menu.initialized {
            for i in 0..MENU_ENTRY_MAX {
                let _ = self.mem.put32((MENU_ADDR_OFF + i * 4) as i64, 0);
            }
            self.menu.no_to_index.fill(u32::MAX);
            self.menu.index = 0;
            self.menu.initialized = true;
        }
        if empty {
            return Ok(());
        }
        if self.menu.index >= MENU_ENTRY_MAX {
            return err("Too many menu entries");
        }
        let ip_addr = (self.ip.code + self.ip.ptr) as u32;
        self.mem
            .put32((MENU_NUM_OFF + self.menu.index * 4) as i64, menu_no)
            .ok_or_else(oob_err)?;
        self.menu.index += 1;

        let i = self.count_menu_entries();
        if i >= MENU_ENTRY_MAX {
            return err("Too many menu entries");
        }
        self.mem
            .put32((MENU_ADDR_OFF + i * 4) as i64, ip_addr)
            .ok_or_else(oob_err)?;
        if menu_no as usize >= MENU_ENTRY_MAX {
            return err(format!("Invalid menu number: {}", menu_no));
        }
        self.menu.no_to_index[menu_no as usize] = i as u32;
        Ok(())
    }

    /// `menu_get_no`: map a menu index to the defmenu number (200 if none).
    fn menu_get_no(&mut self, index: u32) {
        let found = (0..MENU_ENTRY_MAX).find(|&no| self.menu.no_to_index[no] == index);
        self.set_sv16(sys16::MENU_NO, found.unwrap_or(200) as u16);
    }

    /// `menu_exec` (`src/menu.c`): the 0x15 statement. Requires procedures
    /// 32-39, runs the procedure-38 init once, then loops over input until
    /// FLAG_MENU_RETURN or FLAG_RETURN is set.
    ///
    /// Divergence: C spins here with `vm_delay(16)` until input arrives; the
    /// port parks on an empty input queue instead (the host resumes with
    /// `tick`). `input_wait_until_up` after each dispatch is a no-op.
    /// Procedure 39 is required but never called; C calls it every iteration
    /// (`menu.c:96`) — see docs/mes-format.md section 7.
    fn menu_exec(&mut self) -> R<()> {
        for i in 32u32..40 {
            if self.procedures[i as usize].is_none() {
                return err(format!("Procedure {} is undefined in menuexec", i));
            }
        }
        self.set_sv16(sys16::NR_MENU_ENTRIES, self.count_menu_entries() as u16);
        // C: texthook_commit / set_buffered around the init call — the port has
        // no buffered text, so nothing to do.
        if !self.menu.in_loop {
            self.menu.exec_ip = Pointer { code: self.ip.code, ptr: self.stmt_start };
            self.menu.in_loop = true;
            self.menu_call_procedure(38)?;
        }
        self.menu_exec_body()
    }

    /// The `menu_exec` input loop: one queued press consumed per iteration.
    /// Ends (Ok) when FLAG_MENU_RETURN or FLAG_RETURN is set; clears the
    /// in-loop guard there, since the trampoline can complete the loop without
    /// re-entering `menu_exec`.
    fn menu_exec_body(&mut self) -> R<()> {
        loop {
            if self.flag_on(flag::MENU_RETURN) || self.flag_on(flag::RETURN) {
                self.menu.in_loop = false;
                return Ok(());
            }
            let Some(evt) = self.input.take_any() else {
                self.park(ParkReason::Menu);
                return park_err(ParkReason::Menu);
            };
            // C dispatches ACTIVATE before CANCEL before the directions; the
            // port consumes presses in arrival order instead.
            let proc_no = match evt {
                crate::input::ACTIVATE => 32,
                crate::input::CANCEL => 33,
                crate::input::UP => 34,
                crate::input::DOWN => 35,
                crate::input::LEFT => 36,
                crate::input::RIGHT => 37,
                // C ignores other event types here (they fall through to the
                // vm_delay branch).
                _ => continue,
            };
            self.menu_call_procedure(proc_no)?;
            // C: input_wait_until_up — a no-op in the edge-triggered port.
        }
    }

    /// Call a menu procedure. Like [`Vm::call_procedure`] (and C's
    /// `vm_call_procedure` in `src/vm.c`): save the ip, run the procedure,
    /// restore the ip — so the caller resumes after the `menu_exec` statement.
    /// The frame also records that the menu loop continues when the procedure's
    /// stream ends, for the park/resume trampoline.
    fn menu_call_procedure(&mut self, no: u32) -> R<()> {
        if no as usize >= VM_MAX_PROCEDURES {
            return err(format!("Invalid procedure number: {}", no));
        }
        let Some(p) = self.procedures[no as usize] else {
            return err(format!("Procedure {} is not defined", no));
        };
        let saved = self.ip;
        let after = Pointer { code: self.menu.exec_ip.code, ptr: self.menu.exec_ip.ptr + 1 };
        self.call_stack.push(CallFrame::MenuLoop(after));
        self.ip = p;
        let r = self.exec();
        if r.is_ok() {
            self.call_stack.pop();
        }
        r?;
        self.ip = saved;
        Ok(())
    }

    // ---- SYS (vm.c: _vm_stmt_sys) ----

    fn call_sys(&mut self, no: u32, params: &ParamList) -> R<()> {
        let args = Self::format_params(params);
        let desc = match YunoSys::from_number(no) {
            Some(s) => format!("SYS {} ({})", no, s.c_name()),
            None => format!("SYS {}", no),
        };
        if no >= GAME_MAX_SYS {
            self.trace(format!("{} {} -> INVALID", desc, args));
            return err(format!("Invalid System call number: {}", no));
        }
        let Some(sys) = YunoSys::from_number(no) else {
            self.trace(format!("{} {} -> UNKNOWN SLOT", desc, args));
            return err(format!("System.function[{}] not implemented", no));
        };
        match self.run_sys(sys, params) {
            Ok(outcome) => {
                self.trace(format!("{} {} -> {}", desc, args, outcome));
                Ok(())
            }
            // A park is control flow, not a failure: not traced as an error.
            Err(e) if e.parked => Err(e),
            Err(e) => {
                self.trace(format!("{} {} -> ERROR: {}", desc, args, e.message));
                Err(e)
            }
        }
    }

    /// Record a park: the VM will stop until the host pushes input and calls
    /// `tick`. Wait-key parks resume at the start of the blocking statement;
    /// menu parks resume at the start of the 0x15 statement, so the menu loop
    /// re-enters without re-running the procedure-38 init.
    fn park(&mut self, reason: ParkReason) {
        let ip = match reason {
            ParkReason::WaitKey => Pointer { code: self.ip.code, ptr: self.stmt_start },
            ParkReason::Menu => self.menu.exec_ip,
        };
        self.park = Some(Park { reason, ip });
    }

    /// Dispatch one SYS call. The returned string is the trace outcome.
    fn run_sys(&mut self, sys: YunoSys, p: &ParamList) -> R<&'static str> {
        match sys {
            YunoSys::SetFontSize => Ok("STUB: font metrics not ported"),
            YunoSys::DisplayNumber => Ok("STUB: number drawing not ported"),
            YunoSys::Cursor => match self.expr_param(p, 0)? {
                0..=6 => Ok("STUB: cursor not wired to host input"),
                f => err(format!("System.Cursor.function[{}] not implemented", f)),
            },
            YunoSys::Anim => match self.expr_param(p, 0)? {
                4 => Ok("STUB: anim function 4 (C only warns)"),
                0..=3 | 5 | 6 | 20 => Ok("STUB: animation not ported"),
                f => err(format!("System.Anim.function[{}] not implemented", f)),
            },
            YunoSys::Savedata => match self.expr_param(p, 0)? {
                4 => self.savedata_read_var4(p),
                f => err(format!("System.savedata.function[{}] not implemented", f)),
            },
            YunoSys::Audio => match self.expr_param(p, 0)? {
                0 | 2 | 3 | 4 | 5 | 7 | 9 | 10 | 12 | 18 => Ok("STUB: audio not ported"),
                f => err(format!("System.Audio.function[{}] not implemented", f)),
            },
            YunoSys::File => match self.expr_param(p, 0)? {
                0 => {
                    let name = self.str_param(p, 1)?;
                    let off = self.expr_param(p, 2)? as usize;
                    self.load_data_file(&name, off);
                    Ok("OK")
                }
                f => err(format!("System.File.function[{}] not implemented", f)),
            },
            YunoSys::LoadImage => self.load_image(p),
            YunoSys::Palette => match self.expr_param(p, 0)? {
                0 => {
                    self.palette_set(p)?;
                    Ok("OK")
                }
                1 | 2 | 3 | 4 => Ok("STUB: palette fades not ported"),
                f => err(format!("System.Palette.function[{}] not implemented", f)),
            },
            YunoSys::Graphics => match self.expr_param(p, 0)? {
                0..=6 | 20 => Ok("STUB: image operation not ported"),
                f => err(format!("System.Image.function[{}] not implemented", f)),
            },
            YunoSys::Wait => {
                // C (sys.c:382): no argument, or 0, blocks until CTRL (text
                // skip) or ACTIVATE (confirm). A non-zero value is a timed wait.
                let timed = if p.params.is_empty() { 0 } else { self.expr_param(p, 0)? };
                if timed == 0 {
                    // C checks CTRL first, then ACTIVATE, each frame. The
                    // edge-triggered queue hands each press out exactly once.
                    if self.input.take_where(|t| t == crate::input::CTRL).is_some() {
                        return Ok("OK (skip)");
                    }
                    if self.input.take(crate::input::ACTIVATE) {
                        return Ok("OK");
                    }
                    self.park(ParkReason::WaitKey);
                    park_err(ParkReason::WaitKey)
                } else {
                    self.clock_ms = self.clock_ms.wrapping_add((timed / 4) * 15);
                    Ok("OK (virtual clock)")
                }
            }
            YunoSys::SetTextColorsIndexed => Ok("STUB: text colors not ported"),
            YunoSys::Farcall => {
                let addr = self.expr_param(p, 0)?;
                self.farcall(addr)?;
                Ok("OK")
            }
            YunoSys::GetCursorSegment => err("System.get_cursor_segment is not ported yet"),
            YunoSys::MenuGetNo => {
                let index = self.expr_param(p, 0)?;
                self.menu_get_no(index);
                Ok("OK")
            }
            YunoSys::CheckInput => {
                // C (sys.c:501): var32[18] = (value == input_down(type)).
                // Edge-triggered: a press reads as "down" only in the poll that
                // consumes it.
                let no = self.expr_param(p, 0)?;
                let value = self.expr_param(p, 1)? != 0;
                if no as usize >= crate::input::NR {
                    self.warn(format!("Invalid input number: {}", no));
                    self.mem.set_var32(18, 0).ok_or_else(oob_err)?;
                    return Ok("OK (invalid input number)");
                }
                let is_down = self.input.take(no);
                self.mem.set_var32(18, (value == is_down) as u32).ok_or_else(oob_err)?;
                Ok("OK")
            }
            YunoSys::Strlen => {
                let ptr = self.expr_param(p, 0)? as usize;
                if ptr >= MEMORY_SIZE {
                    return err(format!("Invalid pointer: {}", ptr));
                }
                let bytes = &self.mem.as_bytes()[ptr..];
                let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                self.mem.set_var32(18, len as u32).ok_or_else(oob_err)?;
                Ok("OK")
            }
            YunoSys::Sys22 => Ok("STUB: C only warns (not implemented)"),
            YunoSys::SetScreenSurface => Ok("STUB: surfaces not ported"),
        }
    }

    /// `yuno_savedata` function 4: read the flag area from a save file.
    /// A missing file warns and continues, as `savedata_read` does.
    fn savedata_read_var4(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let Some(data) = self.files.save(&name) else {
            self.warn(format!("Failed to open save file \"{}\"", name));
            return Ok("OK (save missing, warned)");
        };
        if data.len() < VAR4_OFF + VAR4_SIZE {
            self.warn(format!("Save file \"{}\" is shorter than the flag area", name));
            return Ok("OK (save truncated, warned)");
        }
        let src = data[VAR4_OFF..VAR4_OFF + VAR4_SIZE].to_vec();
        self.mem
            .slice_mut(VAR4_OFF as i64, VAR4_SIZE)
            .map(|d| d.copy_from_slice(&src))
            .ok_or_else(oob_err)?;
        Ok("OK")
    }

    /// `_sys_load_image` / `yuno_load_image`: copy the CG into file_data, decode
    /// it, draw it (opaque, unverified transparency), and load its palette.
    fn load_image(&mut self, p: &ParamList) -> R<&'static str> {
        let name = self.str_param(p, 0)?;
        let Some(data) = self.files.cg(&name) else {
            self.warn(format!("Failed to load CG \"{}\"", name));
            return Ok("OK (CG missing, warned)");
        };
        let off = self.mem.sys32(sys32::CG_OFFSET as i64).unwrap_or(0) as usize;
        if off + data.len() > FILE_DATA_SIZE {
            return err("CG data would exceed buffer size");
        }
        self.load_file(&data, off)?;

        let cg = match gp8::decode(&data) {
            Ok(c) => c,
            Err(e) => {
                self.warn(format!("Failed to decode CG \"{}\": {}", name, e));
                return Ok("OK (CG decode failed, warned)");
            }
        };
        if !self.flag_on(flag::PALETTE_ONLY) {
            self.set_sv16(sys16::CG_X, cg.x / 8);
            self.set_sv16(sys16::CG_Y, cg.y);
            self.set_sv16(sys16::CG_W, cg.width / 8);
            self.set_sv16(sys16::CG_H, cg.height);
            self.graphics.blit_indexed(cg.x, cg.y, cg.width, cg.height, &cg.pixels, &cg.palette);
        }
        if self.flag_on(flag::LOAD_PALETTE) {
            for (i, c) in cg.palette.iter().enumerate() {
                self.mem
                    .slice_mut((PALETTE_OFF + i * 4) as i64, 4)
                    .map(|d| d.copy_from_slice(c))
                    .ok_or_else(oob_err)?;
                self.graphics.set_palette(i as u16, *c);
            }
        }
        Ok("OK (CG drawn)")
    }

    /// `classics_palette` function 0: set the 256-colour palette from memory,
    /// or from a 12-bit RGB value when a colour parameter is given.
    fn palette_set(&mut self, p: &ParamList) -> R<()> {
        if p.params.len() > 1 {
            let c = self.expr_param(p, 1)?;
            let r = (((c >> 4) & 0xf) * 17) as u8;
            let g = (((c >> 8) & 0xf) * 17) as u8;
            let b = ((c & 0xf) * 17) as u8;
            // C writes only 64 of 256 entries here. Filling all 256 is a divergence.
            for i in 0..256 {
                self.graphics.set_palette(i as u16, [b, g, r, 0]);
            }
            return Ok(());
        }
        for i in 0..256usize {
            let s = self
                .mem
                .slice((PALETTE_OFF + i * 4) as i64, 4)
                .ok_or_else(oob_err)?;
            let bytes = [s[0], s[1], s[2], s[3]];
            self.graphics.set_palette(i as u16, bytes);
        }
        Ok(())
    }

    /// `sys_farcall`: run code at an absolute memory address, then restore the ip.
    fn farcall(&mut self, addr: u32) -> R<()> {
        if addr as usize >= MEMORY_SIZE {
            return err("Tried to farcall to invalid address");
        }
        let saved = self.ip;
        self.ip = Pointer { code: addr as usize, ptr: 0 };
        self.call_stack.push(CallFrame::Proc(saved));
        let r = self.exec();
        if r.is_ok() {
            self.call_stack.pop();
        }
        r?;
        self.ip = saved;
        Ok(())
    }

    // ---- UTIL (vm.c: vm_stmt_util) ----

    fn call_util(&mut self, no: u32, params: &ParamList) -> R<()> {
        let args = Self::format_params(params);
        let desc = match YunoUtil::from_number(no) {
            Some(u) => format!("UTIL {} ({})", no, u.c_name()),
            None => format!("UTIL {}", no),
        };
        if no >= GAME_MAX_UTIL {
            self.trace(format!("{} {} -> INVALID", desc, args));
            return err(format!("Invalid Util number: {}", no));
        }
        let Some(util) = YunoUtil::from_number(no) else {
            self.trace(format!("{} {} -> UNKNOWN SLOT", desc, args));
            return err(format!("Util.function[{}] not implemented", no));
        };
        match self.run_util(util, params) {
            Ok(outcome) => {
                self.trace(format!("{} {} -> {}", desc, args, outcome));
                Ok(())
            }
            Err(e) => {
                self.trace(format!("{} {} -> ERROR: {}", desc, args, e.message));
                Err(e)
            }
        }
    }

    fn run_util(&mut self, util: YunoUtil, p: &ParamList) -> R<&'static str> {
        match util {
            YunoUtil::Noop => Ok("OK"),
            YunoUtil::GetTicks => {
                self.mem.set_var32(16, self.clock_ms).ok_or_else(oob_err)?;
                Ok("OK")
            }
            YunoUtil::Delay => {
                let ticks = self.expr_param(p, 1)?;
                self.clock_ms = self.clock_ms.wrapping_add(ticks.wrapping_mul(15));
                Ok("OK (virtual clock)")
            }
            YunoUtil::WaitUntil | YunoUtil::WaitUntil2 => {
                if util == YunoUtil::WaitUntil
                    && (self.procedures[110].is_none() || self.procedures[111].is_none())
                {
                    return err("procedures 110-111 not defined in Util.wait_until");
                }
                let stop = self.expr_param(p, 1)?;
                self.clock_ms = self.clock_ms.max(stop);
                Ok("OK (virtual clock)")
            }
            YunoUtil::SavedataStashName => {
                let name = self
                    .mem
                    .slice(0, MES_NAME_SIZE)
                    .map(|s| s.to_vec())
                    .ok_or_else(oob_err)?;
                self.stashed_mes_name = Some(name);
                Ok("OK")
            }
            YunoUtil::BgmIsPlaying | YunoUtil::SeIsPlaying | YunoUtil::AnimRunning
            | YunoUtil::AnimSaveRunning => {
                self.mem.set_var16(18, 0).ok_or_else(oob_err)?;
                Ok("OK (nothing playing)")
            }
            YunoUtil::BgmIsFading => {
                self.mem.set_var32(13, 0).ok_or_else(oob_err)?;
                Ok("OK (nothing fading)")
            }
            YunoUtil::GetTextColors => Ok("STUB: text colors not tracked"),
            // C `util_warn_unimplemented` (src/sys.c) warns and returns; the
            // run must continue, not fail.
            YunoUtil::WarnUnimplemented => Ok("STUB: C only warns (not implemented)"),
            YunoUtil::BlinkFade
            | YunoUtil::ScaleH
            | YunoUtil::InvertColors
            | YunoUtil::Fade
            | YunoUtil::Pixelate
            | YunoUtil::CopyProgressive
            | YunoUtil::FadeProgressive
            | YunoUtil::Copy => Ok("STUB: image effect not ported"),
            YunoUtil::BgmPlay => Ok("STUB: audio not ported"),
            YunoUtil::Yume
            | YunoUtil::GetTime
            | YunoUtil::CheckCursor
            | YunoUtil::SaveAnimation
            | YunoUtil::RestoreAnimation => {
                err(format!("Util {} is not ported yet", util.c_name()))
            }
        }
    }
}

/// Binary operators for opcodes 0xE0-0xF0 (`VM_EXPR_OPERATOR` in `src/vm.c`).
/// Logical AND/OR yield 0 or 1, as C `&&` and `||` do.
fn binop(op: u8, a: u32, b: u32) -> R<u32> {
    Ok(match op {
        0xe0 => a.wrapping_add(b),
        0xe1 => a.wrapping_sub(b),
        0xe2 => a.wrapping_mul(b),
        0xe3 => {
            if b == 0 {
                return err("Division by zero");
            }
            a / b
        }
        0xe4 => {
            if b == 0 {
                return err("Modulo by zero");
            }
            a % b
        }
        0xe6 => (a != 0 && b != 0) as u32,
        0xe7 => (a != 0 || b != 0) as u32,
        0xe8 => a & b,
        0xe9 => a | b,
        0xea => a ^ b,
        0xeb => (a < b) as u32,
        0xec => (a > b) as u32,
        0xed => (a <= b) as u32,
        0xee => (a >= b) as u32,
        0xef => (a == b) as u32,
        0xf0 => (a != b) as u32,
        _ => return err(format!("Invalid binary operator 0x{:02x}", op)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{SYSVAR16_OFF as SV16, VAR16_OFF as V16};
    use std::collections::HashMap;

    /// In-memory `GameFiles`. Names are matched exactly.
    #[derive(Default)]
    struct MemFiles {
        mes: HashMap<String, Vec<u8>>,
        saves: HashMap<String, Vec<u8>>,
    }

    impl GameFiles for MemFiles {
        fn mes(&mut self, name: &str) -> Option<Vec<u8>> {
            self.mes.get(name).cloned()
        }
        fn data(&mut self, _name: &str) -> Option<Vec<u8>> {
            None
        }
        fn cg(&mut self, _name: &str) -> Option<Vec<u8>> {
            None
        }
        fn save(&mut self, name: &str) -> Option<Vec<u8>> {
            self.saves.get(name).cloned()
        }
    }

    fn vm_with(scripts: &[(&str, Vec<u8>)]) -> Vm {
        let mut files = MemFiles::default();
        for (name, bytes) in scripts {
            files.mes.insert(name.to_string(), bytes.clone());
        }
        Vm::new(Box::new(files))
    }

    fn run(code: Vec<u8>) -> Result<Vm, (Vm, VmError)> {
        let mut vm = vm_with(&[("T.MES", code)]);
        match vm.run_mes("T.MES") {
            Ok(()) => Ok(vm),
            Err(e) => Err((vm, e)),
        }
    }

    fn var16(vm: &Vm, i: i64) -> u16 {
        vm.mem.var16(i).unwrap()
    }

    // SET_VAR16 var16[3] = 0x1234; END
    // 04 03 | F1 34 12 FF | 00 (terminator) | 00 (END)
    #[test]
    fn set_var16_with_imm16() {
        let vm = run(vec![0x04, 0x03, 0xf1, 0x34, 0x12, 0xff, 0x00, 0x00]).unwrap();
        assert_eq!(var16(&vm, 3), 0x1234);
    }

    // Expression 5 + 3 stored as var16[0]: pushes 0x05, 0x03, then 0xE0 (plus), 0xFF.
    #[test]
    fn expression_plus_on_immediates() {
        let vm = run(vec![0x04, 0x00, 0x05, 0x03, 0xe0, 0xff, 0x00, 0x00]).unwrap();
        assert_eq!(var16(&vm, 0), 8);
    }

    // Rule: JZ jumps unless the value is exactly 1.
    // 0B 00 FF <target dword 14> | 04 05 F1 01 00 FF 00 | 00 (END at 14)
    #[test]
    fn jz_jumps_when_value_is_not_one() {
        let mut code = vec![0x0b, 0x00, 0xff, 14, 0, 0, 0];
        code.extend([0x04, 0x05, 0xf1, 0x01, 0x00, 0xff, 0x00]);
        code.push(0x00);
        let vm = run(code).unwrap();
        assert_eq!(var16(&vm, 5), 0);
    }

    #[test]
    fn jz_falls_through_when_value_is_one() {
        // condition: push immediate 1
        let mut code = vec![0x0b, 0x01, 0xff, 14, 0, 0, 0];
        code.extend([0x04, 0x05, 0xf1, 0x01, 0x00, 0xff, 0x00]);
        code.push(0x00);
        let vm = run(code).unwrap();
        assert_eq!(var16(&vm, 5), 1);
    }

    // DEF_PROC 0 (body follows, skip address = 15); body sets var16[6] = 7 then END.
    // CALL_PROC 0 at 15.
    #[test]
    fn def_proc_and_call_proc() {
        let mut code = vec![0x14, 0x00, 0xff, 15, 0, 0, 0];
        code.extend([0x04, 0x06, 0xf1, 0x07, 0x00, 0xff, 0x00]); // body 7..14
        code.push(0x00); // END of procedure at 14
        code.extend([0x11, 0x02, 0x00, 0xff, 0x00]); // CALL_PROC, expr 0, end params
        code.push(0x00);
        let vm = run(code).unwrap();
        assert_eq!(var16(&vm, 6), 7);
    }

    #[test]
    fn unprefixed_zenkaku_text_advances_cursor() {
        // Two zenkaku characters (0x82 0xA0 each), then a zero terminator, then END.
        // char_space 16 / mult 8 = 2 cells per zenkaku char.
        let vm = run(vec![0x82, 0xa0, 0x82, 0xa0, 0x00, 0x00]).unwrap();
        assert_eq!(vm.mem.sys16(sys16::TEXT_CURSOR_X as i64), Some(4));
    }

    #[test]
    fn sys_wait_parks_until_input() {
        // SYS 11 with no parameters: 0D | expr 0x0B FF | params 00 | END 00
        let mut vm = vm_with(&[("T.MES", vec![0x0d, 0x0b, 0xff, 0x00, 0x00])]);
        let e = vm.run_mes("T.MES").unwrap_err();
        assert!(e.parked, "SYS 11 with no args must park, got: {}", e.message);
        assert!(vm.is_parked());
        assert_eq!(vm.park_reason(), Some(ParkReason::WaitKey));
        // A park is control flow: not traced as an error.
        assert!(vm.take_trace().is_empty());
    }

    #[test]
    fn sys_wait_resume_consumes_one_activate() {
        // SYS 11 (parks), then SET_VAR16 0 = 5 after it.
        let mut code = vec![0x0d, 0x0b, 0xff, 0x00];
        code.extend([0x04, 0x00, 0xf1, 0x05, 0x00, 0xff, 0x00]);
        let mut vm = vm_with(&[("T.MES", code)]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        assert_eq!(var16(&vm, 0), 0, "must not run past the wait yet");

        vm.push_input(crate::input::ACTIVATE);
        vm.tick().unwrap();
        assert_eq!(var16(&vm, 0), 5, "the statement after the wait must run");
        assert!(!vm.is_parked());
    }

    #[test]
    fn sys_wait_ctrl_takes_priority_like_c() {
        // C checks CTRL before ACTIVATE. Queue both; the wait must consume CTRL
        // and continue, leaving the ACTIVATE press queued for a later point.
        let mut code = vec![0x0d, 0x0b, 0xff, 0x00];
        code.extend([0x04, 0x00, 0xf1, 0x05, 0x00, 0xff, 0x00]);
        let mut vm = vm_with(&[("T.MES", code)]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        vm.push_input(crate::input::CTRL);
        vm.push_input(crate::input::ACTIVATE);
        vm.tick().unwrap();
        assert_eq!(var16(&vm, 0), 5);
        assert!(!vm.is_parked());
    }

    // UTIL slots 27/100/101/213 are `util_warn_unimplemented` in C (src/sys.c):
    // they warn and the run continues. Before this was mapped, the port treated
    // them as unknown slots and stopped with a fatal error.
    // 12 | param expr 100 | end params | END
    #[test]
    fn util_warn_only_slot_warns_and_continues() {
        let mut vm = run(vec![0x12, 0x02, 0xf1, 0x64, 0x00, 0xff, 0x00, 0x00]).unwrap();
        let trace = vm.take_trace();
        assert!(
            trace.iter().any(|l| l.contains("UTIL 100") && l.contains("STUB")),
            "UTIL 100 must warn and continue, trace: {:?}",
            trace
        );
        assert!(!vm.is_parked());
    }

    #[test]
    fn check_input_reads_queued_presses() {
        // SYS 18 (CheckInput) with expr params (input=DOWN=3, value=0).
        // C (sys.c:501): var32[18] = (value == is_down). Edge-triggered: a
        // press reads as "down" only in the poll that consumes it.
        let sys18 = [0x0d, 0x12, 0xff, 0x02, 0x03, 0xff, 0x02, 0x00, 0xff, 0x00];
        let mut code = sys18.to_vec();
        code.push(0x00); // END

        // No press queued: is_down = false, value = false -> var32[18] = 1.
        let vm = run(code.clone()).unwrap();
        assert_eq!(vm.mem.var32(18), Some(1));

        // DOWN queued: the poll consumes it -> is_down = true -> var32[18] = 0.
        let mut vm = vm_with(&[("T.MES", code)]);
        vm.push_input(crate::input::DOWN);
        vm.run_mes("T.MES").unwrap();
        assert_eq!(vm.mem.var32(18), Some(0));
    }

    // ---- menu (src/menu.c) ----

    /// Assemble a script that defines menu procedures 32-39 with DEF_PROC and
    /// then runs 0x15 (MenuExec). `body32` is the ACTIVATE handler's body;
    /// procedure 38 (the init C calls before the loop) clears FLAG_MENU_RETURN
    /// so the loop waits instead of exiting at once; the rest are empty.
    /// After the menu: SET_VAR16 0 = 7, END.
    fn menu_script(body32: &[u8]) -> Vec<u8> {
        let mut code = Vec::new();
        let mut headers = Vec::new();
        for p in 32u8..40 {
            headers.push(code.len());
            code.push(0x14); // DEF_PROC
            code.push(p); // proc number, as a literal expression byte
            code.push(0xFF); // expression terminator
            code.extend([0u8; 4]); // skip address, patched below
            if p == 32 {
                code.extend_from_slice(body32);
            } else if p == 38 {
                code.extend_from_slice(BODY38_CLEARS_MENU_RETURN);
            } else {
                code.push(0x00); // END
            }
        }
        for (i, &h) in headers.iter().enumerate() {
            let target: u32 = if i + 1 < headers.len() {
                headers[i + 1] as u32
            } else {
                code.len() as u32 // where the 0x15 goes
            };
            code[h + 3..h + 7].copy_from_slice(&target.to_le_bytes());
        }
        code.push(0x15); // MenuExec
        code.extend([0x04, 0x00, 0xF1, 0x07, 0x00, 0xFF, 0x00]); // SET_VAR16 0 = 7
        code.push(0x00); // END
        code
    }

    /// body32: sysvar16[FLAGS] |= FLAG_MENU_RETURN, then END.
    /// PTR16_SET16 (07) index 2 -> sysvar16[2]; value = sysvar16[2] | 8.
    const BODY32_SETS_MENU_RETURN: &[u8] =
        &[0x07, 0x02, 0xFF, 0x00, 0x02, 0xA0, 0x00, 0x08, 0xE9, 0xFF, 0x00, 0x00];

    /// body38 (menu init): sysvar16[FLAGS] &= ~FLAG_MENU_RETURN, then END.
    /// The engine boots sysvar16[FLAGS] = 0x260d with MENU_RETURN set
    /// (`yuno_mem_init` in `yuno.c`); C's `menu_exec` loop breaks on that bit,
    /// so the real game's init procedure clears it before the loop waits.
    /// PTR16_SET16 (07) index 2 -> sysvar16[2]; value = sysvar16[2] & 0xfff7.
    const BODY38_CLEARS_MENU_RETURN: &[u8] =
        &[0x07, 0x02, 0xFF, 0x00, 0x02, 0xA0, 0x00, 0xF1, 0xF7, 0xFF, 0xE8, 0xFF, 0x00, 0x00];

    #[test]
    fn menu_exec_requires_procedures_32_to_39() {
        // A bare 0x15 with no procedures defined errors, as in C.
        let (_, e) = run(vec![0x15, 0x00]).unwrap_err();
        assert_eq!(e.message, "Procedure 32 is undefined in menuexec");
    }

    #[test]
    fn menu_exec_parks_until_input() {
        let mut vm = vm_with(&[("T.MES", menu_script(BODY32_SETS_MENU_RETURN))]);
        let e = vm.run_mes("T.MES").unwrap_err();
        assert!(e.parked, "got: {}", e.message);
        assert_eq!(vm.park_reason(), Some(ParkReason::Menu));
        assert!(vm.is_parked());
    }

    #[test]
    fn menu_activate_exits_on_menu_return() {
        let mut vm = vm_with(&[("T.MES", menu_script(BODY32_SETS_MENU_RETURN))]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        vm.push_input(crate::input::ACTIVATE);
        vm.tick().unwrap();
        assert!(!vm.is_parked());
        // The statement after the 0x15 ran: procedure 32 set FLAG_MENU_RETURN,
        // the menu loop broke, and the script continued.
        assert_eq!(var16(&vm, 0), 7);
    }

    #[test]
    fn menu_empty_handlers_keep_waiting() {
        // With every handler empty, no flag is ever set: the menu waits, as in
        // C. Each tick consumes one press and parks again.
        let mut vm = vm_with(&[("T.MES", menu_script(&[]))]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        for _ in 0..3 {
            vm.push_input(crate::input::UP);
            vm.tick().unwrap();
            assert!(vm.is_parked());
        }
        // A CANCEL press is consumed the same way.
        vm.push_input(crate::input::CANCEL);
        vm.tick().unwrap();
        assert!(vm.is_parked());
    }

    #[test]
    fn sys_wait_in_procedure_resumes_caller() {
        // Top level: CALL_PROC 0; SET_VAR16 1 = 7; END.
        // Procedure 0: SYS 11 (parks); END.
        let mut code = vec![0x14, 0x00, 0xFF, 12, 0, 0, 0]; // DEF_PROC 0 -> 12
        code.extend([0x0d, 0x0b, 0xff, 0x00, 0x00]); // proc 0 body: 7..11
        code.extend([0x11, 0x02, 0x00, 0xff, 0x00]); // CALL_PROC 0: 12..16
        code.extend([0x04, 0x01, 0xf1, 0x07, 0x00, 0xff, 0x00]); // SET_VAR16 1 = 7
        code.push(0x00); // END
        let mut vm = vm_with(&[("T.MES", code)]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        vm.push_input(crate::input::ACTIVATE);
        vm.tick().unwrap();
        assert!(!vm.is_parked());
        // The procedure finished and the caller continued after the call.
        assert_eq!(var16(&vm, 1), 7);
    }

    #[test]
    fn unknown_sys_number_stops_run() {
        // SYS 6 is a NULL slot.
        let (_, e) = run(vec![0x0d, 0x06, 0xff, 0x00, 0x00]).unwrap_err();
        assert_eq!(e.message, "System.function[6] not implemented");
    }

    #[test]
    fn division_by_zero_is_error() {
        let (_, e) = run(vec![0x04, 0x00, 0x01, 0x00, 0xe3, 0xff, 0x00, 0x00]).unwrap_err();
        assert_eq!(e.message, "Division by zero");
    }

    // PTR32_GET16 (0xF6) with var byte 0 reads var32[-1] as a 32-bit pointer,
    // i.e. the u32 at VAR32_OFF - 4 (the tail of sysvar16). Here that slot
    // points at file_data (0x2000), so the first word read is the script's
    // own first two bytes: 04 00 -> 0x0004.
    #[test]
    fn var_minus_one_wraps_to_previous_slot() {
        let code = vec![0x04, 0x00, 0x00, 0xf6, 0x00, 0xff, 0x00, 0x00];
        let mut vm = vm_with(&[("T.MES", code)]);
        vm.mem.put32((VAR32_OFF - 4) as i64, FILE_DATA_OFF as u32).unwrap();
        vm.run_mes("T.MES").unwrap();
        assert_eq!(var16(&vm, 0), 0x0004);
    }

    #[test]
    fn var_minus_one_pointing_outside_memory_is_out_of_bounds() {
        // The same read with the tail slot holding an address past the end.
        let code = vec![0x04, 0x00, 0x00, 0xf6, 0x00, 0xff, 0x00, 0x00];
        let mut vm = vm_with(&[("T.MES", code)]);
        vm.mem.put32((VAR32_OFF - 4) as i64, 0xffff_0000).unwrap();
        let e = vm.run_mes("T.MES").unwrap_err();
        assert_eq!(e.message, "Out of bounds memory access");
    }

    #[test]
    fn expression_must_leave_empty_stack() {
        // push 1, push 2, then 0xFF: two values left after pop -> error
        let (_, e) = run(vec![0x04, 0x00, 0x01, 0x02, 0xff, 0x00, 0x00]).unwrap_err();
        assert_eq!(e.message, "Stack pointer is non-zero at end of expression");
    }

    #[test]
    fn unconditional_jump_loop_hits_step_limit() {
        let mut vm = vm_with(&[("T.MES", vec![0x0c, 0, 0, 0, 0])]);
        vm.step_limit = 1000;
        let e = vm.run_mes("T.MES").unwrap_err();
        assert!(e.message.starts_with("Step limit"), "got: {}", e.message);
    }

    // START.MES: MESJMP "B.MES". B sets var16[1] = 9 and ends.
    #[test]
    fn mesjmp_replaces_script_and_runs_from_top() {
        let start = vec![0x0e, 0x01, b'B', b'.', b'M', b'E', b'S', 0x00, 0x00, 0x00];
        let b = vec![0x04, 0x01, 0xf1, 0x09, 0x00, 0xff, 0x00, 0x00];
        let mut vm = vm_with(&[("START.MES", start), ("B.MES", b)]);
        vm.run_mes("START.MES").unwrap();
        assert_eq!(var16(&vm, 1), 9);
        assert_eq!(vm.mem.mes_name(), "B.MES");
    }

    // START.MES: MESCALL "B.MES" then set var16[0] = 5 after returning.
    #[test]
    fn mescall_returns_and_reloads_caller() {
        let mut start = vec![0x0f, 0x01, b'B', b'.', b'M', b'E', b'S', 0x00, 0x00];
        start.extend([0x04, 0x00, 0xf1, 0x05, 0x00, 0xff, 0x00, 0x00]);
        let b = vec![0x04, 0x01, 0xf1, 0x09, 0x00, 0xff, 0x00, 0x00];
        let mut vm = vm_with(&[("START.MES", start), ("B.MES", b)]);
        vm.run_mes("START.MES").unwrap();
        assert_eq!(var16(&vm, 1), 9);
        assert_eq!(var16(&vm, 0), 5);
        assert_eq!(vm.mem.mes_name(), "START.MES");
    }

    #[test]
    fn farcall_runs_code_in_memory_and_restores_ip() {
        // Code at memory offset 0x20000 that sets var16[2] = 0x55 and ends.
        let mut vm = vm_with(&[("T.MES", vec![0x00])]);
        let code = [0x04, 0x02, 0xf1, 0x55, 0x00, 0xff, 0x00, 0x00];
        vm.mem.slice_mut(0x20000, code.len()).unwrap().copy_from_slice(&code);
        vm.ip = Pointer { code: FILE_DATA_OFF, ptr: 0 };
        vm.farcall(0x20000).unwrap();
        assert_eq!(var16(&vm, 2), 0x55);
        assert_eq!(vm.ip, Pointer { code: FILE_DATA_OFF, ptr: 0 });
    }

    #[test]
    fn palette_set_copies_memory_palette() {
        let mut vm = vm_with(&[]);
        vm.mem.slice_mut(PALETTE_OFF as i64, 4).unwrap().copy_from_slice(&[1, 2, 3, 0]);
        let p = ParamList { params: vec![VmParam::Expr(0)] };
        vm.palette_set(&p).unwrap();
        assert_eq!(vm.graphics.palette[0], [1, 2, 3, 0]);
    }

    #[test]
    fn sysvar_base_is_reachable_through_ptr16_get16_zero() {
        // expr: push 0 (index), PTR16_GET16 (0xA0) with var 0 -> sysvar16[0] = HEAP
        let mut vm = vm_with(&[]);
        assert_eq!(vm.mem.sys16(0), Some(HEAP_OFF_U16));
        let code = [0x04, 0x04, 0x00, 0xa0, 0x00, 0xff, 0x00, 0x00];
        let mut vm = vm_with(&[("T.MES", code.to_vec())]);
        vm.run_mes("T.MES").unwrap();
        assert_eq!(var16(&vm, 4), HEAP_OFF_U16);
    }

    const HEAP_OFF_U16: u16 = crate::memory::HEAP_OFF as u16;

    #[test]
    fn var16_base_constants_match_c_layout() {
        assert_eq!(V16, 0x1084);
        assert_eq!(SV16, 0x10b8);
    }
}
