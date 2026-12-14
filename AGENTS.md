# Project rules

> Rust → WebAssembly port of the ai5-sdl2 engine (C/SDL2, elf AI5WIN) to play
> YU-NO (elf Classics, 2000) in the browser. Full context in `LAYOUT.md`.

## Conventions
- Rust 2021 workspace, two crates: `ai5-core` (pure engine core: `arc`, `lzss`, `config`, `mes`, `vm`) and `yuno-web` (wasm-bindgen glue, currently only INI parsing).
- `ai5-core` stays platform-independent: no `wasm-bindgen`, `web-sys`, or `std::fs` in library code. `Archive<R: Read + Seek>` is generic on purpose. Only `yuno-web` may touch browser APIs.
- No C toolchain anywhere: no meson, make, Emscripten, or C dependencies. `external/ai5-sdl2/` is a read-only C reference; its `subprojects/libai5` submodule is **not** populated by default — `git submodule update --init subprojects/libai5` before reading C sources.
- Port, don't guess: every format detail cites the C function it mirrors (doc comments already do, e.g. `libai5/src/mes/parse.c`). Read the C source before inventing a format.
- Preserve reference quirks that affect correctness: 32-bit wrapping arithmetic in index validation; truncated-LZSS tolerance.
- YU-NO specifics: compressed entries use **byte-aligned** LZSS (`lzss::decompress`), not the bitwise variant; entry names are Shift-JIS raw bytes in `Entry::name` — no UTF-8 decoding yet.
- Archives are large (`MUSIC.ARC` ≈ 1.8 GB): read entries on demand via `Seek`; never read a whole archive into memory.
- No copyrighted data in the repo. Game files live in `Games/` (git-ignored, user's own copy — never commit or bundle).
- Naming: core crate is named after the engine (`ai5-core`), not the game; game-specific data belongs in `Games/` and manifests.
- License: GPL-2.0-only (the C reference is GPL-2.0-only; a port is a derivative work). Keep attribution to the C source; no copyrighted assets in the repo.

## Tests
- Location: unit tests inline (`#[cfg(test)]` in `arc.rs`, `lzss.rs`, `config.rs`); integration tests in `crates/ai5-core/tests/` (`mes_parsing.rs` synthetic, `yuno_archives.rs` real files); dev tools as examples (`arc_dump.rs`, `mes_dump.rs`).
- Run: `cargo test -p ai5-core` (synthetic, always). Real-file tests are env-gated: `YUNO_GAME_DIR="$PWD/Games/YUNO" cargo test -p ai5-core --test yuno_archives`.
- Tests needing real game files must be env-gated and skip cleanly when the variable is unset.
- A change is not done until its tests are green; when `yuno-web` changes, also run `wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg`.

## Style
- Match surrounding code; don't introduce new patterns unasked.
- No `thiserror`/`anyhow` — hand-rolled error types with context (e.g. `MesError` carries the failing script address). Preserve that style; never swallow errors.
- Doc comments on public items cite the C reference they port from.
- Shell output in this environment sometimes comes back garbled or missing: redirect long output to a file under `/tmp` and read it back.

## Delegation norms (for the orchestrator)
- Decompose into independent, bounded tasks before dispatching (parser vs VM vs wasm bindings vs web shell are separate tasks).
- Each task brief must be self-contained — assume zero shared context: name the target crate/module, the C reference file(s) to consult in `external/ai5-sdl2/`, and the exact verify command.
- Two-stage review (spec, then quality) before integration.
- Verify before claiming done: `cargo test --workspace` plus the wasm build when `yuno-web` changed; check decoded output against expected file sizes.
