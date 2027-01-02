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

use crate::anim::{AnimEngine, AnimError, AnimState, AnimType};
use crate::audio::{AudioEvent, AudioState, fade_time, volume_db, Fade, CH_BGM, CH_SE0, CH_VOICE0};
use crate::effects::Effect;
use crate::font::{sjis_char2unicode, FontLibrary};
use crate::gp8;
use crate::graphics::GraphicsState;
use crate::input::InputState;
use crate::memory::{
    flag, sys16, sys32, Memory, FILE_DATA_OFF, FILE_DATA_SIZE, MEM16_SIZE, MEMORY_SIZE,
    MENU_ADDR_OFF, MENU_ENTRY_MAX, MENU_NUM_OFF, MES_NAME_SIZE, PALETTE_OFF, SYSVAR16_OFF,
    SYSVAR32_OFF, VAR4_OFF, VAR4_SIZE, VAR16_OFF, VAR32_OFF,
};
use crate::state;
use crate::tables::{YunoSys, YunoUtil, GAME_MAX_SYS, GAME_MAX_UTIL};
use std::collections::HashMap;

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
/// Default cap on executed statements, so a looping script cannot hang the
/// host. C has no such cap; this is a port-only safety valve. It must be
/// generous because animation waits are busy-waits: the logo cutscene's
/// `anim_running` poll alone burns ~50M statements over a ~2.7 s animation
/// (the animation advances on the real clock, the poll spins as fast as the
/// host runs statements).
pub const DEFAULT_STEP_LIMIT: u64 = 500_000_000;
/// Maximum nested call frames; a runaway script recursion fails cleanly
/// instead of overflowing the native stack (divergence from C).
pub const MAX_CALL_DEPTH: usize = 256;

/// Default real-time clock: `Instant` where available; a frozen zero on
/// wasm32-unknown-unknown (the host injects `performance.now()` instead).
fn default_now_ms() -> Box<dyn Fn() -> u32 + 'static> {
    if cfg!(target_arch = "wasm32") {
        Box::new(|| 0)
    } else {
        let start = std::time::Instant::now();
        Box::new(move || start.elapsed().as_millis() as u32)
    }
}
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
    /// A bounded run (`run_bounded`) reached its real-time budget mid-stream
    /// and yielded to the host. Not a C-engine park: a port innovation for
    /// frame streaming (docs §7). Resumes through the same park path as the
    /// other reasons; the host keeps calling `run_bounded` until a non-budget
    /// park or the end of the script.
    TimeBudget,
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

// Save-state codec indices (`state.rs` stores discriminants, not names).
fn anim_type_idx(t: AnimType) -> u8 {
    match t {
        AnimType::S4 => 0,
        AnimType::A8 => 1,
        AnimType::A => 2,
    }
}

fn anim_type_from_idx(v: u8) -> Result<AnimType, VmError> {
    match v {
        0 => Ok(AnimType::S4),
        1 => Ok(AnimType::A8),
        2 => Ok(AnimType::A),
        _ => err(format!("save state anim type {v} is unknown")),
    }
}

fn anim_state_idx(s: AnimState) -> u8 {
    match s {
        AnimState::Halted => 0,
        AnimState::Running => 1,
        AnimState::HaltNext => 2,
        AnimState::Waiting => 3,
        AnimState::PauseNext => 4,
        AnimState::Paused => 5,
    }
}

fn anim_state_from_idx(v: u8) -> Result<AnimState, VmError> {
    match v {
        0 => Ok(AnimState::Halted),
        1 => Ok(AnimState::Running),
        2 => Ok(AnimState::HaltNext),
        3 => Ok(AnimState::Waiting),
        4 => Ok(AnimState::PauseNext),
        5 => Ok(AnimState::Paused),
        _ => err(format!("save state anim state {v} is unknown")),
    }
}

fn park_reason_idx(r: ParkReason) -> u8 {
    match r {
        ParkReason::WaitKey => 0,
        ParkReason::Menu => 1,
        ParkReason::TimeBudget => 2,
    }
}

fn park_reason_from_idx(v: u8) -> Result<ParkReason, VmError> {
    match v {
        0 => Ok(ParkReason::WaitKey),
        1 => Ok(ParkReason::Menu),
        2 => Ok(ParkReason::TimeBudget),
        _ => err(format!("save state park reason {v} is unknown")),
    }
}

fn err<T>(message: impl Into<String>) -> R<T> {
    Err(VmError { message: message.into(), parked: false })
}

/// Animation engine errors stop the run, as C's `VM_ERROR` does (`src/anim.c`).
fn anim_err(e: AnimError) -> VmError {
    VmError { message: e.message, parked: false }
}

/// The control-flow error that parks the VM. Never traced as `ERROR:`.
fn park_err<T>(reason: ParkReason) -> R<T> {
    Err(VmError {
        message: match reason {
            ParkReason::WaitKey => "PARK: waiting for input (sys_wait)",
            ParkReason::Menu => "PARK: waiting for menu input",
            ParkReason::TimeBudget => "PARK: time budget reached (run_bounded)",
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
    /// Glyph rasterizer state (`gfx.text` font side: `cur_font`, caches).
    pub fonts: FontLibrary,
    /// Animation streams (`streams[]`, `src/anim.c`). C keeps these as
    /// file-scope globals; the VM owns them and pumps them from its statement
    /// loop and wait paths.
    pub anim: AnimEngine,
    /// Audio channel state + event queue (see `audio.rs`).
    pub audio: AudioState,
    /// Fan-pack voice overlay gate (docs/voice-lines.md): stock YU-NO never
    /// asks for voice and the exe's voice bit is initialised clear with no
    /// setter, so playback is host-gated and off by default.
    pub voice_enabled: bool,
    /// `prepared_voice`/`have_prepared_voice` (aishimai.c:518): System.Voice
    /// case 3 stages a clip name that case 4 plays when the dialogue advances.
    prepared_voice: String,
    have_prepared_voice: bool,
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
    /// Save files written during this run: name -> full contents
    /// (`MEM16_SIZE` bytes). Seeded lazily from the shipped file, or
    /// zero-filled like C's `create_save` when the file is missing.
    save_overlay: HashMap<String, Vec<u8>>,
    /// Completed save writes waiting for the host to persist (name, bytes).
    /// The host stores them (IndexedDB) and re-registers them with the engine.
    save_writes: Vec<(String, Vec<u8>)>,
    /// `asset_cg_name` (`src/asset.c`): name of the most recently loaded CG.
    /// Checkpointed by `Util.save_animation`.
    cur_cg_name: Option<String>,
    /// `asset_data_name` (`src/asset.c`): name of the most recently loaded
    /// data file. Checkpointed by `Util.save_animation`.
    cur_data_name: Option<String>,
    /// `saved_cg_name`/`saved_data_name` (`src/yuno.c`): stashed by
    /// `Util.save_animation`, reloaded by `Util.restore_animation`. Restore
    /// VM_ERRORs when either is unset, matching C's "no saved animation".
    saved_cg_name: Option<String>,
    saved_data_name: Option<String>,
    /// `saved_anim_running[10]` (`src/yuno.c`): which of the first 10 anim
    /// streams were running at save time; restore restarts them.
    saved_anim_running: [bool; 10],
    /// `yuno_eng` (`main.c`): the English TLWiki build (AI5ENG.INI). C sets
    /// it once at startup for the `yuno-eng` game name; the host flips it
    /// per run. Switches text drawing to [`Self::draw_text_eng`] and font
    /// selection to the ENG face.
    pub yuno_eng: bool,
    /// `yuno_eng_draw_text`'s statics (C keeps them function-scope): the
    /// exact pixel x after the last drawn character, the cursor-sysvar
    /// column form of it, and the last y. The sysvar stores x as a multiple
    /// of 8 but AI5ENG.EXE continues from the precise position — the
    /// `x_last` hack (C's XXX comment in `yuno.c`).
    eng_x_last: u16,
    eng_x_col_last: u16,
    eng_y_last: u16,
    /// Recent text draws (`y`, `x`, string) for diagnosing leftover-glyph
    /// artifacts: a stuck-state dump otherwise cannot show what was drawn
    /// where just before a stray pixel appeared. Capped at 256 entries.
    text_draw_log: Vec<(u16, u16, String)>,
    /// `Util.check_cursor` timer state (start tick and wait length).
    check_cursor_start: u32,
    check_cursor_wait: u32,
    /// `Util.get_time` stopwatch start (`util_get_time`'s static `start_t`).
    get_time_start: u32,
    /// Cursor position recorded when `Util.check_cursor` starts/restarts its
    /// timer; the wait completes only while the cursor rests at this spot.
    check_cursor_base_x: u16,
    check_cursor_base_y: u16,
    /// Current mouse-cursor position in game coordinates. C reads the hardware
    /// cursor (`cursor_get_pos`); the port has none, so the host feeds it in
    /// via [`Vm::set_cursor_pos`] from browser mouse events.
    cursor_x: u16,
    cursor_y: u16,
    /// `System.Cursor` loaded/visible state. C draws the cursor bitmap from the
    /// engine executable's PE resources (`cursor.c`); the port pre-extracts them
    /// with the `cursor_extract` example and the frontend shows them as CSS
    /// cursors driven by [`Vm::cursor_state`].
    cursor_loaded: bool,
    cursor_visible: bool,
    /// Active cursor image index (`current_cursor` in `cursor.c`). YU-NO sets
    /// it via `System.Cursor.function[4]` (`cursor_load(param * 2, 2, NULL)`).
    cursor_current: u16,
    /// Animation frames of the active cursor (`cursor_nr_frames` in `cursor.c`;
    /// YU-NO always loads two).
    cursor_nr_frames: u32,
    /// Whether the cursor image animates (`cursor_animating` in `cursor.c`);
    /// while true, C alternates frames every `frame_time` ms.
    cursor_animating: bool,
    /// Real-time clock source in ms (`SDL_GetTicks` in C). Injected because
    /// `std::time::Instant` panics on wasm32-unknown-unknown; the wasm host
    /// replaces it with `performance.now()`.
    pub now_ms: Box<dyn Fn() -> u32 + 'static>,
    rng_state: u32,
    clock_ms: u32,
    steps: u64,
    /// Maximum statements to execute before failing with an error.
    pub step_limit: u64,
    /// Real-time deadline (ms, `now_ms` clock) for a bounded run; `None` when
    /// unbounded. Set by [`Vm::run_bounded`]: a statement that reads past the
    /// deadline parks with [`ParkReason::TimeBudget`] instead of running, so
    /// the host can render the framebuffer mid-stream. Port innovation for
    /// frame streaming (docs §7); no budget means a cheap `None` check per
    /// statement, as before.
    budget_deadline: Option<u32>,
    /// Absolute `now_ms` target of a wait (`sys_wait` timed, `util_delay`,
    /// `util_wait_until`, palette fade) that a budget park interrupted.
    /// Consumed by `wait_real` when the syscall re-dispatches, so the wait
    /// resumes at its remaining time instead of restarting.
    pending_wait: Option<u32>,
    /// Palette crossfade state (`palette_crossfade`) interrupted by a budget
    /// park: start palette snapshot, target, fade start time, fade length.
    /// Like `pending_wait`, consumed on statement re-dispatch so the fade
    /// resumes mid-interpolation instead of restarting (docs §7).
    pending_fade: Option<([[u8; 4]; 256], Vec<[u8; 4]>, u32, u32)>,
    /// Image-effect step (`Effect::apply`) interrupted by a budget park: the
    /// effect `kind()` tag and the step index already applied. Like
    /// `pending_wait`/`pending_fade`, consumed on statement re-dispatch so the
    /// effect re-applies that one idempotent step and continues instead of
    /// restarting (docs §7).
    pending_effect: Option<(u8, u32)>,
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
            fonts: FontLibrary::new(),
            anim: AnimEngine::new(),
            audio: AudioState::new(),
            voice_enabled: false,
            prepared_voice: String::new(),
            have_prepared_voice: false,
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
            save_overlay: HashMap::new(),
            save_writes: Vec::new(),
            cur_cg_name: None,
            cur_data_name: None,
            saved_cg_name: None,
            saved_data_name: None,
            saved_anim_running: [false; 10],
            yuno_eng: false,
            eng_x_last: 0,
            eng_x_col_last: 0,
            eng_y_last: 0,
            text_draw_log: Vec::new(),
            check_cursor_start: 0,
            check_cursor_wait: 0,
            get_time_start: 0,
            check_cursor_base_x: 0,
            check_cursor_base_y: 0,
            cursor_x: 0,
            cursor_y: 0,

            cursor_loaded: false,
            // C: the SDL window starts with the system arrow visible; the game
            // hides it via System.Cursor.function[6].
            cursor_visible: true,
            cursor_current: 0,
            cursor_nr_frames: 2, // C: `atomic_uint cursor_nr_frames = 2`
            cursor_animating: false,
            now_ms: default_now_ms(),
            rng_state: 1,
            clock_ms: 0,
            steps: 0,
            step_limit: DEFAULT_STEP_LIMIT,
            budget_deadline: None,
            pending_wait: None,
            pending_fade: None,
            pending_effect: None,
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

    /// The bounded analogue of [`run_mes`]: load `name` and run it under a
    /// real-time budget of `budget_ms` (the first chunk of a streaming run).
    /// Same entry, stop tracing and error semantics as `run_mes`; the run
    /// additionally yields at the budget via [`run_bounded`].
    pub fn run_mes_bounded(&mut self, name: &str, budget_ms: u32) -> R<()> {
        self.ip = Pointer { code: FILE_DATA_OFF, ptr: 0 };
        let result = self.load_mes(name).and_then(|()| self.run_bounded(budget_ms));
        if let Err(e) = &result {
            if !e.parked {
                self.trace(format!("STOPPED in {}: {}", name, e.message));
            }
        }
        result
    }

    /// Run under a real-time budget: execute for at most `budget_ms` of wall
    /// time (`now_ms` clock), then park with [`ParkReason::TimeBudget`] at
    /// the start of the next statement — or park/end/error first. A parked VM
    /// (including a previous budget stop) resumes from its park ip exactly
    /// like [`tick`]; a fresh VM runs from its current ip. The budget is
    /// cleared afterwards; internal waits (`wait_real`) check it and park
    /// mid-wait — the absolute target is stashed in `pending_wait` and the
    /// re-dispatched syscall resumes there — so a chunk never overshoots a
    /// wait. Port innovation for frame streaming (docs §7): the host renders
    /// the framebuffer between chunks.
    ///
    /// Parks surface the same way they do in [`run_mes`] and [`tick`]: an
    /// `Err` with `parked == true` from a fresh run, `Ok` from a resumed one —
    /// check [`is_parked`] / [`park_reason`] to tell a budget stop from the
    /// end of the script.
    pub fn run_bounded(&mut self, budget_ms: u32) -> R<()> {
        self.budget_deadline = Some((self.now_ms)().saturating_add(budget_ms));
        let result = match self.park.take() {
            Some(park) => {
                self.ip = park.ip;
                self.run_trampolined()
            }
            None => self.exec(),
        };
        self.budget_deadline = None;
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

    /// Take the pending audio events for the host (play/stop/volume/fade).
    /// The host plays the tracks; the VM only tracks state and notifies.
    pub fn take_audio_events(&mut self) -> Vec<AudioEvent> {
        self.audio.take_events()
    }

    /// The host reports a decoded track's length (ms) so one-shot SE playback
    /// can end — C's mixer knows when a chunk finishes on its own. The BGM
    /// repeats and ignores it.
    pub fn audio_set_duration(&mut self, channel: usize, ms: u32) {
        self.audio.set_duration(channel, ms);
    }

    /// C `audio_voice_play` (src/audio_interface.c:120): play a clip on
    /// voice channel `ch`. Gated by the fan-pack overlay flag
    /// (docs/voice-lines.md) — stock YU-NO's voice bit is initialised clear
    /// with no setter, so playback stays off until the host enables it.
    pub fn voice_play(&mut self, name: &str, ch: u8) {
        if !self.voice_enabled {
            return;
        }
        self.audio.play(CH_VOICE0 + ch as usize, name, false, (self.now_ms)());
    }

    /// C `audio_voice_stop` (src/audio_interface.c:141), same gate.
    pub fn voice_stop(&mut self, ch: u8) {
        if self.voice_enabled {
            self.audio.stop(CH_VOICE0 + ch as usize);
        }
    }

    /// Ported from `ai_shimai_voice` in `external/ai5-sdl2/src/aishimai.c`.
    /// Stock `mes_sys_classics` leaves SYS 6 NULL, but the fan voice patch's
    /// MES scripts call `System.Voice` with the clip name, so this is the real
    /// trigger. Gated by the overlay flag; case 3/4 stage a name for case 4 to
    /// play when the dialogue advances. `params[2] != 0` selects voicesub
    /// variants, which we don't carry, so they fall through to the main cases.
    fn voice_sys(&mut self, p: &ParamList) -> R<&'static str> {
        if !self.voice_enabled {
            return Ok("voice disabled");
        }
        match self.expr_param(p, 0)? {
            0 => {
                let name = self.str_param(p, 1)?;
                self.voice_play(&name, 0);
                Ok("OK (voice play)")
            }
            1 => {
                self.voice_stop(0);
                Ok("OK (voice stop)")
            }
            3 => {
                let name = self.str_param(p, 1)?;
                self.prepared_voice = name;
                self.have_prepared_voice = true;
                Ok("OK (voice prepared)")
            }
            4 => {
                if self.have_prepared_voice {
                    let name = std::mem::take(&mut self.prepared_voice);
                    self.have_prepared_voice = false;
                    self.voice_play(&name, 0);
                    self.mem.set_var32(18, 1).ok_or_else(oob_err)?;
                    Ok("OK (voice play prepared)")
                } else {
                    self.mem.set_var32(18, 0).ok_or_else(oob_err)?;
                    Ok("OK (no prepared voice)")
                }
            }
            5 => {
                let playing = self.audio.is_playing(CH_VOICE0, (self.now_ms)());
                self.mem.set_var32(18, playing as u32).ok_or_else(oob_err)?;
                Ok("OK (voice is_playing)")
            }
            f => err(format!("System.voice.function[{}] not implemented", f)),
        }
    }

    /// Take (and clear) the pending save-file writes for the host:
    /// `(name, full file contents)`. The host persists them (IndexedDB) and
    /// re-registers them with the engine, so later reads see the new bytes.
    pub fn take_save_writes(&mut self) -> Vec<(String, Vec<u8>)> {
        std::mem::take(&mut self.save_writes)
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
    /// Debug hook for the play harness: write a script var16 slot.
    pub fn poke_var16(&mut self, no: u8, v: u16) {
        self.mem.set_var16(no as i64, v);
    }

    /// Debug hook for the play harness: write a script var4 (flag) slot.
    pub fn poke_var4(&mut self, no: u32, v: u8) {
        self.mem.set_var4(no as i64, v);
    }

    /// Debug hook for the play harness: write a word at a flat-memory offset
    /// from the sysvar16 area — the address `ptr16(var=0, off=N)` reads.
    pub fn poke_flat_word(&mut self, off: u32, v: u16) {
        self.mem.put16(SYSVAR16_OFF as i64 + off as i64 * 2, v);
    }

    /// Set the mouse-cursor position in game coordinates. The host feeds this
    /// from browser mouse events; C reads the hardware cursor instead
    /// (`cursor_get_pos` in `src/cursor.c`). Clamped to the active surface.
    pub fn set_cursor_pos(&mut self, x: u32, y: u32) {
        let (w, h) = self
            .graphics
            .surfaces
            .get(self.graphics.screen)
            .map(|s| (s.width as u32, s.height as u32))
            .unwrap_or((640, 400));
        self.cursor_x = x.min(w.saturating_sub(1)) as u16;
        self.cursor_y = y.min(h.saturating_sub(1)) as u16;
    }

    /// Cursor state line for the host: `loaded= visible= current= frames=
    /// animating=`. The frontend turns this into a CSS cursor over the canvas
    /// using the pre-extracted images (`cursor_extract` example); C hands the
    /// bitmap to the OS instead (`cursor.c`: cursor_load/cursor_show/hide).
    pub fn cursor_state(&self) -> String {
        format!(
            "loaded={} visible={} current={} frames={} animating={}",
            self.cursor_loaded, self.cursor_visible, self.cursor_current,
            self.cursor_nr_frames, self.cursor_animating
        )
    }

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
        // The scene/talk logic gates on these variables and flags, so a
        // stuck-state dump has to carry them to be interpretable.
        let var16: Vec<String> =
            (0..26).map(|i| format!("{}", self.mem.var16(i).unwrap_or(0))).collect();
        let var32: Vec<String> =
            (0..26).map(|i| format!("{}", self.mem.var32(i).unwrap_or(0))).collect();
        let var4: Vec<String> = (0..4096i64)
            .filter_map(|i| {
                let v = self.mem.var4(i)?;
                if v != 0 {
                    Some(format!("{}={}", i, v))
                } else {
                    None
                }
            })
            .collect();
        let mut s = format!(
            "ip: code=0x{:x} ptr=0x{:x}\n\
             mes: {}\n\
             steps: {}  clock_ms: {}\n\
             parked: {}\n\
             call_stack ({}): {}\n\
             menu: in_loop={} index={} initialized={}\n\
             input_queue: {}\n\
             text cursor: ({}, {})\n\
             mouse cursor: ({}, {}) loaded={} visible={}\n\
             animation: frames={} active_streams={}\n\
             var16: [{}]\n\
             var32: [{}]\n\
             var4 (set flags): [{}]\n\
             flags: 0x{:04x}  menu_box: ({}, {}, {})\n\
             text cols: ({}, {})\n\
             gfx: screen={} DST_SURFACE={} hidden={} pal_nonzero={}/256 surf_nonzero={}",
            self.ip.code, self.ip.ptr,
            self.mem.mes_name(),
            self.steps, self.clock_ms,
            park,
            self.call_stack.len(), frames.join(", "),
            self.menu.in_loop, self.menu.index, self.menu.initialized,
            self.input.len(),
            self.sv16(sys16::TEXT_CURSOR_X), self.sv16(sys16::TEXT_CURSOR_Y),
            self.cursor_x, self.cursor_y, self.cursor_loaded, self.cursor_visible,
            self.anim.frames_advanced, self.anim.active_streams(),
            var16.join(", "),
            var32.join(", "),
            var4.join(", "),
            self.sv16(sys16::FLAGS),
            self.mem.get16(SYSVAR16_OFF as i64 + 135 * 2).unwrap_or(0),
            self.mem.get16(SYSVAR16_OFF as i64 + 136 * 2).unwrap_or(0),
            self.mem.get16(SYSVAR16_OFF as i64 + 137 * 2).unwrap_or(0),
            self.sv16(sys16::TEXT_START_X), self.sv16(sys16::TEXT_END_X),
            self.graphics.screen,
            self.sv16(sys16::DST_SURFACE),
            self.graphics.hidden,
            self.graphics.palette.iter().filter(|c| c[0] != 0 || c[1] != 0 || c[2] != 0).count(),
            self.graphics
                .surfaces
                .iter()
                .map(|s| s.pixels.iter().filter(|&&p| p != 0).count().to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
        if !self.text_draw_log.is_empty() {
            s.push_str("\ntext draws (recent):");
            for (y, x, t) in &self.text_draw_log {
                s.push_str(&format!("\n  y={y} x={x} {:?}", t));
            }
        }
        s
    }

    /// Raw bytecode of procedure `no` (menu handlers 32-39, or any `DEF_PROC`)
    /// for offline disassembly. A procedure is a `Pointer` into the loaded MES
    /// (byte address = `code + ptr`); slice up to `len` bytes from there so a
    /// host can run `mes::parse_script` on it. None if the slot is empty.
    pub fn procedure_bytes(&self, no: u32, len: usize) -> Option<Vec<u8>> {
        let p = self.procedures.get(no as usize).and_then(|opt| opt.as_ref())?;
        let addr = (p.code + p.ptr) as i64;
        self.mem.slice(addr, len).map(<[u8]>::to_vec)
    }

    fn trace(&mut self, line: String) {
        self.trace.push(line);
    }

    fn warn(&mut self, msg: impl Into<String>) {
        self.trace.push(format!("WARNING: {}", msg.into()));
    }

    /// `anim_execute` (`src/anim.c`): advance the animation streams. C calls
    /// this from `vm_peek`, which `vm_exec` runs after every statement and
    /// the spin loops (`vm_delay`, `sys_wait`, palette fades) run between
    /// frames; the port pumps it at the same points. Gated by
    /// FLAG_ANIM_ENABLE and the `anim_frame_t` period.
    ///
    /// C gates on `vm_get_ticks()`, which is `SDL_GetTicks()` — real time.
    /// The port passes the real clock, not `clock_ms`: `clock_ms` is kept in
    /// step with real time but is VM-managed, and a virtual-clock gate would
    /// couple animation pacing to host spin speed — freezing the pumps while
    /// the script busy-waits on `util_anim_running` (docs §7).
    fn anim_execute(&mut self) {
        let t = (self.now_ms)();
        self.anim.execute(&self.mem, &mut self.graphics, t);
    }

    /// Port of C's `vm_timer_tick` wait loops (`vm_timer_tick` in
    /// `src/input.c`; callers: `sys_wait` in `src/sys.c`, `util_delay` and
    /// `util_wait_until` in `src/yuno.c`, the palette fade in `src/gfx.c`):
    /// wait out `duration_ms` of real time while pumping `vm_peek` (here
    /// `anim_execute`) each pass, so animation streams advance during waits
    /// exactly as they do in C. C `SDL_Delay`s in small chunks; the port
    /// spin-waits on `now_ms` with `yield_now` between pumps — the shape
    /// `palette_crossfade` already used (docs §7).
    ///
    /// A budget park interrupts the wait mid-flight: the absolute target goes
    /// into `pending_wait`, and the park's statement re-dispatch (the park ip
    /// is the statement start) resumes it at the remaining time, so the host
    /// renders frames while a long wait runs (docs §7).
    fn wait_real(&mut self, duration_ms: u32) -> R<()> {
        let target = match self.pending_wait.take() {
            Some(t) => t, // resumed after a budget park: keep the target
            None => (self.now_ms)().wrapping_add(duration_ms),
        };
        loop {
            let now = (self.now_ms)();
            // `now` reached `target` (wrap-safe for waits < 2^31 ms).
            if (now.wrapping_sub(target) as i32) >= 0 {
                return Ok(());
            }
            // Keep the VM clock from lagging behind real time, as
            // `exec_statement` does: C has the single real-time clock.
            if now > self.clock_ms {
                self.clock_ms = now;
            }
            // Bounded-run budget: yield to the host so it can render, then
            // the re-dispatched syscall resumes this wait at `target`.
            if let Some(deadline) = self.budget_deadline {
                if now >= deadline {
                    self.pending_wait = Some(target);
                    self.park(ParkReason::TimeBudget);
                    // Debug visibility: record the wait's absolute target and
                    // the clock it stalled at, so a stuck wait chain shows up
                    // in the syscall trace instead of reading as a silent hang.
                    self.trace.push(format!(
                        "wait: park target={target} now={now} remain={}",
                        target.wrapping_sub(now)
                    ));
                    return park_err(ParkReason::TimeBudget);
                }
            }
            self.anim_execute();
            #[cfg(not(target_arch = "wasm32"))]
            std::thread::yield_now();
        }
    }

    // ---- audio: classics volume/fade helpers (src/classics.c) ----

    /// C `classics_audio_fade`: fade to game volume `vol`. A fade *up* never
    /// stops; equal volume is a no-op; the fade runs on the mixer channel and
    /// `audio_vol` tracks the game-volume scale. With `sync`, wait for the
    /// fade to finish, like C's `channel_fade_wait`.
    fn classics_fade(&mut self, ch: usize, vol: u8, mut stop: bool, sync: bool) -> R<()> {
        let cur = self.audio.channel_vol(ch);
        if vol > cur {
            stop = false;
        } else if vol == cur {
            return Ok(());
        }
        let ms = fade_time(cur, vol);
        self.audio.mixer_fade(ch, volume_db(vol), ms, stop, (self.now_ms)());
        self.audio.set_channel_vol(ch, vol);
        if sync {
            self.wait_real(ms)?;
        }
        Ok(())
    }

    /// C `classics_audio_fade_out`: fade to `vol` with stop=true; if the game
    /// volume already is `vol`, that is just a stop.
    fn classics_fade_out(&mut self, ch: usize, vol: u8, sync: bool) -> R<()> {
        let cur = self.audio.channel_vol(ch);
        if vol == cur {
            self.audio.stop(ch);
            return Ok(());
        }
        let ms = fade_time(cur, vol);
        self.audio.mixer_fade(ch, volume_db(vol), ms, true, (self.now_ms)());
        self.audio.set_channel_vol(ch, vol);
        if sync {
            self.wait_real(ms)?;
        }
        Ok(())
    }

    /// C `classics_audio_set_volume`: jump straight to `vol`.
    fn classics_set_volume(&mut self, ch: usize, vol: u8) -> R<()> {
        self.audio.set_channel_vol(ch, vol);
        self.audio.set_volume(ch, volume_db(vol), (self.now_ms)());
        Ok(())
    }

    /// C `classics_audio_restore_volume`: fade back to full volume (31).
    /// Nothing playing is a no-op; already full means stop.
    fn classics_restore_volume(&mut self, ch: usize) -> R<()> {
        let now = (self.now_ms)();
        if !self.audio.is_playing(ch, now) {
            return Ok(());
        }
        let cur = self.audio.channel_vol(ch);
        if cur == 31 {
            self.audio.stop(ch);
            return Ok(());
        }
        let ms = fade_time(cur, 31);
        self.audio.mixer_fade(ch, volume_db(31), ms, false, now);
        self.audio.set_channel_vol(ch, 31);
        Ok(())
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
        // `asset_data_load` (`src/asset.c`): remember the loaded data file's
        // name for `Util.save_animation` (set on a successful archive lookup,
        // before the size check, as in C).
        self.cur_data_name = Some(name.to_string());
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
            // C: `vm_exec` calls `vm_peek()` (which runs `anim_execute` and
            // `audio_update`) after every statement (`src/vm.c`).
            self.anim_execute();
            self.audio.update((self.now_ms)());
        }
        Ok(())
    }

    /// `vm_exec_statement`. Returns `false` at the statement terminator.
    fn exec_statement(&mut self) -> R<bool> {
        self.steps += 1;
        // C's `vm_get_ticks()` is `SDL_GetTicks()` (real time, `src/input.c`);
        // keep the VM clock from lagging behind real time so spin loops that
        // issue no `Delay` still terminate.
        let real_ms = (self.now_ms)();
        if real_ms > self.clock_ms {
            self.clock_ms = real_ms;
        }
        // Bounded-run budget: yield before this statement runs, so resume
        // re-executes it exactly once (the park ip is this statement's start;
        // `self.ip` still points there — `stmt_start` is set below). Port
        // innovation for frame streaming (docs §7); `None` is the unbounded
        // fast path.
        if let Some(deadline) = self.budget_deadline {
            if real_ms >= deadline {
                self.park = Some(Park { reason: ParkReason::TimeBudget, ip: self.ip });
                return park_err(ParkReason::TimeBudget);
            }
        }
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

    /// `_sys_number_to_string` (`src/sys.c`): format `n` as a digit string.
    /// `display_digits = min(flags & 0xff, 10)`: 0 means the natural digit
    /// count (a single "0" when n == 0); otherwise the low `display_digits`
    /// digits, zero-padded on the left. `flags & 0x100` selects halfwidth
    /// ASCII digits instead of fullwidth `０`-`９` (Shift-JIS `0x82 0x4f+n`).
    fn number_to_string(n: u32, flags: u16) -> Vec<u8> {
        const MAX_DIGITS: usize = 10;
        let halfwidth = flags & 0x100 != 0;
        let mut display_digits = ((flags & 0xff) as usize).min(MAX_DIGITS);
        // C fills `digits[MAX_DIGITS]` from the back, zero-padded in front.
        let mut digits = [0u8; MAX_DIGITS];
        let mut v = n;
        let mut i = MAX_DIGITS;
        while v != 0 && i > 0 {
            i -= 1;
            digits[i] = (v % 10) as u8;
            v /= 10;
        }
        if display_digits == 0 {
            display_digits = MAX_DIGITS - i; // C's nr_digits
        }
        let mut s = Vec::with_capacity(display_digits * 2);
        if display_digits == 0 {
            Self::write_digit(&mut s, 0, halfwidth);
        } else {
            for &d in &digits[MAX_DIGITS - display_digits..MAX_DIGITS] {
                Self::write_digit(&mut s, d, halfwidth);
            }
        }
        s
    }

    /// C `write_digit` (`src/sys.c`): halfwidth `'0' + n`, or fullwidth
    /// `０`-`９` as Shift-JIS `0x82 0x4f + n`.
    fn write_digit(s: &mut Vec<u8>, n: u8, halfwidth: bool) {
        if halfwidth {
            s.push(b'0' + n);
        } else {
            s.push(0x82);
            s.push(0x4f + n);
        }
    }

    /// `vm_draw_text`: advance the text cursor for each character, with
    /// line-breaking and bracket rules, and rasterize each glyph via
    /// [`FontLibrary::draw_glyph`] at `(x * mult, y)` on the destination
    /// surface. The cursor math is exact, so the text layout matches the
    /// original.
    fn draw_text(&mut self, text: &[u8]) -> R<()> {
        // `yuno_draw_text` (yuno.c): the English build draws through
        // `yuno_eng_draw_text` instead.
        if self.yuno_eng {
            return self.draw_text_eng(text);
        }
        let mult = YUNO_TEXT_MULT;
        let start_x = self.sv16(sys16::TEXT_START_X);
        let end_x = self.sv16(sys16::TEXT_END_X) as u32;
        let char_space = self.sv16(sys16::CHAR_SPACE);
        let line_space = self.sv16(sys16::LINE_SPACE);
        let mut x = self.sv16(sys16::TEXT_CURSOR_X);
        let mut y = self.sv16(sys16::TEXT_CURSOR_Y);
        let log_x = x;
        let surface = self.gfx_surface(self.sv16(sys16::DST_SURFACE) as u32);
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
            // `text = sjis_char2unicode(text, &ch)` then draw at the final
            // cursor position. A truncated lead byte at the end of the string
            // stops the run of characters (C would read the NUL as a trail).
            let (ch, len) = match sjis_char2unicode(&text[i..]) {
                Some(v) => v,
                None => break,
            };
            self.fonts
                .draw_glyph(&mut self.graphics, surface, x as i32 * mult as i32, y as i32, ch);
            i += len;
            x = x.wrapping_add(this_space);
        }
        self.log_text_draw(y, log_x, text);
        self.set_sv16(sys16::TEXT_CURSOR_X, x);
        self.set_sv16(sys16::TEXT_CURSOR_Y, y);
        Ok(())
    }

    /// Record a text draw for leftover-glyph diagnostics (capped at 40).
    fn log_text_draw(&mut self, y: u16, x: u16, text: &[u8]) {
        if self.text_draw_log.len() == 256 {
            self.text_draw_log.remove(0);
        }
        self.text_draw_log
            .push((y, x, String::from_utf8_lossy(text).into_owned()));
    }


    /// `char_size_p` (`yuno.c`): MS PGothic's pixel advances at size 16,
    /// used verbatim by [`Self::en_char_size`].
    const CHAR_SIZE_P: [u8; 128] = {
        let mut t = [0u8; 128];
        t[b' ' as usize] = 6;
        t[b'!' as usize] = 5;
        t[b'"' as usize] = 9;
        t[b'#' as usize] = 9;
        t[b'$' as usize] = 9;
        t[b'%' as usize] = 9;
        t[b'&' as usize] = 11;
        t[b'\'' as usize] = 4;
        t[b'(' as usize] = 6;
        t[b')' as usize] = 6;
        t[b'*' as usize] = 9;
        t[b'+' as usize] = 9;
        t[b',' as usize] = 4;
        t[b'-' as usize] = 9;
        t[b'.' as usize] = 4;
        t[b'/' as usize] = 9;
        t[b'0' as usize] = 9;
        t[b'1' as usize] = 9;
        t[b'2' as usize] = 9;
        t[b'3' as usize] = 9;
        t[b'4' as usize] = 9;
        t[b'5' as usize] = 9;
        t[b'6' as usize] = 9;
        t[b'7' as usize] = 9;
        t[b'8' as usize] = 9;
        t[b'9' as usize] = 9;
        t[b':' as usize] = 4;
        t[b';' as usize] = 4;
        t[b'<' as usize] = 9;
        t[b'=' as usize] = 9;
        t[b'>' as usize] = 9;
        t[b'?' as usize] = 8;
        t[b'@' as usize] = 12;
        t[b'A' as usize] = 11;
        t[b'B' as usize] = 11;
        t[b'C' as usize] = 12;
        t[b'D' as usize] = 11;
        t[b'E' as usize] = 10;
        t[b'F' as usize] = 10;
        t[b'G' as usize] = 12;
        t[b'H' as usize] = 11;
        t[b'I' as usize] = 5;
        t[b'J' as usize] = 10;
        t[b'K' as usize] = 11;
        t[b'L' as usize] = 10;
        t[b'M' as usize] = 13;
        t[b'N' as usize] = 11;
        t[b'O' as usize] = 12;
        t[b'P' as usize] = 11;
        t[b'Q' as usize] = 12;
        t[b'R' as usize] = 11;
        t[b'S' as usize] = 11;
        t[b'T' as usize] = 10;
        t[b'U' as usize] = 11;
        t[b'V' as usize] = 11;
        t[b'W' as usize] = 13;
        t[b'X' as usize] = 11;
        t[b'Y' as usize] = 10;
        t[b'Z' as usize] = 10;
        t[b'[' as usize] = 6;
        t[b'\\' as usize] = 9;
        t[b']' as usize] = 6;
        t[b'^' as usize] = 8;
        t[b'_' as usize] = 6;
        t[b'`' as usize] = 8;
        t[b'a' as usize] = 9;
        t[b'b' as usize] = 9;
        t[b'c' as usize] = 9;
        t[b'd' as usize] = 9;
        t[b'e' as usize] = 9;
        t[b'f' as usize] = 6;
        t[b'g' as usize] = 8;
        t[b'h' as usize] = 9;
        t[b'i' as usize] = 4;
        t[b'j' as usize] = 5;
        t[b'k' as usize] = 8;
        t[b'l' as usize] = 4;
        t[b'm' as usize] = 13;
        t[b'n' as usize] = 9;
        t[b'o' as usize] = 9;
        t[b'p' as usize] = 9;
        t[b'q' as usize] = 9;
        t[b'r' as usize] = 7;
        t[b's' as usize] = 8;
        t[b't' as usize] = 7;
        t[b'u' as usize] = 9;
        t[b'v' as usize] = 9;
        t[b'w' as usize] = 11;
        t[b'x' as usize] = 8;
        t[b'y' as usize] = 9;
        t[b'z' as usize] = 8;
        t[b'{' as usize] = 5;
        t[b'|' as usize] = 5;
        t[b'}' as usize] = 5;
        t[b'~' as usize] = 8;
        t
    };

    /// Advance for one glyph on the English path. Port of `en_char_size`
    /// (`yuno.c`): at size 16 the static `char_size_p` table wins (with
    /// full-width `:`/space special-cased); any other size uses the face's
    /// own advance (`gfx_text_size_char`). With the msgothic ENG face the
    /// table and the face's metrics agree.
    fn en_char_size(&self, ch: u32) -> u32 {
        if self.fonts.current_size() == Some(16) {
            if ch < 128 && Self::CHAR_SIZE_P[ch as usize] != 0 {
                return Self::CHAR_SIZE_P[ch as usize] as u32;
            }
            if ch == 0xff1a {
                return 9; // full-width ':'
            }
            if ch == 0x3000 {
                return 12; // full-width space
            }
        }
        self.fonts.char_width(char::from_u32(ch).unwrap_or('\u{FFFD}'))
    }

    /// `yuno_eng_draw_text` (`yuno.c`): the English build's text path. No
    /// line-breaking — the script positions each line itself — and per-glyph
    /// advances from [`Self::en_char_size`]. The cursor sysvar stores x as a
    /// multiple of 8, but AI5ENG.EXE continues from the precise position:
    /// `eng_x_last`/`eng_x_col_last`/`eng_y_last` are C's function-scope
    /// statics, so the next call resumes exactly where this one ended.
    fn draw_text_eng(&mut self, text: &[u8]) -> R<()> {
        let surface = self.gfx_surface(self.sv16(sys16::DST_SURFACE) as u32);
        let mut x = self.sv16(sys16::TEXT_CURSOR_X);
        let y = self.sv16(sys16::TEXT_CURSOR_Y);
        if x == self.eng_x_col_last && y == self.eng_y_last {
            x = self.eng_x_last;
        } else {
            x = x.wrapping_mul(8);
        }
        let log_x = x;
        let mut i = 0usize;
        while i < text.len() {
            let (ch, len) = match sjis_char2unicode(&text[i..]) {
                Some(v) => v,
                None => break,
            };
            self.fonts
                .draw_glyph(&mut self.graphics, surface, x as i32, y as i32, ch);
            // C: `x += en_char_size(ch)` — uint16 += unsigned, wraps.
            x = x.wrapping_add(self.en_char_size(ch) as u16);
            i += len;
        }
        self.log_text_draw(y, log_x, text);
        self.eng_x_last = x;
        self.eng_x_col_last = (((x as u32 + 7) & !7) / 8) as u16;
        self.eng_y_last = y;
        self.set_sv16(sys16::TEXT_CURSOR_X, self.eng_x_col_last);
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
    /// port parks on an empty input queue instead. The frontend resumes a
    /// parked menu loop on an idle timer (one `run_chunk` per tick,
    /// `frontend/main.js`), so procedure 39 ("update menu") still runs
    /// between presses like C's idle branch (`menu.c:96`/`119`) and mouse
    /// hover keeps tracking. `input_wait_until_up` after each dispatch is a
    /// no-op.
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
    /// re-entering `menu_exec`. C also clears `menu_initialized` here
    /// (`menu.c:121`) so the next `menu_define` restarts with a zeroed entry
    /// table — without it, entries from a previous menu linger and the next
    /// menu farcalls stale (now-overwritten) script addresses.
    fn menu_exec_body(&mut self) -> R<()> {
        loop {
            if self.flag_on(flag::MENU_RETURN) || self.flag_on(flag::RETURN) {
                self.menu.in_loop = false;
                self.menu.initialized = false;
                return Ok(());
            }
            // C: vm_call_procedure(39) ("update menu") at the top of every
            // iteration (`menu.c:96`). The park model has no idle frames, so
            // this runs once per loop pass instead of once per frame.
            self.menu_call_procedure(39)?;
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
            ParkReason::WaitKey | ParkReason::TimeBudget => {
                Pointer { code: self.ip.code, ptr: self.stmt_start }
            }
            ParkReason::Menu => self.menu.exec_ip,
        };
        self.park = Some(Park { reason, ip });
    }

    /// Dispatch one SYS call. The returned string is the trace outcome.
    fn run_sys(&mut self, sys: YunoSys, p: &ParamList) -> R<&'static str> {
        match sys {
            YunoSys::SetFontSize => {
                // `sys_set_font_size`: re-select the font for the current
                // font_height sysvar (weight selects bold; ignored, see
                // `font.rs`).
                let size = self.sv16(sys16::FONT_HEIGHT);
                if !self.fonts.set_size(size, self.yuno_eng) {
                    self.warn(format!(
                        "Font size {} unavailable (no font face registered)",
                        size
                    ));
                }
                Ok("OK")
            }
            YunoSys::DisplayNumber => {
                // `sys_display_number` (`src/sys.c`): param 0 is the value;
                // the position comes from the text cursor sysvars, not from
                // params. `flags` (sysvar16 display_number_flags): low byte
                // = digit count (0 = natural width), bit 8 = halfwidth
                // digits, bit 10 = measure mode — store the string length in
                // var32[18] instead of drawing.
                let n = self.expr_param(p, 0)?;
                let flags = self.sv16(sys16::DISPLAY_NUMBER_FLAGS);
                let s = Self::number_to_string(n, flags);
                if flags & 0x400 != 0 {
                    // C: mem_set_var32(18, strlen(str)); no drawing.
                    self.mem.set_var32(18, s.len() as u32).ok_or_else(oob_err)?;
                    return Ok("OK (measured)");
                }
                // C: game->draw_text_zen is yuno_draw_text (yuno.c) — the
                // same path as [`Self::draw_text`].
                self.draw_text(&s)?;
                Ok("OK")
            }
            // `classics_cursor` (`src/classics.c`): 0 reload, 1 unload, 2
            // save_pos, 3 set_pos, 4 load, 5 show, 6 hide. The bitmap lives in
            // the engine executable's PE resources (`cursor.c`); the port
            // pre-extracts them with the `cursor_extract` example and the
            // frontend renders them as CSS cursors from [`Vm::cursor_state`].
            // Position comes from the host via [`Vm::set_cursor_pos`].
            YunoSys::Cursor => match self.expr_param(p, 0)? {
                0 => {
                    // C `cursor_reload`: re-load the current cursor, animating
                    // again (`cursor.c`: cursor_load(current_cursor, ...)).
                    self.cursor_animating = true;
                    Ok("OK (cursor reloaded)")
                }
                1 => {
                    // C `cursor_unload`: back to the system arrow.
                    self.cursor_loaded = false;
                    self.cursor_animating = false;
                    Ok("OK (cursor unloaded)")
                }
                2 => {
                    // C `sys_cursor_save_pos` (`src/sys.c`): publishes the
                    // current position to sysvar16 cursor_x/cursor_y — the
                    // menu scripts read those to track mouse hover.
                    self.set_sv16(sys16::CURSOR_X, self.cursor_x);
                    self.set_sv16(sys16::CURSOR_Y, self.cursor_y);
                    Ok("OK (position saved)")
                }
                3 => {
                    let x = self.expr_param(p, 1)?;
                    let y = self.expr_param(p, 2)?;
                    self.set_cursor_pos(x, y);
                    Ok("OK (position set)")
                }
                // C: cursor_load(param * 2, 2, NULL) — two animated frames,
                // frame 0 shown after the load (`cursor.c`: cursor_load sets
                // cursor_frame = nr_frames - 1, then cursor_swap advances it).
                // C validates against nr_cursors from the executable; the port
                // has no exe, so the frontend falls back for unknown indices.
                4 => {
                    let no = self.expr_param(p, 1)?;
                    self.cursor_current = no.wrapping_mul(2) as u16;
                    self.cursor_nr_frames = 2;
                    self.cursor_animating = true;
                    self.cursor_loaded = true;
                    Ok("OK (cursor loaded)")
                }
                5 => {
                    // C `cursor_show`: SDL_ShowCursor(ENABLE); animation only
                    // resumes when a cursor is loaded.
                    if self.cursor_loaded {
                        self.cursor_animating = true;
                    }
                    self.cursor_visible = true;
                    Ok("OK (cursor shown)")
                }
                6 => {
                    // C `cursor_hide`: SDL_ShowCursor(DISABLE).
                    self.cursor_animating = false;
                    self.cursor_visible = false;
                    Ok("OK (cursor hidden)")
                }
                f => err(format!("System.Cursor.function[{}] not implemented", f)),
            },
            // `yuno_anim` (`src/yuno.c`): 0 init_stream(slot, stream), 1
            // start(slot), 2 stop(slot), 3 halt(slot), 4 warns, 5 stop_all,
            // 6 halt_all, 20 set_offset(slot, p2 * 8, p3) — note C scales
            // only x by 8.
            YunoSys::Anim => {
                let f = self.expr_param(p, 0)?;
                match f {
                    0 => {
                        let slot = self.expr_param(p, 1)?;
                        let stream = self.expr_param(p, 2)?;
                        // C reads `mem_get_sysvar32(mes_sysvar32_data_offset)`
                        // inside anim_init_stream; the data lives at
                        // file_data + data_offset.
                        let base = self
                            .mem
                            .sys32(sys32::DATA_OFFSET as i64)
                            .unwrap_or(0);
                        // C: `memory.file_data + off` — 32-bit pointer arithmetic.
                        self.anim
                            .init_stream(
                                slot,
                                stream,
                                (FILE_DATA_OFF as u32).wrapping_add(base),
                                &self.mem,
                            )
                            .map_err(anim_err)?;
                        Ok("OK")
                    }
                    1 => {
                        let slot = self.expr_param(p, 1)?;
                        self.anim.start(slot).map_err(anim_err)?;
                        Ok("OK (started)")
                    }
                    2 => {
                        let slot = self.expr_param(p, 1)?;
                        self.anim.stop(slot).map_err(anim_err)?;
                        Ok("OK (stopping)")
                    }
                    3 => {
                        let slot = self.expr_param(p, 1)?;
                        self.anim.halt(slot).map_err(anim_err)?;
                        Ok("OK (halted)")
                    }
                    // C only warns for function 4.
                    4 => Ok("STUB: anim function 4 (C only warns)"),
                    5 => {
                        self.anim.stop_all();
                        Ok("OK (all stopping)")
                    }
                    6 => {
                        self.anim.halt_all();
                        Ok("OK (all halted)")
                    }
                    20 => {
                        let slot = self.expr_param(p, 1)?;
                        let x = self.expr_param(p, 2)?.wrapping_mul(8);
                        let y = self.expr_param(p, 3)?;
                        self.anim.set_offset(slot, x, y).map_err(anim_err)?;
                        Ok("OK (offset set)")
                    }
                    f => err(format!("System.Anim.function[{}] not implemented", f)),
                }
            }
            YunoSys::Savedata => match self.expr_param(p, 0)? {
                0 => self.savedata_resume_load(p),
                1 => self.savedata_resume_save(p),
                2 => self.savedata_load(p),
                3 => self.savedata_save(p),
                4 => self.savedata_read_var4(p),
                5 => self.savedata_save_var4(p),
                6 => self.savedata_save_union_var4(p),
                7 => self.savedata_load_var4_slice(p),
                8 => self.savedata_save_var4_slice(p),
                9 => self.savedata_copy(p),
                11 => self.savedata_load_jewel(p),
                12 => self.savedata_save_jewel(p),
                13 => self.savedata_set_mes_name(p),
                f => err(format!("System.savedata.function[{}] not implemented", f)),
            },
            // Fan voice patch / ai5-sdl2 `ai_shimai_voice` (aishimai.c:521):
            // the stock classics table has no slot 6, but the voice patch's
            // MES scripts call System.Voice with the clip name.
            YunoSys::Voice => self.voice_sys(p),
            // C `classics_audio` (`src/classics.c`). Volume is the game's
            // 0-31 scale; fades run on the mixer channel and `audio_vol`
            // tracks the game volume per channel. Sync fades wait for the
            // fade to finish, like C's `channel_fade_wait`.
            YunoSys::Audio => match self.expr_param(p, 0)? {
                0 => {
                    let name = self.str_param(p, 1)?;
                    self.audio.play(CH_BGM, &name, true, (self.now_ms)());
                    Ok("OK (bgm play)")
                }
                2 => {
                    self.audio.stop(CH_BGM);
                    Ok("OK (bgm stop)")
                }
                3 => {
                    let name = self.str_param(p, 1)?;
                    self.audio.play(CH_SE0, &name, false, (self.now_ms)());
                    Ok("OK (se play)")
                }
                4 => {
                    let vol = self.expr_param(p, 2)? as u8;
                    let stop = self.expr_param(p, 3)? != 0;
                    self.classics_fade(CH_BGM, vol, stop, true)?;
                    Ok("OK (bgm fade)")
                }
                5 => {
                    let vol = self.expr_param(p, 1)? as u8;
                    self.classics_set_volume(CH_BGM, vol)?;
                    Ok("OK (bgm volume)")
                }
                7 => {
                    let vol = self.expr_param(p, 2)? as u8;
                    let stop = self.expr_param(p, 3)? != 0;
                    self.classics_fade(CH_BGM, vol, stop, false)?;
                    Ok("OK (bgm fade)")
                }
                9 => {
                    let vol = self.expr_param(p, 1)? as u8;
                    self.classics_fade_out(CH_BGM, vol, true)?;
                    Ok("OK (bgm fade out)")
                }
                10 => {
                    let vol = self.expr_param(p, 2)? as u8;
                    self.classics_fade_out(CH_BGM, vol, false)?;
                    Ok("OK (bgm fade out)")
                }
                12 => {
                    self.audio.stop(CH_SE0);
                    Ok("OK (se stop)")
                }
                18 => {
                    self.classics_restore_volume(CH_BGM)?;
                    Ok("OK (bgm restore)")
                }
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
                1 => {
                    let uniform = p.params.len() > 1;
                    let color = if uniform { self.expr_param(p, 1)? } else { 0 };
                    self.palette_crossfade(0, uniform, color)
                }
                2 => {
                    let t = self.expr_param(p, 1)?;
                    let uniform = p.params.len() > 2;
                    let color = if uniform { self.expr_param(p, 2)? } else { 0 };
                    self.palette_crossfade(t, uniform, color)
                }
                3 => {
                    // C `gfx_display_hide`: clear the renderer and block
                    // updates; the port renders black while hidden.
                    self.graphics.hidden = true;
                    Ok("OK (hidden)")
                }
                4 => {
                    self.graphics.hidden = false;
                    Ok("OK")
                }
                f => err(format!("System.Palette.function[{}] not implemented", f)),
            },
            YunoSys::Graphics => self.sys_graphics(p),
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
                    // C (sys.c:398): `vm_timer_create` + `vm_timer_tick` in
                    // <=8 ms chunks — a real-time wait that pumps `vm_peek`
                    // (animation + input) between sleeps, breaking on SHIFT.
                    // The port waits real time via `wait_real`; the SHIFT
                    // break is not ported (docs §7).
                    let duration = (timed / 4).wrapping_mul(15);
                    self.wait_real(duration)?;
                    Ok("OK (waited)")
                }
            }
            YunoSys::SetTextColorsIndexed => {
                // `sys_set_text_colors_indexed`: bg = high nibble, fg = low.
                let c = self.expr_param(p, 0)?;
                self.graphics.text_bg = ((c >> 4) & 0xf) as u8;
                self.graphics.text_fg = (c & 0xf) as u8;
                Ok("OK")
            }
            YunoSys::Farcall => {
                let addr = self.expr_param(p, 0)?;
                self.farcall(addr)?;
                Ok("OK")
            }
            YunoSys::GetCursorSegment => {
                // C `classics_get_cursor_segment`: x, y and the table
                // offset all come from the parameters (`src/classics.c`).
                let x = self.expr_param(p, 0)?;
                let y = self.expr_param(p, 1)?;
                let (sw, sh) = {
                    let s = &self.graphics.surfaces[self.graphics.screen];
                    (s.width as u32, s.height as u32)
                };
                if x >= sw || y >= sh {
                    self.warn(format!(
                        "Invalid argument to System.get_cursor_segment: ({},{})",
                        x, y
                    ));
                    return Ok("OK (out of view, warned)");
                }
                let off = self.expr_param(p, 2)?;
                self.cursor_segment_lookup(x, y, off)
            }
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
            YunoSys::SetScreenSurface => {
                // `yuno_set_screen_surface`: C VM_ERRORs on an invalid index.
                let i = self.expr_param(p, 0)?;
                if i as usize >= self.graphics.surfaces.len() {
                    return err(format!("Invalid surface number: {}", i));
                }
                self.graphics.screen = i as usize;
                Ok("OK")
            }
        }
    }

    /// `yuno_savedata` function 7 (`savedata_load_var4_slice`): read the
    /// inclusive var4 range [from, to] from a save file into memory. C
    /// returns silently when from > to; a missing file warns and continues.
    fn savedata_load_var4_slice(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let from = self.expr_param(p, 2)?;
        let to = self.expr_param(p, 3)?;
        if from > to {
            return Ok("OK (empty slice)");
        }
        let name = format!("FLAG{:02}", slot);
        let Some(data) = self.save_file(&name) else {
            self.warn(format!("Failed to open save file \"{}\"", name));
            return Ok("OK (save missing, warned)");
        };
        let off = VAR4_OFF + from as usize;
        let size = (to - from + 1) as usize;
        if data.len() < off + size {
            self.warn(format!(
                "Save file \"{}\" is too short for var4 slice",
                name
            ));
            return Ok("OK (save truncated, warned)");
        }
        self.mem
            .slice_mut(off as i64, size)
            .map(|d| d.copy_from_slice(&data[off..off + size]))
            .ok_or_else(oob_err)?;
        Ok("OK")
    }

    /// `yuno_savedata` function 2 (`savedata_load`): read a save file into
    /// the mem16 area from `VAR4_OFF` on ("load except mes name"), then run
    /// C's `game->mem_restore()` (`yuno_mem_restore` in `yuno.c`): the save
    /// carries AI5WIN-era pointer values, so the system pointer slots must
    /// be re-pointed afterwards. A missing or short file warns and
    /// continues, as `savedata_read` does.
    fn savedata_load(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let Some(data) = self.save_file(&name) else {
            self.warn(format!("Failed to open save file \"{}\"", name));
            return Ok("OK (save missing, warned)");
        };
        let size = MEM16_SIZE - VAR4_OFF;
        if data.len() < VAR4_OFF + size {
            self.warn(format!(
                "Save file \"{}\" is too short for savedata_load",
                name
            ));
            return Ok("OK (save truncated, warned)");
        }
        self.mem
            .slice_mut(VAR4_OFF as i64, size)
            .map(|d| d.copy_from_slice(&data[VAR4_OFF..VAR4_OFF + size]))
            .ok_or_else(oob_err)?;
        // C: `game->mem_restore()` after the load (yuno.c).
        self.mem.restore_yuno();
        Ok("OK")
    }

    /// `yuno_savedata` function 4: read the flag area from a save file.
    /// A missing file warns and continues, as `savedata_read` does.
    fn savedata_read_var4(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let Some(data) = self.save_file(&name) else {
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

    /// C `open_save` for reads: a file saved this run (overlay) wins over
    /// the shipped one. `None` means missing; callers warn like C's
    /// `savedata_read` does. Public for the host's save-manager UI.
    pub fn save_file(&mut self, name: &str) -> Option<Vec<u8>> {
        self.save_overlay.get(name).cloned().or_else(|| self.files.save(name))
    }

    /// Save-file names written this run (the overlay keys). The host's save
    /// manager lists them next to the shipped FLAG files.
    pub fn save_overlay_names(&self) -> Vec<String> {
        self.save_overlay.keys().cloned().collect()
    }

    /// Drop this run's overlay entry for `name`, so reads fall back to the
    /// shipped file (or missing). True if an overlay entry existed. Host
    /// save deletion; the browser-side stores are cleared separately.
    pub fn forget_save(&mut self, name: &str) -> bool {
        self.save_overlay.remove(&name.to_ascii_uppercase()).is_some()
    }

    /// Emulator-style save state: a snapshot of everything the VM owns —
    /// memory, graphics, animation, audio channel state, control flow, menu
    /// and park state, and the save overlay. Port-only debug feature (docs
    /// §7); the C engine has no counterpart and restarts from the script.
    /// The host-owned pieces — the [`GameFiles`] provider, the `now_ms`
    /// clock, the step budget and deadline, the font caches, the audio
    /// event queue and the syscall trace — are not captured and survive a
    /// restore as they were.
    pub fn save_state(&self) -> Vec<u8> {
        let mut w = state::Writer::new();
        w.magic();
        w.bytes(self.mem.as_bytes());
        // Graphics: surfaces, displayed surface, palette, text colors, hidden.
        w.u64(self.graphics.surfaces.len() as u64);
        for s in self.graphics.surfaces.iter() {
            w.u16(s.width);
            w.u16(s.height);
            w.bytes(&s.pixels);
        }
        w.u32(self.graphics.screen as u32);
        for entry in self.graphics.palette.iter() {
            w.bytes(entry);
        }
        w.u8(self.graphics.text_fg);
        w.u8(self.graphics.text_bg);
        w.bool(self.graphics.hidden);
        // English text mode + the yuno_eng_draw_text statics. These land
        // before the font block so restore can read the flag first: face
        // selection depends on it.
        w.bool(self.yuno_eng);
        w.u16(self.eng_x_last);
        w.u16(self.eng_x_col_last);
        w.u16(self.eng_y_last);
        // Fonts: only the selected size; caches rebuild from the faces.
        match self.fonts.current_size() {
            Some(size) => {
                w.bool(true);
                w.u16(size);
            }
            None => w.bool(false),
        }
        // Animation engine and its streams.
        w.u8(anim_type_idx(self.anim.anim_type));
        w.u32(self.anim.anim_draw_call_size);
        w.u32(self.anim.anim_frame_t);
        w.u32(self.anim.prev_frame_t);
        w.u64(self.anim.frames_advanced);
        for st in self.anim.streams.iter() {
            w.u8(anim_state_idx(st.state));
            w.u32(st.data_base);
            w.u32(st.bytecode_base);
            w.u32(st.ip);
            w.u32(st.stall_count);
            w.u32(st.loop_start);
            w.u32(st.loop_count);
            w.u32(st.loop2_start);
            w.u32(st.loop2_count);
            w.u32(st.off_x);
            w.u32(st.off_y);
            w.u32(st.stream);
            w.bool(st.initialized);
        }
        // Audio channels. The event queue is host-side; not captured.
        for ch in self.audio.channels.iter() {
            w.string(&ch.name);
            w.bool(ch.playing);
            w.u32(ch.start_ms);
            match ch.duration_ms {
                Some(d) => {
                    w.bool(true);
                    w.u32(d);
                }
                None => w.bool(false),
            }
            w.bool(ch.repeating);
            w.f32(ch.gain);
            w.u8(ch.vol);
            match ch.fade {
                Some(f) => {
                    w.bool(true);
                    w.u32(f.start_ms);
                    w.u32(f.ms);
                    w.f32(f.end_gain);
                    w.bool(f.stop);
                }
                None => w.bool(false),
            }
        }
        // Control flow: ip, stack, scope, procedures, mes stack, call stack.
        w.pointer(self.ip);
        w.u64(self.stack.len() as u64);
        for v in self.stack.iter() {
            w.u32(*v);
        }
        w.u32(self.scope);
        w.u64(self.procedures.len() as u64);
        for p in self.procedures.iter() {
            match p {
                Some(ptr) => {
                    w.bool(true);
                    w.pointer(*ptr);
                }
                None => w.bool(false),
            }
        }
        w.u64(self.mes_stack.len() as u64);
        for f in self.mes_stack.iter() {
            w.pointer(f.ip);
            w.string(&f.mes_name);
            w.u64(f.procedures.len() as u64);
            for p in f.procedures.iter() {
                match p {
                    Some(ptr) => {
                        w.bool(true);
                        w.pointer(*ptr);
                    }
                    None => w.bool(false),
                }
            }
        }
        w.u64(self.call_stack.len() as u64);
        for fr in self.call_stack.iter() {
            match fr {
                CallFrame::Proc(p) => {
                    w.u8(0);
                    w.pointer(*p);
                }
                CallFrame::MenuLoop(p) => {
                    w.u8(1);
                    w.pointer(*p);
                }
                CallFrame::Mes { ip, mes_name, procedures } => {
                    w.u8(2);
                    w.pointer(*ip);
                    w.string(mes_name);
                    w.u64(procedures.len() as u64);
                    for p in procedures.iter() {
                        match p {
                            Some(ptr) => {
                                w.bool(true);
                                w.pointer(*ptr);
                            }
                            None => w.bool(false),
                        }
                    }
                }
            }
        }
        // Menu bookkeeping.
        w.bool(self.menu.initialized);
        w.u64(self.menu.index as u64);
        w.u64(self.menu.no_to_index.len() as u64);
        for v in self.menu.no_to_index.iter() {
            w.u32(*v);
        }
        w.bool(self.menu.in_loop);
        w.pointer(self.menu.exec_ip);
        // Input queue.
        let queue = self.input.capture_queue();
        w.u64(queue.len() as u64);
        for v in queue.iter() {
            w.u32(*v);
        }
        // Park state.
        match &self.park {
            Some(p) => {
                w.bool(true);
                w.u8(park_reason_idx(p.reason));
                w.pointer(p.ip);
            }
            None => w.bool(false),
        }
        w.u64(self.stmt_start as u64);
        match &self.stashed_mes_name {
            Some(b) => {
                w.bool(true);
                w.bytes(b);
            }
            None => w.bool(false),
        }
        w.u64(self.save_overlay.len() as u64);
        for (name, data) in self.save_overlay.iter() {
            w.string(name);
            w.bytes(data);
        }
        w.u64(self.save_writes.len() as u64);
        for (name, data) in self.save_writes.iter() {
            w.string(name);
            w.bytes(data);
        }
        // Animation checkpoint state (asset_cg_name/asset_data_name and
        // saved_anim_running), so it survives park/resume.
        match &self.cur_cg_name {
            Some(s) => {
                w.bool(true);
                w.string(s);
            }
            None => w.bool(false),
        }
        match &self.cur_data_name {
            Some(s) => {
                w.bool(true);
                w.string(s);
            }
            None => w.bool(false),
        }
        match &self.saved_cg_name {
            Some(s) => {
                w.bool(true);
                w.string(s);
            }
            None => w.bool(false),
        }
        match &self.saved_data_name {
            Some(s) => {
                w.bool(true);
                w.string(s);
            }
            None => w.bool(false),
        }
        for &b in self.saved_anim_running.iter() {
            w.bool(b);
        }
        w.u32(self.check_cursor_start);
        w.u32(self.check_cursor_wait);
        w.u16(self.check_cursor_base_x);
        w.u16(self.check_cursor_base_y);
        w.u16(self.cursor_x);
        w.u16(self.cursor_y);
        w.bool(self.cursor_loaded);
        w.bool(self.cursor_visible);
        w.u16(self.cursor_current);
        w.u32(self.cursor_nr_frames);
        w.bool(self.cursor_animating);
        w.u32(self.rng_state);
        w.u32(self.clock_ms);
        w.u64(self.steps);
        // Waits interrupted by a budget park resume from these, so they
        // belong in the snapshot.
        match self.pending_wait {
            Some(t) => {
                w.bool(true);
                w.u32(t);
            }
            None => w.bool(false),
        }
        match &self.pending_fade {
            Some((start, target, start_t, ms)) => {
                w.bool(true);
                for entry in start.iter() {
                    w.bytes(entry);
                }
                w.u64(target.len() as u64);
                for entry in target.iter() {
                    w.bytes(entry);
                }
                w.u32(*start_t);
                w.u32(*ms);
            }
            None => w.bool(false),
        }
        w.finish()
    }

    /// Restore a save state. A truncated, foreign or wrong-version state is
    /// an error, never a silent decode of garbage. Host-owned pieces (files,
    /// clock, budget, traces) stay as they are; the audio event queue is
    /// dropped so a restore never re-plays stale notifications.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), VmError> {
        let mut r = state::Reader::new(data);
        r.check_magic()?;
        self.mem.set_bytes(r.bytes()?);
        // Graphics.
        let n_surfaces = r.u64()? as usize;
        if n_surfaces != self.graphics.surfaces.len() {
            return Err(VmError {
                message: format!("save state has {n_surfaces} surface(s), engine has {}", self.graphics.surfaces.len()),
                parked: false,
            });
        }
        for s in self.graphics.surfaces.iter_mut() {
            let width = r.u16()?;
            let height = r.u16()?;
            let pixels = r.bytes()?;
            if pixels.len() != width as usize * height as usize {
                return Err(VmError {
                    message: "save state surface size mismatch".to_string(),
                    parked: false,
                });
            }
            s.width = width;
            s.height = height;
            s.pixels = pixels;
        }
        self.graphics.screen = r.u32()? as usize;
        for entry in self.graphics.palette.iter_mut() {
            let bytes = r.bytes()?;
            entry.copy_from_slice(&bytes);
        }
        self.graphics.text_fg = r.u8()?;
        self.graphics.text_bg = r.u8()?;
        self.graphics.hidden = r.bool()?;
        // English text mode + the yuno_eng_draw_text statics (read before
        // the font block: face selection depends on the flag).
        self.yuno_eng = r.bool()?;
        self.eng_x_last = r.u16()?;
        self.eng_x_col_last = r.u16()?;
        self.eng_y_last = r.u16()?;
        // Fonts.
        if r.bool()? {
            self.fonts.restore_size(Some(r.u16()?), self.yuno_eng);
        } else {
            self.fonts.restore_size(None, self.yuno_eng);
        }
        // Animation.
        self.anim.anim_type = anim_type_from_idx(r.u8()?)?;
        self.anim.anim_draw_call_size = r.u32()?;
        self.anim.anim_frame_t = r.u32()?;
        self.anim.prev_frame_t = r.u32()?;
        self.anim.frames_advanced = r.u64()?;
        for st in self.anim.streams.iter_mut() {
            st.state = anim_state_from_idx(r.u8()?)?;
            st.data_base = r.u32()?;
            st.bytecode_base = r.u32()?;
            st.ip = r.u32()?;
            st.stall_count = r.u32()?;
            st.loop_start = r.u32()?;
            st.loop_count = r.u32()?;
            st.loop2_start = r.u32()?;
            st.loop2_count = r.u32()?;
            st.off_x = r.u32()?;
            st.off_y = r.u32()?;
            st.stream = r.u32()?;
            st.initialized = r.bool()?;
        }
        // Audio channels; the event queue is dropped, not restored.
        self.audio.events.clear();
        for ch in self.audio.channels.iter_mut() {
            ch.name = r.string()?;
            ch.playing = r.bool()?;
            ch.start_ms = r.u32()?;
            ch.duration_ms = if r.bool()? { Some(r.u32()?) } else { None };
            ch.repeating = r.bool()?;
            ch.gain = r.f32()?;
            ch.vol = r.u8()?;
            ch.fade = if r.bool()? {
                Some(Fade {
                    start_ms: r.u32()?,
                    ms: r.u32()?,
                    end_gain: r.f32()?,
                    stop: r.bool()?,
                })
            } else {
                None
            };
        }
        // Control flow.
        self.ip = r.pointer()?;
        let n_stack = r.u64()? as usize;
        self.stack.clear();
        for _ in 0..n_stack {
            self.stack.push(r.u32()?);
        }
        self.scope = r.u32()?;
        let n_procs = r.u64()? as usize;
        self.procedures.clear();
        for _ in 0..n_procs {
            self.procedures.push(if r.bool()? { Some(r.pointer()?) } else { None });
        }
        let n_mes = r.u64()? as usize;
        self.mes_stack.clear();
        for _ in 0..n_mes {
            self.mes_stack.push(MesFrame {
                ip: r.pointer()?,
                mes_name: r.string()?,
                procedures: {
                    let n = r.u64()? as usize;
                    let mut v = Vec::with_capacity(n);
                    for _ in 0..n {
                        v.push(if r.bool()? { Some(r.pointer()?) } else { None });
                    }
                    v
                },
            });
        }
        let n_calls = r.u64()? as usize;
        self.call_stack.clear();
        for _ in 0..n_calls {
            match r.u8()? {
                0 => self.call_stack.push(CallFrame::Proc(r.pointer()?)),
                1 => self.call_stack.push(CallFrame::MenuLoop(r.pointer()?)),
                2 => {
                    let ip = r.pointer()?;
                    let mes_name = r.string()?;
                    let n = r.u64()? as usize;
                    let mut procedures = Vec::with_capacity(n);
                    for _ in 0..n {
                        procedures.push(if r.bool()? { Some(r.pointer()?) } else { None });
                    }
                    self.call_stack.push(CallFrame::Mes { ip, mes_name, procedures });
                }
                v => return Err(VmError {
                    message: format!("save state call frame tag {v} is unknown"),
                    parked: false,
                }),
            }
        }
        // Menu bookkeeping.
        self.menu.initialized = r.bool()?;
        self.menu.index = r.u64()? as usize;
        let n_no = r.u64()? as usize;
        self.menu.no_to_index.clear();
        for _ in 0..n_no {
            self.menu.no_to_index.push(r.u32()?);
        }
        self.menu.in_loop = r.bool()?;
        self.menu.exec_ip = r.pointer()?;
        // Input queue.
        let n_presses = r.u64()? as usize;
        let mut presses = Vec::with_capacity(n_presses);
        for _ in 0..n_presses {
            presses.push(r.u32()?);
        }
        self.input.restore_queue(presses);
        // Park state.
        self.park = if r.bool()? {
            Some(Park {
                reason: park_reason_from_idx(r.u8()?)?,
                ip: r.pointer()?,
            })
        } else {
            None
        };
        self.stmt_start = r.u64()? as usize;
        self.stashed_mes_name = if r.bool()? { Some(r.bytes()?) } else { None };
        let n_overlay = r.u64()? as usize;
        self.save_overlay.clear();
        for _ in 0..n_overlay {
            let name = r.string()?;
            let data = r.bytes()?;
            self.save_overlay.insert(name, data);
        }
        let n_writes = r.u64()? as usize;
        self.save_writes.clear();
        for _ in 0..n_writes {
            let name = r.string()?;
            let data = r.bytes()?;
            self.save_writes.push((name, data));
        }
        // Animation checkpoint state (must match save_state's order).
        self.cur_cg_name = if r.bool()? { Some(r.string()?) } else { None };
        self.cur_data_name = if r.bool()? { Some(r.string()?) } else { None };
        self.saved_cg_name = if r.bool()? { Some(r.string()?) } else { None };
        self.saved_data_name = if r.bool()? { Some(r.string()?) } else { None };
        for b in self.saved_anim_running.iter_mut() {
            *b = r.bool()?;
        }
        self.check_cursor_start = r.u32()?;
        self.check_cursor_wait = r.u32()?;
        self.check_cursor_base_x = r.u16()?;
        self.check_cursor_base_y = r.u16()?;
        self.cursor_x = r.u16()?;
        self.cursor_y = r.u16()?;
        self.cursor_loaded = r.bool()?;
        self.cursor_visible = r.bool()?;
        self.cursor_current = r.u16()?;
        self.cursor_nr_frames = r.u32()?;
        self.cursor_animating = r.bool()?;
        self.rng_state = r.u32()?;
        self.clock_ms = r.u32()?;
        self.steps = r.u64()?;
        self.pending_wait = if r.bool()? { Some(r.u32()?) } else { None };
        self.pending_fade = if r.bool()? {
            let mut start = [[0u8; 4]; 256];
            for entry in start.iter_mut() {
                let bytes = r.bytes()?;
                entry.copy_from_slice(&bytes);
            }
            let n_target = r.u64()? as usize;
            let mut target = Vec::with_capacity(n_target);
            for _ in 0..n_target {
                let bytes = r.bytes()?;
                let mut entry = [0u8; 4];
                entry.copy_from_slice(&bytes);
                target.push(entry);
            }
            let start_t = r.u32()?;
            let ms = r.u32()?;
            Some((start, target, start_t, ms))
        } else {
            None
        };
        r.finish()?;
        Ok(())
    }

    /// C `savedata_write` via `open_save`: a missing file is created
    /// zero-filled (`create_save`), then `src` lands at file offset `off`.
    /// The whole file goes on the write queue for the host to persist.
    fn savedata_write(&mut self, name: &str, off: usize, src: &[u8]) {
        let mut file = self.save_file(name).unwrap_or_else(|| vec![0u8; MEM16_SIZE]);
        if file.len() < off + src.len() {
            // C's `fwrite` past EOF extends the file.
            file.resize(off + src.len(), 0);
        }
        file[off..off + src.len()].copy_from_slice(src);
        self.save_overlay.insert(name.to_string(), file.clone());
        self.save_writes.push((name.to_string(), file));
    }

    /// `yuno_savedata` function 0 (`savedata_resume_load`): load the whole
    /// mem16 area, re-point the system tables, reload the MES the save
    /// names and raise FLAG_RETURN — C resumes the game exactly where the
    /// save was taken. A missing file warns and stops here (C would read
    /// zeros and then fail to load the empty MES name).
    fn savedata_resume_load(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let Some(data) = self.save_file(&name) else {
            self.warn(format!("Failed to open save file \"{}\"", name));
            return Ok("OK (save missing, warned)");
        };
        let n = data.len().min(MEM16_SIZE);
        self.mem.slice_mut(0, n).map(|d| d.copy_from_slice(&data[..n])).ok_or_else(oob_err)?;
        // C: `game->mem_restore()`, then `vm_load_mes(mem_mes_name())`,
        // then `vm_flag_on(FLAG_RETURN)`.
        self.mem.restore_yuno();
        let mes = self.mem.mes_name();
        self.load_mes(&mes)?;
        self.flag_set(flag::RETURN);
        Ok("OK (resumed)")
    }

    /// `yuno_savedata` function 1 (`savedata_resume_save`): write the whole
    /// mem16 area to the save file.
    fn savedata_resume_save(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let src = self.mem.slice(0, MEM16_SIZE).ok_or_else(oob_err)?.to_vec();
        self.savedata_write(&name, 0, &src);
        Ok("OK (saved)")
    }

    /// `yuno_savedata` function 3 (`savedata_save`): save the mem16 area
    /// from `VAR4_OFF` on — "save except mes name".
    fn savedata_save(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let src = self
            .mem
            .slice(VAR4_OFF as i64, MEM16_SIZE - VAR4_OFF)
            .ok_or_else(oob_err)?
            .to_vec();
        self.savedata_write(&name, VAR4_OFF, &src);
        Ok("OK (saved)")
    }

    /// `yuno_savedata` function 5 (`savedata_save_var4`): write just the
    /// var4 flag area to the save file.
    fn savedata_save_var4(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let src = self.mem.slice(VAR4_OFF as i64, VAR4_SIZE).ok_or_else(oob_err)?.to_vec();
        self.savedata_write(&name, VAR4_OFF, &src);
        Ok("OK (saved)")
    }

    /// `yuno_savedata` function 6 (`savedata_save_union_var4`): OR the
    /// current var4 flags into the file's var4 region and write it back —
    /// flags accumulate across saves. A missing or short file warns and
    /// writes nothing, as C's failed `fread` does.
    fn savedata_save_union_var4(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let Some(mut file) = self.save_file(&name) else {
            self.warn(format!("Failed to open save file \"{}\"", name));
            return Ok("OK (save missing, warned)");
        };
        if file.len() < VAR4_OFF + VAR4_SIZE {
            self.warn(format!(
                "Save file \"{}\" is too short for var4 union",
                name
            ));
            return Ok("OK (save truncated, warned)");
        }
        let src = self.mem.slice(VAR4_OFF as i64, VAR4_SIZE).ok_or_else(oob_err)?.to_vec();
        for i in 0..VAR4_SIZE {
            file[VAR4_OFF + i] |= src[i];
        }
        self.save_overlay.insert(name.clone(), file.clone());
        self.save_writes.push((name, file));
        Ok("OK (saved)")
    }

    /// `yuno_savedata` function 8 (`savedata_save_var4_slice`): write the
    /// inclusive var4 slice [from, to] to the file. C returns silently when
    /// from > to.
    fn savedata_save_var4_slice(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let from = self.expr_param(p, 2)?;
        let to = self.expr_param(p, 3)?;
        if from > to {
            return Ok("OK (empty slice)");
        }
        let name = format!("FLAG{:02}", slot);
        let off = VAR4_OFF + from as usize;
        let size = (to - from + 1) as usize;
        let src = self.mem.slice(off as i64, size).ok_or_else(oob_err)?.to_vec();
        self.savedata_write(&name, off, &src);
        Ok("OK (saved)")
    }

    /// `yuno_savedata` function 9 (`savedata_copy`): copy one save file to
    /// another (src = params[1], dst = params[2]). A missing source warns
    /// and copies nothing.
    fn savedata_copy(&mut self, p: &ParamList) -> R<&'static str> {
        let src_slot = self.expr_param(p, 1)?;
        let dst_slot = self.expr_param(p, 2)?;
        let src_name = format!("FLAG{:02}", src_slot);
        let dst_name = format!("FLAG{:02}", dst_slot);
        let Some(data) = self.save_file(&src_name) else {
            self.warn(format!("Failed to open save file \"{}\"", src_name));
            return Ok("OK (save missing, warned)");
        };
        let mut file = vec![0u8; MEM16_SIZE];
        let n = data.len().min(MEM16_SIZE);
        file[..n].copy_from_slice(&data[..n]);
        self.save_overlay.insert(dst_name.clone(), file.clone());
        self.save_writes.push((dst_name, file));
        Ok("OK (copied)")
    }

    /// `yuno_savedata` function 11 (`yuno_savedata_load_jewel_save`): the
    /// jewel-save partial load — MES name, var4[18]/[21]/[29], var4[50..90]
    /// and var4[150..2000] come from the file; then the system tables are
    /// re-pointed, the save's MES reloaded and FLAG_RETURN raised. C reads
    /// into an uninitialized buffer; short files here copy only what the
    /// file has (the rest of the buffer stays zero).
    fn savedata_load_jewel(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let Some(data) = self.save_file(&name) else {
            self.warn(format!("Failed to open save file \"{}\"", name));
            return Ok("OK (save missing, warned)");
        };
        if data.len() < VAR4_OFF + VAR4_SIZE {
            self.warn(format!(
                "Save file \"{}\" is too short for jewel save",
                name
            ));
            return Ok("OK (save truncated, warned)");
        }
        // MES name: first MES_NAME_SIZE bytes.
        self.mem
            .slice_mut(0, MES_NAME_SIZE)
            .map(|d| d.copy_from_slice(&data[..MES_NAME_SIZE]))
            .ok_or_else(oob_err)?;
        // var4[18], var4[21], var4[29] individually.
        for i in [18usize, 21, 29] {
            let v = data[VAR4_OFF + i];
            self.mem
                .slice_mut((VAR4_OFF + i) as i64, 1)
                .map(|d| d[0] = v)
                .ok_or_else(oob_err)?;
        }
        // var4[50..90] and var4[150..2000]: the jewel ranges.
        for (lo, hi) in [(50usize, 90), (150, 2000)] {
            self.mem
                .slice_mut((VAR4_OFF + lo) as i64, hi - lo)
                .map(|d| d.copy_from_slice(&data[VAR4_OFF + lo..VAR4_OFF + hi]))
                .ok_or_else(oob_err)?;
        }
        self.mem.restore_yuno();
        let mes = self.mem.mes_name();
        self.load_mes(&mes)?;
        self.flag_set(flag::RETURN);
        Ok("OK (jewel save loaded)")
    }

    /// `yuno_savedata` function 12 (`yuno_savedata_save_jewel_save`): read
    /// the file's first VAR4_OFF+VAR4_SIZE bytes, replace the MES name with
    /// the stashed one and the two jewel var4 ranges with the current ones,
    /// and write the buffer back. A missing file reads as zeros, like C's
    /// `create_save`.
    fn savedata_save_jewel(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let mut buf = self.save_file(&name).unwrap_or_else(|| vec![0u8; MEM16_SIZE]);
        buf.resize(VAR4_OFF + VAR4_SIZE, 0);
        // MES name: the stashed name (Util.function[11]).
        let mut mes_name = self.stashed_mes_name.clone().unwrap_or_default();
        mes_name.resize(MES_NAME_SIZE, 0);
        buf[..MES_NAME_SIZE].copy_from_slice(&mes_name);
        // Jewel var4 ranges: current memory into the buffer. Copy out first
        // — `savedata_write` needs &mut self.
        let mut patch: Vec<(usize, Vec<u8>)> = Vec::new();
        for (lo, hi) in [(50usize, 90), (150, 2000)] {
            let start = VAR4_OFF + lo;
            if let Some(d) = self.mem.slice(start as i64, hi - lo) {
                patch.push((start, d.to_vec()));
            }
        }
        for (start, bytes) in patch {
            buf[start..start + bytes.len()].copy_from_slice(&bytes);
        }
        self.savedata_write(&name, 0, &buf);
        Ok("OK (jewel save saved)")
    }

    /// `yuno_savedata` function 13 (`savedata_set_mes_name`): write the MES
    /// name (NUL-terminated) at the front of the save file.
    fn savedata_set_mes_name(&mut self, p: &ParamList) -> R<&'static str> {
        let slot = self.expr_param(p, 1)?;
        let name = format!("FLAG{:02}", slot);
        let mes = self.str_param(p, 2)?;
        let mut bytes = mes.as_bytes().to_vec();
        bytes.push(0); // C: `strlen(mes_name) + 1` bytes.
        self.savedata_write(&name, 0, &bytes);
        Ok("OK (mes name set)")
    }

    /// `yuno_load_image` (`src/yuno.c`): `_sys_load_image(name, dst_surface, 8)`.
    fn load_image(&mut self, p: &ParamList) -> R<&'static str> {
        let name = self.str_param(p, 0)?;
        let dst = self.sv16(sys16::DST_SURFACE) as u32;
        self.load_cg(&name, dst, 8)
    }

    /// `_sys_load_image` (`src/sys.c`): copy the named CG into file_data at
    /// `cg_offset`, decode it, draw it onto surface `dst` (x/w scaled by
    /// `x_mult`) and load its palette. Records the name as the current CG
    /// asset (`asset_cg_name`, `src/asset.c`) for `Util.save_animation`.
    fn load_cg(&mut self, name: &str, dst: u32, x_mult: u32) -> R<&'static str> {
        let Some(data) = self.files.cg(name) else {
            self.warn(format!("Failed to load CG \"{}\"", name));
            return Ok("OK (CG missing, warned)");
        };
        // `_asset_cg_load` (`src/asset.c`): remember the loaded CG's name.
        self.cur_cg_name = Some(name.to_string());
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
            self.set_sv16(sys16::CG_X, cg.x / x_mult as u16);
            self.set_sv16(sys16::CG_Y, cg.y);
            self.set_sv16(sys16::CG_W, cg.width / x_mult as u16);
            self.set_sv16(sys16::CG_H, cg.height);
            // `gfx_draw_cg`: blit the image's index pixels verbatim; the
            // palette only becomes visible on the next SYS 9.
            let dst_i = self.gfx_surface(dst);
            if !self
                .graphics
                .draw_cg(dst_i, cg.x as i32, cg.y as i32, cg.width, cg.height, &cg.pixels)
            {
                self.warn(format!(
                    "CG \"{}\" does not fit surface {}",
                    name, dst_i
                ));
            }
        }
        if self.flag_on(flag::LOAD_PALETTE) {
            // `_sys_load_image`: copy the image palette into memory.palette
            // (256 x BGR0); the display palette updates on the next SYS 9.
            let mut buf = [0u8; 256 * 4];
            for (i, c) in cg.palette.iter().enumerate() {
                buf[i * 4..i * 4 + 4].copy_from_slice(c);
            }
            self.mem
                .slice_mut(PALETTE_OFF as i64, buf.len())
                .map(|d| d.copy_from_slice(&buf))
                .ok_or_else(oob_err)?;
        }
        Ok("OK (CG drawn)")
    }

    /// `classics_palette` functions 1-2 (`palette_crossfade1/2` in
    /// `src/classics.c`): crossfade the display palette to `memory.palette`,
    /// or to a uniform RGB (`check_rgb_param` decoding), over
    /// `(t & 0xf) * 240` ms. C `_gfx_palette_crossfade_colors` in `src/gfx.c`
    /// interpolates every channel from the display palette as it stands at
    /// fade start toward the target once per `FADE_FRAME_TIME` (16 ms) frame,
    /// pumping `vm_peek` between frames, then snaps to the target. The port
    /// mirrors that with `wait_real` slices so the host renders mid-fade
    /// frames; a budget park mid-fade resumes from `pending_fade`.
    fn palette_crossfade(&mut self, t: u32, uniform: bool, color: u32) -> R<&'static str> {
        let ms = (t & 0xf).wrapping_mul(240);
        let target: Vec<[u8; 4]> = if uniform {
            let r = (((color >> 4) & 0xf) * 17) as u8;
            let g = (((color >> 8) & 0xf) * 17) as u8;
            let b = ((color & 0xf) * 17) as u8;
            vec![[b, g, r, 0]; 256]
        } else {
            let mut pal = vec![[0u8; 4]; 256];
            for i in 0..256usize {
                let s = self
                    .mem
                    .slice((PALETTE_OFF + i * 4) as i64, 4)
                    .ok_or_else(oob_err)?;
                pal[i] = [s[0], s[1], s[2], s[3]];
            }
            pal
        };
        // C interpolates from the display palette as it stands at fade start
        // (`_gfx_palette_crossfade` copies it into `gfx.palette` first); keep
        // that snapshot, the target and the start time across a budget park
        // so a re-dispatched statement continues mid-fade.
        let (start, target, start_t, ms) = match self.pending_fade.take() {
            Some(s) if s.3 == ms => s,
            _ => (self.graphics.palette.clone(), target, (self.now_ms)(), ms),
        };
        self.pending_fade = Some((start.clone(), target.clone(), start_t, ms));
        loop {
            let elapsed = (self.now_ms)().wrapping_sub(start_t);
            if elapsed >= ms {
                break;
            }
            let rate = elapsed as f32 / ms as f32;
            for i in 0..256 {
                for ch in 0..3 {
                    // C `u8_interp` (src/gfx.c): int d = b - a;
                    // return a + d * rate — float math, truncated to u8.
                    let a = start[i][ch] as f32;
                    let b = target[i][ch] as f32;
                    self.graphics.palette[i][ch] = (a + (b - a) * rate) as u8;
                }
            }
            // C pumps `vm_peek` then `SDL_Delay(FADE_FRAME_TIME)` per frame;
            // `wait_real` pumps the animation the same way and parks at the
            // run budget so the host renders intermediate palettes.
            self.anim_execute();
            self.wait_real(16)?;
        }
        // C snaps to the target after the loop.
        for i in 0..256 {
            self.graphics.palette[i] = target[i];
        }
        self.pending_fade = None;
        Ok("OK")
    }

    /// Run an image effect: the `gfx_*` dissolve loops of `src/effect.c`,
    /// reached from `util_blink_fade` / `util_fade` / `util_copy_progressive`
    /// / `util_fade_progressive` in `src/yuno.c`. C runs each effect as a
    /// loop of pixel steps with `transition_update` between them — pump
    /// `vm_peek`, then wait a few ms of real time — so the host renders the
    /// dissolve as it progresses. The port mirrors that with `anim_execute` +
    /// `wait_real` per step. A budget park inside `wait_real` re-dispatches
    /// this statement; the stashed `(kind, step)` makes it re-apply the one
    /// idempotent step it was on and carry on rather than restart, the shape
    /// `palette_crossfade` already uses (docs §7).
    fn run_image_effect(&mut self, effect: Effect) -> R<&'static str> {
        // C's gfx_* entry points clip first and warn "Invalid ..." without
        // drawing when nothing would be visible.
        if !effect.valid(&self.graphics) {
            return Ok("OK (clipped away)");
        }
        let kind = effect.kind();
        let total = effect.total_steps(&self.graphics);
        let step_ms = effect.step_ms();
        // Resume where a budget park left off; otherwise start at step 0.
        let resume = match self.pending_effect.take() {
            Some((k, s)) if k == kind => s,
            _ => 0,
        };
        let mut step = resume;
        while step < total {
            effect.apply(&mut self.graphics, step);
            // Stash before waiting: a park here re-dispatches onto this step,
            // which `apply` repeats idempotently.
            self.pending_effect = Some((kind, step));
            // C `transition_update`: mark the surface dirty (the port
            // redraws it each frame anyway), pump animation, wait step_ms.
            self.anim_execute();
            self.wait_real(step_ms)?;
            step += 1;
        }
        self.pending_effect = None;
        Ok("OK")
    }

    /// `classics_palette` function 0: set the 256-colour display palette from
    /// `memory.palette`, or from a 12-bit RGB value when a colour parameter
    /// is given (`check_rgb_param`: r = bits 4-7, g = bits 8-11, b = bits 0-3,
    /// each scaled 0-15 to 0-255).
    fn palette_set(&mut self, p: &ParamList) -> R<()> {
        if p.params.len() > 1 {
            let c = self.expr_param(p, 1)?;
            let r = (((c >> 4) & 0xf) * 17) as u8;
            let g = (((c >> 8) & 0xf) * 17) as u8;
            let b = ((c & 0xf) * 17) as u8;
            for entry in self.graphics.palette.iter_mut() {
                *entry = [b, g, r, 0];
            }
            return Ok(());
        }
        for i in 0..256usize {
            let s = self
                .mem
                .slice((PALETTE_OFF + i * 4) as i64, 4)
                .ok_or_else(oob_err)?;
            self.graphics.palette[i] = [s[0], s[1], s[2], s[3]];
        }
        Ok(())
    }

    /// `gfx_get_surface` semantics: an invalid surface index warns and falls
    /// back to surface 0 (`src/gfx.c`).
    fn gfx_surface(&mut self, i: u32) -> usize {
        let resolved = self.graphics.resolve_surface(i as usize);
        if resolved != i as usize {
            self.warn(format!("Invalid surface index: {}", i));
        }
        resolved
    }

    /// Read an (x, y, bottom-right-x, bottom-right-y) quad and return the
    /// pixel extent: C computes `w = (br_x - x) + 1`, `h = (br_y - y) + 1`.
    fn graphics_corner_params(&mut self, p: &ParamList, i: usize) -> R<(i32, i32, i32, i32)> {
        let x = self.expr_param(p, i)? as i32;
        let y = self.expr_param(p, i + 1)? as i32;
        let br_x = self.expr_param(p, i + 2)? as i32;
        let br_y = self.expr_param(p, i + 3)? as i32;
        Ok((x, y, br_x - x + 1, br_y - y + 1))
    }

    /// Read copy-style parameters: (src_x, src_y, src_w, src_h, src_i,
    /// dst_x, dst_y, dst_i).
    fn graphics_rect_params(
        &mut self,
        p: &ParamList,
        i: usize,
    ) -> R<(i32, i32, i32, i32, u32, i32, i32, u32)> {
        let (sx, sy, sw, sh) = self.graphics_corner_params(p, i)?;
        let src_i = self.expr_param(p, i + 4)?;
        let dx = self.expr_param(p, i + 5)? as i32;
        let dy = self.expr_param(p, i + 6)? as i32;
        let dst_i = self.expr_param(p, i + 7)?;
        Ok((sx, sy, sw, sh, src_i, dx, dy, dst_i))
    }

    /// `yuno_graphics` (SYS 10, `src/yuno.c`): System.Graphics functions.
    /// YU-NO passes x coordinates in 8-pixel cells (each `x * 8`), y in
    /// pixels, and rectangles as (start, bottom-right) corners.
    fn sys_graphics(&mut self, p: &ParamList) -> R<&'static str> {
        let func = self.expr_param(p, 0)?;
        let dst_surface = self.sv16(sys16::DST_SURFACE) as u32;
        match func {
            0 | 3 | 20 => {
                // copy / copy_swap / copy_progressive
                let (sx, sy, sw, sh, src_i, dx, dy, dst_i) = self.graphics_rect_params(p, 1)?;
                let (src, dst) = (self.gfx_surface(src_i), self.gfx_surface(dst_i));
                let ok = match func {
                    3 => self.graphics.copy_swap(sx * 8, sy, sw * 8, sh, src, dx * 8, dy, dst),
                    // C: gfx_copy_progressive reveals rows centre-outwards
                    // while transitions run; the port copies immediately —
                    // same final state, no mid-transition frames. Recorded
                    // in docs/mes-format.md section 7.
                    _ => self.graphics.copy(sx * 8, sy, sw * 8, sh, src, dx * 8, dy, dst),
                };
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            1 => {
                // copy_masked
                let (sx, sy, sw, sh, src_i, dx, dy, dst_i) = self.graphics_rect_params(p, 1)?;
                let mask = self.sv16(sys16::MASK_COLOR) as u8;
                let (src, dst) = (self.gfx_surface(src_i), self.gfx_surface(dst_i));
                let ok = self
                    .graphics
                    .copy_masked(sx * 8, sy, sw * 8, sh, src, dx * 8, dy, dst, mask);
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            2 => {
                // fill_bg: gfx_text_fill with the text background index
                let (x, y, w, h) = self.graphics_corner_params(p, 1)?;
                let dst = self.gfx_surface(dst_surface);
                let ok = self.graphics.fill(dst, x * 8, y, w * 8, h, self.graphics.text_bg);
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            4 => {
                // swap_bg_fg: gfx_text_swap_colors between the text indices
                let (x, y, w, h) = self.graphics_corner_params(p, 1)?;
                let dst = self.gfx_surface(dst_surface);
                let (bg, fg) = (self.graphics.text_bg, self.graphics.text_fg);
                let ok = self.graphics.swap_colors(dst, x * 8, y, w * 8, h, bg, fg);
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            5 => {
                // compose: bg rect copied, then fg rect masked on top
                let fg_x = self.expr_param(p, 1)? as i32;
                let fg_y = self.expr_param(p, 2)? as i32;
                let fg_br_x = self.expr_param(p, 3)? as i32;
                let fg_br_y = self.expr_param(p, 4)? as i32;
                let fg_i = self.expr_param(p, 5)?;
                let bg_x = self.expr_param(p, 6)? as i32;
                let bg_y = self.expr_param(p, 7)? as i32;
                let bg_i = self.expr_param(p, 8)?;
                let dst_x = self.expr_param(p, 9)? as i32;
                let dst_y = self.expr_param(p, 10)? as i32;
                let dst_i = self.expr_param(p, 11)?;
                let mask = self.sv16(sys16::MASK_COLOR) as u8;
                let (fg_s, bg_s, dst_s) = (
                    self.gfx_surface(fg_i),
                    self.gfx_surface(bg_i),
                    self.gfx_surface(dst_i),
                );
                let ok = self.graphics.compose(
                    fg_x * 8,
                    fg_y,
                    (fg_br_x - fg_x + 1) * 8,
                    fg_br_y - fg_y + 1,
                    fg_s,
                    bg_x * 8,
                    bg_y,
                    bg_s,
                    dst_x * 8,
                    dst_y,
                    dst_s,
                    mask,
                );
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            6 => {
                // invert_colors: index ^= 0xF within the rect
                let (x, y, w, h) = self.graphics_corner_params(p, 1)?;
                let dst = self.gfx_surface(dst_surface);
                let ok = self.graphics.invert_colors(dst, x * 8, y, w * 8, h);
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            f => err(format!("System.Image.function[{}] not implemented", f)),
        }
    }

    /// `_sys_get_cursor_segment` (`src/sys.c`): scan 10-byte entries in
    /// `file_data` (id, x_left, y_top, x_right, y_bot); store the id of the
    /// entry containing (x, y) in `var16[18]`. `0xffff` id ends the table;
    /// reading past the buffer warns and stores 0.
    fn cursor_segment_lookup(&mut self, x: u32, y: u32, off: u32) -> R<&'static str> {
        let mut a = off as usize;
        let end = FILE_DATA_SIZE - 10;
        while a < end {
            let base = (FILE_DATA_OFF + a) as i64;
            let id = self.mem.get16(base).ok_or_else(oob_err)?;
            if id == 0xffff {
                self.mem.set_var16(18, 0xffff).ok_or_else(oob_err)?;
                return Ok("OK (end of table)");
            }
            let xl = self.mem.get16(base + 2).ok_or_else(oob_err)? as u32;
            let yt = self.mem.get16(base + 4).ok_or_else(oob_err)? as u32;
            let xr = self.mem.get16(base + 6).ok_or_else(oob_err)? as u32;
            let yb = self.mem.get16(base + 8).ok_or_else(oob_err)? as u32;
            if x >= xl && x <= xr && y >= yt && y <= yb {
                self.mem.set_var16(18, id).ok_or_else(oob_err)?;
                return Ok("OK");
            }
            a += 10;
        }
        self.warn("Read past end of buffer in System.check_cursor_pos");
        self.mem.set_var16(18, 0).ok_or_else(oob_err)?;
        Ok("OK (past end, warned)")
    }

    /// `sys_farcall`: run code at an absolute memory address, then restore the ip.
    fn farcall(&mut self, addr: u32) -> R<()> {
        if addr as usize >= MEMORY_SIZE {
            return err("Tried to farcall to invalid address");
        }
        // Divergence: a menu-dispatch farcall whose segment index (var16[18])
        // is 0 lands on the calling procedure itself (`menu_entry_addresses[0]`
        // is the dispatcher). C would recurse until its stack dies; the port
        // suppresses the self-call with a warning instead (recorded in
        // docs/mes-format.md section 7).
        if addr as usize == self.ip.code {
            self.warn("Suppressed self-farcall (menu dispatch without hover segment)");
            return Ok(());
        }
        // Divergence: C recurses natively per farcall and would die on its
        // stack for runaway script recursion. Cap the depth and fail
        // cleanly instead (recorded in docs/mes-format.md section 7).
        if self.call_stack.len() >= MAX_CALL_DEPTH {
            return err(format!(
                "Call depth limit of {} exceeded (farcall to {:#x})",
                MAX_CALL_DEPTH, addr
            ));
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
            // C (`util_delay`, `src/yuno.c`) spins `vm_peek` +
            // `vm_timer_tick` in <=15 ms chunks, so animations advance while
            // the wait runs. The port waits real time via `wait_real`, which
            // pumps the animation each pass (docs §7).
            YunoUtil::Delay => {
                let ticks = self.expr_param(p, 1)?;
                let duration = ticks.wrapping_mul(15);
                self.wait_real(duration)?;
                Ok("OK (waited)")
            }
            // C (`util_wait_until`, `src/yuno.c`) is a do-while against a
            // real-time timer: it pumps `vm_peek`, checks ACTIVATE then
            // CANCEL, and `vm_timer_tick`s 16 ms at a time until `stop` —
            // running the body once even when the stop time has passed. A
            // press fires procedure 110 (ACTIVATE) or 111 (CANCEL) and ends
            // the wait early; that is how cutscenes are skipped. The port
            // checks its edge-triggered queue between 16 ms wait slices.
            // `util_wait_until2` ignores input in C too.
            YunoUtil::WaitUntil | YunoUtil::WaitUntil2 => {
                if util == YunoUtil::WaitUntil
                    && (self.procedures[110].is_none() || self.procedures[111].is_none())
                {
                    return err("procedures 110-111 not defined in Util.wait_until");
                }
                let stop = self.expr_param(p, 1)?;
                loop {
                    self.anim_execute();
                    if util == YunoUtil::WaitUntil {
                        // C re-checks ACTIVATE before CANCEL every tick.
                        if self.input.take(crate::input::ACTIVATE) {
                            self.call_procedure(110)?;
                            return Ok("OK (skipped on activate)");
                        }
                        if self.input.take(crate::input::CANCEL) {
                            self.call_procedure(111)?;
                            return Ok("OK (skipped on cancel)");
                        }
                    }
                    let now = (self.now_ms)();
                    let remaining = stop.wrapping_sub(now) as i32;
                    if remaining <= 0 {
                        break;
                    }
                    self.wait_real((remaining as u32).min(16))?;
                }
                Ok("OK (waited)")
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
            // C `util_bgm_is_playing` (`src/yuno.c`): var16[18] =
            // audio_is_playing(BGM).
            YunoUtil::BgmIsPlaying => {
                let playing = self.audio.is_playing(CH_BGM, (self.now_ms)());
                self.mem.set_var16(18, playing as u16).ok_or_else(oob_err)?;
                Ok("OK")
            }
            // C `util_se_is_playing`: var16[18] = audio_is_playing(SE0).
            YunoUtil::SeIsPlaying => {
                let playing = self.audio.is_playing(CH_SE0, (self.now_ms)());
                self.mem.set_var16(18, playing as u16).ok_or_else(oob_err)?;
                Ok("OK")
            }
            // C `util_anim_save_running` (`src/yuno.c`): reports whether
            // streams 0-9 are running in var16[18]; the per-stream flags it
            // also stores feed Util.restore_animation, which is not ported.
            YunoUtil::AnimSaveRunning => {
                // C `util_anim_save_running` (`src/yuno.c`): record which of
                // the first 10 streams are running; `Util.restore_animation`
                // restarts exactly those.
                let mut running = false;
                for i in 0..10 {
                    let r = self.anim.stream_running(i as u32);
                    self.saved_anim_running[i] = r;
                    running |= r;
                }
                self.mem.set_var16(18, running as u16).ok_or_else(oob_err)?;
                Ok("OK")
            }
            // C `util_anim_running`: var16[18] = anim_running().
            YunoUtil::AnimRunning => {
                let running = self.anim.running();
                self.mem.set_var16(18, running as u16).ok_or_else(oob_err)?;
                Ok("OK")
            }
            // C `util_bgm_is_fading` (`src/yuno.c`): var32[13] =
            // audio_is_fading(BGM).
            YunoUtil::BgmIsFading => {
                let fading = self.audio.is_fading(CH_BGM, (self.now_ms)());
                self.mem.set_var32(13, fading as u32).ok_or_else(oob_err)?;
                Ok("OK")
            }
            YunoUtil::GetTextColors => Ok("STUB: text colors not tracked"),
            // C `util_warn_unimplemented` (src/sys.c) warns and returns; the
            // run must continue, not fail.
            YunoUtil::WarnUnimplemented => Ok("STUB: C only warns (not implemented)"),
            // Ported from `util_invert_colors` in `src/yuno.c`: the same
            // `gfx_invert_colors` as SYS 10 function 6, on surface 0. The
            // params are raw pixels here — unlike SYS 10, C does not scale
            // them by 8.
            YunoUtil::InvertColors => {
                let (x, y, w, h) = self.graphics_corner_params(p, 1)?;
                let dst = self.gfx_surface(0);
                let ok = self.graphics.invert_colors(dst, x, y, w, h);
                Ok(if ok { "OK (colors inverted)" } else { "OK (clipped away)" })
            }
            // Ported from `util_blink_fade` in `src/yuno.c`: no parameters,
            // fills the background rect with colour 7 then clears it inward
            // (`gfx_blink_fade(64, 0, 512, 288, 0)`).
            YunoUtil::BlinkFade => self.run_image_effect(Effect::BlinkFade),
            // Ported from `util_fade` in `src/yuno.c`: x/w are in 8-pixel
            // cells (C scales them by 8) while y/h are pixels; the down flag
            // picks `gfx_fade_down` vs `gfx_fade_right`, and the src flag
            // selects surface 2 as the dissolve source or -1 (fade to black).
            YunoUtil::Fade => {
                let (x, y, w, h) = self.graphics_corner_params(p, 1)?;
                let dst_raw = self.expr_param(p, 5)?;
                let down = self.expr_param(p, 6)? == 1;
                let use_src = self.expr_param(p, 7)? != 0;
                let src = if use_src {
                    Some(self.gfx_surface(2))
                } else {
                    None
                };
                let dst_i = self.gfx_surface(dst_raw);
                let effect = if down {
                    Effect::FadeDown { dst_i, src, x: x * 8, y, w: w * 8, h }
                } else {
                    Effect::FadeRight { dst_i, src, x: x * 8, y, w: w * 8, h }
                };
                self.run_image_effect(effect)
            }
            // Ported from `util_copy_progressive` in `src/yuno.c`: reveal the
            // pre-rendered surface 2 over `dst_i` (`gfx_copy_progressive(64,
            // 0, 512, 288, 2, 64, 0, dst_i)`).
            YunoUtil::CopyProgressive => {
                let dst_raw = self.expr_param(p, 1)?;
                let dst_i = self.gfx_surface(dst_raw);
                self.run_image_effect(Effect::CopyProgressive { dst_i })
            }
            // Ported from `util_fade_progressive` in `src/yuno.c`: wipe the
            // background rect to colour 0 (`gfx_fade_progressive(64, 0, 512,
            // 288, dst_i)`).
            YunoUtil::FadeProgressive => {
                let dst_raw = self.expr_param(p, 1)?;
                let dst_i = self.gfx_surface(dst_raw);
                self.run_image_effect(Effect::FadeProgressive { dst_i })
            }
            // Ported from `util_copy` in `src/yuno.c`: a plain `gfx_copy` of
            // the raw-pixel rect (no 8x scaling, unlike SYS 10).
            YunoUtil::Copy => {
                let (sx, sy, sw, sh, src_i, dx, dy, dst_i) = self.graphics_rect_params(p, 1)?;
                let (src, dst) = (self.gfx_surface(src_i), self.gfx_surface(dst_i));
                let ok = self.graphics.copy(sx, sy, sw, sh, src, dx, dy, dst);
                Ok(if ok { "OK" } else { "OK (clipped away)" })
            }
            // Still stubbed: horizontal scaling and pixelation are not ported.
            YunoUtil::ScaleH | YunoUtil::Pixelate => Ok("STUB: image effect not ported"),
            // C `util_bgm_play` (`src/yuno.c`): MUSICMODE.MES forces the BGM
            // to full volume first — a previous fade-out can leave the music
            // room silent — then plays without the same-file check.
            // `audio_vol` is left alone, like C (it only tracks fades).
            YunoUtil::BgmPlay => {
                if self.mem.mes_name() == "MUSICMODE.MES" {
                    self.audio.set_volume(CH_BGM, 0, (self.now_ms)());
                }
                let name = self.str_param(p, 1)?;
                self.audio.play(CH_BGM, &name, false, (self.now_ms)());
                Ok("OK (bgm play)")
            }
            YunoUtil::SaveAnimation => {
                // C `util_save_animation` (`src/yuno.c`): stash the current
                // CG and data asset names; `Util.restore_animation` reloads
                // them.
                self.saved_cg_name = self.cur_cg_name.clone();
                self.saved_data_name = self.cur_data_name.clone();
                Ok("OK (animation saved)")
            }
            YunoUtil::CheckCursor => {
                // C `util_check_cursor` (`src/yuno.c`): waits until the mouse
                // cursor rests for `wait_t` ticks. On start it records the
                // cursor position; once the timer elapses var16[18] is set to 1
                // only if the cursor has not moved since — otherwise the timer
                // restarts. The host feeds the position in (set_cursor_pos);
                // C reads the hardware cursor (cursor_get_pos).
                if self.expr_param(p, 1)? == 0 {
                    self.check_cursor_start = self.clock_ms;
                    self.check_cursor_wait = self.expr_param(p, 2)?;
                    self.check_cursor_base_x = self.cursor_x;
                    self.check_cursor_base_y = self.cursor_y;
                    return Ok("OK (timer started)");
                }
                self.mem.set_var16(18, 0).ok_or_else(oob_err)?;
                if self.clock_ms < self.check_cursor_start.wrapping_add(self.check_cursor_wait) {
                    return Ok("OK (waiting)");
                }
                // Timer elapsed: did the cursor rest at the recorded spot?
                if self.cursor_x == self.check_cursor_base_x
                    && self.cursor_y == self.check_cursor_base_y
                {
                    self.mem.set_var16(18, 1).ok_or_else(oob_err)?;
                    return Ok("OK");
                }
                // Moved: restart the timer from the new position.
                self.check_cursor_start = self.clock_ms;
                self.check_cursor_base_x = self.cursor_x;
                self.check_cursor_base_y = self.cursor_y;
                Ok("OK (moved, timer restarted)")
            }
            YunoUtil::RestoreAnimation => {
                // C `util_restore_animation` (`src/yuno.c`): reload the
                // stashed CG and data file, then restart the streams that
                // were running at save time. VM_ERRORs when nothing saved.
                let (Some(cg_name), Some(data_name)) =
                    (self.saved_cg_name.clone(), self.saved_data_name.clone())
                else {
                    return err("No saved animation in Util.restore_animation");
                };
                let data_base = self.mem.sys32(sys32::DATA_OFFSET as i64).unwrap_or(0);
                // `_sys_load_image(saved_cg_name, 1, 8)`.
                self.load_cg(&cg_name, 1, 8)?;
                // `vm_load_data_file(saved_data_name, data_offset)`.
                self.load_data_file(&data_name, data_base as usize);
                for i in 0..10u32 {
                    if self.saved_anim_running[i as usize] {
                        // C: anim_init_stream(i, i) + anim_start(i). The data
                        // lives at file_data + data_offset, as in the Anim SYS.
                        self.anim
                            .init_stream(
                                i,
                                i,
                                (FILE_DATA_OFF as u32).wrapping_add(data_base),
                                &self.mem,
                            )
                            .map_err(anim_err)?;
                        self.anim.start(i).map_err(anim_err)?;
                    }
                }
                Ok("OK (animation restored)")
            }
            // Ported from `util_get_time` in `src/yuno.c`: a stopwatch.
            // Param 1 == 0 records the start tick; otherwise the elapsed
            // seconds go to var16[7] (hours), var16[12] (minutes) and
            // var16[18] (seconds). C's `uint32_t` subtraction wraps.
            YunoUtil::GetTime => {
                if self.expr_param(p, 1)? == 0 {
                    self.get_time_start = self.clock_ms;
                    return Ok("OK (start recorded)");
                }
                let elapsed = self.clock_ms.wrapping_sub(self.get_time_start) / 1000;
                self.mem.set_var16(7, (elapsed / 3600) as u16).ok_or_else(oob_err)?;
                self.mem.set_var16(12, ((elapsed % 3600) / 60) as u16).ok_or_else(oob_err)?;
                self.mem.set_var16(18, (elapsed % 60) as u16).ok_or_else(oob_err)?;
                Ok("OK")
            }
            YunoUtil::Yume => {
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
    use crate::audio::linear_gain;
    use crate::memory::{SYSVAR16_OFF as SV16, VAR16_OFF as V16};
    use std::collections::HashMap;

    /// In-memory `GameFiles`. Names are matched exactly.
    #[derive(Default)]
    struct MemFiles {
        mes: HashMap<String, Vec<u8>>,
        data: HashMap<String, Vec<u8>>,
        cg: HashMap<String, Vec<u8>>,
        saves: HashMap<String, Vec<u8>>,
    }

    impl GameFiles for MemFiles {
        fn mes(&mut self, name: &str) -> Option<Vec<u8>> {
            self.mes.get(name).cloned()
        }
        fn data(&mut self, name: &str) -> Option<Vec<u8>> {
            self.data.get(name).cloned()
        }
        fn cg(&mut self, name: &str) -> Option<Vec<u8>> {
            self.cg.get(name).cloned()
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

    /// Like [`vm_with`], but also registers CG and data files so the load
    /// paths (`load_cg`/`load_data_file`) find them.
    fn vm_with_files(
        scripts: &[(&str, Vec<u8>)],
        cgs: &[(&str, Vec<u8>)],
        data: &[(&str, Vec<u8>)],
    ) -> Vm {
        let mut files = MemFiles::default();
        for (name, bytes) in scripts {
            files.mes.insert(name.to_string(), bytes.clone());
        }
        for (name, bytes) in cgs {
            files.cg.insert(name.to_string(), bytes.clone());
        }
        for (name, bytes) in data {
            files.data.insert(name.to_string(), bytes.clone());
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

    // ---- wait_until skip (src/yuno.c: util_wait_until) ----

    /// A script defining procedures 110/111, the `Util.wait_until` skip
    /// handlers: 110 sets var16[20] = 110, 111 sets var16[21] = 111. Layout:
    /// DEF_PROC 110 (skip -> 14), body, DEF_PROC 111 (skip -> 28), body, END.
    fn skip_proc_script() -> Vec<u8> {
        let mut code = Vec::new();
        code.extend([0x14, 0x6e, 0xff]); // DEF_PROC 110
        code.extend(14u32.to_le_bytes()); // skip -> DEF_PROC 111
        code.extend([0x04, 0x14, 0xf1, 0x6e, 0x00, 0xff, 0x00]); // var16[20] = 110
        code.extend([0x14, 0x6f, 0xff]); // DEF_PROC 111
        code.extend(28u32.to_le_bytes()); // skip -> END
        code.extend([0x04, 0x15, 0xf1, 0x6f, 0x00, 0xff, 0x00]); // var16[21] = 111
        code.push(0x00); // END
        code
    }

    /// A VM that has run [`skip_proc_script`], so procedures 110/111 are live.
    fn skip_proc_vm() -> Vm {
        let mut vm = vm_with(&[("T.MES", skip_proc_script())]);
        vm.run_mes("T.MES").unwrap();
        vm
    }

    // C `util_wait_until` (`src/yuno.c`): ACTIVATE fires procedure 110 and
    // CANCEL procedure 111 during the wait, ending it early — the engine-side
    // cutscene skip. The port consumes the matching press from its queue.
    #[test]
    fn wait_until_fires_skip_procedures() {
        let mut vm = skip_proc_vm();
        let stop = (vm.now_ms)() + 10_000;
        let poll = ParamList { params: vec![VmParam::Expr(0), VmParam::Expr(stop)] };
        vm.push_input(crate::input::ACTIVATE);
        assert_eq!(
            vm.run_util(YunoUtil::WaitUntil, &poll).unwrap(),
            "OK (skipped on activate)"
        );
        assert_eq!(var16(&vm, 20), 110); // procedure 110 ran
        assert!(vm.input.is_empty()); // the press was consumed
        vm.push_input(crate::input::CANCEL);
        assert_eq!(
            vm.run_util(YunoUtil::WaitUntil, &poll).unwrap(),
            "OK (skipped on cancel)"
        );
        assert_eq!(var16(&vm, 21), 111); // procedure 111 ran
    }

    // C checks only ACTIVATE/CANCEL in the wait loop; other presses stay
    // queued for the script's next poll and the wait runs to completion.
    #[test]
    fn wait_until_ignores_other_presses() {
        let mut vm = skip_proc_vm();
        let stop = (vm.now_ms)() + 40;
        let poll = ParamList { params: vec![VmParam::Expr(0), VmParam::Expr(stop)] };
        vm.push_input(crate::input::UP);
        assert_eq!(vm.run_util(YunoUtil::WaitUntil, &poll).unwrap(), "OK (waited)");
        assert_eq!(vm.input.len(), 1); // UP still queued
        assert_eq!(var16(&vm, 20), 0); // neither skip proc ran
    }

    // C's `util_wait_until2` never checks input — no skip handlers there.
    #[test]
    fn wait_until2_ignores_presses() {
        let mut vm = skip_proc_vm();
        let stop = (vm.now_ms)() + 40;
        let poll = ParamList { params: vec![VmParam::Expr(0), VmParam::Expr(stop)] };
        vm.push_input(crate::input::ACTIVATE);
        assert_eq!(vm.run_util(YunoUtil::WaitUntil2, &poll).unwrap(), "OK (waited)");
        assert_eq!(vm.input.len(), 1);
    }

    // The browser flow: a long wait budget-parks mid-flight; a press queued
    // while parked is detected when the wait re-dispatches, skipping the
    // scene.
    #[test]
    fn wait_until_skips_press_queued_during_budget_park() {
        let mut vm = skip_proc_vm();
        let stop = (vm.now_ms)() + 5_000;
        let poll = ParamList { params: vec![VmParam::Expr(0), VmParam::Expr(stop)] };
        // A 1 ms budget: the wait parks almost immediately.
        vm.budget_deadline = Some((vm.now_ms)() + 1);
        let e = vm.run_util(YunoUtil::WaitUntil, &poll).unwrap_err();
        assert!(e.parked);
        // A press arrives while the host is between chunks.
        vm.push_input(crate::input::ACTIVATE);
        vm.budget_deadline = None;
        // The re-dispatched wait detects it and fires the skip handler.
        assert_eq!(
            vm.run_util(YunoUtil::WaitUntil, &poll).unwrap(),
            "OK (skipped on activate)"
        );
        assert_eq!(var16(&vm, 20), 110);
    }

    // ---- menu (src/menu.c) ----

    /// Assemble a script that defines menu procedures 32-39 with DEF_PROC and
    /// then runs 0x15 (MenuExec). `body32` is the ACTIVATE handler's body;
    /// procedure 38 (the init C calls before the loop) clears FLAG_MENU_RETURN
    /// so the loop waits instead of exiting at once; the rest are empty.
    /// After the menu: SET_VAR16 0 = 7, END.
    fn menu_script(body32: &[u8]) -> Vec<u8> {
        menu_script_with(body32, &[0x00]) // proc 39: END
    }

    /// Like [`menu_script`], but proc 39 ("update menu") gets `body39`.
    fn menu_script_with(body32: &[u8], body39: &[u8]) -> Vec<u8> {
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
            } else if p == 39 {
                code.extend_from_slice(body39);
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

    // Proc 39 ("update menu") sets var16[5] = 42. C calls it at the top of
    // every menu_exec loop iteration (`menu.c:96`), before the input check —
    // so it must have run by the time the loop first parks for input.
    #[test]
    fn menu_update_procedure_39_runs() {
        // SET_VAR16 5 = 42; END
        let body39: &[u8] = &[0x04, 0x05, 0xf1, 0x2a, 0x00, 0xff, 0x00, 0x00];
        let mut vm = vm_with(&[("T.MES", menu_script_with(BODY32_SETS_MENU_RETURN, body39))]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        assert_eq!(var16(&vm, 5), 42, "proc 39 did not run before the first park");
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

    // Two menus in one script. C clears `menu_initialized` when the menu loop
    // ends (`menu.c:121`), so the next `menu_define` restarts from a zeroed
    // entry table. Without that reset, menu A's entries linger and the next
    // menu farcalls a stale (overwritten) script address.
    #[test]
    fn menu_entries_do_not_linger_across_menus() {
        let mut code = Vec::new();
        let mut headers = Vec::new();
        for p in 32u8..40 {
            headers.push(code.len());
            code.push(0x14); // DEF_PROC
            code.push(p);
            code.push(0xFF);
            code.extend([0u8; 4]); // skip address, patched below
            if p == 32 {
                code.extend_from_slice(BODY32_SETS_MENU_RETURN);
            } else if p == 38 {
                code.extend_from_slice(BODY38_CLEARS_MENU_RETURN);
            } else {
                code.push(0x00); // END
            }
        }
        let menu_start = code.len();
        for (i, &h) in headers.iter().enumerate() {
            let target: u32 = if i + 1 < headers.len() {
                headers[i + 1] as u32
            } else {
                menu_start as u32
            };
            code[h + 3..h + 7].copy_from_slice(&target.to_le_bytes());
        }

        // menu A: defmenu 0, jump to its menu_exec
        code.push(0x10); // DEF_MENU
        code.push(0x02); // param: expression
        code.push(0xf1);
        code.push(0x00);
        code.push(0x00); // menu_no = 0
        code.push(0xff); // expression terminator
        code.push(0x00); // param-list terminator
        let menu_exec_a = code.len() + 4; // addr dword, then the 0x15
        code.extend_from_slice(&(menu_exec_a as u32).to_le_bytes());
        code.push(0x15); // MenuExec
        code.extend([0x04, 0x00, 0xf1, 0x07, 0x00, 0xff, 0x00]); // SET_VAR16 0 = 7

        // menu B: defmenu 1, jump to END (table only; no menu_exec needed)
        code.push(0x10);
        code.push(0x02);
        code.push(0xf1);
        code.push(0x01);
        code.push(0x00); // menu_no = 1
        code.push(0xff);
        code.push(0x00);
        let end_off = code.len() + 4; // addr dword, then END
        code.extend_from_slice(&(end_off as u32).to_le_bytes());
        code.push(0x00); // END

        let mut vm = vm_with(&[("T.MES", code)]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked, "menu A must wait");
        vm.push_input(crate::input::ACTIVATE);
        vm.tick().unwrap();

        // Menu B's defmenu reset the table: only its own entry survives.
        assert_eq!(vm.mem.get32((MENU_ADDR_OFF + 4) as i64).unwrap(), 0);
        assert_ne!(vm.mem.get32(MENU_ADDR_OFF as i64).unwrap(), 0);
        assert_eq!(vm.mem.get32(MENU_NUM_OFF as i64).unwrap(), 1);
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
        // SYS 16 is a NULL slot (SYS 6 is now System.Voice, see voice_sys test).
        let (_, e) = run(vec![0x0d, 0x10, 0xff, 0x00, 0x00]).unwrap_err();
        assert_eq!(e.message, "System.function[16] not implemented");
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

    // ---- bounded runs (frame streaming; docs §7) ----

    /// Fake real clock: +1 ms per read. The budget check, the anim pump and
    /// the clock sync all read `now_ms`, so fake time advances with work and
    /// a small budget parks after a few statements.
    fn fake_ms_clock(vm: &mut Vm) {
        let ms = std::cell::Cell::new(0u32);
        vm.now_ms = Box::new(move || {
            let n = ms.get() + 1;
            ms.set(n);
            n
        });
    }

    /// SET_VAR16 1 = 100; loop: var16[1] = var16[1] - 1; JZ var16[1] (loop);
    /// END. 99 iterations; final var16[1] = 1. `base` is the offset the loop
    /// starts at inside the full script (the JZ target is absolute).
    fn decrement_loop(base: usize) -> Vec<u8> {
        let mut code = vec![0x04, 0x01, 0x64, 0xff, 0x00]; // var16[1] = 100
        let loop_at = base + code.len();
        code.extend([0x04, 0x01, 0x80, 0x01, 0x01, 0xe1, 0xff, 0x00]);
        code.push(0x0b); // JZ
        code.extend([0x80, 0x01, 0xff]);
        code.extend_from_slice(&(loop_at as u32).to_le_bytes());
        code.push(0x00); // END
        code
    }

    #[test]
    fn budget_stop_parks_with_time_budget_reason() {
        let mut vm = vm_with(&[("T.MES", decrement_loop(0))]);
        fake_ms_clock(&mut vm);
        let e = vm.run_mes_bounded("T.MES", 3).unwrap_err();
        assert!(e.parked, "budget stop must be a park, got: {}", e.message);
        assert_eq!(vm.park_reason(), Some(ParkReason::TimeBudget));
        // A budget park is control flow: never traced, and the budget is
        // cleared so a later unbounded `tick` is not cut short.
        assert!(vm.take_trace().is_empty());
        assert!(vm.budget_deadline.is_none());
    }

    #[test]
    fn budgeted_chunks_match_one_unbounded_run() {
        // The intro shape: animation streams pumping between statements, and
        // a bounded loop driven to completion in tiny chunks. The chunked run
        // must agree with one unbounded run on the final state, and the
        // statement pending at each budget stop must re-run exactly once.
        let mut code = vec![
            // SYS 3 (yuno_anim): init_stream(slot 0, stream 0), then start.
            0x0d, 0x03, 0xff,
            0x02, 0x00, 0xff,
            0x02, 0x00, 0xff,
            0x02, 0x00, 0xff,
            0x00,
            0x0d, 0x03, 0xff,
            0x02, 0x01, 0xff,
            0x02, 0x00, 0xff,
            0x00,
        ];
        code.extend(decrement_loop(code.len()));

        let mut plain = vm_with(&[("T.MES", code.clone())]);
        put_anim_file(&mut plain);
        plain.run_mes("T.MES").unwrap();
        let plain_steps = plain.steps;
        let plain_trace = plain.take_trace();

        let mut chunked = vm_with(&[("T.MES", code.clone())]);
        put_anim_file(&mut chunked);
        fake_ms_clock(&mut chunked);
        let mut budget_parks = 0u64;
        let mut first = true;
        let mut rounds = 0;
        loop {
            rounds += 1;
            assert!(rounds < 100_000, "budgeted run did not terminate");
            let r = if first {
                first = false;
                chunked.run_mes_bounded("T.MES", 3)
            } else {
                chunked.run_bounded(3)
            };
            // A park surfaces as `Err(parked)` on a fresh run and as `Ok` on a
            // resumed one (the trampoline swallows parks, like `tick`); the
            // park state tells budget stops from the end either way.
            match r {
                Ok(()) if !chunked.is_parked() => break, // script ended
                Err(e) if !e.parked => panic!("budgeted run stopped: {}", e.message),
                _ => {
                    assert_eq!(chunked.park_reason(), Some(ParkReason::TimeBudget));
                    budget_parks += 1;
                }
            }
        }
        assert!(budget_parks > 0, "budget never fired — the test proves nothing");
        assert!(!chunked.is_parked());
        // Every budget stop added exactly one statement count: the pending
        // statement counted, parked, then re-ran and counted again. No
        // statement ran twice and none was skipped.
        assert_eq!(chunked.steps, plain_steps + budget_parks);
        // Same final state: loop counter and syscall trace.
        assert_eq!(var16(&chunked, 1), 1);
        assert_eq!(var16(&chunked, 1), var16(&plain, 1));
        assert_eq!(chunked.take_trace(), plain_trace);
        // Animation streams survived the budget stops.
        assert_eq!(
            chunked.anim.get_state(0).unwrap(),
            crate::anim::AnimState::Running
        );
        assert_eq!(plain.anim.get_state(0).unwrap(), crate::anim::AnimState::Running);
    }

    #[test]
    fn park_reason_separates_budget_input_and_finish() {
        // The host's streaming loop (yuno-web `stream_done`) keeps pulling
        // chunks only while the VM is parked on a budget; a real input park
        // or the end of the script must stop it. The three stops are
        // distinguishable through `park_reason`.
        fn stream_done(vm: &Vm) -> bool {
            !matches!(vm.park_reason(), Some(ParkReason::TimeBudget))
        }

        // Budget stop: mid-stream yield, keep streaming.
        let mut vm = vm_with(&[("T.MES", decrement_loop(0))]);
        fake_ms_clock(&mut vm);
        assert!(vm.run_mes_bounded("T.MES", 3).unwrap_err().parked);
        assert_eq!(vm.park_reason(), Some(ParkReason::TimeBudget));
        assert!(!stream_done(&vm));

        // Input stop: the real wait-key park, end of stream.
        let mut vm = vm_with(&[("T.MES", vec![0x0d, 0x0b, 0xff, 0x00, 0x00])]);
        assert!(vm.run_mes("T.MES").unwrap_err().parked);
        assert_eq!(vm.park_reason(), Some(ParkReason::WaitKey));
        assert!(stream_done(&vm));

        // Finish: no park at all, end of stream.
        let vm = run(vec![0x04, 0x00, 0xf1, 0x05, 0x00, 0xff, 0x00, 0x00]).unwrap();
        assert!(!vm.is_parked());
        assert_eq!(vm.park_reason(), None);
        assert!(stream_done(&vm));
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
    fn animation_save_restore_tracks_state() {
        // C `util_save_animation`/`util_restore_animation`: restore VM_ERRORs
        // when no CG/data name was checkpointed. A save with nothing loaded
        // stashes None names, so restore still errors (C checks both names).
        let p = ParamList { params: vec![] };
        let mut vm = vm_with(&[]);
        assert!(vm.run_util(YunoUtil::RestoreAnimation, &p).is_err());
        assert_eq!(
            vm.run_util(YunoUtil::SaveAnimation, &p).unwrap(),
            "OK (animation saved)"
        );
        assert!(vm.run_util(YunoUtil::RestoreAnimation, &p).is_err());
    }

    /// A minimal S4 animation file at `file_data + 0x20000` with
    /// `sysvar32[data_offset]` pointing at it: 1 stream, one COPY draw call
    /// (op 0x14: surface 0 -> surface 0), bytecode that issues the call then
    /// NOOPs forever (so the stream never halts, whatever the pump count).
    fn put_anim_file(vm: &mut Vm) {
        vm.mem.set_sys32(2, 0x20000).unwrap();
        let base = (FILE_DATA_OFF + 0x20000) as i64;
        vm.mem.put8(base, 1).unwrap(); // nr_streams
        vm.mem.put16(base + 1, 40).unwrap(); // stream 0 bytecode offset
        let mut call = [0u8; 33];
        call[0] = 0x14; // COPY
        call[4] = 7; // w = (7+1)*8 = 64
        call[5] = 0x1f; // h = 31 + 1 = 32
        call[7] = 12; // dst.x = 96
        call[8] = 0x64; // dst.y = 100
        vm.mem.slice_mut(base + 3, 33).unwrap().copy_from_slice(&call);
        vm.mem.slice_mut(base + 40, 2).unwrap().copy_from_slice(&[20, 0x00]);
    }

    /// The animation file [`put_anim_file`] writes, as standalone bytes, so a
    /// test can register it as a data file and load it through the normal path.
    fn anim_file_bytes() -> Vec<u8> {
        let mut v = vec![0u8; 42];
        v[0] = 1; // nr_streams
        v[1] = 40; // stream 0 bytecode offset (u16 LE)
        v[2] = 0;
        let mut call = [0u8; 33];
        call[0] = 0x14; // COPY
        call[4] = 7; // w = (7+1)*8 = 64
        call[5] = 0x1f; // h = 31 + 1 = 32
        call[7] = 12; // dst.x = 96
        call[8] = 0x64; // dst.y = 100
        v[3..36].copy_from_slice(&call);
        v[40] = 20; // bytecode: issue the draw call
        v[41] = 0x00;
        v
    }

    #[test]
    fn animation_save_restore_round_trip() {
        // C `util_save_animation`/`util_restore_animation` (`src/yuno.c`): a
        // full checkpoint reloads the CG + data file and restarts the streams
        // that were running at save time. This is the scene-finalisation path
        // the hallway scene relies on.
        let mut vm = vm_with_files(
            &[],
            &[("CHARA.CG8", vec![0u8; 4])], // dummy CG: name tracked, decode may fail
            &[("CHARA.DAT", anim_file_bytes())], // the animation data file
        );
        vm.mem.set_sys32(2, 0x20000).unwrap(); // data_offset
        // Load the CG and the data file so the asset names are recorded.
        let img = ParamList {
            params: vec![VmParam::Str(b"CHARA.CG8".to_vec())],
        };
        vm.run_sys(YunoSys::LoadImage, &img).unwrap();
        assert_eq!(vm.cur_cg_name.as_deref(), Some("CHARA.CG8"));
        let file = ParamList {
            params: vec![
                VmParam::Expr(0),
                VmParam::Str(b"CHARA.DAT".to_vec()),
                VmParam::Expr(0x20000),
            ],
        };
        vm.run_sys(YunoSys::File, &file).unwrap();
        assert_eq!(vm.cur_data_name.as_deref(), Some("CHARA.DAT"));
        // Start an animation stream on the loaded data.
        let init = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Expr(0), VmParam::Expr(0)],
        };
        vm.run_sys(YunoSys::Anim, &init).unwrap();
        let start = ParamList {
            params: vec![VmParam::Expr(1), VmParam::Expr(0)],
        };
        vm.run_sys(YunoSys::Anim, &start).unwrap();
        assert!(vm.anim.stream_running(0));
        // Checkpoint: record the running streams, then stash the asset names.
        let p = ParamList { params: vec![] };
        vm.run_util(YunoUtil::AnimSaveRunning, &p).unwrap();
        assert_eq!(var16(&vm, 18), 1);
        assert!(vm.saved_anim_running[0]);
        assert_eq!(
            vm.run_util(YunoUtil::SaveAnimation, &p).unwrap(),
            "OK (animation saved)"
        );
        // Tear the scene down: halt the stream.
        let halt = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Expr(0)],
        };
        vm.run_sys(YunoSys::Anim, &halt).unwrap();
        assert!(!vm.anim.stream_running(0));
        // Restore: reloads the CG + data and restarts stream 0.
        assert_eq!(
            vm.run_util(YunoUtil::RestoreAnimation, &p).unwrap(),
            "OK (animation restored)"
        );
        assert!(vm.anim.stream_running(0));
        assert_eq!(vm.cur_cg_name.as_deref(), Some("CHARA.CG8"));
        assert_eq!(vm.cur_data_name.as_deref(), Some("CHARA.DAT"));
    }

    // SYS 3 (0, 0, 0) init_stream(slot 0, stream 0) + SYS 3 (1, 0) start.
    // The stub is gone: the trace shows OK and the stream is running.
    #[test]
    fn anim_sys3_init_and_start() {
        let code: Vec<u8> = vec![
            0x0d, 0x03, 0xff, // SYS 3
            0x02, 0x00, 0xff, // param: function 0 (init_stream)
            0x02, 0x00, 0xff, // param: slot 0
            0x02, 0x00, 0xff, // param: stream 0
            0x00, // params end
            0x0d, 0x03, 0xff, // SYS 3
            0x02, 0x01, 0xff, // param: function 1 (start)
            0x02, 0x00, 0xff, // param: slot 0
            0x00, // params end
            0x00, // END
        ];
        let mut vm = vm_with(&[("T.MES", code)]);
        put_anim_file(&mut vm);
        vm.run_mes("T.MES").unwrap();
        let trace = vm.take_trace();
        assert!(
            !trace.iter().any(|l| l.contains("STUB: animation")),
            "animation still stubbed: {:?}",
            trace
        );
        assert!(trace.iter().any(|l| l.contains("SYS 3 (yuno_anim)")));
        assert_eq!(
            vm.anim.get_state(0).unwrap(),
            crate::anim::AnimState::Running
        );
    }

    // C `util_anim_running`/`util_anim_save_running` (`src/yuno.c`):
    // var16[18] reports whether animation streams are running.
    #[test]
    fn util_anim_running_reports_stream_state() {
        let mut vm = vm_with(&[]);
        put_anim_file(&mut vm);
        let init = ParamList {
            params: vec![
                VmParam::Expr(0),
                VmParam::Expr(0),
                VmParam::Expr(0),
            ],
        };
        vm.run_sys(YunoSys::Anim, &init).unwrap();
        let start = ParamList {
            params: vec![VmParam::Expr(1), VmParam::Expr(0)],
        };
        vm.run_sys(YunoSys::Anim, &start).unwrap();
        let p = ParamList { params: vec![] };
        vm.run_util(YunoUtil::AnimRunning, &p).unwrap();
        assert_eq!(var16(&vm, 18), 1);
        vm.run_util(YunoUtil::AnimSaveRunning, &p).unwrap();
        assert_eq!(var16(&vm, 18), 1);
        let halt_all = ParamList { params: vec![VmParam::Expr(6)] };
        vm.run_sys(YunoSys::Anim, &halt_all).unwrap();
        vm.run_util(YunoUtil::AnimRunning, &p).unwrap();
        assert_eq!(var16(&vm, 18), 0);
    }

    #[test]
    fn check_cursor_times_out_when_cursor_rests() {
        // C util_check_cursor: param1=0 starts the timer; once the wait
        // elapses with a stationary cursor, var16[18] becomes 1.
        let mut vm = vm_with(&[]);
        let p = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Expr(0), VmParam::Expr(100)],
        };
        assert_eq!(
            vm.run_util(YunoUtil::CheckCursor, &p).unwrap(),
            "OK (timer started)"
        );
        let p = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Expr(1)],
        };
        assert_eq!(vm.run_util(YunoUtil::CheckCursor, &p).unwrap(), "OK (waiting)");
        assert_eq!(vm.mem.var16(18), Some(0));
        vm.clock_ms = 150;
        assert_eq!(vm.run_util(YunoUtil::CheckCursor, &p).unwrap(), "OK");
        assert_eq!(vm.mem.var16(18), Some(1));
    }

    #[test]
    fn check_cursor_restarts_when_cursor_moves() {
        // C util_check_cursor: a cursor that moves during the wait restarts
        // the timer (var16[18] stays 0); only a cursor resting at the recorded
        // position sets var16[18] = 1 once the wait elapses.
        let mut vm = vm_with(&[]);
        vm.set_cursor_pos(10, 20);
        let start = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Expr(0), VmParam::Expr(100)],
        };
        assert_eq!(vm.run_util(YunoUtil::CheckCursor, &start).unwrap(), "OK (timer started)");
        // Move the cursor mid-wait, past the wait length.
        vm.set_cursor_pos(50, 60);
        vm.clock_ms = 150;
        let poll = ParamList { params: vec![VmParam::Expr(0), VmParam::Expr(1)] };
        assert_eq!(vm.run_util(YunoUtil::CheckCursor, &poll).unwrap(), "OK (moved, timer restarted)");
        assert_eq!(vm.mem.var16(18), Some(0));
        // Resting at the new spot now counts: 150 (restart) + 100 (wait) < 300.
        vm.clock_ms = 300;
        assert_eq!(vm.run_util(YunoUtil::CheckCursor, &poll).unwrap(), "OK");
        assert_eq!(vm.mem.var16(18), Some(1));
    }

    #[test]
    fn cursor_sys_saves_and_sets_position() {
        // C classics_cursor: fn 2 publishes the current position to
        // sysvar16 cursor_x/cursor_y (`sys_cursor_save_pos` in `src/sys.c`),
        // fn 3 sets it; set_cursor_pos clamps to the 640x400 surface.
        let mut vm = vm_with(&[]);
        vm.set_cursor_pos(100, 50);
        let save = ParamList { params: vec![VmParam::Expr(2)] };
        assert_eq!(vm.run_sys(YunoSys::Cursor, &save).unwrap(), "OK (position saved)");
        assert_eq!(vm.mem.sys16(sys16::CURSOR_X as i64), Some(100));
        assert_eq!(vm.mem.sys16(sys16::CURSOR_Y as i64), Some(50));
        let set = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Expr(200), VmParam::Expr(300)],
        };
        assert_eq!(vm.run_sys(YunoSys::Cursor, &set).unwrap(), "OK (position set)");
        vm.set_cursor_pos(9999, 9999);
        assert_eq!(vm.cursor_x, 639);
        assert_eq!(vm.cursor_y, 399);
    }

    #[test]
    fn cursor_load_tracks_current_index() {
        // C classics_cursor fn 4: cursor_load(param * 2, 2, NULL) sets
        // current_cursor (`cursor.c`: current_cursor = no) and re-arms the
        // two-frame animation. The frontend maps the index onto the
        // pre-extracted AI5WIN.EXE images.
        let mut vm = vm_with(&[]);
        let load = ParamList { params: vec![VmParam::Expr(4), VmParam::Expr(3)] };
        assert_eq!(vm.run_sys(YunoSys::Cursor, &load).unwrap(), "OK (cursor loaded)");
        assert_eq!(vm.cursor_current, 6);
        assert_eq!(vm.cursor_nr_frames, 2);
        assert!(vm.cursor_loaded);
        assert!(vm.cursor_animating);
    }

    #[test]
    fn cursor_show_hide_and_unload_state() {
        // C: the window starts with the system arrow visible; hide disables
        // it and stops animating, show re-enables (animating only when a
        // cursor is loaded), unload falls back to the system arrow.
        let mut vm = vm_with(&[]);
        assert!(vm.cursor_visible, "C starts with the system arrow visible");
        let hide = ParamList { params: vec![VmParam::Expr(6)] };
        assert_eq!(vm.run_sys(YunoSys::Cursor, &hide).unwrap(), "OK (cursor hidden)");
        assert!(!vm.cursor_visible);
        let load = ParamList { params: vec![VmParam::Expr(4), VmParam::Expr(0)] };
        vm.run_sys(YunoSys::Cursor, &load).unwrap();
        assert!(vm.cursor_animating);
        let show = ParamList { params: vec![VmParam::Expr(5)] };
        assert_eq!(vm.run_sys(YunoSys::Cursor, &show).unwrap(), "OK (cursor shown)");
        assert!(vm.cursor_visible);
        let unload = ParamList { params: vec![VmParam::Expr(1)] };
        assert_eq!(vm.run_sys(YunoSys::Cursor, &unload).unwrap(), "OK (cursor unloaded)");
        assert!(!vm.cursor_loaded);
        assert!(!vm.cursor_animating);
        // cursor_state is what the host renders as a CSS cursor.
        assert_eq!(vm.cursor_state(), "loaded=false visible=true current=0 frames=2 animating=false");
    }

    #[test]
    fn sys_display_number_formats_digits() {
        // C `_sys_number_to_string` (`src/sys.c`): fullwidth digits by
        // default, halfwidth via flags bit 8, digit count from the low byte
        // (0 = natural width, otherwise zero-padded on the left).
        // "123" fullwidth: Shift-JIS 0x82 0x50..0x52.
        assert_eq!(
            Vm::number_to_string(123, 0),
            vec![0x82, 0x50, 0x82, 0x51, 0x82, 0x52]
        );
        // n == 0 at natural width: a single fullwidth zero.
        assert_eq!(Vm::number_to_string(0, 0), vec![0x82, 0x4f]);
        // Halfwidth ASCII.
        assert_eq!(Vm::number_to_string(7, 0x100), b"7".to_vec());
        // Fixed width zero-pads: 3 digits of 5 is "005".
        assert_eq!(Vm::number_to_string(5, 3 | 0x100), b"005".to_vec());
        // Fixed width keeps only the low digits: 12345 -> "345".
        assert_eq!(
            Vm::number_to_string(12345, 3),
            vec![0x82, 0x52, 0x82, 0x53, 0x82, 0x54]
        );
        // Digit count caps at 10; u32::MAX is exactly 10 digits.
        assert_eq!(Vm::number_to_string(u32::MAX, 0).len(), 20);
        assert_eq!(
            Vm::number_to_string(u32::MAX, 0xff),
            Vm::number_to_string(u32::MAX, 0)
        );
    }

    #[test]
    fn sys_display_number_draws_at_text_cursor() {
        // C `sys_display_number` (`src/sys.c`): draws at the text cursor via
        // yuno_draw_text — fullwidth digits advance the cursor by
        // char_space / mult = 16 / 8 per digit, and glyphs rasterize.
        let mut vm = vm_with(&[]);
        vm.fonts
            .set_small_font(include_bytes!("../../../frontend/fonts/DotGothic16-Regular.ttf"))
            .expect("font parses");
        assert!(vm.fonts.set_size(16, false));
        vm.graphics.text_fg = 7;
        vm.set_sv16(sys16::TEXT_CURSOR_X, 1);
        vm.set_sv16(sys16::TEXT_CURSOR_Y, 20);
        vm.set_sv16(sys16::DISPLAY_NUMBER_FLAGS, 0); // natural width, fullwidth
        let p = ParamList {
            params: vec![VmParam::Expr(123)],
        };
        assert_eq!(vm.run_sys(YunoSys::DisplayNumber, &p).unwrap(), "OK");
        // 3 fullwidth digits × 2 cursor units.
        assert_eq!(vm.sv16(sys16::TEXT_CURSOR_X), 7);
        assert_eq!(vm.sv16(sys16::TEXT_CURSOR_Y), 20);
        let drawn = vm
            .graphics
            .surfaces[0]
            .pixels
            .iter()
            .filter(|&&px| px == 7)
            .count();
        assert!(drawn > 0, "no glyph pixels drawn");
    }

    #[test]
    fn sys_display_number_measure_mode() {
        // C `sys_display_number` (`src/sys.c`): flags & 0x400 stores
        // strlen(str) in var32[18] and draws nothing.
        let mut vm = vm_with(&[]);
        vm.set_sv16(sys16::DISPLAY_NUMBER_FLAGS, 0x400 | 3); // 3 digits, measure
        let p = ParamList {
            params: vec![VmParam::Expr(42)],
        };
        assert_eq!(vm.run_sys(YunoSys::DisplayNumber, &p).unwrap(), "OK (measured)");
        assert_eq!(vm.mem.var32(18), Some(6)); // 3 fullwidth digits × 2 bytes
        // Halfwidth natural width: n == 0 is a single ASCII "0".
        vm.set_sv16(sys16::DISPLAY_NUMBER_FLAGS, 0x400 | 0x100);
        let p = ParamList {
            params: vec![VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::DisplayNumber, &p).unwrap(), "OK (measured)");
        assert_eq!(vm.mem.var32(18), Some(1));
        // The cursor never moved: nothing was drawn.
        assert_eq!(vm.sv16(sys16::TEXT_CURSOR_X), 0);
        assert_eq!(vm.sv16(sys16::TEXT_CURSOR_Y), 0);
    }

    #[test]
    fn savedata_load_fills_mem16_from_save() {
        // C `savedata_load`: reads the save from VAR4_OFF to the end of the
        // mem16 area; the mes-name region before VAR4_OFF is untouched.
        let mut save = vec![0u8; MEM16_SIZE];
        for b in save.iter_mut().skip(VAR4_OFF) {
            *b = 0xa5;
        }
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        vm.mem.slice_mut(0, 4).unwrap().copy_from_slice(&[1, 2, 3, 4]);
        let p = ParamList {
            params: vec![VmParam::Expr(2), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK");
        assert_eq!(vm.mem.slice(VAR4_OFF as i64 + 100, 1).unwrap()[0], 0xa5);
        assert_eq!(vm.mem.slice(0, 4).unwrap(), &[1, 2, 3, 4]);
    }

    #[test]
    fn savedata_save_writes_mem16_to_file() {
        // C `savedata_save`: memory_raw[VAR4_OFF..mem16_size] lands in the
        // save file at VAR4_OFF; the mes-name region keeps its file bytes.
        let mut save = vec![0u8; MEM16_SIZE];
        save[0..4].copy_from_slice(b"SAVE");
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        vm.mem.slice_mut(VAR4_OFF as i64 + 10, 1).unwrap()[0] = 0x7e;
        let p = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (saved)");
        let writes = vm.take_save_writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].0, "FLAG00");
        assert_eq!(&writes[0].1[0..4], b"SAVE"); // mes name kept from file
        assert_eq!(writes[0].1[VAR4_OFF + 10], 0x7e); // memory written through
    }

    #[test]
    fn savedata_write_creates_missing_file_zero_filled() {
        // C `open_save` creates a zero-filled file (`create_save`) when the
        // save is missing; the write then lands in those zeros.
        let mut vm = vm_with(&[]);
        vm.mem.slice_mut(VAR4_OFF as i64 + 3, 1).unwrap()[0] = 0x42;
        let p = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Expr(5)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (saved)");
        let writes = vm.take_save_writes();
        assert_eq!(writes[0].0, "FLAG05");
        assert_eq!(writes[0].1.len(), MEM16_SIZE);
        assert!(writes[0].1[..VAR4_OFF].iter().all(|&b| b == 0));
        assert_eq!(writes[0].1[VAR4_OFF + 3], 0x42);
    }

    #[test]
    fn save_view_forget_and_overlay_listing() {
        // The host's save manager reads slots through `save_file` (overlay
        // wins over shipped), deletes them with `forget_save`, and lists
        // what this run wrote with `save_overlay_names`.
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), vec![9, 9, 9]);
        let mut vm = Vm::new(Box::new(files));
        assert_eq!(vm.save_file("FLAG00"), Some(vec![9, 9, 9])); // shipped
        vm.savedata_write("FLAG01", 0, &[1, 2]);
        assert_eq!(vm.save_overlay_names(), vec!["FLAG01".to_string()]);
        // C's `create_save`: a missing file is zero-filled, so the overlay
        // holds the whole file with the write landing at its offset.
        let written = vm.save_file("FLAG01").unwrap();
        assert_eq!(written.len(), MEM16_SIZE);
        assert_eq!(&written[..2], &[1, 2]);
        assert!(vm.forget_save("FLAG01")); // overlay gone
        assert_eq!(vm.save_file("FLAG01"), None); // missing, not zero-filled
        assert_eq!(vm.save_overlay_names(), Vec::<String>::new());
        assert!(!vm.forget_save("FLAG01"));
        assert_eq!(vm.save_file("FLAG00"), Some(vec![9, 9, 9])); // shipped intact
    }

    #[test]
    fn save_state_round_trips_vm_state() {
        // Emulator-style snapshot: everything the VM owns survives a
        // save/restore cycle; host-owned pieces (files, clock) do not move.
        let mut vm = vm_with(&[]);
        vm.graphics.palette[3] = [200, 0, 0, 0];
        vm.graphics.screen = 2;
        vm.graphics.hidden = true;
        vm.mem.slice_mut(VAR4_OFF as i64 + 3, 1).unwrap()[0] = 0x42;
        vm.input.push(2);
        vm.rng_state = 0x1234_5678;
        vm.park = Some(Park {
            reason: ParkReason::Menu,
            ip: Pointer { code: 4, ptr: 8 },
        });
        vm.yuno_eng = true;
        vm.eng_x_last = 123;
        vm.eng_x_col_last = 15;
        vm.eng_y_last = 400;
        let bytes = vm.save_state();
        // Diverge everywhere the snapshot captured.
        vm.graphics.palette[3] = [0, 0, 0, 0];
        vm.graphics.screen = 0;
        vm.graphics.hidden = false;
        vm.mem.slice_mut(VAR4_OFF as i64 + 3, 1).unwrap()[0] = 0xff;
        vm.input.take(2); // drain the queue
        vm.rng_state = 0;
        vm.park = None;
        vm.yuno_eng = false;
        vm.eng_x_last = 0;
        vm.eng_x_col_last = 0;
        vm.eng_y_last = 0;
        vm.load_state(&bytes).unwrap();
        assert_eq!(vm.graphics.palette[3], [200, 0, 0, 0]);
        assert_eq!(vm.graphics.screen, 2);
        assert!(vm.graphics.hidden);
        assert_eq!(vm.mem.get8(VAR4_OFF as i64 + 3), Some(0x42));
        assert!(vm.input.take(2)); // queued press survived
        assert_eq!(vm.rng_state, 0x1234_5678);
        assert!(vm.yuno_eng);
        assert_eq!(vm.eng_x_last, 123);
        assert_eq!(vm.eng_x_col_last, 15);
        assert_eq!(vm.eng_y_last, 400);
        let park = vm.park.clone().unwrap();
        assert_eq!(park.reason, ParkReason::Menu);
        assert_eq!(park.ip, Pointer { code: 4, ptr: 8 });
        // Truncated, foreign and version-mismatched states fail loudly.
        assert!(vm.load_state(&bytes[..bytes.len() - 8]).is_err());
        assert!(vm.load_state(b"nope").is_err());
    }

    #[test]
    fn en_char_size_uses_char_size_p_at_16() {
        // `en_char_size` (yuno.c): at size 16 the char_size_p table wins
        // for ASCII, with full-width `:`/space special-cased; every other
        // size (and non-ASCII at 16) uses the face advance (docs §7).
        let mut vm = vm_with(&[]);
        vm.fonts
            .set_small_font(include_bytes!("../../../frontend/fonts/DotGothic16-Regular.ttf"))
            .expect("font parses");
        assert!(vm.fonts.set_size(16, false));
        assert_eq!(vm.en_char_size(b'A' as u32), 11);
        assert_eq!(vm.en_char_size(b' ' as u32), 6);
        assert_eq!(vm.en_char_size(0xff1a), 9); // full-width ':'
        assert_eq!(vm.en_char_size(0x3000), 12); // full-width space
        // Non-ASCII at 16 falls back to the face advance.
        assert_eq!(vm.en_char_size(0x30C2), vm.fonts.char_width('タ'));
        // Other sizes use the face advance too.
        assert!(vm.fonts.set_size(18, false));
        assert_eq!(vm.en_char_size(b'A' as u32), vm.fonts.char_width('A'));
    }

    #[test]
    fn yuno_eng_draw_text_uses_face_widths_and_cursor_hack() {
        // C's yuno_eng_draw_text: no auto-wrap, per-glyph advances, and the
        // x_last hack — the cursor sysvar stores x as a multiple of 8, but
        // the next call resumes from the precise pixel.
        let mut vm = vm_with(&[]);
        vm.fonts
            .set_small_font(include_bytes!("../../../frontend/fonts/DotGothic16-Regular.ttf"))
            .expect("font parses");
        assert!(vm.fonts.set_size(16, false));
        vm.yuno_eng = true;
        vm.set_sv16(sys16::TEXT_CURSOR_X, 2);
        vm.set_sv16(sys16::TEXT_CURSOR_Y, 50);
        let wa = vm.en_char_size(b'A' as u32);
        let wb = vm.en_char_size(b'B' as u32);
        let wc = vm.en_char_size(b'C' as u32);
        let wd = vm.en_char_size(b'D' as u32);
        vm.draw_text(b"AB").unwrap();
        // x = 2*8 = 16, then the ENG advances for A and B.
        let x1 = 16 + wa + wb;
        assert_eq!(u32::from(vm.eng_x_last), x1);
        assert_eq!(u32::from(vm.sv16(sys16::TEXT_CURSOR_X)), ((x1 + 7) & !7) / 8);
        assert_eq!(vm.sv16(sys16::TEXT_CURSOR_Y), 50);
        // The next call resumes from the precise position, not the stored
        // 8-px column.
        vm.draw_text(b"CD").unwrap();
        let x2 = x1 + wc + wd;
        assert_eq!(u32::from(vm.eng_x_last), x2);
        assert_eq!(u32::from(vm.sv16(sys16::TEXT_CURSOR_X)), ((x2 + 7) & !7) / 8);
        // Size changes keep using the face (18 is the largest size on the
        // small face, the only one registered here).
        assert!(vm.fonts.set_size(18, false));
        assert_eq!(vm.en_char_size(b'A' as u32), vm.fonts.char_width('A'));
    }

    #[test]
    fn savedata_save_var4_slice() {
        // C `savedata_save_var4_slice`: only the inclusive [from, to] range
        // of var4 is written; the rest of the file keeps its bytes.
        let mut save = vec![0u8; MEM16_SIZE];
        save[VAR4_OFF + 9] = 0x11; // file byte outside the slice
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        vm.mem.slice_mut(VAR4_OFF as i64 + 5, 1).unwrap()[0] = 0x22; // inside
        vm.mem.slice_mut(VAR4_OFF as i64 + 9, 1).unwrap()[0] = 0x33; // outside
        let p = ParamList {
            params: vec![
                VmParam::Expr(8),
                VmParam::Expr(0),
                VmParam::Expr(5),
                VmParam::Expr(5),
            ],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (saved)");
        let writes = vm.take_save_writes();
        assert_eq!(writes[0].1[VAR4_OFF + 5], 0x22); // written from memory
        assert_eq!(writes[0].1[VAR4_OFF + 9], 0x11); // file byte kept
    }

    #[test]
    fn savedata_save_union_var4() {
        // C `savedata_save_union_var4`: file var4 OR current var4 — flags
        // accumulate across saves.
        let mut save = vec![0u8; MEM16_SIZE];
        save[VAR4_OFF + 7] = 0b1010_1010;
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        vm.mem.slice_mut(VAR4_OFF as i64 + 7, 1).unwrap()[0] = 0b0101_0101;
        let p = ParamList {
            params: vec![VmParam::Expr(6), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (saved)");
        let writes = vm.take_save_writes();
        assert_eq!(writes[0].1[VAR4_OFF + 7], 0b1111_1111);
    }

    #[test]
    fn savedata_set_mes_name() {
        // C `savedata_set_mes_name`: the NUL-terminated name goes at file
        // offset 0; the rest of the file keeps its bytes.
        let mut save = vec![0u8; MEM16_SIZE];
        save[300] = 0x99;
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        let p = ParamList {
            params: vec![
                VmParam::Expr(13),
                VmParam::Expr(0),
                VmParam::Str(b"JEWEL.MES".to_vec()),
            ],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (mes name set)");
        let writes = vm.take_save_writes();
        assert_eq!(&writes[0].1[0..10], b"JEWEL.MES\0");
        assert_eq!(writes[0].1[300], 0x99);
    }

    #[test]
    fn savedata_copy() {
        // C `savedata_copy`: the whole mem16 area of the source save lands
        // in the destination.
        let mut save = vec![0u8; MEM16_SIZE];
        save[VAR4_OFF + 2] = 0x66;
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        let p = ParamList {
            params: vec![VmParam::Expr(9), VmParam::Expr(0), VmParam::Expr(1)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (copied)");
        let writes = vm.take_save_writes();
        assert_eq!(writes[0].0, "FLAG01");
        assert_eq!(writes[0].1[VAR4_OFF + 2], 0x66);
    }

    #[test]
    fn savedata_save_jewel_uses_stashed_name() {
        // C `yuno_savedata_save_jewel_save`: the stashed MES name replaces
        // the file's, and the jewel var4 ranges come from memory; other
        // file bytes are kept.
        let mut save = vec![0u8; MEM16_SIZE];
        save[0..7].copy_from_slice(b"OLDNAME");
        save[VAR4_OFF + 60] = 0x11; // inside jewel range [50, 90)
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        vm.stashed_mes_name = Some(b"NEWNAME".to_vec());
        vm.mem.slice_mut(VAR4_OFF as i64 + 60, 1).unwrap()[0] = 0x22;
        let p = ParamList {
            params: vec![VmParam::Expr(12), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (jewel save saved)");
        let writes = vm.take_save_writes();
        assert_eq!(&writes[0].1[0..8], b"NEWNAME\0"); // stashed name, zero-padded
        assert_eq!(writes[0].1[VAR4_OFF + 60], 0x22);
    }

    #[test]
    fn savedata_resume_roundtrip() {
        // C resume: `savedata_resume_save` writes the whole mem16 area;
        // `savedata_resume_load` reads it back, re-points the system tables,
        // reloads the MES the save names and raises FLAG_RETURN.
        let mut vm = vm_with(&[("T.MES", vec![0x00])]);
        vm.mem.slice_mut(0, 5).unwrap().copy_from_slice(b"T.MES");
        vm.mem.slice_mut(VAR4_OFF as i64 + 8, 1).unwrap()[0] = 0x5a;
        let p = ParamList {
            params: vec![VmParam::Expr(1), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (saved)");
        // Wipe memory, then resume from the save.
        vm.mem.slice_mut(VAR4_OFF as i64 + 8, 1).unwrap()[0] = 0;
        let p = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (resumed)");
        assert_eq!(vm.mem.slice(VAR4_OFF as i64 + 8, 1).unwrap()[0], 0x5a);
        assert!(vm.flag_on(flag::RETURN));
    }

    #[test]
    fn savedata_load_repoints_system_tables() {
        // C `savedata_load` runs `game->mem_restore()` after reading: the
        // save carries AI5WIN-era pointer values, so the sysvar pointer
        // slots must be re-pointed afterwards.
        let mut save = vec![0u8; MEM16_SIZE];
        save[crate::memory::SV16_PTR_OFF..crate::memory::SV16_PTR_OFF + 4]
            .copy_from_slice(&[0xff, 0xff, 0xff, 0xff]);
        let mut files = MemFiles::default();
        files.saves.insert("FLAG00".to_string(), save);
        let mut vm = Vm::new(Box::new(files));
        let p = ParamList {
            params: vec![VmParam::Expr(2), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK");
        // The slot is re-pointed at sysvar16, not the save's garbage.
        let ptr = vm.mem.slice(crate::memory::SV16_PTR_OFF as i64, 4).unwrap();
        let addr = u32::from_le_bytes(ptr.try_into().unwrap());
        assert_eq!(addr, SYSVAR16_OFF as u32);
    }

    #[test]
    fn save_overlay_read_after_write() {
        // A file written this run is read back from the overlay: save var4,
        // wipe memory, read the var4 area back — the saved bytes win.
        let mut vm = vm_with(&[]);
        vm.mem.slice_mut(VAR4_OFF as i64 + 1, 1).unwrap()[0] = 0x33;
        let p = ParamList {
            params: vec![VmParam::Expr(5), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK (saved)");
        vm.take_save_writes(); // host persists; VM keeps the overlay
        vm.mem.slice_mut(VAR4_OFF as i64 + 1, 1).unwrap()[0] = 0; // wipe memory
        let p = ParamList {
            params: vec![VmParam::Expr(4), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Savedata, &p).unwrap(), "OK");
        assert_eq!(vm.mem.slice(VAR4_OFF as i64 + 1, 1).unwrap()[0], 0x33);
    }

    #[test]
    fn util_get_time_stopwatch() {
        // C `util_get_time`: param 1 == 0 records the start tick; a later
        // call writes elapsed hours/minutes/seconds to var16[7]/[12]/[18].
        let mut vm = vm_with(&[]);
        let p0 = ParamList {
            params: vec![VmParam::Expr(14), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_util(YunoUtil::GetTime, &p0).unwrap(), "OK (start recorded)");
        vm.clock_ms = 65_000; // 65 s after the recorded start
        let p1 = ParamList {
            params: vec![VmParam::Expr(14), VmParam::Expr(1)],
        };
        assert_eq!(vm.run_util(YunoUtil::GetTime, &p1).unwrap(), "OK");
        assert_eq!(vm.mem.var16(7).unwrap(), 0); // hours
        assert_eq!(vm.mem.var16(12).unwrap(), 1); // minutes
        assert_eq!(vm.mem.var16(18).unwrap(), 5); // seconds
    }

    #[test]
    fn util_invert_colors_xors_surface0() {
        // C `util_invert_colors` (UTIL 8): gfx_invert_colors on surface 0
        // with raw pixel params — the same XOR-0xF as SYS 10 function 6.
        let mut vm = vm_with(&[]);
        vm.graphics.fill(0, 4, 4, 2, 2, 0b0011_0011);
        let p = ParamList {
            params: vec![
                VmParam::Expr(8),
                VmParam::Expr(4), // x
                VmParam::Expr(4), // y
                VmParam::Expr(5), // br_x
                VmParam::Expr(5), // br_y
            ],
        };
        assert_eq!(vm.run_util(YunoUtil::InvertColors, &p).unwrap(), "OK (colors inverted)");
        assert_eq!(vm.graphics.surfaces[0].pixels[4 * 640 + 4], 0b0011_0011 ^ 0xf);
        assert_eq!(vm.graphics.surfaces[0].pixels[5 * 640 + 5], 0b0011_0011 ^ 0xf);
    }

    #[test]
    fn util_copy_progressive_reveals_surface2() {
        // C `util_copy_progressive` (UTIL 20): gfx_copy_progressive(64, 0,
        // 512, 288, 2, 64, 0, dst_i) — reveal surface 2's background rect
        // over dst_i.
        let mut vm = vm_with(&[]);
        // Surface 2 holds the "new" background; surface 0 still shows the old one.
        for y in 0..288 {
            for x in 64..576 {
                vm.graphics.surfaces[2].pixels[y * 640 + x] = ((x + y) % 16) as u8;
                vm.graphics.surfaces[0].pixels[y * 640 + x] = 5;
            }
        }
        // now_ms counts 1 ms per call so the per-step waits finish without
        // sleeping in real time (same trick the crossfade tests use).
        let calls = std::cell::Cell::new(0u32);
        vm.now_ms = Box::new(move || {
            let n = calls.get() + 1;
            calls.set(n);
            assert!(n <= 20_000, "copy_progressive wait did not terminate");
            n
        });
        let p = ParamList {
            params: vec![VmParam::Expr(20), VmParam::Expr(0)], // dst_i = 0
        };
        assert_eq!(vm.run_util(YunoUtil::CopyProgressive, &p).unwrap(), "OK");
        // The destination background rect now mirrors surface 2.
        assert_eq!(
            vm.graphics.surfaces[0].pixels[100 * 640 + 200],
            vm.graphics.surfaces[2].pixels[100 * 640 + 200]
        );
        assert_ne!(vm.graphics.surfaces[0].pixels[100 * 640 + 200], 5);
    }

    #[test]
    fn util_fade_scales_cells_by8_and_fades_to_black() {
        // C `util_fade` (UTIL 10): x/w arrive in 8-pixel cells and C scales
        // them by 8 (y/h stay in pixels); src flag 0 fades to colour 0 and
        // down flag 1 picks gfx_fade_down. A cell x=1 must land at pixel x=8.
        let mut vm = vm_with(&[]);
        for y in 0..288 {
            for x in 0..200 {
                vm.graphics.surfaces[0].pixels[y * 640 + x] = 5;
            }
        }
        let calls = std::cell::Cell::new(0u32);
        vm.now_ms = Box::new(move || {
            let n = calls.get() + 1;
            calls.set(n);
            assert!(n <= 20_000, "fade wait did not terminate");
            n
        });
        // x=1, y=0, br_x=20, br_y=287 -> rect (8, 0, 160, 288) after the *8.
        let p = ParamList {
            params: vec![
                VmParam::Expr(10),
                VmParam::Expr(1),   // x (cell)
                VmParam::Expr(0),   // y
                VmParam::Expr(20),  // br_x (cell)
                VmParam::Expr(287), // br_y
                VmParam::Expr(0),   // dst_i
                VmParam::Expr(1),   // down
                VmParam::Expr(0),   // src flag -> -1 (fade to black)
            ],
        };
        assert_eq!(vm.run_util(YunoUtil::Fade, &p).unwrap(), "OK");
        // Inside the scaled rect: cleared to 0.
        assert_eq!(vm.graphics.surfaces[0].pixels[0 * 640 + 8], 0); // left edge
        assert_eq!(vm.graphics.surfaces[0].pixels[0 * 640 + 167], 0); // right edge (8+160-1)
        // Outside: untouched — proves the *8 cell scaling landed the rect at x=8.
        assert_eq!(vm.graphics.surfaces[0].pixels[0 * 640 + 1], 5);
        assert_eq!(vm.graphics.surfaces[0].pixels[0 * 640 + 168], 5);
    }

    #[test]
    fn crossfade_applies_target_palette() {
        // t=0 means a zero-length crossfade: the uniform target lands at
        // once. 0x00F0 decodes to r=255, g=0, b=0 via check_rgb_param.
        let mut vm = vm_with(&[]);
        let p = ParamList {
            params: vec![VmParam::Expr(2), VmParam::Expr(0), VmParam::Expr(0x00F0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Palette, &p).unwrap(), "OK");
        assert_eq!(vm.graphics.palette[3], [0, 0, 255, 0]);
    }

    #[test]
    fn crossfade_completes_when_virtual_clock_outruns_real_time() {
        // Even with clock_ms far ahead of the real clock, the crossfade wait
        // must measure real milliseconds (now_ms); waiting on clock_ms would
        // spin forever here. The call cap turns a regression into a panic
        // instead of a hang.
        let mut vm = vm_with(&[]);
        vm.clock_ms = 310_000;
        let calls = std::cell::Cell::new(0u32);
        vm.now_ms = Box::new(move || {
            let n = calls.get() + 1;
            calls.set(n);
            assert!(n <= 20_000, "crossfade wait did not terminate");
            n
        });
        // t=15 -> a 3600 ms fade; now_ms counts 1 ms per call.
        let p = ParamList {
            params: vec![VmParam::Expr(2), VmParam::Expr(15), VmParam::Expr(0x00F0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Palette, &p).unwrap(), "OK");
        assert_eq!(vm.graphics.palette[3], [0, 0, 255, 0]);
        // A real-time pause leaves the virtual clock alone.
        assert_eq!(vm.clock_ms, 310_000);
    }

    #[test]
    fn crossfade_interpolates_and_resumes_across_budget_park() {
        // C `_gfx_palette_crossfade_colors` interpolates channels per frame
        // with `u8_interp` (float math, truncated to u8), so a budget park
        // mid-fade must resume from the stashed start palette / target /
        // start time instead of restarting or snapping early.
        let mut vm = vm_with(&[]);
        vm.graphics.palette[3] = [200, 0, 0, 0]; // b 200 -> 0, r 0 -> 255
        let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let counter = calls.clone();
        vm.now_ms = Box::new(move || {
            let n = counter.get() + 1;
            counter.set(n);
            n
        });
        // t=2 -> a 480 ms fade; the deadline parks mid-fade so the host
        // renders intermediate palettes.
        vm.budget_deadline = Some(120);
        let p = ParamList {
            params: vec![VmParam::Expr(2), VmParam::Expr(2), VmParam::Expr(0x00F0)],
        };
        let parked = vm.run_sys(YunoSys::Palette, &p).unwrap_err();
        assert!(parked.parked);
        assert_eq!(vm.park_reason(), Some(ParkReason::TimeBudget));
        // Mid-fade: channels are part-way between start and target — not
        // snapped early, not restarted at the start palette.
        let mid = vm.graphics.palette[3];
        assert!(mid[0] < 200 && mid[0] > 0, "blue not mid-fade: {:?}", mid);
        assert!(mid[2] > 0 && mid[2] < 255, "red not mid-fade: {:?}", mid);
        vm.budget_deadline = None;
        // Re-dispatched: the fade resumes from the stashed state and lands
        // exactly on the target (C snaps after its loop).
        assert_eq!(vm.run_sys(YunoSys::Palette, &p).unwrap(), "OK");
        assert_eq!(vm.graphics.palette[3], [0, 0, 255, 0]);
    }

    #[test]
    fn timed_wait_budget_parks_midwait_and_resumes() {
        // A timed wait under a budget parks mid-wait so the host can render,
        // and the re-dispatched call resumes at the stashed absolute target:
        // the wait completes after the full duration, never restarts.
        let mut vm = vm_with(&[]);
        let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let counter = calls.clone();
        vm.now_ms = Box::new(move || {
            let n = counter.get() + 1;
            counter.set(n);
            n
        });
        // ticks=10 -> util_delay waits 150 ms of fake time.
        let p = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Expr(10)],
        };
        vm.budget_deadline = Some(50);
        let parked = vm.run_util(YunoUtil::Delay, &p).unwrap_err();
        assert!(parked.parked);
        assert_eq!(vm.park_reason(), Some(ParkReason::TimeBudget));
        // Budget cleared; the re-dispatched wait resumes at the stashed
        // target (fake ms 151) instead of restarting from "now".
        vm.budget_deadline = None;
        assert_eq!(vm.run_util(YunoUtil::Delay, &p).unwrap(), "OK (waited)");
        assert!(
            (150..200).contains(&calls.get()),
            "wait did not resume at its target: {}",
            calls.get()
        );
    }

    #[test]
    fn get_cursor_segment_finds_containing_entry() {
        // `_sys_get_cursor_segment`: 10-byte entries in file_data; the
        // offset comes from the third script parameter (`classics.c`).
        let mut vm = vm_with(&[]);
        let off = 0x100usize;
        let mut tbl = Vec::new();
        // entry: id 7 covers (10,10)-(20,20)
        for v in [7u16, 10, 10, 20, 20] {
            tbl.extend_from_slice(&v.to_le_bytes());
        }
        // terminator
        tbl.extend_from_slice(&0xffffu16.to_le_bytes());
        vm.mem
            .slice_mut((FILE_DATA_OFF + off) as i64, tbl.len())
            .unwrap()
            .copy_from_slice(&tbl);
        let p = ParamList {
            params: vec![VmParam::Expr(100), VmParam::Expr(100), VmParam::Expr(off as u32)],
        };
        assert_eq!(
            vm.run_sys(YunoSys::GetCursorSegment, &p).unwrap(),
            "OK (end of table)"
        );
        assert_eq!(vm.mem.var16(18), Some(0xffff));
        let p = ParamList {
            params: vec![VmParam::Expr(15), VmParam::Expr(12), VmParam::Expr(off as u32)],
        };
        vm.run_sys(YunoSys::GetCursorSegment, &p).unwrap();
        assert_eq!(vm.mem.var16(18), Some(7));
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
        let vm = vm_with(&[]);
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

    #[test]
    fn audio_sys_bgm_play_stop_emit_events() {
        // C classics_audio fn 0/2: bgm play (check_playing=true) / stop.
        let mut vm = vm_with(&[]);
        let play = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Str(b"YUNO152.WAV".to_vec())],
        };
        assert_eq!(vm.run_sys(YunoSys::Audio, &play).unwrap(), "OK (bgm play)");
        let evs = vm.take_audio_events();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].channel, CH_BGM);
        assert_eq!(evs[0].kind, crate::audio::AudioEventKind::Play);
        assert_eq!(evs[0].name, "YUNO152.WAV");
        assert!(vm.audio.is_playing(CH_BGM, 0)); // BGM repeats
        let stop = ParamList { params: vec![VmParam::Expr(2)] };
        assert_eq!(vm.run_sys(YunoSys::Audio, &stop).unwrap(), "OK (bgm stop)");
        assert_eq!(
            vm.take_audio_events()[0].kind,
            crate::audio::AudioEventKind::Stop
        );
        assert!(!vm.audio.is_playing(CH_BGM, 0));
    }

    #[test]
    fn voice_play_gated_by_overlay_flag() {
        // docs/voice-lines.md: stock YU-NO has no voice trigger, so playback
        // is host-gated and off until the overlay flag is set.
        let mut vm = vm_with(&[]);
        vm.voice_play("VOICE_A/0001", 0);
        assert!(vm.take_audio_events().is_empty());
        vm.voice_enabled = true;
        vm.voice_play("VOICE_A/0001", 0);
        let evs = vm.take_audio_events();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].channel, crate::audio::CH_VOICE0);
        assert_eq!(evs[0].kind, crate::audio::AudioEventKind::Play);
        vm.voice_stop(0);
        assert_eq!(
            vm.take_audio_events()[0].kind,
            crate::audio::AudioEventKind::Stop
        );
    }

    #[test]
    fn voice_sys_play_prepare_and_gate() {
        // docs/voice-lines.md: the fan voice patch's MES scripts call
        // System.Voice (SYS 6); stock classics leaves it NULL. Ported from
        // ai_shimai_voice (aishimai.c:521).
        let mut vm = vm_with(&[]);
        vm.voice_enabled = true;
        let play = ParamList {
            params: vec![VmParam::Expr(0), VmParam::Str(b"VOICE_B/0001".to_vec())],
        };
        assert_eq!(vm.run_sys(YunoSys::Voice, &play).unwrap(), "OK (voice play)");
        let evs = vm.take_audio_events();
        assert_eq!(evs[0].channel, crate::audio::CH_VOICE0);
        assert_eq!(evs[0].name, "VOICE_B/0001");
        // case 3 stages a name; case 4 plays it and sets var32[18].
        let prep = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Str(b"VOICE_A/0002".to_vec())],
        };
        assert_eq!(vm.run_sys(YunoSys::Voice, &prep).unwrap(), "OK (voice prepared)");
        let go = ParamList { params: vec![VmParam::Expr(4)] };
        assert_eq!(vm.run_sys(YunoSys::Voice, &go).unwrap(), "OK (voice play prepared)");
        assert_eq!(vm.take_audio_events()[0].name, "VOICE_A/0002");
        assert_eq!(vm.mem.var32(18), Some(1));
        // Disabled gate: no event, no error (mirrors the flag-off early return).
        let mut off = vm_with(&[]);
        assert_eq!(off.run_sys(YunoSys::Voice, &play).unwrap(), "voice disabled");
        assert!(off.take_audio_events().is_empty());
    }

    #[test]
    fn audio_sys_se_play_stop() {
        let mut vm = vm_with(&[]);
        let play = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Str(b"SE16.WAV".to_vec())],
        };
        assert_eq!(vm.run_sys(YunoSys::Audio, &play).unwrap(), "OK (se play)");
        let evs = vm.take_audio_events();
        assert_eq!(evs[0].channel, CH_SE0);
        assert_eq!(evs[0].name, "SE16.WAV");
        let stop = ParamList { params: vec![VmParam::Expr(12)] };
        assert_eq!(vm.run_sys(YunoSys::Audio, &stop).unwrap(), "OK (se stop)");
        assert_eq!(
            vm.take_audio_events()[0].kind,
            crate::audio::AudioEventKind::Stop
        );
    }

    #[test]
    fn audio_sys_volume_fade_restore() {
        // fn 5: game volume 20 -> gain linear_gain(volume_db(20)).
        let mut vm = vm_with(&[]);
        let set = ParamList { params: vec![VmParam::Expr(5), VmParam::Expr(20)] };
        assert_eq!(vm.run_sys(YunoSys::Audio, &set).unwrap(), "OK (bgm volume)");
        assert_eq!(vm.audio.channel_vol(CH_BGM), 20);
        let evs = vm.take_audio_events();
        assert_eq!(evs[0].kind, crate::audio::AudioEventKind::SetVolume);
        assert!((evs[0].gain - linear_gain(volume_db(20))).abs() < 1e-6);
        // fn 7: async fade to 30 (stop = p[3] = 0).
        vm.run_sys(
            YunoSys::Audio,
            &ParamList {
                params: vec![VmParam::Expr(0), VmParam::Str(b"YUNO152.WAV".to_vec())],
            },
        )
        .unwrap();
        vm.take_audio_events();
        // C fn 7 reads vol = params[2], stop = params[3]; params[1] unused.
        let fade = ParamList {
            params: vec![VmParam::Expr(7), VmParam::Expr(0), VmParam::Expr(30), VmParam::Expr(0)],
        };
        assert_eq!(vm.run_sys(YunoSys::Audio, &fade).unwrap(), "OK (bgm fade)");
        assert!(vm.audio.is_fading(CH_BGM, (vm.now_ms)()));
        assert_eq!(vm.audio.channel_vol(CH_BGM), 30);
        // fn 18: restore volume fades back to 31 without waiting.
        let restore = ParamList { params: vec![VmParam::Expr(18)] };
        assert_eq!(vm.run_sys(YunoSys::Audio, &restore).unwrap(), "OK (bgm restore)");
        assert_eq!(vm.audio.channel_vol(CH_BGM), 31);
    }

    #[test]
    fn audio_sys_sync_fade_waits() {
        // fn 4: classics_audio_fade(BGM, vol, stop=p[3], sync=true) — C waits
        // for the fade (channel_fade_wait). 31 -> 30 is 150 ms.
        let mut vm = vm_with(&[]);
        vm.run_sys(
            YunoSys::Audio,
            &ParamList {
                params: vec![VmParam::Expr(0), VmParam::Str(b"YUNO152.WAV".to_vec())],
            },
        )
        .unwrap();
        vm.take_audio_events();
        // C fn 4 reads vol = params[2], stop = params[3]; params[1] unused.
        let fade = ParamList {
            params: vec![VmParam::Expr(4), VmParam::Expr(0), VmParam::Expr(30), VmParam::Expr(0)],
        };
        let t0 = std::time::Instant::now();
        assert_eq!(vm.run_sys(YunoSys::Audio, &fade).unwrap(), "OK (bgm fade)");
        assert!(t0.elapsed().as_millis() >= 100); // waited ~150 ms
        assert!(!vm.audio.is_fading(CH_BGM, (vm.now_ms)())); // fade finished
    }

    #[test]
    fn audio_sys_fade_out_same_volume_stops() {
        // classics_audio_fade_out: same game volume -> plain stop.
        let mut vm = vm_with(&[]);
        vm.run_sys(
            YunoSys::Audio,
            &ParamList {
                params: vec![VmParam::Expr(0), VmParam::Str(b"YUNO152.WAV".to_vec())],
            },
        )
        .unwrap();
        vm.take_audio_events();
        let out = ParamList { params: vec![VmParam::Expr(9), VmParam::Expr(31)] };
        assert_eq!(vm.run_sys(YunoSys::Audio, &out).unwrap(), "OK (bgm fade out)");
        assert_eq!(
            vm.take_audio_events()[0].kind,
            crate::audio::AudioEventKind::Stop
        );
        assert!(!vm.audio.is_playing(CH_BGM, 0));
    }

    #[test]
    fn audio_util_bgm_play_musichmode_forces_full_volume() {
        // C util_bgm_play: MUSICMODE.MES resets the BGM volume to 0 dB
        // first (a previous fade-out can leave the music room silent).
        let mut vm = vm_with(&[]);
        vm.mem.set_mes_name("MUSICMODE.MES");
        let poll = ParamList {
            params: vec![VmParam::Expr(201), VmParam::Str(b"YUNO152.WAV".to_vec())],
        };
        assert_eq!(vm.run_util(YunoUtil::BgmPlay, &poll).unwrap(), "OK (bgm play)");
        let evs = vm.take_audio_events();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0].kind, crate::audio::AudioEventKind::SetVolume);
        assert_eq!(evs[0].gain, 1.0); // 0 hundredths-of-dB = full
        assert_eq!(evs[1].kind, crate::audio::AudioEventKind::Play);
        // audio_vol untouched, like C.
        assert_eq!(vm.audio.channel_vol(CH_BGM), 31);
        // Outside MUSICMODE.MES: just the play.
        let mut vm2 = vm_with(&[]);
        assert_eq!(vm2.run_util(YunoUtil::BgmPlay, &poll).unwrap(), "OK (bgm play)");
        assert_eq!(
            vm2.take_audio_events()[0].kind,
            crate::audio::AudioEventKind::Play
        );
    }

    #[test]
    fn audio_util_is_playing_and_fading_track_state() {
        // util 202/214 report audio_is_playing / audio_is_fading (BGM).
        let mut vm = vm_with(&[]);
        let poll = ParamList { params: vec![VmParam::Expr(202)] };
        vm.run_util(YunoUtil::BgmIsPlaying, &poll).unwrap();
        assert_eq!(var16(&vm, 18), 0); // nothing playing
        let play = ParamList {
            params: vec![VmParam::Expr(201), VmParam::Str(b"YUNO152.WAV".to_vec())],
        };
        vm.run_util(YunoUtil::BgmPlay, &play).unwrap();
        vm.run_util(YunoUtil::BgmIsPlaying, &poll).unwrap();
        assert_eq!(var16(&vm, 18), 1);
        // fn 7 fade (async): util 214 reports fading in var32[13].
        // C fn 7 reads vol = params[2], stop = params[3]; params[1] unused.
        let fade = ParamList {
            params: vec![VmParam::Expr(7), VmParam::Expr(0), VmParam::Expr(20), VmParam::Expr(0)],
        };
        vm.run_sys(YunoSys::Audio, &fade).unwrap();
        let fading = ParamList { params: vec![VmParam::Expr(214)] };
        vm.run_util(YunoUtil::BgmIsFading, &fading).unwrap();
        assert_eq!(vm.mem.var32(13).unwrap(), 1);
        // Stop ends the fade too.
        vm.run_sys(YunoSys::Audio, &ParamList { params: vec![VmParam::Expr(2)] }).unwrap();
        vm.run_util(YunoUtil::BgmIsFading, &fading).unwrap();
        assert_eq!(vm.mem.var32(13).unwrap(), 0);
    }

    #[test]
    fn audio_se_duration_ends_playback() {
        // The host reports the decoded SE length; once it elapses, playback
        // ends (C's mixer knows this on its own).
        let mut vm = vm_with(&[]);
        let play = ParamList {
            params: vec![VmParam::Expr(3), VmParam::Str(b"SE16.WAV".to_vec())],
        };
        vm.run_sys(YunoSys::Audio, &play).unwrap();
        vm.audio_set_duration(CH_SE0, 100);
        let now = (vm.now_ms)();
        vm.audio.update(now + 200);
        assert!(!vm.audio.is_playing(CH_SE0, now + 200));
        // util 203 (se_is_playing) reports 0.
        let poll = ParamList { params: vec![VmParam::Expr(203)] };
        vm.run_util(YunoUtil::SeIsPlaying, &poll).unwrap();
        assert_eq!(var16(&vm, 18), 0);
    }
}
