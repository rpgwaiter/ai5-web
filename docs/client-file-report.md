# Client file-delivery report

What the browser client needs to run the YU-NO web port, with measured sizes,
delivery mode (boot / on-demand / opt-in), and shrink options. Measured on the
dev machine 2026-12-31, after the OPNA/M86 music switch and the legacy-music
purge. Supersedes the 2026-12-29 revision (which predated M86 BGM, the `/sfx`
SE path, and dropping MUSIC.ARC).

## TL;DR

| Bundle | Size | Notes |
|---|---|---|
| **First load, Japanese** (boot set) | **~32.7 MB** | frontend + wasm + fonts + 3 ARCs; ~27 MB with transport gzip |
| First load, English | ~43.4 MB | z-ARCs + `msgothic.ttc` replace the JP set |
| Per-session on-demand | ~0.1–3 MB | M86 modules for tracks played, SFX per SE, voice per clip |
| Opt-in voice packs | 702 MB | 30 745 OGG clips; game runs without them (voices off) |
| Dead weight removed from server | 1.8 GB | MUSIC.ARC + loose top-level WAVs no longer served at all |

First-load payload is dominated by `BG.ARC` (23 MB, incompressible imagery).
Everything else is either tiny, on-demand, or opt-in.

## Boot set (fetched before/at title)

| Item | Size | Delivery | Notes |
|---|---|---|---|
| `wasm/yuno_web.js` + `yuno_web_bg.wasm` | 48.5 KB + 484.5 KB | boot | the engine; gzip → 194 KB |
| `frontend/` code (js/html/css) | 248 KB | boot | gzip → ~75 KB |
| `frontend/cursors/` + manifest | 244 KB | boot | 30 PNGs, already compressed |
| `patches.json` / `m86-map.json` / `vgm-gains.json` | 43 KB | boot | small JSON |
| `fonts/DotGothic16-Regular.ttf` | 2.03 MB | boot | gzip → 807 KB |
| `fonts/Kosugi-Regular.ttf` | 2.29 MB | boot | gzip → ~0.9 MB |
| `MES.ARC` (JP) / `zMES.ARC` (EN) | 4.11 MB / 4.90 MB | boot | gzip → 80% / ~80% |
| `DATA.ARC` / `zDATA.ARC` | 0.29 MB / 0.30 MB | boot | gzip → ~71% |
| `BG.ARC` / `zBG.ARC` | 23.17 MB / 24.02 MB | boot | gzip → ~85% (imagery inside) |
| `FLAG00` (save slot 0) | 8 KB | boot, optional | boots "fresh" without it |
| `msgothic.ttc` (EN only) | 8.99 MB | boot (EN) | subsettable — see reductions |

Variant = either the JP triple or the EN triple, never both.

## On-demand (fetched only when used)

| Group | Count | Total | Per-item | Delivery |
|---|---|---|---|---|
| M86 modules (`hoot/*.M86`) | 107 | 660 KB | ~6.2 KB | per track played (game BGM + M86 panel) |
| `hoot/kit.bin` | 1 | 8 KB | — | once per M86 player load |
| SFX (`SFX/SFX###.wav`) | 108 | 10 MB | ~95 KB | per SE event |
| Voice clips (`VOICE_A/B/C/*.ogg`) | 30 745 | 702 MB | ~23 KB | per line played, unless bulk opt-in |

Voice group breakdown: `VOICE_A` 9 564 files / 215 MB, `VOICE_B` 9 545 / 222 MB,
`VOICE_C` 11 636 / 265 MB. OGG already (96% post-gzip) — do not recompress.

## Not needed at runtime (never fetched; safe to remove from any bundle)

| Item | Size | Why dead |
|---|---|---|
| `MUSIC.ARC` | 1.8 GB | engine has no WAV-BGM backend; BGM = M86 via `m86-map.json`. **Already excluded server-side.** |
| loose top-level `*.WAV` (SE01… + oggjack) | ~3.3 MB | legacy EFFECT.ARC-style extracts; SE now `/sfx`. **Already excluded server-side.** |
| `EFFECT.ARC` | 3.3 MB | engine fallback lookup only; page never registers it. **Excluded server-side 2026-12-31.** |
| `vgm/*.vgm` rips | 24 MB | calibration tooling only; production BGM is M86. **`/vgm` route removed 2026-12-31.** |
| `hoot/*.M26` | ~1.2 MB | legacy module format; web port plays M86. **Not served (allowlist `*.M86` + `kit.bin`).** |
| `hoot/PLAY6*.COM`, `drum_samples/` + `.zip` | ~0.3 MB | original DOS driver + kit *sources*; `kit.bin` is pre-encoded. **Not served.** |
| `AI5WIN.EXE`, `AI5ENG*.EXE`, INIs, `Classic.reg` | ~1 MB | build-time cursor extraction only. **Excluded server-side.** |
| `libogg/libvorbis/libvorbisfile` DLLs, `MUSIC.TXT` | ~0.6 MB | original-game codecs / track list. **Excluded server-side.** |
| `server.js`, `package*.json`, `node_modules` | — | server sources / npm metadata. **Frontend static now denies them.** |

## Compression opportunities (measured, gzip -6)

| Asset | Raw | Gzip | Verdict |
|---|---|---|---|
| `yuno_web_bg.wasm` | 484 KB | 194 KB (39%) | **ship with transport gzip/br** — server sends raw today |
| TTF fonts | 4.32 MB | ~1.7 MB | same; brotli would beat gzip here |
| MES/DATA/z-ARCs | 9.5 MB | ~7.6 MB | transport gzip, modest win |
| BG/zBG ARCs | 47 MB | ~40 MB | imagery inside; win is small |
| M86 modules | 660 KB | ~300 KB | tiny absolute; gzip fine |
| SFX WAV (PCM) | 10 MB | 8 MB | transport gzip helps 20%; **real win = transcode to OGG/FLAC (~50–70% off)** but `decode_wav` is WAV-only → decoder work |
| Voice OGG | 702 MB | ~675 MB | already compressed — leave alone |
| Cursor PNGs | 244 KB | — | already compressed |

`fetch()` transparently decodes `Content-Encoding`, so transport gzip/brotli
needs **zero client changes** — server-side only.

## Reductions, ranked by impact on bytes sent

1. **Transport gzip/brotli on `/wasm`, `/fonts`, ARCs, js/css** — ~0.6 MB off
   first load (wasm+fonts) + ~15% of ARC bytes; no client change. *(pending)*
2. ~~Exclude `EFFECT.ARC` from server serving~~ — **done 2026-12-31** (with the
   EXEs/INIs/DLLs/TXT, the `/m86` allowlist and the `/vgm` route removal).
3. **Transcode SFX WAV → OGG/FLAC + engine decoder** — up to ~7 MB off per
   heavy session; needs a Rust decoder behind `mixer_se_play_name`.
4. **Subset `msgothic.ttc`** (EN variant) to the glyphs the script uses —
   9 MB → likely 2–3 MB; needs font subsetting at build time.
5. ~~Drop `vgm/` from client bundles~~ — **done 2026-12-31** (route removed).
6. ~~Narrow `/m86` static serving~~ — **done 2026-12-31** (`*.M86` + `kit.bin`).
7. **Voice: keep on-demand default; bulk stays opt-in** — per-clip OGG is
   already minimal; 702 MB only ever moves if the user clicks bulk.

## Already in place (this week's work)

- MUSIC.ARC + loose WAVs excluded from file list, version fingerprint, and WS
  downloads (clean error if requested); cached copies purge as orphans.
- Downloader fetches only the **needed set** (variant's 3 ARCs + FLAG00);
  WebSocket closes after verification and reopens on demand.
- Voice bulk is an explicit opt-in button; clips stream on demand otherwise.

## Caveats

- Game files are the user's own copyrighted copies; distribution rights are
  their call.
- Sizes are point-in-time; re-measure after content changes.