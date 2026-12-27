# OPNA music: research findings

Research notes for the TODO item "OPNA emulator instead of .ogg" — replacing
streamed audio files with real YM2608 (OPNA) synthesis of the original PC-98
game's music. Compiled 2026-12-19 from the emulator work, VGM playback
verification, and the track-mapping investigation.

## Status snapshot

- `crates/opna` — YM2608 emulator (FM + SSG + ADPCM), ported from ymfm
  (`aaronsgiles/ymfm`). 52 unit tests green, builds for wasm32. Looping
  (0x66 rewind) covered by tests.
- Pitch calibration — **fixed**. The engine was running 22.6× too slow, which
  made every note ~22 octaves* wrong and smeared the envelopes. See "The pitch
  bug" below. (*22.6× in frequency ≈ 4.5 octaves; the point is it was badly
  wrong, see derivation.)
- VGM playback — the player parses and decodes real rips correctly; verified
  against VGMPlay's command semantics; looping tracks rewind at the 0x66 loop
  offset and play forever until the game stops them.
- Track mapping — **done for the rips that exist**. `frontend/gen-vgm-map.mjs`
  reads each rip's embedded source-file metadata (UTF-16LE `YUNOxxx.M86` line)
  and pairs it with the game's BGM names, writing `frontend/vgm-map.json`
  (77 of 107 game tracks mapped). Nine rips carry no source line and the
  pack simply lacks some tracks (e.g. `YUNO152`); those stay silent rather
  than falling back to WAV. See "Track mapping".
- App wiring — **done**. The engine-side mixer (`crates/yuno-web/src/mixer.rs`)
  owns playback: BGM = `VgmPlayer` driving the chip, SE = PCM decoded in
  engine (registered SFX clips, EFFECT.ARC entries), voice = PCM the page
  pushes after decoding the fan-pack OGGs. Per-source gains (music/SE/voice)
  with UI sliders; the page's pump (`frontend/opna.js`) plays the single
  mixed stream. The old Web Audio WAV player and the `/audio` route are
  removed. Comparison tooling: `cargo run -p opna --example vgm_compare`.

## 1. What exists

### The emulator (`crates/opna`)

Ported from ymfm, module by module, with the reference cited in each doc
comment (per the porting rules):

- `fm.rs` — FM engine: 6 channels × 4 operators, phase/envelope/LFO, the
  0xa0–0xaf frequency latch, key-on (0x28), algorithm/feedback (0xb0+), output
  enable (0xb4+), and the operator map (ch0 = operators {0,6,3,9}).
- `ssg.rs` — SSG engine: envelope, tone, noise (3 channels).
- `adpcm.rs` — ADPCM-A/B engines + 0x2000-byte sample memory (percussion ROM).
- `lib.rs` — chip integration: `Opna::write(port, data)`, `generate()`
  (stereo-interleaved i16), prescale handling (registers 0x2d–0x2f), IRQ/status.
- `vgm.rs` — VGM file parser/player: header parsing (relative offsets, matching
  VGMPlay), command stream (0x50–0x5f chip writes, 0x61–0x63 waits, 0x66
  EOF/loop, 0x67 data blocks, 0x70–0x7f short waits), skip arms for other
  chips so mixed streams don't desync.

Examples (dev tools, not committed): `vgm_probe` (per-second RMS + zero-crossing
table), `dump_wav` (VGM → WAV writer).

### Wiring that exists

`crates/yuno-web` has an `OpnaChip` wrapper (`new`/`reset`/`write`/
`set_sample_memory`/`generate`). `frontend/opna.js` has a real-time pump and a
sound-engine selector (Audio panel: Track WAVs vs OPNA). But `VgmPlayer` is not
yet exposed through wasm-bindgen, and `frontend/audio.js` still returns early
for `engine === 'opna'` ("no OPNA equivalent until PC-98 music data is
extracted" — now outdated).

## 2. The pitch bug: root cause and fix

This was the single biggest finding, and it's now fixed and regression-tested.

**Symptom.** A key-on test patch (channel 0, block 7, fnum 0x708, all four
operators at full volume) measured a carrier of ~135 Hz. The synthesized
Prologue VGM had a strange "quiet intro ramp then loud" envelope and a spectrum
peaking around 110/170 Hz plus a huge ~20 Hz component — not musical.

**Root cause.** ymfm's design expects `generate()` to be called at its
maximum-fidelity rate, not at the host audio rate:

- The FM engine is clocked at `master_clock / (OPERATORS × prescale)` =
  7,987,200 / (24 × 6) = **55,466.67 Hz** (prescale 6 is the PC-98 default).
- At MAX fidelity it produces `fm_samples_per_output` = 18 output samples per
  FM clock, so the intended `generate()` rate is 55,466.67 × 18 =
  **998,400 Hz** (= `master_clock / 8`, exactly ymfm's "maximum" fidelity row).
- The host is then expected to decimate 998,400 → 44,100.

The port was calling `generate()` at 44,100 directly. So the FM engine
effectively ran at 44,100 / 18 = 2,450 Hz instead of 55,466 Hz — **22.6× too
slow** (998,400 / 44,100 = 22.64). Every note came out 22.6× too low in pitch,
and — because envelopes are clocked per FM tick — attacks/releases were 22.6×
too slow, smearing the music into the "quiet ramp" artifact.

**Sanity check that pins the right value.** The key-on patch: block 7, fnum
0x708 (= 1800) → phase step 57,600 (after the 0.5× multiple) → frequency =
57,600 × 55,466.67 / 2^20 ≈ **3,047 Hz ≈ G7**, the right ballpark for block 7.
The measured 135 Hz = 3,047 / 22.6, exactly the 998,400/44,100 ratio. That
confirmed the diagnosis (an earlier guess of "269 Hz expected" was itself a
symptom of the same bug).

**Fix.** `Opna::generate()` now runs the engine at `NATIVE_RATE` (998,400) and
resamples to `sample_rate` (default 44,100, settable via `set_sample_rate`) with
linear interpolation at exact rational positions — output sample *i* sits
between native samples `i × NATIVE_RATE / sample_rate` and its successor.
`VgmPlayer::new` sets the chip rate from the VGM header.

**Regression test.** `fm_keyon_frequency_is_native` synthesizes one second and
runs a Goertzel sweep (100–4000 Hz, 5 Hz steps), asserting the dominant
frequency lands in 2800–3300 Hz (expected ~3,047). It fails loudly if the
engine ever drifts back to the call-rate behavior.

**Performance.** Release build: 30 s of audio in 0.44 s ≈ **68× realtime**
(native). Debug is ~5.7× realtime (fine for tests). wasm is typically 2–5×
slower than native release, so still ~14–34× realtime — ample headroom for
real-time playback in the browser.

## 3. VGM playback: verification and quirks

Verified against the real rip `/tmp/vgmtest/01_prologue.vgm` (140,207 bytes):

- **Header.** rate = 0 (normalized to 44,100), ym2608_clock = 7,987,200,
  data_offset = 240, eof = file end, loop_offset = 1043, loop_samples =
  3,706,256, total_samples = 3,711,781.
- **Command stream** runs from byte 240 to ~64,840, covering 1,488,782 samples
  = **33.76 s** of music. It parses cleanly — no unknown commands until the end
  marker — and decodes to musical output (post-fix).
- **Length discrepancy.** The header claims 84.17 s (total_samples) but the
  command stream only covers 33.76 s. VGMPlay tolerates this (it corrects the
  header when they mismatch); our player matches VGMPlay's behavior. Whether
  the rip is truncated or the header is aspirational is an open question (below).
- **No loop.** 0x66 (EOF/loop) is never reached — the stream ends at an unknown
  command first — so the track plays once and stops, which matches VGMPlay.
- **VGMPlay command semantics confirmed** by reading `VGMPlay.c`: 0x61 = 16-bit
  sample wait (no +1), 0x62/0x63 = fixed 735/882, 0x67 = data block with the
  length at operand+2, and — importantly — its unknown-command policy (skip by
  leading nibble; only the 0x60 family ends playback). Our player's behavior on
  this file matches VGMPlay's (both stop at the same point).

### 3.1 ADPCM drums: why the rips play silent percussion

Scanning every rip's command stream settled two things:

- **No sample data.** Every `0x67` PCM-data block in the pack is an 8-byte
  stub (type 0x81); none carries a drum-rom image. The chip's sample memory
  therefore starts empty, and any ADPCM key-on decodes zeros.
- **No key-on.** The rips write ADPCM-A total level (sub 1) and per-channel
  pan/level (subs 8–13) but never the key-on register (sub 0) nor start/end
  addresses, so no ADPCM-A channel is ever triggered by these rips at all.
  The percussion in the known-good `audio/music/*.WAV` recordings comes from
  the game's own audio data, not from the register logs — VGMPlay renders
  these rips drum-less for the same reason.

**Divergence (drum stand-in).** `Opna::load_drum_kit`, called from
`Opna::reset`, delta-encodes short synthesized hits (kick, snare, cymbal,
hat, tom, rim) into the reset drum regions of the sample memory, so a rip
*that* keys ADPCM-A gets percussion through the real decoder. The YU-NO rips
never trigger it, so their playback is unchanged; this is a stand-in until a
real kit or a rip with sample data arrives.

**How the open-source players source the kit.** libai5 (the engine's own
audio library) contains no OPNA emulation at all — ai5 plays pre-rendered
audio, which is why its recordings have drums the register logs lack. The
players that do emulate OPNA (libopna / 98fmplayer) load a YM2608 ADPCM drum
ROM as an *external binary resource* — not bundled, for licensing reasons —
so `Opna::load_drum_rom` accepts a caller-supplied ROM image and copies it
into the sample memory; the synthesized stand-in kit remains the fallback
when none is given. VGMRips threads confirm ADPCM sample data is routinely
missing from converted VGM rips, matching the 8-byte stubs seen here.

**FM channel coverage.** All six FM channels are mixed per output call
(`clock_fm_and_adpcm` loops `0..fm::CHANNELS`), including ch3–5 whose
registers live above 0x100 (the OPNA bank bit). The rips key all six and
patch all six; any silence on 3–5 in a given track is the game's own patch
data, not a dropped channel.

## 4. Track mapping: the metadata discovery

The mapping problem was "which of the 89 ripped VGM tracks corresponds to each
of the 101 music names the game scripts reference". Duration matching was
ambiguous (clusters, and positional N↔N alignment was wrong), and envelope NCC
against the Windows WAVs was inconclusive.

**The discovery.** Each VGM rip embeds a metadata block (UTF-16**BE**) after the
command stream. For `01_prologue.vgm` it contains:

```
Prologue
Kono Yo no Hate de Koi wo Utau Shoujo YU-NO
NEC PC-9801
Ryu Umemoto
1996-12-26
Dekyo-NO
YUNO_01.M86 (PLAY6)
```

The last line is the key: **the rip self-identifies its source PC-98 music file
(`YUNO_01.M86`) and the player that produced it (`PLAY6`)**. The game scripts
reference music by the same `YUNO_XX` naming (the name scan found
`yuno_01`…`yuno_90`, `yuno152b/c`, `yuno153`–`yuno165`, `yuno170`–`178`), and
the PC-98 game's music data uses `YUNO_XX.M86`. So the metadata gives a
**name-based mapping**: VGM track ← `YUNO_01.M86` ← script event `yuno_01`.

This replaces the guesswork (durations, NCC) with a definitive source
identifier — *if* all 89 rips carry this metadata (needs verification; only one
file is on hand).

**Caveat — Windows WAVs are a red herring for mapping.** The WAVs in
`audio/music/` are the *Windows* port's music (what we're replacing); the VGMs
are the *PC-98* game's music. They're different sources. NCC between the synth
(PC-98 VGM) and `YUNO_01.WAV` (Windows) was only 0.348 with different envelope
structures, so the two games' track sets may not correspond 1:1 — or the Windows
WAVs are a different rendering. The mapping should trust the `.M86` names, not
the Windows WAV content.

## 5. Open questions and risks

- **Do all 89 rips carry the metadata?** Only `01_prologue.vgm` is on hand. If
  the "Dekyo-NO" pack is consistent (likely), the mapping is solvable by
  parsing each file's metadata; otherwise fall back to content fingerprinting.
- **Header length discrepancy** (33.76 s actual vs 84.17 s claimed). Either the
  rip is truncated or the header is wrong. VGMPlay plays what's there, so
  playback is fine, but worth confirming the tracks aren't cut short.
- **Windows/PC-98 numbering correspondence.** Assumed consistent (the Windows
  version ported the PC-98 game); needs confirmation before wiring the mapping.
- **The synth's "quiet intro then loud at ~15 s" structure.** Pitch is verified
  by unit test, and the structure looks musical, but it hasn't been confirmed
  against a hardware reference for this specific track. The key-on test proves
  the pitch *mechanism*; a per-track hardware comparison would prove fidelity.

## 6. Remaining work

1. Verify the metadata is present across the pack; build the name → VGM mapping
   table (101 script names → 89 tracks).
2. Expose `VgmPlayer` through wasm-bindgen in `yuno-web` (new/generate/is_done,
   plus `set_sample_rate`).
3. Frontend wiring: dev-server `vgm/` route, gunzip via `DecompressionStream`,
   AudioContext at 44,100, and `audio.js` routing for `engine === 'opna'`.
4. Workspace tests green + rebuild the wasm package + check the page.
5. (Longer term, the "proper" path from TODO.md) extract the `.M86` music data
   from the PC-98 disk images in `Games/YUNO-pc98` and either port the sound
   driver or pre-resolve the OPNA register sequences — the VGMRips VGMs are the
   practical shortcut.

## 7. Files changed this session

- `crates/opna/src/lib.rs` — added `NATIVE_RATE`, `sample_rate` field +
  `set_sample_rate`, refactored `generate()` into `generate_native` +
  resampler, added the `fm_keyon_frequency_is_native` regression test.
- `crates/opna/src/vgm.rs` — `VgmPlayer::new` sets the chip rate from the
  header; updated the timing/calibration docs (the old "see TODO.md calibration
  notes" is resolved).

Note: `TODO.md` line 54 still says "37 unit tests" and "needs master-clock/
sample-rate calibration" — both are now outdated (48 tests; calibration done).
## 8. The SSG/FM balance: ymfm's table is ~10x hot for PC-98 masters

**Symptom.** In the M86 player (and VGM playback), the SSG parts sit far too
loud relative to the FM parts — on YU-NO "Search" (YUNO_36.M86) the SSG bass
dominates the mix instead of supporting it.

**Measurement.** `vgm_compare --stems` renders a rip through the chip with one
gain group active at a time; fitting the game's own renders
(`audio/music/YUNO_36.WAV`, from MUSIC.ARC — what the ai5 engine actually
plays) as `alpha*FM_stem + beta*SSG_stem` over 20 ms block powers (FM and SSG
are uncorrelated, so powers add; block powers are shift-invariant, so no
sample alignment is needed) gave, before the fix:

| track | our SSG/FM | reference-implied SSG/FM |
|---|---|---|
| YUNO_36 "Search" | 2.07 | 0.203 |
| YUNO160 "Travel" | 2.48 | 0.165 |

i.e. the game's audio mixes SSG ~10x quieter relative to FM than our
ymfm-derived chip does. (After the fix, Search's fit needs the *same* gain for
both components — beta/alpha = 0.98 — the reference is a uniform-gain version
of our mix; the leftover ~2.3x absolute level is the game's hotter mastering,
which the mixer's music gain covers.)

**Root cause.** ymfm's SSG amplitude table (`S_AMPLITUDES`, max 16382, MAME-
derived) is an order of magnitude hotter than what PC-98 game masters use.
libopna (98fmplayer — the same player family the M86 driver comes from) ships
a "captured from YMF288" SSG volume table capped at **1020** — 1/10.7 of
ymfm's post-mix maximum (16382 * 2/3 = 10921) — its earlier commented-out
table (max 10922) was exactly ymfm's scale, so the library deliberately moved
to the quiet levels.

**Fix.** Keep the ymfm-faithful `SsgEngine`/resampler, but scale the SSG
contribution in `Opna::generate` by 1/10 (`ssg * ssg_gain / 1000`), documented
at the site. Regression test: `ssg_mixes_at_one_tenth_of_ymfm_ratio` (a
full-scale single SSG channel must peak at ~1092, not 10921). The VGM player
and the M86 player share `generate`, so both get the corrected balance; the
per-track SSG slider (`set_music_ssg_gain`) now scales the corrected level.
