# MES bytecode and VM: format reference (YU-NO / AI5 Classics)

This document describes the MES script format as the Rust port in
`crates/ai5-core` implements it, and the C it was ported from. It is written
for future contributors and LLM agents. Read it before changing `memory.rs`,
`vm.rs`, or `tables.rs`.

Every claim cites its C source under `external/ai5-sdl2/`. Where the port
deliberately differs, the section says so. When this document and the C
disagree, the C wins and this document should be fixed.

---

## 1. Status

| Area | State |
| --- | --- |
| Archive reading (`arc.rs`, `lzss.rs`) | Done, verified against real files |
| Flat memory model (`memory.rs`) | Done, layout asserted in tests |
| Bytecode interpreter (`vm.rs`) | Done for all YU-NO statements and expression opcodes |
| SYS/UTIL dispatch (`tables.rs`, `vm.rs`) | Tables complete. Bodies: see section 8 |
| Real START.MES | Runs palette, graphics, cursor, `def.mes` load, farcall, savedata read; reaches the menu and parks for input |
| Rendering | Text cursor math is exact. Glyphs not drawn. CG blit is opaque and unverified |
| Input | Ported: edge-triggered press queue; the VM parks at blocking points and resumes via `tick` (section 7) |
| Menus | Ported: `menu_exec` (0x15) runs the loop, parks/resumes on the press queue; proc 39 ("update menu") runs once per loop pass (`menu.c:96`) |
| Audio | Not ported. Stubbed or stopped (section 8) |
| Animation (S4) | Ported: 100 streams, the `anim.c` state machine, S4 draw calls (copy/fill/compose/masked/swap/palette), pumped from the VM statement loop and the wait paths (section 7) |
| Parser (`mes.rs`) | Kept as an analysis tool only. Not used at runtime |

Run the real script (needs the game files):

```sh
YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -q -p ai5-core --example run_script -- START.MES
```

---

## 2. Files and archives

| Name | Used by | Read with | Notes |
| --- | --- | --- | --- |
| `MES.ARC` / `zMES.ARC` | `vm_load_mes`, `asset_mes_load` | `Compression::Lzss` | Script entries. English build uses `zMES.ARC` |
| `DATA.ARC` / `zDATA.ARC` | `vm_load_data_file`, `asset_data_load` | `Compression::Lzss` | `def.mes`, `flame.a6`, `map.a6`, etc. |
| `BG.ARC` / `zBG.ARC` | `_asset_cg_load` | `Compression::Raw` | GP8 images. The GP8 body is LZSS inside (`gp8.rs`) |
| `FLAGnn` (loose) | `savedata_read`, `_sys_save_name_fmt("FLAG%02u")` | raw bytes | Save slot `nn` |

Which archive name is used depends on the INI. `AI5ENG.INI` names the `z*`
archives, and `AI5WIN.INI` names the plain ones (`src/main.c:627`).
The port upper-cases names before every lookup (`WebFiles`, `DirFiles`). Whether
the C `archive_get` is case-sensitive has not been checked.

Names inside archives are Shift-JIS bytes. The VM passes them as `String`s with
`from_utf8_lossy`. This is harmless for the ASCII names used here, but would
break a Japanese filename.

---

## 3. Memory model

The engine addresses one flat 32-bit buffer, `struct memory` (`include/memory.h`).
Every script pointer is a byte offset into it. Pointers are never host
addresses. The port keeps this model: `memory::Memory` is a `Vec<u8>` of
`MEMORY_SIZE` bytes.

Layout (`src/yuno.c` lines 44-51 and `include/memory.h`):

| Offset | Size | Name | Contents |
| --- | --- | --- | --- |
| `0x0000` | 128 | `mes_name` | NUL-terminated upper-case current MES name |
| `0x0080` | 4096 | `var4` | One byte per flag (`cflag`) |
| `0x1080` | 4 | `sysvar16_ptr` | Pointer to `sysvar16` (`SYSVAR16_OFF`) |
| `0x1084` | 26×2 | `var16` | Script variables, u16 |
| `0x10B8` | 26×2 | `sysvar16` | System variables, u16 (section 3.1) |
| `0x10EC` | 26×4 | `var32` | Script variables, u32 |
| `0x1154` | 161×4 | `sysvar32` | System variables, u32 (section 3.2) |
| `0x13D8` | | heap | `sysvar16[0]` points here after init |
| `0x2000` | `0x630D40` | `file_data` | Loaded MES, DATA, and CG bytes |
| `0x632D40` | 0x400 | `palette` | 256 × `[B, G, R, 0]` |
| `0x633140` | 0x400 | `saved_palette` | |
| `0x633540` | 200×4 | `menu_entry_addresses` | |
| `0x633860` | 200×4 | `menu_entry_numbers` | |
| `0x633B80` | 2048×64 | `backlog` | Not used yet |
| `0x653B80` | 52 | `map_data` | |
| `0x653BB4` | | end | `MEMORY_SIZE` |

Access rules (`mem_ptr_valid` in `include/memory.h`): a range is valid when
`p >= memory_raw && p + size <= memory_end`. The port's `Memory::range` does
the same check on `i64` offsets.

### 3.1 `sysvar16` indices (script numbering)

Scripts use the CLASSICS table numbers from `subprojects/libai5/src/mes/codes.c`
(`CLASSICS_INT_TO_SYSVAR16`). **These are not the enum order in `ai5/mes.h`.**
The two differ, so always use the table numbers.

| Index | Name | Index | Name |
| --- | --- | --- | --- |
| 0 | heap | 12 | font_width |
| 1 | dst_surface | 13 | font_height |
| 2 | **flags** | 14 | font_weight |
| 3 | cursor_x | 15 | char_space |
| 4 | cursor_y | 16 | line_space |
| 5 | text_start_x | 17-20 | cg_x, cg_y, cg_w, cg_h |
| 6 | text_start_y | 21 | nr_menu_entries |
| 7 | text_end_x | 22 | menu_no |
| 8 | text_end_y | 23 | mask_color |
| 9 | text_cursor_x | | |
| 10 | text_cursor_y | | |
| 11 | display_number_flags | | |

### 3.2 `sysvar32` indices

| Index | Name | Index | Name |
| --- | --- | --- | --- |
| 0 | memory (base) | 7 | file_data (`0x2000`) |
| 1 | cg_offset (`0x20000`) | 8 | menu_entry_addresses |
| 2 | data_offset | 9 | menu_entry_numbers |
| 5 | palette | | |

### 3.3 Initial state (`yuno_mem_init` / `yuno_mem_restore`)

`flags = 0x260d`, text end `640×400`, font `16×16`, char and line space `16`,
mask color `0`, `sysvar32[1] = 0x20000`. `restore` writes the pointer table and
`sysvar16[0] = HEAP_OFF`.

### 3.4 Engine flags live in `sysvar16[2]`

Engine flags (`enum game_flag`, `RETURN`, `MENU_RETURN`, `LOAD_PALETTE`,
...) are **not** stored outside memory. `vm_flag_is_on` / `vm_flag_on` /
`vm_flag_off` (`include/vm.h:227-245`) read and write bits of
`sysvar16[FLAGS]` through `game->flags[]`. Scripts can see and modify them.
Bit values for YU-NO are in `src/yuno.c` (`.flags`), mirrored in
`memory::flag`.

---

## 4. Bytecode: execution

### 4.1 Instruction pointer

`vm.ip = { code, ptr }` (`include/vm.h:33`). `code` is the memory offset the
current bytecode starts at, and `ptr` is the offset within it. Every read is
`memory[code + ptr]`, advancing `ptr`.

- `vm_init` sets `code = file_data` (`0x2000`), `ptr = 0`.
- Jump targets (`JZ`, `JMP`, `DEF_PROC` skips, `DEF_MENU`) are **absolute
  offsets within the current `code` buffer**, not memory addresses.
- `FARCALL` swaps `code` to an absolute memory address (section 4.9).

### 4.2 Main loop (`vm_exec`, `vm_exec_statement`)

```
exec():
  scope += 1
  loop:
    if RETURN flag set:
      if scope != 1: break            (unwind nested scopes)
      clear RETURN; ip.ptr = 0        (restart the current MES)
    if op at ip == 0x00: break        (END, the statement terminator)
    if op has a statement handler: consume op, run handler
    else if op is hankaku:  unprefixed hankaku text (op not consumed)
    else:                   unprefixed zenkaku text (op not consumed)
  scope -= 1
```

`0xFF` is a breakpoint in the debugger, and it is an error in the port.

### 4.3 Statement opcodes (YU-NO)

Source: `include/classics.h` `CLASSICS_STMT_OP` plus the YU-NO overrides in
`src/yuno.c` (`[0x03]`, `[0x05]`, `[0x0f]`). Handlers are in `src/vm.c`.

| Op | Name | Operands and behaviour |
| --- | --- | --- |
| `00` | END | Terminator. `end_code` for AI5 (`include/game.h`) |
| `01` | TXT (zenkaku) | Zenkaku string, zero-terminated. Draws text |
| `02` | STR (hankaku) | Hankaku string, zero-terminated. Draws text |
| `03` | SET_FLAG_CONST | `word i`, then expr list. `var4[i++] = expr & 0xF`. YU-NO overrides with `4bit_wrap` |
| `04` | SET_VAR16 | `byte i`, then expr list. `var16[i++] = expr` (u16) |
| `05` | SET_FLAG_EXPR | `expr i`, then expr list. `var4[i++] = expr & 0xF` |
| `06` | PTR16_SET8 | `expr i`, `byte var`, then expr list. Byte store at `var16[var] + i` |
| `07` | PTR16_SET16 | `expr i`, `byte var`, expr list. u16 store at base + 2i |
| `08` | PTR32_SET32 | `expr i`, `byte var`, expr list. u32 store at base + 4i |
| `09` | PTR32_SET16 | `expr i`, `byte var`, expr list. u16 store at base + 2i |
| `0A` | PTR32_SET8 | `expr i`, `byte var`, expr list. Byte store at base + i |
| `0B` | JZ | `expr v`, `dword target`. Jumps to `target` unless `v == 1` |
| `0C` | JMP | `dword target`. Unconditional |
| `0D` | SYS | `expr no`, then params. Dispatch to `YunoSys[no]` |
| `0E` | MESJMP | params (name). Loads that MES, sets RETURN. Does not return |
| `0F` | MESCALL | params (name). Calls that MES, then returns (saves procedures) |
| `10` | DEF_MENU | params (menu no), `dword skip`. Registers the next bytecode as a menu entry |
| `11` | CALL_PROC | params (proc no). Runs `procedures[no]` and returns |
| `12` | UTIL | params, first is the UTIL number. Dispatch to `YunoUtil[no]` |
| `13` | LINE | `byte arg`. If arg is 0: newline (cursor to start_x, y += line_space) |
| `14` | DEF_PROC | `expr no`, `dword skip`. Body follows immediately, and execution resumes at `skip`; see 4.6 |
| `15` | MENUEXEC | Runs the menu loop. Parks/resumes on the press queue |
| `16` | SET_VAR32 | `byte i`, then expr list. `var32[i++] = expr` |

Unknown opcodes (`0x17`-`0x1F`, `0x20`+) are not statements. They fall into
unprefixed text, exactly as C does (`vm_exec_statement`).

### 4.4 Statement operand "expr lists"

The `do { ... } while (read_byte())` pattern. After each store the next byte
is read. A non-zero byte means another `(target, expression)` pair follows,
and a zero byte ends the statement. This is the structure of 03, 04, 05, 16,
and the 06-0A stores. For 06-0A the target is an element index, and it advances
by one element per pair.

### 4.5 Expressions (`vm_eval`)

RPN. Operands are pushed onto a 1024-entry `u32` stack (`VM_STACK_SIZE`). The
expression ends at `0xFF`. At that point exactly one value must remain on the
stack, otherwise the VM errors (`vm_expr_end`).

| Op | Meaning |
| --- | --- |
| `00`-`7F` | Push the byte as an immediate |
| `80 b` | Push `var16[b]` |
| `A0 b` | Pop index `i`. Push u16 at ptr16(`b`) + 2i. `b == 0` selects sysvar16 |
| `C0 b` | Pop index `i`. Push u8 at `var16[b]` + i. **No `-1`** (quirk, section 5) |
| `E0`-`F0` | Binary ops: `+ - * / % && || & | ^ < > <= >= == !=`. Pop `b`, then `a`, push `a op b` |
| `E5` | Rand: pop `r`, push rand() % r. **Stand-in PRNG** (section 9) |
| `F1 w` | Push imm16 |
| `F2 d` | Push imm32 |
| `F3 w` | Push `var4[w]` (imm16 index) |
| `F4` | Pop `i`, push `var4[i]` |
| `F5 b` | Pop `i`, push u32 at ptr32(`b`) + 4i. `b == 0` selects sysvar32 |
| `F6 b` | Pop `i`, push u16 at ptr32-var(`b`) + 2i. Always `var32[b-1]` base |
| `F7 b` | Pop `i`, push u8 at ptr32-var(`b`) + i. Always `var32[b-1]` base |
| `F8 b` | Push `var32[b]` |
| `FF` | End. Pop the result and check the stack is empty |
| other | Pushed as a literal (`vm_eval` pushes any op without a handler) |

Binary operators use wrapping `u32` arithmetic, and comparisons are unsigned.
Division or modulo by zero is an error. (C would crash with SIGFPE.)

### 4.6 DEF_PROC and CALL_PROC

`DEF_PROC`: evaluate `no`, then record `procedures[no] = { code, ptr_after_dword }`
(the position of the skip dword plus 4). Then read the dword and set
`ip.ptr` to it. The procedure body is therefore the bytes **right after the
DEF_PROC statement**, and execution skips over them to the dword target.

`CALL_PROC`: read params, take `expr 0` as the number, save `ip`, set
`ip = procedures[no]`, run `exec()`, then restore `ip`. The body must end with
its own END (`0x00`). `procedures` is global. `MESCALL` saves and restores it.

### 4.7 Parameters (`vm_read_params`)

```
params := (type-byte != 0 ...) 0x00
type 0x02 : expression (eval follows, value is pushed to the param list)
other     : NUL-terminated string (max 64 chars, else error)
```

`MAX_PARAMS` is 30. Strings are used by `MESJMP`, `MESCALL`, `File.load`,
`Image.load`. Expressions are evaluated **eagerly, in order**, before the
call, and the trace shows the results.

### 4.8 Text (`read_zenkaku`, `read_hankaku`, `vm_draw_text`)

- Zenkaku: 2-byte Shift-JIS. Lead bytes `81-9F`, `E0-EF`, `FA-FC`
  (`mes_char_is_zenkaku`).
- Hankaku: 1-byte. Everything else (`mes_char_is_hankaku`).
- An unprefixed run (op byte not in the statement table) reads until a
  non-matching byte or NUL. The NUL is consumed, but a non-matching byte is not.
- `vm_draw_text(text, 8)` (YU-NO): per character, the cell width is
  `char_space / 8` (zenkaku) or `char_space / 16` (hankaku). It wraps at
  `text_end_x`, pulls openers and closers across lines, and stores the new
  cursor. **The layout math is ported exactly. Glyphs rasterize through
  `FontLibrary::draw_glyph`.**
- **English path (`yuno_eng`)**: the host sets `yuno_eng` per run (C:
  `main.c`, set once for the `yuno-eng` game name), and `yuno_draw_text`
  branches to `yuno_eng_draw_text` (`vm.rs`). No line-breaking — the script
  positions each line itself — and per-glyph advances from C's `char_size_p`
  table at size 16 (ported verbatim, `vm.rs`), the face's own advance at
  other sizes. Glyphs draw solid — C's indexed blit paints mono glyphs, so
  the port thresholds fontdue's coverage (`font.rs`) — at pixel x,
  not cell x. Cursor quirk: the sysvar
  stores x as a multiple of 8, but AI5ENG.EXE continues from the precise
  pixel — `eng_x_last`/`eng_x_col_last`/`eng_y_last` (C's function-scope
  statics) carry the exact position between calls. Font selection switches
  with the same flag: every size uses the ENG face — `msgothic.ttc` face 1
  (MS PGothic, C's `gfx_text_init` pairing) when the host supplies the
  collection, else the Kosugi fallback (§7 rows 15-16) instead of the
  `size <= 18` small/large rule.

### 4.9 MES calls and FARCALL

- `MESJMP name`: loads `name` at `file_data+0`, sets `mes_name`, sets RETURN.
  The current scope unwinds, and the new script starts at offset 0.
- `MESCALL name`: pushes a frame `{ip, mes_name, procedures}` (depth limit 128),
  loads and runs `name`, then pops the frame. If RETURN was not set, it restores
  `ip.ptr`, procedures, and reloads the caller's MES from `MES.ARC`. Reloading
  matters because a sub-script overwrites `file_data`.
- `FARCALL addr` (`SYS 13`, `sys_farcall`): `addr` must be below `MEMORY_SIZE`.
  It runs with `code = addr`, `ptr = 0`, then restores `ip`. Used to run
  `def.mes` loaded at `file_data+0x13880`, which is memory `0x15880`.

### 4.10 SYS and UTIL

Tables: `src/yuno.c` `.sys` (lines 1007-1028) and `.util` (1029-1059). Ported
in `tables.rs`. Calls are dispatched in `vm.rs` (`call_sys`, `run_sys`,
`call_util`, `run_util`). Each call writes one trace line:

```
SYS 9 (classics_palette) [0x0] -> OK
```

Outcomes: `OK`, `STUB: ...` (skipped on purpose, see section 8), `ERROR: ...`
(the run stops), `INVALID`, `UNKNOWN SLOT`.

---

## 5. Pointer quirks (preserve these)

The engine is 32-bit. Pointer arithmetic wraps modulo 2^32, and `var - 1` is
unsigned. The port reproduces this in `vm.rs`:

| Opcode | C | Port |
| --- | --- | --- |
| `C0` ptr16 get8 | base = `var16[var]` (no -1) | same |
| `A0` ptr16 get16 | `var==0` → sysvar16, else `var16[var-1]` | same |
| `F5` ptr32 get32 | `var==0` → sysvar32, else `var32[var-1]` | same |
| `F6`/`F7` ptr32 get16/8 | always `var32[var-1]`, no `var==0` branch | `var-1` as u32: `0xFFFFFFFF`, element address wraps to `VAR32_OFF - 4`, so it reads sysvar16's tail as the pointer |
| `07` ptr16 set16 | like A0 | same |
| `08` ptr32 set32 | like F5 | same |
| `09`/`0A` ptr32 set16/8 | always `var32[var-1]` | same as F6/F7 |
| all `ea(base, off)` | wrap at 2^32 | `ea()` in `vm.rs` |

`ea()` returns an `i64` in `[0, 2^32)`, and the `Memory` accessors then reject
anything at or past `MEMORY_SIZE`. Indices into `var4`, `var16`, `var32`
are checked the same way (`CHECK_*` macros in `vm.c`).

Test coverage: `var_minus_one_wraps_to_previous_slot` and
`var_minus_one_pointing_outside_memory_is_out_of_bounds` in `vm.rs`.

---

## 6. Interpreter invariants

- `vm.ip` changes only through the statement handlers, `farcall`, `mescall`,
  `call_procedure`, and the RETURN reset in `exec_loop`.
- Every error aborts the run. The VM is not resumable after an error.
- `steps` counts statements. `step_limit` (default 500M) stops a looping script
  with an error instead of hanging the host. C has no cap; the port's valve must
  stay generous because animation waits are busy-waits that burn statements
  while the animation advances on the real clock (see section 7).
- The expression stack is shared across nested calls, as in C.

---

## 7. Divergences from the C engine

| # | Divergence | Why |
| --- | --- | --- |
| 1 | The MES name is kept in full. C saves only 12 bytes in `MESCALL` (`vm.c` `memcpy(frame->mes_name, ..., 12)`), which breaks names over 12 chars such as `MUSICMODE.MES` | C behaviour is a bug. Reproducing it has no value |
| 2 | `PALETTE_SET` with a colour fills all 256 entries. C writes only 64 (loop steps by 4 over a 256-byte buffer) | The rest of C's buffer is uninitialised, so there is nothing to reproduce |
| 3 | `rand()` is a deterministic LCG, not glibc `rand()` | Scripts depending on the exact sequence will differ |
| 4 | Timed waits (`sys_wait` timed, `util_delay`, `util_wait_until`, palette fades) wait real time against `now_ms`, pumping animation each pass like C's `vm_timer_tick` loops; they spin with `yield_now` instead of `SDL_Delay`, and a budget park interrupts mid-wait via `pending_wait` so the host renders during waits. `GET_TICKS` returns `clock_ms`, kept in step with real time | C blocks in real time; the wasm host has no sleep, so the port spin-waits — same semantics. The original virtual-clock counter made every wait instant, so scene pacing collapsed and animations raced ahead of the script |
| 5 | Input-wait (`SYS 11` without a time argument) parks the VM and resumes via `tick` when a press is queued | No real input device; the host supplies presses from key-down events |
| 6 | `CHECK_INPUT` reads the edge-triggered press queue: a press reads as down only in the poll that consumes it | Input is edge-triggered, not C's level-triggered `input_down` |
| 7 | Missing data or save files warn and continue | Matches C |
| 8 | Division and modulo by zero are errors | C would crash |
| 9 | Opaque CG blit: index 0 is drawn, not treated as transparent | Transparency rule in `gfx_draw_cg` not checked yet |
| 10 | Input is an edge-triggered press queue, not C's level-triggered `input_down`: each press is consumed by exactly one action; holding a key does not auto-repeat | The web host delivers discrete key-down events |
| 11 | `menu_exec` dispatches presses in arrival order (FIFO); C re-checks ACTIVATE, then CANCEL, then the directions every frame | The queue has no frame priority |
| 12 | Procedure 39 ("update menu") runs once per `menu_exec` loop pass (before each input check and after each dispatch). C calls `vm_call_procedure(39)` every loop iteration (`menu.c:96`), including the no-input `vm_delay` branch | The park model has no idle frames of its own; the web host approximates C's idle branch by resuming a parked menu loop on an interval (`frontend/main.js` idle ticker: one `run_chunk` per ~33 ms while `park_reason` is `Menu`), so hover/mouse updates still run between presses |
| 13 | The virtual clock is synced to real time every statement (`exec_statement`: `clock_ms = max(clock_ms, elapsed)`) | C's `vm_get_ticks()` is `SDL_GetTicks()` (real time, `input.c`); spin loops like `util_check_cursor` must terminate |
| 14 | Glyph advance widths come from fontdue, not SDL_ttf: fractional advances round to whole pixels | Only visible on the English path at sizes other than 16 and for non-ASCII at 16; size-16 ASCII uses C's ported `char_size_p` table |
| 15 | The English face is `msgothic.ttc` face 1 (MS PGothic) when the host supplies the collection, else Kosugi-Regular | C's `gfx_text_init` pairs `msgothic.ttc` with face 1 for the ENG build; the port extracts the face itself (fontdue cannot read collections). Without the user's copy of the collection the page falls back to a regular-weight OFL face; ai5-sdl2's own fallback (NotoSansJP-Thin) is illegible at browser raster sizes |
| 16 | Solid (mono) glyph rendering is approximated by thresholding fontdue's antialiased coverage | C renders mono glyphs (`TTF_RenderGlyph32_Solid`, `text_antialias = false`) and paints any non-zero coverage; fontdue produces only AA coverage and FreeType's mono paints partial strokes, so the port thresholds below half coverage to approximate the mono raster |
| 14 | Palette crossfade (SYS 9 fns 1/2) interpolates the display palette toward the target in 16 ms slices via `wait_real` (budget-parkable; fade state stashed in `pending_fade` across parks), then snaps to the target — matching C's `_gfx_palette_crossfade_colors` frame loop, which pumps `vm_peek` per `FADE_FRAME_TIME` frame | C blocks in real time; the port spin-waits in parkable slices so the wasm host renders intermediate palettes mid-fade. The earlier end-snap version popped colours when the transparent menu faded in over the game window |
| 15 | Display hide/unhide (SYS 9 fns 3/4) render the framebuffer as opaque black while hidden | C clears the renderer and blocks updates (`gfx_display_hide`); the port has no renderer state |
| 16 | SYS 14 bounds-checks `(x, y)` against the current screen surface and leaves var16[18] untouched out of view | C checks `gfx_view` (fixed 640x400, `sys.c`); the port tracks the active surface instead |
| 17 | A farcall whose target equals the caller's own stream base is warned about and skipped | Menu dispatch with var16[18] = 0 lands on the dispatcher itself (`menu_entry_addresses[0]`); C would recurse until its stack dies |
| 18 | Call depth is capped at 256 frames (`MAX_CALL_DEPTH`) with a clean error | C recurses natively per farcall; the port fails traceably instead of overflowing |
| 19 | Progressive copy (SYS 10 fn 20) completes immediately | C animates it over frames; the port has no incremental draw state |
| 20 | Save-file writes persist host-side: C's `savedata.c` writes `FLAG%02u` next to the game (open/seek/write); the port queues whole-file contents as write events (`take_save_writes`), the worker drains them after each run, and the host stores them in IndexedDB ('yuno-saves') and re-registers them with the engine. The VM keeps an in-memory overlay, so reads after writes within a run see the new bytes; on page load, saved FLAG files register on top of the shipped ones. A save manager UI lists every slot the engine can see (`list_saves`: overlay plus registered FLAG files), downloads each through `read_save` (the engine's own view, overlay winning), imports files back in, and deletes slots via `forget_save` plus the browser stores | wasm has no filesystem; IndexedDB is the browser's persistent store (the downloader already uses it for game files). C has no save-management UI; the exports exist so the host can manage slots without special-casing the engine |
| 21 | A save missing at write time reads as `MEM16_SIZE` zero bytes (C's `open_save` creates such a file via `create_save`); a save missing at read time warns and skips — C would create the zero file and read zeros from it | The port never materialises files host-side for reads; the write path's zero-fill matches C's bytes |
| 20 | `draw_cg` clips out-of-bounds blits with a warning instead of asserting; invalid Unicode draws as an empty glyph; font weight (bold) is ignored | C asserts or substitutes via SDL_ttf; the bundled fonts carry no bold face |
| 21 | The mouse-cursor position is fed by the host from browser mouse events (`set_cursor_pos`), and `util_check_cursor` detects movement like C. `cursor_set_pos` sets a logical position instead of warping the OS pointer | C reads the hardware cursor (`cursor_get_pos`) and `cursor_set_pos` warps it (`SDL_WarpMouseInWindow`, `cursor.c`); the port has no OS-pointer control or hardware cursor |
| 22 | Animation draws land in the framebuffer as streams execute, but the one-shot `run_script` still returns only the final framebuffer | Phase 1 gets the engine running and drawing; frame-by-frame interleave is now wired via the bounded-run budget (row 27). `run_script` remains for non-streaming callers |
| 23 | `yuno_anim` function 20 (`anim_set_offset`) scales only x by 8: `anim_set_offset(p1, p2*8, p3)`. y is passed through, not multiplied | Follows `yuno_anim` in `src/yuno.c`; an earlier note claiming `p3*8` was wrong |
| 24 | Only the S4 animation type is ported (`anim_type = ANIM_S4`, `anim_draw_call_size = 33`). A8/A paths and the `anim_load_palette` hook are absent | YU-NO hits the `anim_set_game` default branch (S4); C's `anim_load_palette` is NULL for YU-NO, so the port always takes the draw-call path (`src/anim.c`) |
| 25 | A statement-count cap (`DEFAULT_STEP_LIMIT`, 500M) stops runaway scripts with an error | C has no cap and would spin forever on a buggy script; animation waits are busy-waits, so the cap needs headroom (section 6) |
| 26 | Animation pumping (`anim_execute`) is gated on the **real** clock, not `clock_ms` | C gates on `vm_get_ticks()` = `SDL_GetTicks()` (real time). `clock_ms` is VM-managed and can drift from real time; a virtual-clock gate freezes the pumps while the script busy-waits on `util_anim_running` — the streams never reach HALTED and the run dies on the step cap. With the real-clock gate the streams complete and the waits end, as in C |
| 27 | Bounded runs: `run_bounded`/`run_mes_bounded` arm a real-time budget (`now_ms` clock); a statement that reads past the deadline parks with `ParkReason::TimeBudget` at its own start, so resume re-runs it exactly once. The wasm host streams the intro in ~33 ms chunks and renders each chunk's framebuffer (`run_script_bounded`/`run_chunk`/`stream_done` in `yuno-web`; loop in `frontend/streaming.js`) | C renders inside its own frame loop and never hands control back mid-run. Port innovation for browser frame streaming (row 22): without it the intro plays offscreen and only the final title menu is visible. Internal waits (`wait_real`) check the budget and park mid-wait — the absolute target is stashed in `pending_wait` and the re-dispatched syscall resumes there — so a chunk never overshoots a wait |
| 28 | Game-cursor bitmaps are pre-extracted from AI5WIN.EXE's PE resources (`cursor.rs`, a port of `cursor_init`/`read_cursors`/`read_cursor` in `src/cursor.c`) by the `cursor_extract` example into `frontend/cursors/` (git-ignored) and shown as a CSS `cursor: url(...)` on the canvas, driven by `get_cursor_state` (`loaded/visible/current/frames/animating`). The VM tracks the active image index (`cursor_current`, set by `System.Cursor.function[4]`); the frontend alternates the two animation frames every 500 ms while animating | C hands bitmaps to the OS as hardware cursors (`SDL_CreateColorCursor`/`SDL_CreateCursor`) and alternates frames on an SDL timer (`anim_cb`, `cursor.c`). The browser has no in-page hardware cursor, so the CSS cursor is the equivalent. `cursor_load`'s `nr_cursors` bounds check is not reproducible at runtime (no exe in wasm); unknown indices fall back to the system pointer. Palette indices past `colors_used` read as black instead of C's uninitialized stack |
| 29 | Audio playback is host-driven: the VM tracks channel state (game volume 0-31, fades, `is_playing`/`is_fading`) and records play/stop/volume/fade events (`audio.rs`, port of `channel_*` in `src/audio_sdl_mixer.c` + `classics_audio`'s volume helpers); the worker drains them after each run and forwards them to the main-thread Web Audio player (`frontend/audio.js`), which fetches pre-extracted track WAVs (`audio_extract` on MUSIC.ARC/EFFECT.ARC into `audio/`, git-ignored) and decodes them with `decodeAudioData`. One-shot SE lengths go back to the engine via `audio_set_duration` so playback can end. C's two fade flavours (`channel_fade` ramps the chunk volume, `channel_mixer_fade` the channel volume) collapse into one gain ramp | C plays through SDL_mixer inside the engine; Web Audio needs the main thread and the 1.8 GB MUSIC.ARC must never enter the page. The entries are plain PCM WAV (C opens the archives `ARCHIVE_RAW` — asset.c — and hands them to `Mix_LoadWAV_RW`), so the browser decodes them natively; C's `pack_wav`/AWD-PCM path only applies to `.awd` archives, which YU-NO has none of. A track that fails to fetch leaves the engine thinking it still plays (logged, not fatal). C's `audio_update` fade throttle uses a `prev_fade_t` that is never assigned after init, so it never actually skips; the port runs the fade checks every call (same behaviour, no dead static) |
| 30 | Emulator-style save states: `Vm::save_state`/`Vm::load_state` (`state.rs`) snapshot the whole VM — memory, surfaces + palette, animation streams, audio channel state, ip/stack/procedures/mes/call stacks, menu and park state, input queue, save overlay/writes, cursor and rng/clock state — as a versioned hand-rolled little-endian codec; wasm exports `save_state`/`load_state` and the frontend's "Save states" panel captures into IndexedDB, restores and exports files | C has no counterpart: it restarts from the script. Port-only debug feature for jumping between game states. Host-owned pieces are excluded: `GameFiles`, the `now_ms` clock, the step budget, the font caches (re-rasterised on demand) and the audio event queue (dropped on restore so stale notifications never replay) |
| 31 | Image effects (`util_blink_fade`/`util_fade`/`util_copy_progressive`/`util_fade_progressive`, UTIL 5/10/20/21, `src/effect.c`) run as C does — a loop of pixel steps with `transition_update` waits between them — via `anim_execute` + `wait_real(step_ms)`, budget-parkable through `pending_effect` so a parked run re-applies the same idempotent step on resume. Dither-fill source reads and destination writes are clipped to surface bounds, and `config.transition_speed` is taken as 1 | C's `gfx_fade_down`/`gfx_fade_right` copy and sample whole rows of the clipped width from the source surface with no bounds check (and `gfx_blink_fade` memsets its top four rows unconditionally), so the reference can read or write past a smaller surface; the port clips rather than mirror the overrun. `transition_update` scales each step by `config.transition_speed`, which is 1.0 in `src/main.c`, so the port waits the raw 4 ms (progressive) / 10 ms (dither) values. These UTIL paths animate like C, unlike SYS 10 fn 20, which still completes immediately (divergence 19) |

---

## 8. Syscall status (YU-NO)

`OK` means ported. `STUB` means logged and skipped. `ERROR` means the run stops.

### SYS

| No | C name | Status |
| --- | --- | --- |
| 0 | sys_set_font_size | STUB (font metrics not ported) |
| 1 | sys_display_number | OK (ported from `sys_display_number` in `src/sys.c`: param 0 = value, drawn at the text cursor via the normal text path; `display_number_flags` sysvar16 controls digit count (low byte, 0 = natural width), halfwidth (bit 8; default fullwidth `０`-`９`, Shift-JIS `0x82 0x4f+n`), and measure mode (bit 10: `strlen` into var32[18], no draw)) |
| 2 | classics_cursor | OK (functions 0-6: reload/unload/save_pos/set_pos/load/show/hide). Tracks the active image index (`cursor_current`) for the host-side CSS cursor; bitmaps pre-extracted by `cursor_extract` (§7 row 28); position fed by host via set_cursor_pos |
| 3 | yuno_anim | OK (functions 0-3, 5, 6, 20 ported from `yuno_anim` in `src/yuno.c` onto `anim.rs`; S4 only, which is what YU-NO uses). Function 4 only warns in C; kept as a stub trace |
| 4 | yuno_savedata | OK — all functions (0/1 resume load/save, 2/3 load/save except mes name, 4/5 var4 read/save, 6 union, 7/8 var4 slice load/save, 9 copy, 11/12 jewel save, 13 set mes name). Writes queue for host persistence (IndexedDB, §7 rows 20-21); loads run `restore_yuno` like C's `mem_restore` |
| 5 | classics_audio | OK (functions 0/2/3/4/5/7/9/10/12/18 ported from `classics_audio` in `src/classics.c` onto the `audio.rs` channel state; playback is host-driven, §7 row 29). Sync fades (4/9) wait for the fade to finish, like C's `channel_fade_wait` |
| 7 | sys_file | OK for function 0 (DATA.ARC into file_data). Function 1 ERROR |
| 8 | yuno_load_image | OK in code (CG copy, GP8 decode, opaque blit, palette). Not yet exercised by START.MES |
| 9 | classics_palette | OK (0-4: set, crossfade, hide, unhide) |
| 10 | yuno_graphics | OK (0-6, 20: copy, copy_masked, fill_bg, copy_swap, swap_bg_fg, compose, invert_colors — the complete C table; fn 20 copies immediately, §7 row 19) |
| 11 | sys_wait | OK (parks for a queued press; `tick` resumes). OK (waited) for timed wait — real-time, budget-parkable |
| 12 | sys_set_text_colors_indexed | STUB |
| 13 | sys_farcall | OK |
| 14 | classics_get_cursor_segment | OK (offset = third param) |
| 15 | sys_menu_get_no | OK |
| 18 | sys_check_input | OK (reads the edge-triggered press queue) |
| 21 | sys_strlen | OK |
| 22 | sys_22 | STUB (C only warns) |
| 23 | yuno_set_screen_surface | STUB |
| 6, 16, 17, 19, 20 | empty or NULL | ERROR `not implemented` |

### UTIL

| No | C name | Status |
| --- | --- | --- |
| 1 | classics_get_text_colors | STUB |
| 3 | util_noop | OK |
| 5, 10, 20, 21 | blink, fade, copy_progressive, fade_progressive | OK (background transition effects ported from `src/effect.c` — animated pixel-step loops with `transition_update` waits, budget-parkable via `pending_effect`; see divergence 31) |
| 6, 12 | scale, pixelate | STUB |
| 8 | util_invert_colors | OK (XOR 0xF on surface 0 with raw pixel params — the same `gfx_invert_colors` as SYS 10 fn 6) |
| 11 | util_savedata_stash_name | OK |
| 14 | util_get_time | OK (stopwatch: param 0 records the start tick, later calls write elapsed hours/minutes/seconds to var16[7]/[12]/[18]) |
| 15 | util_check_cursor | OK (movement detected; cursor position fed by host via set_cursor_pos) |
| 17, 18 | save/restore animation | STUB (state-tracked no-op; restore cannot consume real per-stream flags yet) |
| 16 | util_delay | OK (waited; real-time wait pumping `anim_execute` each pass, like C's `vm_timer_tick` loop) |
| 19, 22 | anim_save_running, anim_running | OK (var16[18] reflects the animation engine; the save-side per-stream flag array is not stored) |
| 26 | util_yume | ERROR (not ported) |
| 200 | util_copy | OK (plain `gfx_copy` of the raw-pixel rect — no 8x scaling, unlike SYS 10) |
| 201 | util_bgm_play | OK (bgm play). MUSICMODE.MES forces the BGM to full volume first, like C |
| 202, 203 | bgm / se is_playing | OK — var16[18] from the VM's channel state; one-shot SE playback ends when the host reports the track length |
| 210 | util_get_ticks | OK (virtual clock) |
| 211, 212 | wait_until | OK (waited; real-time to the stop tick). 211 needs procedures 110 and 111; ACTIVATE fires 110, CANCEL fires 111, and the wait ends early — C's cutscene skip. The port checks its edge-triggered press queue between 16 ms wait slices instead of polling C's level-triggered keyboard |
| 214 | util_bgm_is_fading | OK — var32[13] from the VM's fade state |

MENUEXEC (statement `0x15`) is ported: it runs the menu loop and parks for
input. START.MES reaches it and waits.

---

## 9. Open questions and next steps

1. **English text path.** Resolved: `yuno_eng` is set by the host per run
   (`set_yuno_english`), and `yuno_eng_draw_text` / `en_char_size` are ported
   in `vm.rs` (see §4.8). Face: C uses MS PGothic; the page now serves the
   user's `msgothic.ttc` (face 1, extracted in `font.rs`) when present, with
   a Kosugi fallback (§7 rows 15-16).
2. **Glyph rendering.** The font lives in the executable or a data file. Find
   the source (`src/text.c`, `gfx_text_draw_glyph`).
3. **Graphics operations** (SYS 10, UTIL 5-21, 200). Mostly ported: copy,
   mask, fill, swap and invert (SYS 10), the background transition effects —
   blink, fade, copy_progressive, fade_progressive (UTIL 5/10/20/21,
   `src/effect.c`, §7 row 31) — and plain copy (UTIL 200). Remaining:
   horizontal scale and pixelate (UTIL 6/12).
4. **Audio.** Out of scope until the title screen is interactive. Animation is
   ported (`anim.rs`, S4); progressive per-frame presentation is wired
   (section 7, rows 22/27).
5. **`rand()`.** If scripts depend on the sequence, port glibc `random_r`
   TYPE_3 (the `rand` used by the reference build).

---

## 10. How to verify a change

```sh
# unit tests (hand-assembled bytecode, no game files)
cargo test -p ai5-core --lib

# real START.MES (skips without YUNO_GAME_DIR)
YUNO_GAME_DIR="$PWD/Games/YUNO" cargo test -p ai5-core --test yuno_title -- --nocapture

# trace the script step by step
YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -q -p ai5-core --example run_script -- START.MES

# decoded bytes of one archive entry, with offsets (encoding checks against the C)
cargo run -q -p ai5-core --example hexdump -- Games/YUNO/MES.ARC START.MES
```

When porting a handler, check the C in `src/vm.c` or `src/yuno.c` line by
line, add a hand-assembled unit test that encodes the expected bytes, and
record any new quirk in section 5 or 7.
