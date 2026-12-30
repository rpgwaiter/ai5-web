# Client file-delivery report

What the client needs to run the YU-NO web port, with sizes and options for
shrinking the payload. All sizes measured on the dev machine (2026-12-29).

## TL;DR

| Bundle | Size | Notes |
|---|---|---|
| Everything on disk now | **~8.2 GB** | all `Games/` versions + node_modules + build artifacts |
| **Minimum playable** (no voice, no M86 player) | **~110 MB** | the recommended core |
| Full experience (+ voice lines) | ~812 MB | adds the 702 MB voice packs |
| + M86 live-music player | ~112 MB | adds `hoot/` (experimental; BGM already works from VGM) |

The single biggest win: **`MUSIC.ARC` (1.7 GB) is dead weight** — the engine
never reads it. BGM plays through the YM2608 emulator from the 24 MB of VGM
rips. Dropping it alone takes the payload from ~1.8 GB of game data to ~80 MB.

## What to send (the core, ~110 MB)

| Component | Path | Size | Why |
|---|---|---|---|
| Web frontend | `frontend/` (code only) | 4.7 MB | static files + `server.js` |
| WASM engine build | `wasm/` | 560 KB | the Rust→wasm engine |
| Music (BGM source) | `vgm/*.vgm` | 24 MB | 77 rips mapped by `vgm-map.json`; BGM plays through YM2608 |
| Game data | `Games/YUNO/` **minus** MUSIC.ARC, VOICE_*, EXEs, DLLs | ~80 MB | see breakdown below |

### `Games/YUNO/` core breakdown (~80 MB, all required)

| Item | Size | Role |
|---|---|---|
| `BG.ARC` + `zBG.ARC` | 46 MB | background graphics |
| `SFX/` | 10 MB | sound effects |
| `msgothic.ttc` | 8.6 MB | font (ENG face) |
| `MES.ARC` + `zMES.ARC` | 8.7 MB | game scripts / scenes |
| `EFFECT.ARC` | 3.2 MB | effect data + SE entries |
| `SE*.WAV` (~30 files) | 3.3 MB | individual sound effects |
| `DATA.ARC` + `zDATA.ARC` | 580 KB | game data |
| misc (ini, small files) | ~1 MB | config etc. |

## Reduction options (ranked by impact)

1. **Drop `MUSIC.ARC` — saves 1.7 GB.** The engine has no audio backend; the
   VM emits `AudioEvent::Play` and the host fetches by name. BGM resolves to a
   VGM rip via `vgm-map.json` (no WAV fallback — unripp'd tracks stay silent,
   per `docs/opna-music.md`). MUSIC.ARC is only referenced by tests, comments,
   and the dev `audio_extract` tool. *Verify once by playing a track with
   MUSIC.ARC removed.*
2. **Drop `Games/elf-classics` (2.9 GB) and `Games/YUNO-saturn` (873 MB) —
   saves 3.8 GB.** Other game versions; the web app only uses `Games/YUNO`
   (and `Games/YUNO-pc98/hoot` for the optional M86 player).
3. **Drop `VOICE_A/B/C` — saves 702 MB** (only if the client doesn't want the
   fan voice patch). These are opt-in bulk downloads; the game runs without
   them, voices just stay off.
4. **Drop root `node_modules` — saves 259 MB.** Cloudflare/miniflare dev
   dependencies; not used at runtime.
5. **Drop `frontend/node_modules` — saves 4.3 MB.** The server needs `express`
   + `ws`; the client can `npm install` (or you ship a tiny vendored bundle).
6. **Drop `AI5WIN.EXE` / `AI5ENG.EXE` — saves ~940 KB.** Only used at *build*
   time to extract cursors (`cursor_extract`); TODO.md already says "dont
   cache/download the exe's. not needed."
7. **Drop legacy Windows DLLs** (`libogg`, `libvorbis`, `libvorbisfile`,
   `madCHook`, `oggjack`) — ~500 KB. Original-game audio codecs; unused by the
   wasm port.
8. **Drop `vgm/*.writes.txt` — saves 944 KB.** Debug register-write traces
   (git-ignored artifacts).
9. **Drop dev artifacts** — `screenshots/`, `target/`, `result`, `node_modules`
   test dirs. Not part of the deployable.

## Optional: M86 live-music player (~2.2 MB)

`Games/YUNO-pc98/hoot/` holds 107 M86 modules + 107 M26 modules (1.2 MB),
`kit.bin` (8 KB, pre-encoded drum kit), and the PLAY6 stubs. This powers the
M86 test panel (the pmd driver work). **Production BGM does not need it** —
that plays from `vgm/`. Include `hoot/` only if the client will exercise the
M86 player. Within it, `drum_samples/` + `drum_samples.zip` (192 KB) are the
*source* WAVs for rebuilding `kit.bin` — dev-only, droppable at runtime.

## Recommended packaging

- **Ship the ~110 MB core** (frontend code + wasm + vgm + Games/YUNO core).
- **Offer voice as a separate 702 MB opt-in** download (matches the existing
  downloader's opt-in voice dirs).
- **Keep MUSIC.ARC, other game versions, node_modules, and EXEs out** of the
  client bundle entirely.
- Serve `vgm/`, `/wasm`, and the game dir from the same origin the server
  expects (`GAMES_DIR`, `VGM_DIR`, `WASM_DIR` env vars in `server.js`).

## Caveats

- Game files are the user's own copyrighted copies; the client's right to
  distribute them is the user's call (nothing here changes that).
- Sizes are point-in-time; re-measure after any content changes.
- The "verify MUSIC.ARC is unneeded" step (#1) is the one assumption worth a
  5-minute play test before shipping the big cut.