# ai5-web

The ai5 engine used for several visual novels from the 90s-2000s, in rust and playable in a browser.

## !!! warning !!!

yo so this is heavily vibecoded. It's all local models (qwen3.8 + qwen4 on strata) on my gaming pc, so the context size sucks and ive had to step in quite a bit and do some parts myself.

My primary goal was for this to exist, as it's very hard for non-tech people to play currently. I do want to learn how ai5 works (the game engine used by yu-no and several other visual novels), and have learned tons while working on this. In general, I dislike the existence of llms and of their coding tools. It's taken most of the fun and community out of open source and LLMs have more-or-less destroyed my passion for tech and coding.

The web ui in this project is intended to be used as a dev tool for my human brain-coded version. I know how things go though, I may never get around to that. At least this version will still exist in that case.

I gave this a GPL2 license, as that's what [ai5-sdl2](https://github.com/nunuhara/ai5-sdl2) uses and I assume there's a good reason for that. I'm not a lawyer, and I've never needed to really care about my code licenses anyways as I'm the only user.

Another thing, due to the context size, you can assume all of these docs are very out of date. like, features are added all the time without being reflected in docs. maybe i could fix that with a skill or something but idrc. this is for normies, normies dont look at github.

/human

![yu-no browser screenshot](/docs/readme-screenshot.png?raw=true)

## Where we're at

**Status:** Game plays, no voice yet. Font rendering still needs work.

### Done

- Cargo workspace with `crates/ai5-core` (engine core, no browser APIs) and
  `crates/yuno-web` (wasm-bindgen glue). The wasm build works.
- `AI5WIN.INI` / `AI5ENG.INI` parser (`ai5-core::Config`), with unit tests.
- `.ARC` archive reader (`ai5-core::Archive`), ported from `libai5/src/arc/open.c`.
  It recovers the XOR keys from the index itself. Verified against the real
  `zBG.ARC`, `zMES.ARC` and `zDATA.ARC` (entry counts and offsets check out).
- Byte-aligned LZSS decoder (`ai5-core::lzss`), used by YU-NO.
- Dev tool: `cargo run -q -p ai5-core --example arc_dump -- <archive>`.
- Contributor/LLM orientation in `AGENTS.md`.

### Next steps

1. **Check LZSS output against real content.** Decode a known `.MES` script and
   confirm the text is readable. Sizes and structure are verified, the content is not.
2. **MES script reader.** Parse the decompressed script format (reference:
   `libai5/src/mes/parse.c`).
3. **Script VM.** Port the bytecode VM and YU-NO-specific handlers (`src/vm.c`,
   `src/sys.c`, `src/yuno.c`, `src/classics.c`).
4. **Graphics.** Decode the `.GP8` background format (`libai5/src/cg/gp8.c`) and
   draw to a canvas.
5. **Audio.** WAV effects and `MUSIC.ARC` tracks through Web Audio, with range
   reads so the 1.8 GB music archive is never loaded whole.
6. **Browser file access.** Decide how the user supplies their `Games/YUNO`
   files (folder picker or file input), and expose archive reads to `yuno-web`.
7. **Saves and asset cache.** `localStorage` saves and Cache API / OPFS for assets (Phase 4).

See [Milestones](#milestones) for the M1–M4 targets.

## Goals

- Play YU-NO in a modern browser. The toolchain is `cargo` + `wasm-pack` only.
- Full Rust port of the engine behaviour needed for YU-NO. The
  `external/ai5-sdl2` C engine is used as a reference, not compiled.
- Save games stored in `localStorage`.
- Game assets cached in the browser (Cache API / OPFS), not in `localStorage`.
- Architecture that can host more games and, later, user accounts.

## Non-goals (for now)

- Other games from the `ai5-sdl2` compatibility list (Doukyuusei, Isaku, etc.).
- Server-side anything, accounts, cloud saves.
- Bundling any copyrighted game data.

## Licensing

`external/ai5-sdl2` is licensed under GPL-2.0-only. A Rust port that follows its
logic is a derivative work, so this project is licensed GPL-2.0-only as well
(see `Cargo.toml`). A `LICENSE` file must be added before any public release.

## Repository layout

```
yuno-web/
├── Cargo.toml              # Cargo workspace
├── README.md               # this file
├── crates/
│   ├── ai5-core/          # engine: no browser APIs, testable natively
│   └── yuno-web/           # wasm-bindgen glue: canvas, audio, storage, fetch
├── web/                    # static site (index.html, JS bootstrap)
├── external/ai5-sdl2/      # reference C engine (git-ignored, not built)
└── Games/YUNO/             # your copy of the game files (git-ignored)
```

## Plan

### Phase 0 — Scaffolding (done)

- Cargo workspace with `ai5-core` and `yuno-web` crates.
- `ai5-core` parses `AI5WIN.INI`/`AI5ENG.INI` (INI sections and keys).
- `yuno-web` exposes a wasm-bindgen entry point.
- `web/index.html` shell that loads the wasm module.
- Build with `wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg`.

### Phase 1 — Asset formats

- `.ARC` archive reader (BG, MES, DATA, EFFECT, MUSIC archives). Reverse
  engineered from `ai5-sdl2/src/asset.c`.
- Graphics decoding for the background format (`bBGTYPE`).
- Script/message file (`.mes`) reader.
- Tests run natively against real game files (path given by env var, skipped
  when absent).

### Phase 2 — Script VM

- Port the bytecode VM from `ai5-sdl2/src/vm.c` and `sys.c`.
- Port YU-NO specifics from `yuno.c` / `classics.c`.
- Text output and message window layout (`text.c`, `menu.c`).

### Phase 3 — Presentation

- Canvas renderer for backgrounds, sprites, transitions (`gfx.c`, `effect.c`).
- Audio: WAV sound effects and `MUSIC.ARC` tracks via Web Audio, with streaming
  for the very large music archive.
- Input: mouse, keyboard, and optionally gamepad (`input.c`, `cursor.c`).

### Phase 4 — Saving and caching

- **Save data in `localStorage`**: serialize VM state to a versioned format
  under keys such as `yuno:v1:save:<slot>`. Keep the stored payload well under
  the ~5 MB origin quota. Include a schema version so older saves can be
  migrated.
- **Asset cache**: store the large game files (`*.ARC`, `*.WAV`, `msgothic.ttc`)
  in the Cache API or OPFS, keyed by file name and size, with a manifest.
  `MUSIC.ARC` (~1.8 GB) must be read in ranges, not loaded whole.
- UI for file import (user selects their `Games/YUNO` folder) and for
  save/load slots.

### Phase 5 — Multi-game and accounts (later)

- Game manifest per title (`games/<id>/manifest.toml`) so YU-NO is the first
  entry, not a special case.
- Accounts and cloud saves are out of scope until the single-player path works.

## Milestones

1. **M1**: Title screen renders in the browser from your local files.
2. **M2**: First scene plays through, with text and music.
3. **M3**: One save slot works across page reloads.
4. **M4**: Full YU-NO playthrough is possible.

## Building

Prerequisites: Rust (stable), the `wasm32-unknown-unknown` target, and
`wasm-pack`.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
cargo test -p ai5-core
wasm-pack build crates/yuno-web --target web --out-dir ../../web/pkg
```

Serve `web/` with any static server, for example `python3 -m http.server -d web`.
