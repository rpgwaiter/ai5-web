# Voice lines: what exists and what it would take

Research notes for the TODO item "toggle-able voice lines". Researched
2026-12-18 by reverse-engineering ai5-sdl2, the libai5 submodule, the game
scripts, and the fan voice pack in `Games/YUNO`.

## What ai5-sdl2 supports (engine level: yes)

The engine has a full voice stack — the user's memory is right that
ai5-sdl2 supports voice:

- `audio_voice_play(name, ch)` / `audio_voice_stop(ch)` /
  `audio_voicesub_play(name)` — `src/audio_interface.c:120`+. Voice plays on
  `AUDIO_CH_VOICE0/1` (mixer channels `MIXER_VOICE`).
- Voice archives: `asset.c` opens `ASSET_VOICE`, `VOICE2`, `VOICE3`,
  `VOICE4` (`ARC_OPEN`, lines 71-73); `asset_voice_load` (line 323) searches
  the four archives in order and remembers the name;
  `asset_set_voice*_archive` register them (lines 115-132).
- MES `System.Voice` nodes in libai5 (`subprojects/libai5/src/mes/system.c`
  lines 484-541): base node has play/stop/play_sync; per-game extensions add
  prepare/play_prepared/is_playing/set_volume/restore_volume (isaku,
  beyond, allstars, doukyuusei, kakyuusei…). Games like isaku wire these to
  `audio_voice_play` (`src/isaku/isaku.c:251`).

## What stock YU-NO has (game level: no) — and what the English build has

- YU-NO's System table is `mes_sys_classics` (`system.c:995`): slots 0-23
  with **no Voice node** (slot 6 is empty; isaku's table has
  `[6] = sys_voice`). So stock YU-NO scripts cannot call `System.Voice`.
- `src/yuno.c` defines `FLAG_VOICE_ENABLE = 0x0100` (line 1067) and nothing
  else voice-related. The flag exists; no handler reads it.
- **Corrected 2026-12-24.** The first pass here disassembled the `zMES.ARC`
  entries with `mes_dump_full` and concluded "zero voice references." That
  was wrong: `mes_dump_full` **panics** on these voice-patched scripts
  ("Unrecognized statement opcode"), so the disassembly loop silently skipped
  the very entries that carry voice. Scanning the *decompressed* bytes
  instead (`voice_scan` example) finds real voice references in the English
  TLWiki build: `VOICE_A/B/C\####.wav` names — e.g. `VOICE_C\0280.wav`
  (64 refs), `VOICE_B\0382.wav`, `VOICE_A\6841.wav` — plus `SFX\SFX###.WAV`
  effect clips. They are played through `System.Audio` **function 3 (SE
  play, channel 1)**, *not* `System.Voice`; the byte pattern is
  `0d 05 ff 02 03 ff 01 "VOICE_C\0280.wav" 00`. There are zero `0d 06`
  (SYS Voice) bytes anywhere, which is why the SYS-6 overlay never fired.

Conclusion (corrected): the English build's scripts **do** ask for voice —
by name, `VOICE_X\####.wav`, over the ordinary SE path. On Windows
oggjack.dll intercepts those `CreateFileA` opens (the name contains
"voice") and serves `VOICE_X/####.ogg` in memory. Stock Japanese YU-NO
still has no voice trigger, so the SYS-6 / voice-channel overlay remains
dormant there.

## The fan voice pack (how it works on Windows)

`Games/YUNO` ships the pack: `AI5ENG_VOICE.exe`, `oggjack.dll`,
`libogg-0.dll` / `libvorbis-0.dll` / `libvorbisfile-3.dll`, and the clips.

- `AI5ENG_VOICE.exe` (11 KB, MinGW): a plain injector. It launches
  `AI5ENG.EXE`, then `OpenProcess` + `VirtualAllocEx` + `WriteProcessMemory`
  + `CreateRemoteThread` to load `oggjack.dll` ("Process located, but
  injection failed" / "Loader" strings).
- `oggjack.dll` (53 KB, Dec 2009, C++/MinGW). Exports:
  - `HookAPI` — installs the hooks.
  - `myCreateFile` (`_Z13myCreateFile...@28`) — a **CreateFileA hook**: it
    string-processes the requested filename (comparisons against `"voice"`
    and `".ogg"`, `tolower` imported), builds an OGG path, calls
    `oggmemdec`, and serves the result.
  - `oggmemdec(std::string)` — decodes OGG **in memory** via libvorbisfile
    (`ov_fopen`, `ov_read`, `ov_info`, `ov_pcm_total`, `ov_time_seek`).
  - `msgb` — error/notification helper ("error" string).
  - The fake-file plumbing: `CreateSemaphoreA`, `SetFilePointer`,
    `WriteFile`, `WaitForSingleObject` — decoded PCM is streamed to the
    engine through a semaphore-synchronised file-handle stand-in;
    `oggjack.wav` (188 KB, in the game dir) is presumably the header/
    placeholder template it hands out.
- The clips: `VOICE_A` 9564 files (`0000.ogg`…`9563.ogg`), `VOICE_B` 9545
  (numeric), `VOICE_C` 11636 (10000 numeric + 1000 `A###.ogg` + 636
  `B###.ogg`). The numbering is the **pack author's scheme**; the mapping
  from game events to clip numbers is not in the game data — no table file
  ships with the pack.

## The original exe's voice hook point (partially mapped)

`AI5WIN.EXE` carries voice strings: `bARCVOICE` (file 0x614a8 → VA
0x4614a8), `"VOICEARC "` (0x61540 → 0x461540), `VOICE` (0x616fc → 0x4616fc).
References found in the disassembly (objdump, 189k lines):

- 0x4159e4 region: a run of `push 0 / push <tag> / push <name> / call
  0x401078 / mov [esi+0x14xx], eax` — archive registration by type tag
  (matches ai5-sdl2's `asset_set_voice*_archive` shape).
- 0x416ae0: a virtual call (`call DWORD PTR [eax]`) with `"VOICEARC "` and
  0x461644 pushed — likely the voice archive open/close path.

So the original engine has a voice-archive mechanism the DLL piggybacks on
by intercepting file opens. What is **not** yet known:

1. The trigger: when does the engine open voice files? Scripts never ask
   (proven above), so it is engine-internal — plausibly tied to
   `FLAG_VOICE_ENABLE` and text display, but unproven. Tracing it means
   following callers of 0x401078 / the 0x416ae0 vtable path in
   `AI5WIN.EXE` (disassembly captured; not yet traced).
2. The mapping: which `VOICE_x/####.ogg` clip corresponds to which voice
   event. It lives in the pack author's generator, not in anything shipped.

## Options for the web port

a. **Deep RE** of `AI5WIN.EXE`'s voice path (trigger) plus recovering the
   mapping — e.g. running the game under wine with a CreateFileA/API logger
   to capture requests live (no wine on this machine), or locating the pack
   author's mapping table online. Only path to a faithful implementation.
b. **Approximation**: play clips keyed by a per-line counter while
   `FLAG_VOICE_ENABLE` is set. This violates the port's "port, don't guess"
   rule and the clips almost certainly won't line up with the right lines —
   only viable with explicit acceptance that voice is decorative here.
c. **Defer** until (a) yields the trigger and mapping.

Web-side notes for whenever voice gets implemented: the browser decodes OGG
natively (`decodeAudioData`) — no decoder library needed; voice channels
map to two `AUDIO_CH_VOICE` equivalents; the toggle is a UI flag that gates
the trigger, mirroring `FLAG_VOICE_ENABLE`.

### Implemented for the English build (2026-12-24)

The English TLWiki scripts name their clips (`VOICE_X\####.wav`) and play
them over `System.Audio` fn 3 (SE channel), so no deep RE of `AI5WIN.EXE`
or mapping table is needed — the clip id is already in the script. The web
port mirrors oggjack.dll's "name contains voice" interception:

- `frontend/audio.js` `isVoiceTrack(ev)` treats a track as voice when it
  arrives on a voice channel (4/5) **or** its name matches `/voice/i`;
  `voiceUrl` then maps `VOICE_C\0280.wav` → `/voice/VOICE_C/0280.ogg`
  (the dev server upper-cases the dir, lower-cases the file, and serves it
  from `Games/YUNO/VOICE_C/`). The game-file downloader's `voiceClipForUrl`
  answers the same URL from the cached zip when present.
- The voice toggle gates playback: `AudioPlayer.voiceEnabled` (kept in sync
  with the UI and `set_voice_enabled` in `frontend/main.js`) skips
  voice-named tracks while off. SE/BGM tracks (`se##.wav`, `yuno_##.wav`)
  never match, so normal audio is unaffected.

Still open: `SFX\SFX###.WAV` effect clips are referenced the same way but
live under `Games/YUNO/SFX/` and are not served by any route yet (they
404), so those effects are silent in the browser.

## Static RE progress (AI5WIN.EXE, objdump disassembly captured)

- The `bARCVOICE` / `bARCEFFECT` / `bARCBGM` / `bARCDATA` string refs at
  0x4159xx are **INI parsing** (`push tag / push "FILE" / call 0x401078`),
  i.e. the engine reading `AI5WIN.INI`'s `[FILE]` keys — not asset
  registration. The voice archive is enabled by `bARCVOICE=1` plus a name
  key, same shape as ai5-sdl2's `asset_set_voice*_archive`.
- 0x417410: a voice-name resolver. It takes a name, clamps its first byte
  (`'D'` ceiling, default `'X'`), calls the 0x401078 helper with
  `("VOICE", char, 1)`, then opens through 0x401645; on `-1` it shows the
  Shift-JIS string at 0x4616e4 — **`ファイル検索エラー`** ("file search
  error"). So voice requests carry a per-character tag and a resolved file;
  failures surface as a file-search error, matching `audio_voice_play`'s
  "Failed to load voice file" WARNING shape.
- 0x416ae0: a vtable call (`call DWORD PTR [eax]`) pushing `"VOICEARC "`
  and a pointer to 0x461644 — the voice-archive open/close path.
- Neither function has direct `call` sites in the disassembly: both are
  reached through function pointers (the engine's vtable/callback tables).
  Tracing the trigger therefore needs a call-graph walk, not grep.

## Wine situation (2026-12-18)

Wine 11.0 + xvfb installed via `nix profile install nixpkgs#wine
nixpkgs#xvfb` (user-level, no sudo needed). First run of `AI5WIN.EXE`
stalled before opening anything: wine's cwd defaults to `C:\windows`, so
the game's relative `AI5WIN.INI` open failed. Rerunning from the game
directory is the next probe; if the game then loads and waits at the title
screen, input automation (xdotool) is needed to reach dialogue and capture
voice opens under `WINEDEBUG=+file`.

---

## Follow-up findings — 2026-12-18 (continued): voice mechanism mapped

This session finished the static trace of the engine's voice path, fully
decoded the fan pack's `oggjack.dll` hook, and re-probed under wine. Answers
to the four open questions, with evidence by address. `AI5ENG.EXE` is the same
engine as `AI5WIN.EXE`, English-localised (voice strings at identical offsets;
`0x61540` = "Failed to close VOICEARC file." vs the JP `"VOICEARC "`), so
everything below applies to both.

### Q1 — What filename does the engine open for voice, and what does `myCreateFile` match/substitute?

**Engine side.** Asset opens funnel through a dispatch at `0x415ff0` (thunk
`0x40179e`), `open(name, type)`:

- `type == 1` → **voice**. Reads the `bARCVOICE` config flag at `cfg+0x1438`.
  - Flag set → voice-archive resolver `0x417410` (thunk `0x401410`), which
    clamps the name's first byte, consults the INI, and opens via `0x401645`.
  - Flag clear (**YU-NO's case**, see Q2) → falls through to the generic open
    at `0x416bf0` (thunk `0x4013d9`).
- `type` 2-4 → effect (checks `cfg+0x1434` `bARCEFFECT`); other → generic.

The generic open `0x416bf0` calls **`CreateFileA` directly** (IAT slot
`0x46df40`, verified = CreateFileA) as
`CreateFileA(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_ALWAYS, 0, NULL)`.
**This is the exact call `oggjack.dll` hooks.** So with `bARCVOICE=0` a voice
request becomes a plain `CreateFileA(<voice name>)` and the DLL intercepts it.

Voice playback is a vtable method (`0x404caa` → thunk `0x401037` → `0x406c50`).
It reads a mode word (`obj+0xf8f1`), a name buffer (`obj+0xf8f6`), and a clip
number (`obj+0xf923 + obj+0x202c`); in some modes it seeds the name buffer from
the template **`"********.WAV"`** at `0x45d258` (8 asterisks + extension). The
dedicated voice-open routine (`0x406a70`, thunk `0x40174e`) is gated by
`testb $0x1, obj+0xe4e5` and, when that bit is clear, **returns immediately
without opening anything** (`0x406be2` is a bare `ret`). The flag word is
initialised disabled by `movw $0x260d, obj+0xe4e4` at `0x4033a6` (`0xe4e5` =
`0x26`, bit0 = 0). No explicit setter of the voice-enable bit was found.

**Undetermined:** the concrete voice name/path the engine hands to
`CreateFileA`. The name buffer `obj+0xf8f6` and number field `obj+0x202c` have
**no writer anywhere in the exe** (reads only), and the `"********.WAV"`
template's asterisks are never filled by exe code. So the name is either
supplied externally (fan-pack injector / patched config) or the voice path is
dormant in stock YU-NO. The hook is only exercised when something outside the
shipped data makes the game open a `"voice"`-containing name.

**DLL side (`oggjack.dll`, fully decoded).** `myCreateFile` (`0x70a01520`,
stdcall, 28 bytes of args):

1. Build a `std::string` from the filename; lowercase it in place
   (`std::transform`, `tolower` functor `0x70a07550`).
2. Substring-search **`"voice"`** (helper `0x70a07c40`; literal `0x70a0d02c`).
   **Not found → pass through**: call the saved real `CreateFileA`
   (`call *0x70a0e020`) with all 7 arguments unchanged.
3. Found → substring-search **`".ogg"`** (helper `0x70a07df0`; literal
   `0x70a0d032`). **Found → also pass through** (already an OGG).
4. Not found → transform path (`0x70a0198a`): `rfind('.')` (reverse scan
   `0x70a07ea0`), splice the string (`0x70a0ac30`/`0x70a0ab20`), replace the
   extension from the last dot with **`".ogg"`** (`0x70a08fc0`), then hand the
   result to **`oggmemdec`** (`0x70a01270`), which decodes the OGG **in memory**
   via libvorbisfile (`ov_fopen`/`ov_read`/`ov_info`/`ov_pcm_total`) and streams
   PCM to the engine through a fake file handle
   (`CreateSemaphoreA`/`SetFilePointer`/`WriteFile`/`WaitForSingleObject`).

Rule: **case-insensitive `"voice"` in the name AND no `.ogg` extension → swap
the extension to `.ogg` and serve decoded PCM; anything else passes through
untouched.** Matching is on the lowercased copy; note for the port (Q4) that
the on-disk clips are lowercase `####.ogg` under uppercase `VOICE_A/B/C`
directories, so case handling matters on a case-sensitive filesystem.

The hook is installed by `init` (`0x70a01200`):
`HookAPI("kernel32.dll", "CreateFileA", myCreateFile, &orig_ptr, 0)` —
**`CreateFileA` is the only API hooked** — via `MADCHOOK.DLL!HookAPI`. The DLL
entry (`0x70a01240`) runs `init` on process attach. The atom-table calls
(`AddAtomA`/`FindAtomA`/`GetAtomNameA`, `0x70a063xx-0x70a066xx`) are madCHook's
hooking-framework bookkeeping, not voice logic.

### Q2 — Where does the voice-number → OGG mapping come from?

**Nowhere in the shipped data.** Verified negative for every candidate:

- **`Classic.reg`**: only `HKLM\SOFTWARE\elf\Classic` (+Wow6432Node) with
  `InstallExe`/`InstallDir`. No voice mapping.
- **INI** (`AI5WIN.INI` / `AI5ENG.INI`): no `bARCVOICE`, no voice key of any
  kind. The engine reads `bARCVOICE` with **default 0**, so the voice archive
  is off and voice opens take the generic `CreateFileA` path (Q1).
- **`oggjack.dll`**: no number→file table — only the `"voice"` substring test
  and the extension swap (Q1). The clip directory/number is whatever name the
  engine passes.
- **MES bytecode**: `mes_sys_classics` (`libai5/src/mes/system.c:995`) has
  **no Voice node** (slot 6 absent; other games wire `[6]=sys_voice`, e.g.
  isaku). All 904 `zMES.ARC` entries disassemble with zero voice references.
  The libai5 `Voice` NODEs (`system.c:494`+) exist but classics never links
  them.
- **`VOICEARC`**: the engine has a voice-archive mechanism (`bARCVOICE` +
  `VOICEARC`), but YU-NO doesn't enable it.

**Conclusion:** the `VOICE_A/B/C` numbering (`0000`-`9563`, `0000`-`9544`,
`0000`-`10999` + `A###`/`B###`) is the **fan-pack author's own scheme**. No
mapping from game events to clip numbers ships with the pack or exists in the
game data; it lived in the author's generator. Corroborated by `MUSIC.TXT`: the
pack is a third-party "replacement" for the **English** YU-NO, requiring
`AI5ENG.EXE`.

### Q3 — How does ai5-sdl2 reach `audio_voice_play`, and what must the Rust port mirror?

- `audio_voice_play(name, ch)` (`external/ai5-sdl2/src/audio_interface.c:120`)
  → `asset_voice_load(name)`; there is also `audio_voicesub_play(name)`.
- These are reached only through a MES `System.Voice` node. **YU-NO's
  `classics.c` never calls them** and `mes_sys_classics` has no Voice slot — so
  ai5-sdl2, like the original exe, plays **no voice for YU-NO**.
- The Rust port therefore needs **no voice for faithful base gameplay**. To
  support the fan pack's voice as an *extension*, it must mirror the hook
  semantics from Q1: intercept voice-asset opens whose name contains `voice`
  (case-insensitive), map the name to a `.ogg` (extension swap), and decode
  with a Vorbis decoder.

### Q4 — Concrete integration proposal for `crates/ai5-core`

Voice is an **external overlay**, not game data, and is dormant in stock YU-NO
(gated off, no trigger). Two layers are needed if/when voice is added:

1. **Resolver** (pure, testable): a `VoiceResolver` mapping a voice name/number
   to an OGG path under `VOICE_A`/`VOICE_B`/`VOICE_C`, swapping the extension
   to `.ogg` — mirroring `myCreateFile`'s rule (case-insensitive `"voice"`
   match, extension swap). Keep the case-sensitivity note in mind: clips are
   lowercase `####.ogg` under uppercase directory names, so normalise case
   explicitly when targeting case-sensitive filesystems / WASI.
2. **Trigger + gate** (engine): hook the resolver into the asset-open path for
   voice assets (the `type == 1` slot of the open dispatch), gated by a runtime
   flag mirroring `obj+0xe4e5` bit0 / `FLAG_VOICE_ENABLE` (`src/yuno.c:1067`).
   Because MES supplies no trigger, the trigger must be added deliberately —
   either a YU-NO-specific voice syscall/node, a data-driven voice table, or
   left disabled to match the original.

Recommendation: land the **resolver first** as a pure, unit-tested module (no
filesystem, generic over `Read+Seek` per repo rules), wire it **disabled** behind
the voice flag, and treat the trigger as a separate, explicitly-scoped decision.
The browser decodes OGG natively (`decodeAudioData`), so the web side needs no
decoder library — only the resolver + a playback channel.

### Corrections / refinements to the sections above

- "The trigger … plausibly tied to `FLAG_VOICE_ENABLE` and text display" —
  refined: the exe gate is `obj+0xe4e5` bit0, **initialised disabled**
  (`movw $0x260d` @ `0x4033a6`); voice-open returns immediately when clear, and
  no MES trigger exists. How the fan pack makes the game open voice files
  remains **unproven** — the name/number buffers have no in-exe writer.
- The `0x417410` resolver and `bARCVOICE` INI read are **only exercised when
  `bARCVOICE=1`**, which YU-NO doesn't set; they are not on YU-NO's voice path.
- `AI5ENG_VOICE.exe` (the injector) targets `AI5ENG.EXE` and injects
  `oggjack.dll` via `CreateRemoteThread(LoadLibraryA)`.

### Wine re-probe (2026-12-18)

Re-ran `AI5WIN.EXE` under wine 11.0 + `xvfb-run` with `WINEDEBUG=+file` from a
clean `/tmp/ynprobe` (exe+ini+reg only). The game **still never reaches game
logic**: it loops on Side-by-Side manifest resolution — repeatedly probing
`AI5WIN.EXE.manifest` (not found, `c0000034`), then
`winsxs\manifests\x86_microsoft.windows.common-controls_*.manifest`,
`uxtheme.dll`, `light.msstyles`, fonts. `AI5WIN.INI` and every game archive
stay unopened (0 `NtCreateFile` on them). This matches the earlier stall and
confirms the wine route can't capture voice opens here without (a) defeating
the comctl32 SxS storm and (b) automating gameplay input to reach dialogue.
Static analysis above is therefore the operative basis for these conclusions.

## Web-port plumbing landed (2026-12-18)

The user asked for voice to fully work, so the playback side is in place
ahead of the trigger (which the `AI5ENG.EXE` RE is still chasing):

- `crates/ai5-core/src/voice.rs` — `rewrite_voice_name`, the hook's rule as a
  pure function (lowercase in place; `"voice"` substring; no `.ogg` substring;
  splice the extension from the last dot). Unit-tested.
- `crates/ai5-core/src/audio.rs` — `CH_VOICE0`/`CH_VOICE1` (4/5), mirroring
  `include/audio.h`'s `AUDIO_CH_VOICE0/1`.
- `crates/ai5-core/src/vm.rs` — `voice_enabled` flag (off by default, matching
  the exe's clear voice bit) and gated `voice_play`/`voice_stop` mirroring
  `audio_voice_play`/`audio_voice_stop`; unit test encodes the gate.
- `crates/yuno-web/src/lib.rs` — `set_voice_enabled` glue.
- `frontend/server.js` — `/voice/:dir/:file` route: uppercases the dir,
  lowercases the file, restricts to `.ogg` inside the three VOICE_* dirs.
- `frontend/audio.js` — voice channels fetch through that route
  (`voiceUrl`); the browser decodes OGG natively, so no decoder lib.
- `frontend/index.html` + `main.js` — a persisted "voice lines" toggle.

Still missing, and blocking "fully works": the trigger (what makes the engine
request a clip) and the clip mapping. Neither exists in shipped data (Q2), so
the remaining hope is an in-exe trigger in the English build; if the RE finds
none, the voice table has to be authored (data-driven), which is a separate
decision.

## Trigger RE result + placeholder trigger (2026-12-18)

The `AI5ENG.EXE` static RE (and a re-check of `AI5ENG_VOICE.exe`) confirms the
trigger and mapping do not exist in the shipped binaries:

- `AI5ENG_VOICE.exe` is a launcher/injector only: `.rdata` is strings, `.rsrc`
  is icon data, `.data` is 80 bytes of madCHook bookkeeping. It has **no
  dialogue→clip mapping table**. It launches `AI5ENG.EXE` and injects
  `oggjack.dll`; the DLL's `myCreateFile` is the only "mapping" (the
  `"voice"`-substring + `.ogg` swap), which the port already mirrors.
- `AI5ENG.EXE` voice code is byte-identical to `AI5WIN.EXE`; the enable bit
  (`obj+0xe4e5` bit0) is initialised clear and set by no instruction, the name
  buffer (`obj+0xf8f6`) and clip number (`obj+0x202c`) have no content writers,
  and `bARCVOICE=0` keeps the name-building resolver dead. So stock YU-NO can
  never fire voice on any build.

Because no trigger exists *in stock data*, the first pass added a placeholder
(`voice_tick`, one clip per drawn line). **That was wrong** and has been
replaced. The real trigger is the MES `System.Voice` node: the fan voice patch
rewrites the game's scripts to call SYS 6 with the clip name. Stock
`mes_sys_classics` (libai5 `system.c:995`) leaves slot 6 NULL, but ai5-sdl2
fills it (`aishimai.c` `[6] = ai_shimai_voice`, `voice_sys` cases 0/1/3/4/5),
and `asset.c:146` carries the YU-NO-Eng `.wav`→`.ogg` filesystem hack that
matches `oggjack.dll`. So the port now implements `voice_sys` (SYS 6) gated by
the toggle, and `audio.js` splices the extension like the C reference. The
clip mapping is therefore supplied by the patched scripts, not an unshipped
generator.
