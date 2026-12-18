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

## What YU-NO specifically has (game level: no)

- YU-NO's System table is `mes_sys_classics` (`system.c:995`): slots 0-23
  with **no Voice node** (slot 6 is empty; isaku's table has
  `[6] = sys_voice`). So YU-NO scripts cannot call `System.Voice`.
- `src/yuno.c` defines `FLAG_VOICE_ENABLE = 0x0100` (line 1067) and nothing
  else voice-related. The flag exists; no handler reads it.
- Empirical check: all **904** `zMES.ARC` entries disassembled
  (`mes_dump_full` loop). Result: zero voice references — no `voice`
  strings, no out-of-range SYS calls. SYS numbers used:
  0, 2, 3, 4, 5, 7, 8, 9, 10, 12, 13, 18 — all inside the classics table.
  (The `str("yuno_0X.wav")` params are music tracks, not voice.)

Conclusion: the game data never asks for voice. Whatever plays voice in the
Windows fan setup is engine-internal or hook-driven, not script-driven.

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