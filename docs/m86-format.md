# M86 / PLAY6 music format and the native player

YU-NO's PC-98 music lives in `.M86` modules interpreted at runtime by the game's
sound driver — **PLAY6**, used exclusively by YU-NO. This repo carries a native
player for them (`crates/pmd`) so the music plays through the existing YM2608
emulation (`crates/opna`) instead of through converted VGM rips; that removes
the conversion gap (the public rips drop the ADPCM drum layer) and the offline
conversion step.

## Format: the PLAY6 / "ELF" dialect

The module's **first u16 is an offset to its header block**, which sits at the
END of the file and starts with the magic `ELF ` (a variant of Compile's FMP
format; confirmed by the VGMRips "what is PLAY6?" thread and by 98fmplayer's
`fmp_load`, which branches on exactly this layout). The part/loop tables live
at the START of the file:

```text
0x00  u16   offset of the header block ("ELF " magic; near EOF)
0x02  6×u16 FM part pointers    (FM1..FM6; 0xffff = absent)
0x0e  3×u16 SSG part pointers   (SSG1..SSG3)
0x14  u16   RHYTHM part pointer
0x16  6×u16 FM loop pointers
0x22  3×u16 SSG loop pointers
0x28  u16   RHYTHM loop pointer
0x2a  u8    bar (default note length = bar >> 2)
0x2b  u8    flags: bit0 q-gate, bit1 ppz, bit2 lfo octave fix
0x2c  u16   (zero)
0x2e  FM tone table (25-byte entries: 6 register rows x 4 slots + FB/ALG)
...   part streams ...
magic-2  u16  SSG tone table pointer (0xffff = absent)
magic+0  "ELF "
magic+3  u8    version byte
magic+4  title text (NUL-terminated, CP-932)
```

The ADPCM melody part and the FM_EX parts **do not exist** in this dialect
(the reference player hardcodes their pointers to 0xffff): the rhythm part's
drum shots drive ADPCM-A directly. The `.M26` files are NOT byte-identical
copies of the `.M86` files (an earlier revision of this doc claimed they were).

### Part stream encoding

Per Timer B tick, a part's note-length counter decrements (`if (--cnt) return`
— decrement FIRST, then test, so a zero length runs a full 256 ticks via u8
wrap). At zero the stream resumes with the next event:

- `< 0x80` — note/rest, explicit length byte follows. Notes are `0x00..=0x60`
  (note index within a 12-tone octave, `note_diff` transposed), `0x61` = rest.
- `0x80..=0xe1` — note/rest with the part's **default length** (no length byte).
- `0x62..=0x7f` — per-part commands, dispatched per part family (FM / SSG
  tables differ). Implemented: `0x62` tempo, `0x63` volume/mix, `0x64/0x65`
  self-modifying counted-repeat loops, `0x66/0x7a` tie, `0x67` gate, `0x68`
  pitch bend, `0x69/0x6a/0x6b/0x73` volume up/down/relative, `0x6c` key-on
  delay, `0x6d` detune, `0x6e` poke (raw register write; the port is a **single** byte followed by a
  data byte — reading it as a 16-bit word desyncs the stream and was the
  YUNO_13 FM1 "repeated wrong note" bug), `0x6f/0x7d` sync,
  `0x70` wait, `0x71` tone (FM patch from the tone table / SSG env reset),
  `0x72` default length, `0x74` loop-point jump or part end, `0x75` LFO
  on/off + FM3 EON/EOFF, `0x76/0x77/0x78` LFO P/Q/R parameters, `0x79` LFO-A
  (FM) / envelope (SSG), `0x7b` transpose, `0x7c` pan/HLFO/slot-mask (FM) or
  SSG tone, `0x7e` loop detune, `0x7f` LFO delay.
- `0xe2/0xe3` — per-operator relative volume set/add (FM parts only); any
  other `0xe4..=0xff` **ends the part**.
- The rhythm part has its own dialect: `< 0x80` = drum key-on bitmask
  (ADPCM-A register 0x10) + length byte; `0x80..=0x9f` commands (total level,
  pan, per-drum volume ±1, default length, loops, `0x93` end).

### Frequency tables (from the driver, verified against the rips)

- FM: `freqtab[note % 12] + (note / 12) << 11`, table
  `26a 28f 2b6 2df 30b 339 36a 39e 3d5 410 44e 48f` — an 11-bit fnum with the
  octave in the block field, exactly the OPNA `0xa0/0xa4` latch layout.
- SSG: period table `ee8 e12 d48 c89 bd5 b2b a8a 9f3 964 8dd 85e 7e6`, divided
  by `2^octave` at write time; plus the part's detune.
- The tone table's 6 rows map to DT(0x30), TL(0x40), KS(0x50), AM(0x60),
  SR(0x70), SL(0x80) per slot; row 1 doubles as the per-slot TL used by the
  volume path; byte 24 is FB/ALG.

## Engine design (`crates/pmd`)

- `header` — the PLAY6/ELF header parse above.
- `driver` — the full driver port: per-part stream interpreters (FM/SSG/rhythm
  dialects), the Timer B tick engine, FM/SSG envelope + LFO state, key-on/off
  bookkeeping, and the self-modifying loop constructs. It writes OPNA
  registers exactly as the game driver does (`Opna::write` port pairs), so
  playback is the driver's own register stream, not an event translation.
- `samples` — Hoot kit WAV decode, resample from the WAV's 44.1 kHz to the
  ADPCM-A engine playback rate (ch0-3 `NATIVE_RATE/54` ≈ 18.5 kHz, ch4-5
  `NATIVE_RATE/108` ≈ 9.2 kHz — the chip clocks ADPCM-A off the FM envelope,
  so a 44.1 kHz wave encoded verbatim plays ~2.4x slow and detuned), then
  delta-encode into the chip's sample memory (baked once host-side into
  `kit.bin` via `examples/kit_encode`).
- `chip` — kit loading into the preset percussion regions.
- Runtime is module-only: `yuno-web`'s mixer renders from the module through
  its own chip; VGM rips remain only for the calibration/comparison tooling.

### Calibration clock

The driver's Timer B period is `16 * (256 - timerb)` **FM-engine clocks**, and
the FM engine runs at `NATIVE_RATE / fm_samples_per_output` (18 at the PC-98
default prescale 6). `Driver::render` advances a fractional accumulator in FM
clocks — accumulating in native-sample units instead ran the whole song 18×
too fast (the trace-based A/B masked this until the clock was probed directly).

### A/B validation against the hardware rips

`examples/playback_render` renders a module and dumps a key-on trace
(seconds, chip channel, combined fnum); the rips' own register streams were
extracted the same way (a `0x67` data-block skip and the ADPCM-B bank latch
have to be modelled or the parse desyncs immediately). Results:

- `YUNO_01` (Prologue, rip "01 Prologue.vgm"): **248/248 key-ons identical**
  across all channels in a 40 s window.
- `YUNO152B` (menu, rip "69 Other World 1 (Version B).vgm", full 112 s):
  FM1 melody **459/459** and FM6 bass **270/270** identical; FM2-FM5 sparse
  accompaniment partially matches (see the tie caveat below).
- Init sequence identical (`0x29=0x83`, `0x07=0x38`, tone-table writes, ...).

`examples/strace` dumps a part's raw stream reads (time, pc, byte) for this
kind of comparison.

### Rhythm part (ADPCM-A) timing

The rhythm part's drum spacing is pinned by `len_cnt` in `fmp_part_cmd_rhythm`
(`if (--rhythm->len_cnt) return;` — **decrement before the check**). Checking
first and decrementing after runs one extra tick per drum and drags the whole
rhythm part off beat. After the fix the drum writes match the rips:

- `YUNO_07B` (rip "07 Ayumi.vgm"): drum masks identical hit-for-hit, spacing
  within ±0.0008 s (module 0.1454 s vs rip 0.1443–0.1461 s per hit).
- `YUNO_11` (rip "11 Movement.vgm"): masks identical, spacing within ±0.001 s.
- `YUNO_12`: the rip covers only the 20 s intro, which has no drums; the drum
  section starts at ~31.6 s (len-5 notes, 0.1229 s spacing ≈ 5 ticks). No rip
  coverage — verified internally consistent instead. Regression test:
  `driver::tests::rhythm_len_counts_down_before_next_hit`.

Two residual write-log differences vs the rips are **inaudible**:

- The rips write drum key-ons with bit 6 set (`0x42`/`0x48`/`0x41`); the driver
  writes `cmd & 0x3f` (C: `fmp_part_cmd_rhythm` masks with `rhythm->mask`,
  initialised to `0x3f`). YM2608 ignores bit 6 of port 0x10 — only bits 0–5
  key on, bit 7 is the dump/key-off bit (`adpcm_a_engine::write` in
  ymfm_adpcm.cpp) — so both forms are behaviourally identical.
- Rest drum commands (`0x00` bytes) make the driver write `0x10 = 0x00`
  every ~79–96 ticks during drum-less sections; the rips never log these.
  A write with no key-on bits set is a no-op (no channel keyed on or off), so
  writing or not writing is indistinguishable.

### Tie behaviour (the subtle part)

A `0x66` (tie) before a note makes that note *continue* the previous voice
instead of starting a new one — but the exact key-on rule differs from the
98fmplayer reference (which calls `keyon_pre` unconditionally) and was pinned
down against the rips:

- A tied note of the **same pitch** extends the running voice: no key-on, no
  frequency change (YUNO152B FM2's `37` len-0 + len-128 = one 384-tick note).
- A tied note of a **different pitch** continues the voice but updates the
  frequency mid-voice with **no key-on** (YUNO152B FM1's `24→25→32`, 6+6+12 =
  one 24-tick voice with two fnum writes and a single key-on). This is the
  behaviour that makes the melody match; keying-on each pitch change instead
  produces the "random repeated notes" artifact.
- The accompaniment parts (FM2-FM5) show tie sequences whose key-on rule is
  not fully pinned down — their sustained notes partially diverge from the rip
  past the first cycle. The melody/bass rule above is confirmed; the
  accompaniment is a known, documented limitation.

**The re-key rule is not derivable from module data.** The hardware rips show a
handful of tied notes that *are* re-keyed (fresh attack) where the rule above
says legato, and reverse-engineering PLAY6 plus cross-referencing every tied
event against the rips could not find a rule that separates them. Concrete
cases, all "first tied note after a fresh key-on, pitch changed":

- YUNO_13 FM1 note 20 (t=6.88s, len 48, tone 0): hardware **re-keys**; note 18
  later in the same track is structurally identical (len 48, first-after-fresh,
  pitch changed) but stays **legato** — the only difference is tone (0 vs 1).
- YUNO152B FM2-FM5 (t=5.86s, len 192, tone 3): hardware **re-keys**; the
  same parts' len-128 tone-3 tied note (t=18.9s, no pitch change) stays
  **legato**.

Every module-visible attribute was measured and ruled out as the separator:
operator envelope state/attenuation at the decision point, tone index and tone
parameters (DT/MUL, TL, KS, AR, DR, SL/RR incl. sustain level), tied-note
length, preceding-note length, voice age in ticks, pitch-change, position in
the tie chain, keyon_delay, and the raw stream bytes (note 20 vs note 18 are
byte-identical apart from the note number). Note 20's envelope is
`33:DEC 41:ATK 0:DEC 15:DEC`, shared by 61 other tone-0 events that all stay
legato. The real driver's re-key decision therefore depends on internal
runtime state (most likely a software envelope model the driver keeps per
voice) that is not observable from the module. PLAY6's own disassembly is
inconsistent with the rips here too: its `data_version >= 6` FM key-on path
never writes 0x28 at all, and its `< 6 / == 0xa` path re-keys *every* tied
note — neither reproduces the rips' selective re-keying.

Decision: keep the "tied continuation never re-keys" rule. It matches the
rips on 310/311 YUNO_13 key-ons and all previously validated regression cases
(YUNO_01 248/248, YUNO152B FM1 459/459). The residual re-keys (YUNO_13 note
20, YUNO152B FM2-FM5 len-192) are single-note attack transients; any heuristic
that catches them also re-keys verified-legato notes, so none was added.

### `0x7c` HLFO operands (reference divergence)

The 98fmplayer reference's `fmp_cmd7c_lfo_pan_fm` HLFO-parameters branch
(`val1 & 0x01`, `val3 & 0x80 == 0`) loads a **fourth** operand
(`hlfo_apms`). The hardware rip shows the real driver does not: YUNO_22B
("Kanna", rip `25 Kanna.vgm`) FM1 carries `7c 07 72 06`, and the rip then
plays a rest-24 followed by key-on note 61 (~0.83 s) — i.e. the command
consumed only `val1 val2 val3`. Loading the fourth operand swallows the rest
marker (`61 18`) and desyncs the stream: FM1 then plays note 24 (len 61) and
every later note shifts, which is exactly the "wrong notes on FM1" artifact.
The rip also shows no `0xB4` write after the preceding `7c c0` PAN, ruling
out the alternative reading that `0x07` took the PAN branch. The port drops
the `hlfo_apms` load (the field stays 0; `fmp_part_hlfo`'s `|= hlfo_apms`
becomes a no-op). After the fix, YUNO_22B FM1 matches the rip key-for-key
(`10895 9359 10895 10975 9294 9173 ...`, all intervals identical).

### Pitch-bend (`0x68`) gate order (reference quirk)

`fmp_part_pit` gates the glide with `if (--part->pit.delay) return;` —
**decrement the delay first, then test** — and the same for `speed_cnt`
(`if (--part->pit.speed_cnt) return;`). With `delay=1` the counter wraps to 0
and falls through, so a `speed=1` bend steps **once per Timer B tick**; with
`speed=1` and `delay>1` the first step lands `delay` ticks after the command.
An earlier port checked-then-decremented (`if (delay != 0) { delay -= 1;
return; }`), which made `delay=1` step only every *second* tick and halved the
glide's write rate. YUNO_13 ("14 Activation") FM1 glissando pins this down:
`68 0c 0e 01 ce` (note 12, delay 14, speed 1, rate 0xce = −50) ramps the fnum
down 50 per tick; the rip writes reg 0x0a0 every ~17.9 ms
(`a1 6f 3d 0b d9 a7 75 43 11 df 8f`), and the port now reproduces that sequence
exactly. Note this gate order differs from `lfo_calc`, whose delay/speed gates
are the Search-rip-verified check-then-decrement form (with `speed_cnt` reloaded
to `speed-1`); the two were pinned independently and must not be "unified".

## EFFECT.DAT: the PC-98 sound-effect modules

The PC-98 release ships its sound effects as `EFFECT.DAT` (found inside the
`yuno_j` resource volume on disk J; the volume directory is the encrypted
20-byte-record layout documented in `tools/` notes — ROR8 rolling-key XOR from
seed `0x55`). The file is **not** a PCM bank: every entry is a complete
PLAY6/"ELF" mini-module in the exact format above, interpreted by the same
driver code path as the music (the engine loads it with the script's
`(load "effect.dat" …)` and the `Not entry effect:%04Xh` error in `ai5x.exe`
is the directory lookup failing).

```text
u16   count (=55)
count × (id u16, offset u16)   directory; ids 1..0x42, gapped (55 present)
each entry at offset:
  u16   len            = offset of the "ELF " trailer (= entry size − 5)
  10×u16 part pointers (FM1-6, SSG1-3, RHY; the usual 0xffff = absent)
  10×u16 loop pointers (0xffff = no loop)
  u8    bar, u8 flags
  u16   copy of partptr[0]   (the music modules carry partptr[0] here too;
                              docs/m86-format.md's "zero" field is this copy)
  tone table + part streams at 0x2e …
  "ELF " u8 at len   (version byte 0x20, same as the music modules)
```

Every one of the 55 entries parses with `pmd::Header::parse` and renders
through the music driver unchanged (`examples/sfx_validate`): a single FM part
carries the effect, the remaining parts are `74`/`93` stubs that end
immediately. The part pointers are stacked one byte apart (FM1 → `74`, FM2 →
the real stream), so FM1 ends at once and FM2 plays the effect. Entry bodies
are tiny (85–957 bytes of blob); a few use SSG (E003/E017/E024/E038/E043/
E046/E066), the rest are FM-only.

Consequences:

- The effects need no new player — `pmd::Driver` + `opna::Opna` already render
  them exactly as the PC-98 hardware would, drum kit not required (no rhythm
  parts).
- `EFFECT.DAT` is a game asset: it is packaged like the music (served from the
  game-files store), never committed.
- The Windows release's `EFFECT.ARC` (`SE01.WAV`…`SE66.WAV`, 22.05 kHz PCM) is
  a **different** effect set — the 2000 re-release re-synthesised the SFX. The
  script SE names (`seNN.wav`) map to the PC-98 effect ids numerically
  (`seNN.wav` → entry `NN`); waveform comparison confirms the two sets are not
  the same audio, so the numeric map is a slot correspondence, not a
  byte-identical port. The mapping is nonetheless complete in practice: the
  Windows scripts request exactly 51 ids (`examples/se_names` over MES.ARC),
  `EFFECT.ARC` contains exactly those 51 files, and none of the PC-98
  directory's gaps (ids 29, 44, 45, 52–59) is ever requested — every SE the
  game plays has an OPNA effect. (Ids the bank somehow lacks still fall
  through to the PCM path, which stays silent in the web port.)

## Provenance and licensing

Format facts were derived empirically from the YU-NO module set (Hoot archive,
personal-use licensed) and cross-checked against the hardware register rips and
published driver behaviour. The player is an independent implementation: **no
code is copied** from any existing implementation (98fmplayer's
`fmdriver_fmp.c` and MDPlayer/PMDDotNET were consulted only as behavioural
references, like a datasheet). The frequency tables are format data.