# Report: the "Eve: Burst Error" web port (tss.asenheim.org)

Researched 2026-12-18 per TODO ("see how this eve burst error web port
works, make a report on it. might give us some ideas."). Sources: the page
HTML plus its three JS/CSS assets, two of which are packed with a pck-style
obfuscator; both were decoded (string-table swap, nothing executed) and read
as data. jQuery 3.0, core 0.4.77, game glue 0.4.31a.

## What it is

Not a wasm port and not an ai5-sdl2 port at all. It is a JavaScript client
plus a PHP server that **runs the game's flow server-side**: the original
script data never executes in the browser. The client receives each scene
("level") as a JSON object and plays it back as an ordered event list.
Zero references to MES, opcodes or bytecode exist in either JS file —
confirmed by grep over the decoded sources.

## How it works

- **Server**: `load_options.php` serves settings, `load_script.php` serves
  a level, `/inc/get.php` serves reports/saves. Assets live in per-game
  directories on their server (`./pic/ebe/…`, `./music/ebe/…`), fetched
  with jQuery ajax; `$.ajaxSetup({async: false})` — synchronous requests
  with a spinner GIF, which is why the page feels sticky on slow links.
- **Client model**: a `Game` object per game (screens, fonts, prefixes)
  plus a shared `Interface` core. A level carries an `idx` array of event
  codes; the client walks it with a cursor (`getLocal('cursor')`) and
  `dispatchMessage(pos)` per event, looping while `IFG.isRunning()`.
  Scene changes are `prepareLevel`/`prepareStage` swaps of stacked canvases.
- **Rendering**: several stacked `<canvas>` elements (main / fg / temp / fx /
  border). Text is `ctx.fillText` with a **CSS font** (`sans-serif` by
  default) — not the game's bitmap fonts. Pixel effects run through
  `getImageData`/`putImageData`: invert, color swap, transparency, palette
  replace, fade, blur — the same effect family our port implements, but as
  whole-rect canvas ops with callback chaining instead of indexed-surface
  ops.
- **Audio**: `<audio>` elements, one per channel-ish group; music files are
  per-game server files (`./music/ebe/eve_00.wav` style), format chosen by
  an option. No decoding work in the client beyond the browser's.
- **Saves**: `localStorage`, keyed by game name: a `saves` index plus one
  record per slot. The record is **semantic**, not a machine state:
  `{t: date, d: text dates, f: {scenarios, pages, imgs, musics, backup,
  dates}, i: thumb}`. There is also a shareable "report" form
  (`reportload`) — a save can be turned into a small linkable string.
- **Caching**: an image pre-cache pass with a percentage indicator
  (`cacheImages`/`indicatorRefresh`); the list of images a level needs is
  precomputed from its event codes (`getScriptCache` scans level events for
  image/music opcodes), so prefetching is data-driven, not guessed.
- **UI**: DOM elements styled with PNG masks (`saves.png`, `load_frame.png`,
  `waku_pc.png`…) for the save/load menus — chrome as images, same idea as
  our DOM panels but with mask art from the game.

## Comparison with our port

| | tss.asenheim.org | ai5-web |
| --- | --- | --- |
| Game logic | converted event lists, played client-side; script data lives server-side | real AI5/MES bytecode runs in a wasm VM, faithfully |
| Game files | per-file directories on their server, ajax-fetched | archives (ARC/LZSS) cached in IndexedDB, user-supplied |
| Text | canvas `fillText`, CSS fonts | rasterized bitmap faces (fontdue), indexed surfaces |
| FX | canvas pixel ops over whole rects | indexed-surface copy/swap/fade/palette ops |
| Saves | semantic data in localStorage, shareable "reports" | whole-VM snapshots + save-slot files, IndexedDB |
| Audio | `<audio>` + server-hosted tracks | Web Audio over pre-extracted WAVs |
| Threading | main thread, synchronous ajax | worker thread, streaming chunks |

## Ideas worth stealing

1. **Shareable saves**: their report mechanism (save → small linkable
   string) is a nice complement to our save manager's download button; a
   "copy save as code" export would fit our IndexedDB store directly.
2. **Data-driven prefetch**: precomputing the image/music list a scene needs
   (their `getScriptCache`) would let us prefetch CGs/BGM during play
   instead of on demand — relevant to the streaming downloader's hitches.
3. **FX callback chaining**: their effect pipeline (rect op → callback →
   next op) is a clean shape for the color-FX item in our TODO; ours is
   per-surface calls, theirs is per-rect pipelines.
4. **Mask-art menus**: using game mask PNGs for menu chrome is a cheap way
   to make the save/load UI feel native.

What we should *not* copy: server-side conversion (loses fidelity and puts
game logic on a server we don't control), `fillText` (breaks bitmap-font
fidelity and CJK metrics), synchronous ajax, and their localStorage saves
(too small for whole-game state; ours snapshots the VM, theirs snapshots
progress markers — different purposes, both legitimate).

## Caveats

- The JS is obfuscated; this report reads decoded structure, not a
  maintained codebase. Versions in filenames (0.4.77 core, 0.4.31a game).
- Their server hosts copyrighted game data; none of it is reusable here.
  The ideas above are architectural, not content.