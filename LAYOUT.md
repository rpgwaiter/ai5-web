# LAYOUT.md — repo orientation

Where things live and how the pieces fit. Project rules and conventions are in
`AGENTS.md`; read that first.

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
| `AGENTS.md` | Project rules and conventions (read first) |
| `crates/ai5-core/` | Platform-independent engine core. **No browser APIs.** Testable natively. |
| `crates/ai5-core/src/lib.rs` | Crate root; module declarations and re-exports |
| `crates/ai5-core/src/arc.rs` | `.ARC` archive reader (typical XOR-index format) |
| `crates/ai5-core/src/lzss.rs` | Byte-aligned LZSS decompressor |
| `crates/ai5-core/src/config.rs` | `AI5WIN.INI` / `AI5ENG.INI` parser |
| `crates/ai5-core/src/mes.rs` | MES parser. Analysis tool only, not used at runtime |
| `crates/ai5-core/src/memory.rs` | Flat 32-bit address space (`struct memory`), YU-NO layout and sysvar indices |
| `crates/ai5-core/src/tables.rs` | YU-NO SYS and UTIL dispatch tables |
| `crates/ai5-core/src/vm.rs` | Bytecode interpreter over `Memory`: statements, expressions, calls, syscalls |
| `crates/ai5-core/src/graphics.rs` | 640×400 framebuffer, palette, indexed blit |
| `docs/mes-format.md` | **MES format and VM reference** (memory layout, opcodes, quirks, syscall status) |
| `crates/ai5-core/tests/mes_parsing.rs` | Synthetic MES parser tests (no game files needed) |
| `crates/ai5-core/tests/yuno_archives.rs` | Integration tests against real game files (env-gated) |
| `crates/ai5-core/tests/yuno_title.rs` | Runs the real START.MES (env-gated, skips without `YUNO_GAME_DIR`) |
| `crates/ai5-core/examples/arc_dump.rs` | Dev tool: dump an archive's index |
| `crates/ai5-core/examples/mes_dump.rs` | Dev tool: dump/parse a MES script |
| `crates/ai5-core/examples/hexdump.rs` | Dev tool: decoded bytes of one archive entry |
| `crates/ai5-core/examples/run_script.rs` | Dev tool: run a script from a game dir and print the syscall trace |
| `tools/package-game-files.sh` | Build tool: stages the non-voice runtime game files (both variants + M86 set) into `dist/yuno-game-files.zip` with a SHA-256 manifest |
| `tools/package-voice-files.sh` | Build tool: stages the fan-pack voice overlay (VOICE_A/B/C) into `dist/yuno-voice-files.zip` with a SHA-256 manifest |
| `crates/yuno-web/` | wasm-bindgen glue. Only crate allowed to use `wasm-bindgen`. |
| `wasm/` | Compiled WebAssembly output (`wasm/pkg/` is build output, git-ignored) |
| `frontend/` | Web UI (HTML, JS, CSS) for the hosted application |
| `serve.py` | Development HTTP server for testing the frontend |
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
wasm-pack build crates/yuno-web --target web --out-dir ../../wasm
# real-file script run with syscall trace
YUNO_GAME_DIR="$PWD/Games/YUNO" cargo run -q -p ai5-core --example run_script -- START.MES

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
| MES parser (expressions, statements) | `subprojects/libai5/src/mes/parse.c` |
| MES opcode tables (YU-NO `CLASSICS_*`) | `subprojects/libai5/src/mes/codes.c` |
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

## Known gaps / next steps

- The VM runs the real START.MES up to MENUEXEC (title menu). Next blockers are
  listed in `docs/mes-format.md` section 9: English text path, MENUEXEC, input,
  glyph rendering, graphics operations.
- `yuno-web` exposes archives, `run_script` (returns the BGRA framebuffer), the
  bounded streaming entry points (`run_script_bounded`/`run_chunk`/`stream_done`),
  and the syscall trace. The title intro streams frame-by-frame to the canvas
  (`frontend/streaming.js`); deeper game rendering (text, interactive menus) is
  still limited.
- Shell output in this environment sometimes comes back garbled or missing.
  Redirect output to a file under `/tmp` and read it back.

## Frontend / dev-server architecture

- `frontend/server.js`: Express static server on **8081**, with the game-files
  WebSocket at **`/ws` on the same port** (the HTTP server is upgraded there,
  so one proxy — e.g. nginx — fronts both). Binds all interfaces by default,
  so the dev server is reachable from other devices on the LAN (e.g.
  `http://<lan-ip>:8081`) and via Tailscale. The client builds its WS URL from
  `location.host` + protocol, so it follows whichever address the page was
  loaded from. It also serves `GET /api/game-files-version` (see below). Port,
  bind host, and the `Games/YUNO`, `wasm/`, and `audio/` locations default to
  the in-repo layout but are environment-overridable (`PORT`, `HOST`,
  `YUNO_GAME_DIR`, `WASM_DIR`, `AUDIO_DIR`) — that's how the NixOS service
  below drives it.
- WS protocol (JSON control frames + raw binary frames on one socket):
  `{type:'list'}` → `{type:'list', files:[{name,size}], dirs:[{name,count,size}]}`;
  `{type:'download', name}` → `download-start` + binary chunks + `progress`* +
  `download-complete`; `{type:'download-dir', name}` streams a whole directory
  file-by-file (names `DIR/FILE`) ending with `dir-complete`. Downloads are
  serialized per connection so binary frames are unambiguous.
- Backpressure: poll `ws.bufferedAmount` and resume the read stream when it drops
  below the low-water mark. The `ws` library does **not** emit `drain` on the
  WebSocket object for the send direction (only on its internal Receiver); an
  event-based pause/resume deadlocks once a file exceeds the high-water mark.
- `frontend/downloader.js`: client side. Completed files are cached in
  IndexedDB (`yuno-game-files` store); a startup cache scan skips re-downloads.
  Top-level files get UI rows; the ~31k voice/SFX files are summarized as
  per-directory aggregate rows (batched IDB writes, 1000/transaction).
  - **Integrity (entirely local)**: every cached blob stores a SHA-256
    checksum (files over 64 MB skip hashing — materialising MUSIC.ARC would
    spike memory); `getFile()` re-hashes on every read and drops the record
    on mismatch, so corruption is caught where the bytes are used, with no
    network involved. Records written before checksums existed are backfilled
    on first read.
  - **Freshness (server)**: `GET /api/game-files-version` returns a SHA-256
    fingerprint of every game file's path/size/mtime (never contents),
    memoized 5s server-side. On each file list the client compares it with
    the fingerprint stored in localStorage; when it changed, cached
    top-level files whose size disagrees with the fresh listing are
    invalidated (and orphans dropped) so "Download all" re-fetches them.
    Directory mismatches only get a log hint — re-downloading a changed voice
    dir streams thousands of clips, so the user decides. The new fingerprint
    is committed once everything is cached again (`commitVersion`, called
    from the button-state refresh).
  - Voice clips (VOICE_A/B/C) are opt-in: a separate Downloads-panel button
    bulk-downloads them; `audio.js`'s `voiceProvider` prefers cached clips
    and falls back to the dev server's `/voice` route otherwise.
- Primary UI action is the **Download all** button; **Download voice lines**
  is the optional voice bulk fetch; per-file download buttons are hidden
  behind a debug-mode checkbox.
- `nix run .#dev-server` starts it; the flake app injects nodejs+git onto PATH
  because flake apps run in an isolated environment.
- NixOS hosting: `nix/module.nix`, exposed as `nixosModules.default`.
  Two flake packages feed it: `packages.web` (frontend + npm deps via
  buildNpmPackage, flattened so `$out/server.js` runs standalone) and
  `packages.wasm` (wasm-pack build). `services.yuno-web` takes a required
  `gameDir` (game files are placed on disk by hand — never a flake input) plus
  optional `audioDir`, `port`/`host`, `enableNginx`/`nginxHttpPort` (nginx fronts
  the page and the
  `/ws` upgrade on one port; node then binds 127.0.0.1), and `user`/`group`.
  The wasm package's `buildPhase` needs
  two workarounds: a writable HOME (wasm-pack caches there; nix builds run
  with `/homeless-shelter`) and `RUSTC` forced to the flake toolchain, whose
  rustc links wasm32 internally while buildRustPackage's wants an external
  `lld`.
- Game files: `Games/YUNO/` (git-ignored) = 104 top-level files (~1.7 GB,
  dominated by MUSIC.ARC) + `SFX/`, `VOICE_A/`, `VOICE_B/`, `VOICE_C/`
  (~30.8k ogg files, ~674 MB total). `msgothic.ttc` is served from
  `Games/YUNO/` when present; the page falls back to bundled fonts otherwise.
