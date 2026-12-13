# AGENTS.md — orientation for LLM agents

Read this first. It explains what this repo is, where things live, and the
rules that are easy to get wrong.

## What this project is

A Rust → WebAssembly port of the **ai5-sdl2** engine (a C/SDL2 reimplementation
of elf's AI5WIN engine), set up to play **YU-NO** (elf Classics, 2000) in the
browser. No C toolchain is used anywhere in the build.

- Reference C engine: `external/ai5-sdl2/` (git-ignored, read-only reference)
- Its library: `external/ai5-sdl2/subprojects/libai5/` (git submodule — must be
  initialised with `git submodule update --init subprojects/libai5`; it is
  **not** populated by default)
- Game files: `Games/YUNO/` (git-ignored; user's own copy, never bundle or commit)
- License: GPL-2.0-only (the reference engine is GPL-2.0-only; a port is a
  derivative work). Keep that in mind before copying any logic verbatim.

## Repository layout

| Path | Purpose |
| --- | --- |
| `Cargo.toml` | Workspace root; shared version/edition/license |
| `crates/ai5-core/` | Platform-independent engine core. **No browser APIs.** Testable natively. |
| `crates/ai5-core/src/arc.rs` | `.ARC` archive reader (typical XOR-index format) |
| `crates/ai5-core/src/lzss.rs` | Byte-aligned LZSS decompressor |
| `crates/ai5-core/src/config.rs` | `AI5WIN.INI` / `AI5ENG.INI` parser |
| `crates/ai5-core/tests/yuno_archives.rs` | Integration tests against real game files (env-gated) |
| `crates/ai5-core/examples/arc_dump.rs` | Dev tool: dump an archive's index |
| `crates/yuno-web/` | wasm-bindgen glue. Only crate allowed to use `wasm-bindgen`. |
| `web/` | Static site (`index.html`, `main.js`). `web/pkg/` is build output. |
| `README.md` | Project plan, phases, milestones |

**Naming rule:** the core crate is `ai5-core` (named after the engine), not
after the game. Game-specific data belongs in `Games/` and manifests, not in
crate names.

## Commands

```sh
# native tests (unit + synthetic)
cargo test -p ai5-core

# integration tests against real files (skipped if the env var is unset)
YUNO_GAME_DIR="$PWD/Games/YUNO" cargo test -p ai5-core --test yuno_archives

# dump an archive index
cargo run -q -p ai5-core --example arc_dump -- Games/YUNO/zDATA.ARC

# build the wasm package for the web shell
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg

# serve the site
python3 -m http.server -d web
```

Toolchain: `cargo`, `rustup target wasm32-unknown-unknown`, `wasm-pack`.
Do **not** introduce meson, make, Emscripten, or any C dependency.


## Engine reference map (ai5-sdl2 / libai5)

When porting a feature, find the C source here first:

| Concern | C reference |
| --- | --- |
| Archive index + key recovery | `subprojects/libai5/src/arc/open.c` |
| Archive public API / flags | `subprojects/libai5/include/ai5/arc.h` |
| LZSS (byte and bitwise) | `subprojects/libai5/src/lzss.c` |
| Game IDs and `game_is_aiwin()` | `subprojects/libai5/include/ai5/game.h` |
| Asset loading (`asset_*`) | `src/asset.c` |
| INI config options | `README.md`, `CONTROLLER.md` in `external/ai5-sdl2/` |
| YU-NO specifics | `src/yuno.c`, `src/classics.c` |
| VM / bytecode | `src/vm.c`, `src/sys.c` |
| Text, menus, graphics | `src/text.c`, `src/menu.c`, `src/gfx.c`, `src/effect.c` |
| Audio | `src/audio*.c` |
| Save data | `src/savedata.c` |

`src/` files `#include "ai5/..."` headers that live in libai5. If a header is
missing, the submodule isn't initialised.

## Facts about the YU-NO data (verified)

- Engine target: `YUNO` is `GAME_YUNO`. `game_is_aiwin()` is **false**, so
  compressed entries use **byte-aligned** LZSS (`lzss::decompress`), not the
  bitwise variant (`lzss_bw_decompress`, used by Kawarazakike/Shuusaku/Kisaku).
- `AI5ENG.INI` (English) references `zBG.ARC`, `zMES.ARC`, `zDATA.ARC`,
  `MUSIC.ARC`, `EFFECT.ARC` (`bARCEFFECT=0`, so EFFECT is not archived).
  `AI5WIN.INI` (Japanese) references `BG.ARC`, `MES.ARC`, `DATA.ARC`.
- `.ARC` index: first u32le = file count, then fixed-size entries of
  `name[N] + u32 offset + u32 size`, XOR-obfuscated. `N`, the name XOR key, the
  field order, and both XOR keys are **recovered**, not stored. See `arc.rs`.
- Verified: `zBG.ARC` (1125 entries), `zMES.ARC` (904), `zDATA.ARC` (478).
  In `zDATA.ARC` the last entry ends exactly at the archive size.
- File names are Shift-JIS in the original. `Entry::name` holds raw bytes;
  decoding to UTF-8 is not implemented yet.
- Archives are large (`MUSIC.ARC` ≈ 1.8 GB). Never read a whole archive into
  memory; `Archive<R>` reads entries on demand via `Seek`.

## Rules for editing

1. **Keep `ai5-core` pure.** No `wasm-bindgen`, `web-sys`, or `std::fs` in
   library code. Filesystem and browser I/O go in `yuno-web` or in tests.
   `Archive<R: Read + Seek>` is generic on purpose.
2. **Port, don't guess.** Each format detail should cite the C function it
   mirrors. If the C behaviour is unclear, read it; do not invent a format.
3. **Preserve reference quirks** that affect correctness: 32-bit wrapping
   arithmetic in index validation, and truncated-LZSS tolerance.
4. **No copyrighted data in the repo.** Tests needing real files must be
   env-gated and skip cleanly when the variable is unset.
5. **Verify before claiming.** Run `cargo test --workspace`, and the wasm build
   when `yuno-web` changes. Check decoded output against file sizes.
6. Use `editor` for small edits. `new_text` over ~6000 chars is rejected, so
   split large files into several edits.

## Known gaps / next steps

- MES (script) decoding and the VM are not started.
- LZSS output is verified for structure only (sizes, no panics), not against a
  known-good decoded script. Check this when MES parsing starts.
- `yuno-web` only exposes INI parsing; no archive or rendering bindings yet.
- Shell output in this environment sometimes comes back garbled or missing.
  Redirect output to a file under `/tmp` and read it back.
