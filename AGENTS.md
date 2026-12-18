# AGENTS.md

Rust → WebAssembly port of the ai5-sdl2 engine (C/SDL2, elf AI5WIN), to play
YU-NO (elf Classics, 2000) in the browser.

Read this file, then `LAYOUT.md` (repo map). For MES bytecode or VM work, also
read `docs/mes-format.md`.

## Quick facts

- `crates/ai5-core/`: platform-independent engine. `arc`, `lzss`, `config`,
  `mes` (parser, analysis only), `memory` (flat address space), `vm`
  (bytecode interpreter), `tables` (SYS/UTIL), `graphics`, `gp8`, `font`.
- `crates/yuno-web/`: wasm-bindgen glue. The only crate that may use browser APIs.
- `frontend/`: web UI and dev server. `wasm/`: wasm build output (git-ignored).
- `external/ai5-sdl2/`: read-only C reference. Its `subprojects/libai5` submodule
  is empty by default. Run `git submodule update --init subprojects/libai5` before
  reading those sources.
- `Games/YUNO/`: the user's own game files (git-ignored). Never commit or bundle them.

## Commands

Run cargo through the nix shell. A plain `cargo` link fails (`cannot open Scrt1.o`).
If `nix` is not on PATH, use `export PATH=/nix/var/nix/profiles/per-user/root/profile/bin:$PATH`.

```sh
nix develop --command cargo test --workspace                       # all synthetic tests
YUNO_GAME_DIR="$PWD/Games/YUNO" nix develop --command cargo test --workspace   # plus real-file tests
nix develop --command wasm-pack build crates/yuno-web --target web --out-dir ../../wasm
YUNO_GAME_DIR="$PWD/Games/YUNO" nix develop --command cargo run -q -p ai5-core --example run_script -- START.MES
nix develop --command cargo run -q -p ai5-core --example cursor_extract -- Games/YUNO/AI5WIN.EXE frontend/cursors   # game-cursor PNGs (git-ignored)
nix develop --command cargo run -q -p ai5-core --example audio_extract -- Games/YUNO/MUSIC.ARC audio/music   # BGM/SE WAVs (git-ignored)
```

Shell output is sometimes garbled or missing. Redirect long output to a file
under `/tmp` and read the file back.

## Definition of done

- `cargo test --workspace` is green. Run it with `YUNO_GAME_DIR` set when you touch
  the VM, memory, or archive code.
- If `yuno-web` or `frontend/` changed, rebuild the wasm package and check the page
  in the browser.
- New engine behaviour has a unit test that encodes the expected bytes or values.

## Porting rules

- Port, don't guess. Read the C function before writing Rust. Cite it in the doc
  comment, e.g. `/// Ported from \`vm_stmt_ptr16_set8\` in \`src/vm.c\`.`
- Preserve reference quirks that affect behaviour: 32-bit wrapping pointer
  arithmetic, `var - 1` on `var == 0`, the no-`-1` in PTR16_GET8, truncated-LZSS
  tolerance. Record each quirk in `docs/mes-format.md` section 5 or 7.
- Record every intentional divergence from C in `docs/mes-format.md` section 7.
- YU-NO specifics: compressed entries use **byte-aligned** LZSS (`lzss::decompress`),
  not the bitwise variant. Entry names are Shift-JIS raw bytes. Do not decode them
  to UTF-8 unless the task requires it.
- The VM runs MES bytecode straight from `Memory`. Do not reintroduce a
  pre-parsed statement list at runtime.
- Unimplemented syscalls must not fail silently. Use an explicit `STUB:` outcome
  (logged and skipped) or an error (stops the run). Both show in the trace.

## Code rules

- `ai5-core` library code has no `wasm-bindgen`, `web-sys`, or `std::fs`. Only
  `yuno-web` and tests/examples may touch the filesystem or browser.
- `Archive<R: Read + Seek>` is generic on purpose. Never read a whole archive into
  memory. `MUSIC.ARC` is about 1.8 GB.
- Errors are hand-rolled types with context (`MesError`, `VmError`). No
  `thiserror` or `anyhow`. Never swallow an error.
- Match the surrounding style. Do not add new patterns unless the task asks.
- Comments: keep them sparse. Add one only when the behaviour is not obvious from
  the code, and when it cites C.

## Tests

- Unit tests are inline (`#[cfg(test)]`). Integration tests live in
  `crates/ai5-core/tests/`.
- Tests that need game files are env-gated: they read `YUNO_GAME_DIR` and return
  early when it is unset.
- Dev tools are examples in `crates/ai5-core/examples/`: `arc_dump`, `mes_dump`,
  `hexdump`, `run_script`.

## Licence and data

- No copyrighted game assets in the repo, and no game files in commits.
