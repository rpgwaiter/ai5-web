# Menu corruption investigation (save-slot menu, browser build)

Status: **open — not yet reproduced in the engine harness.** This note records
what was reverse-engineered and verified so a future session can pick up
without redoing the analysis.

## Symptom

User report (browser, English patch): after idling while another cutscene
plays, interacting with the menu shows a corrupted save-slot menu — icons
drawn twice with an offset, eroded/overlapping text (`: Clear ratio %:F`,
`%:Pla`), gray-blue stripes on the black menu bars. The scene backdrop and the
title menu render fine; only the save-slot menu (with save data) corrupts.
Two screenshots: the user's bug report and `docs/readme-screenshot.png`
(`menu index=3`, the 3-slot submenu) show the same state.

The save-slot menu is reached via "Start from the beginning" → slot select,
and only shows per-slot info (name / clear ratio / playtime / icons) when
FLAG save data is present. Pixel sampling of the bug shot: panel bg
`(137,18,36)`, bars black + white text, scene `(87,16,15)` — colors are
plausible, so the corruption is geometry/mask/double-draw, **not** a global
palette error (the scene renders correctly).

## Harness

`crates/ai5-core/examples/idle_repro.rs` mimics the web worker: bounded
chunks (`run_bounded`), idle ticks while parked at Menu, presses via
`push_input` + stream, dumps numbered PNGs + debug state + syscall trace.

```sh
YUNO_GAME_DIR="$PWD/Games/YUNO" nix develop --command cargo run -q -p ai5-core \
  --example idle_repro -- START.MES --eng --idle 24 --chunk-ms 1 \
  --out-dir /tmp/menu_hover --hover
```

Flags: `--eng` (English variant), `--keys 's\r'` (presses), `--idle N`
(idle ticks), `--out-dir`, `--chunk-ms` (default 33), `--hover` (feed the
mouse down the menu each idle tick to exercise the hover-highlight redraw).

## What was verified (all clean)

Compared the port against the C reference (`external/ai5-sdl2/src/`) and ran
the harness across scenarios; every reachable menu renders correctly:

- **Menu loop** (`menu_exec` / `menu_exec_body` vs `menu.c`): the port parks
  on empty input and the host resumes via the idle ticker; C re-runs proc 39
  ("update menu") every 16 ms iteration including the no-input branch. The
  trampoline's `MenuLoop` frame can re-enter `menu_exec_body` after a budget
  park inside a menu procedure, running proc 39 one extra time — but proc 39
  recomputes the highlight from state, so a double run is idempotent. No
  corruption observed at 33 ms or 1 ms chunks.
- **Palette crossfade** (`palette_crossfade`, SYS 9 fns 1/2 vs
  `_gfx_palette_crossfade_colors`): `pending_fade` stashes the start snapshot,
  target and start time across budget parks so a re-dispatched statement
  continues mid-fade; `pending_wait` keeps the 16 ms frame target. The stream
  loop resumes TimeBudget parks promptly, so `elapsed` jumps stay ~one chunk —
  the fade does not snap. The earlier "popped colours when the transparent
  menu faded in" bug (TODO: fixed) does not regress in the harness.
- **English text path** (`draw_text_eng` vs `yuno_eng_draw_text`): faithful
  port — same `x_last`/`x_col_last`/`y_last` statics (saved/restored in the
  state codec, `vm.rs` ~2653/2896, round-trip tested), same `char_size_p`
  advances, same resume heuristic. The two TODO text bugs ("wraps onto extra
  lines", "third line persists") were about the path being *missing*; it is
  now ported and matches C.
- **Font blit** (`font.rs draw_glyph` vs `glyph_blit_indexed`): glyph
  placement math follows C; Solid rendering is approximated by thresholding
  fontdue's antialiased coverage at `MONO_COVERAGE = 64` (a documented
  divergence — C's `text_antialias = false` paints mono glyphs at full
  strength). This is the one known-imperfect area and a candidate for the
  eroded-text artifact, but it would erode *all* text, not only after a
  cutscene — so it does not explain the state-dependent trigger.
- **Anim pumping** (`anim_execute` after every statement and in `wait_real`,
  gated by `FLAG_ANIM_ENABLE` + real clock): streams draw sprites with
  `mask_color`; harness runs show `active_streams=0` settling correctly.
- **Frontend rendering** (`drawFramebuffer`): straight BGRA→ImageData copy,
  no compositing of stale frames; zoom is CSS scaling of the backing store
  (no pixel-data change). Mouse hover is relayed via `set_cursor_pos`.

## What is NOT yet tested

The harness never reaches the **save-slot menu with save data** — the exact
corrupted state. Blockers:

- Arrow keys / mouse hover do not move the highlight in the harness the way
  they do in the browser (the highlight appears cursor/hover-driven; the
  harness's initial stream also parks early at 1 ms chunks before the title
  menu).
- Budget parks (the corruption trigger) need small chunks, but small chunks
  park the *initial* stream before the title menu — the browser instead
  streams the intro to the menu first (CHUNK_MS=33) and only budget-parks
  during later interaction. The harness uses one chunk size for both phases.

So the divergence between the clean harness and the corrupted browser is
either (a) specific save-data state, (b) the intro-cutscene → menu transition
leaving stale palette/anim/mask state, or (c) a frontend race. The engine
renders cleanly in every scenario reachable so far.

## Leading hypotheses (unconfirmed)

1. **Stale state after a cutscene.** A cutscene (intro or slot-intro) leaves
   palette / `MASK_COLOR` / anim-stream / surface state that the save menu
   then draws over. The trigger ("idle, cutscene plays, then interact") fits
   a transition bug rather than a static render bug.
2. **`util_wait_until` skip lost across a park** (`vm.rs` ~3693): on ACTIVATE
   the port takes the input, calls procedure 110, and returns; if procedure
   110 budget-parks, the resume re-dispatches the whole `Util.wait_until`
   statement with ACTIVATE already consumed, so the cutscene skip is dropped
   and the wait resumes. Real, but unconfirmed as the menu-corruption cause.
3. **Font Solid-mode approximation** (`MONO_COVERAGE`): would erode text but
   not explain doubled icons / stripes or the state-dependent trigger.

## Debug hook (added)

`frontend/` now has a **🐞 dump debug** button (next to 📸 screenshot in the
FX toolbar). On click it downloads `yuno-debug-<timestamp>.json` containing:

- `framebuffer_png` — the **raw engine framebuffer** (BGRA → RGB, FX inversion
  *not* applied) as a lossless PNG, so the dump shows the engine's true output
  rather than the inverted display. 640×400, exact pixels.
- `game_state` — `get_game_state()` (ip, steps/clock, park reason, call stack,
  menu state, mouse cursor, registered files).
- `cursor_state`, `syscall_trace` (drained at capture), `is_parked`.
- Frontend meta: variant, `fxInvert`, zoom, fullscreen, `streamingActive`,
  `engineParkReason`, `engineStatus`, framebuffer byte count.

Use: reproduce the corruption, click **🐞 dump debug** while it is on screen,
and hand over the JSON. The PNG can be diffed against a clean render of the
same menu; `game_state`/`syscall_trace` show whether stale palette/anim/mask
state or a dropped cutscene skip is involved. (Implemented in `main.js`
`dumpDebugState`; uses only existing wasm bindings, so no engine change.)

## Next steps

- Reach the save-slot menu in the harness: stream the intro to the menu with
  large chunks, then drive idle + hover + presses with small chunks to force
  budget parks during interaction (mirror the browser's two-phase chunking).
- ~~Or add a frontend debug hook~~ — done (above); awaiting a corrupted-state
  dump from the user to diff against a clean render.
- Confirm JP vs ENG (the screenshot is ENG; recent font/`yuno_eng` changes are
  ENG-specific).