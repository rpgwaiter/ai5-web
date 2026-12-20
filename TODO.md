## needed to be playable

- [x] custom cursors
- [x] functional input
- [x] skip-able cutscenes
- [x] working audio
- [x] save game management — IndexedDB store overlays/registers FLAG files with the engine; panel lists, downloads, deletes, clears, imports; engine glue (`register_file`/`read_save`/`forget_save`/`take_save_writes`) complete
- [x] toggle-able voice lines — the real trigger is the MES `System.Voice` syscall (SYS 6) that the fan voice patch's scripts call (stock `mes_sys_classics` leaves it NULL; ai5-sdl2 fills it with `ai_shimai_voice`). Ported play/stop/prepare/play-prepared/is-playing into `vm.rs` `voice_sys`, gated by the toggle; voice URL splices `.wav`→`.ogg` like ai5-sdl2's `asset.c` hack; clips resolve via the `/voice` route to the user's VOICE_A/B/C packs
- [x] save states — whole-VM snapshot codec (`state.rs`, version 2) + IndexedDB store + panel (capture/load/download/clear); round-trip test in `vm.rs` covers memory, graphics, menu/park, fade state
- [x] fix font rendering. characters look bad — ENG face is now `msgothic.ttc` face 1 (MS PGothic) when the host supplies the collection (ttc extraction in `font.rs`, server route + page wiring), `char_size_p` ported for size-16 advances, Solid-mono blit approximated by a coverage threshold; verified visually against the ai5-sdl2 screenshot (ENG + JP), wasm rebuilt



## next steps after playable

- [ ] tools to edit game files and scenes to rearrange orders, remove scenes, edit text, etc
- [-] make a "censored" variant of the game that loads by default
- [x] resizable and fullscreen options — zoom buttons (25%–200%, true 8:5 aspect) + fullscreen toggle on the game frame; canvas is no longer stretched to 640x480
- [x] download from archive.org instead of me — decided against (2026-12-20): the ~1.7 GB game zip as a flake input caused problems; game files are placed on disk by hand and the NixOS service's required `gameDir` points at them (`packages.gameFiles` + the `yuno-patched-zip` input removed from the flake)
- [-] content warnings and game info on page load
- [-] lots of manual play testing
- [-] deploying to a live site
- [-] open sourcing the code, writing the final readme myself
- [x] collapsable dev tool sections — syscall trace, downloads, game files, saves, save states and debug log are `<details open>` panels; summary carries the old h2 styling
- [x] start version-ing our project (semver) — workspace + package.json already at 0.1.0 and bumped together; `CHANGELOG.md` starts the history
- [-] human code/repo cleanup
- [ ] dev REPL


## extra stuff

- [ ] live game hints based on [the guide](https://forums.fuwanovel.moe/topic/19809-kono-yo-no-hate-de-koi-o-utau-shoujo-yu-no-~-yu-no-the-girl-that-chants-love-at-the-edge-of-the-world/)
- [ ] changing languages mid-game, maybe even being able to have another language outside the game window (like playing english with the japanese lines under the game window)
- [ ] pc98 boot animation on first launch, toggle after in some settings panel
- [-] saturn art + ui! music too. that would be so cool dude...
- [ ] dont cache/download the exe's. not needed
- [ ] arbitrary scene triggering and other debug tools
- [ ] dlc (the pink floppies) and other stuff added by the fan patch
- [ ] wallpaper viewer/exporter, standalone audio player
- [-] accounts to track saves
- [-] support for other games in the ai5 engine
- [ ] controller support
- [ ] touch screen support
- [ ] Progressive web app
- [-] actual color fx from the bug i had (i took a screenshot)
- [/] see how [this eve burst error web port](https://tss.asenheim.org/eve-burst-error.html) works, make a report on it. might give us some ideas. — report in `docs/eve-burst-web-port.md`


## someday
- [-] non-debug user frontend
- [-] mobile app
- [-] human rewrite...
- [ ] TAS tools i guess (who would want to speedrun this game lol)
- [-] OPNA emulator instead of .ogg — the YM2608 chip emulator is done and tested (`crates/opna`, ported from ymfm; FM+SSG+ADPCM, 37 unit tests, builds for wasm32), wired into the page as `OpnaChip` (`crates/yuno-web`) with a sound-engine selector (Audio panel: Track WAVs vs OPNA) and a real-time pump (`frontend/opna.js`). Remaining: the PC-98 game drives the chip from its own sound-driver code, so the register sequences aren't extracted yet — until something feeds `OpnaChip.write()`, the OPNA engine renders silence. Also needs master-clock/sample-rate calibration for pitch-accurate music.
  - Music-data extraction (the hard part): `Games/YUNO-pc98/` has the game in d88/hfe/mfi/scp image formats. Format probe (2026-12-19): `hfe` = HxC "HXCHFEV3", `mfi` = "MAMEFLOPPYIMAGE", `scp` = "SCP" (62 MB), `d88` = "HxCFE" indexed variant. A raw strings scan of the images shows no recognizable FAT directory entries — only repetitive binary patterns — so the payload looks compressed/packed or on a non-standard PC-98 layout. Next steps: parse an image format to a clean sector stream, locate the filesystem, find the music/sound-driver data, and either port the sound driver or pre-resolve OPNA register sequences. The bin+cue audio tracks (2-10) are plain CD-DA PCM, not chip data, so they don't help here.


## bugs

- [x] palette swap bug with menu transparency
- [/] text wraps incorrectly onto extra lines (noticed on english patch) — root cause: port was missing C's `yuno_eng_draw_text` path; now ported, needs a browser check
- [/] when text wraps to a third line, the text on that line persists until reboot — same root cause; needs a browser check
- [?] sometimes launching the game gets stuck on "registering english game files" — user will trace if it happens again
- [ ] screenshot button doesnt work on firefox

## nix

- [x] add enableNginx option to the module with proper websocket hookups — WS moved to `/ws` on the main HTTP port (server.js upgrades the same server; downloader connects same-origin), so `enableNginx` + `nginxHttpPort` suffice: one `proxyPass` location with `proxyWebsockets`, node binds 127.0.0.1 only
- [x] make a package that extracts the .vgm files from the original game — `nix/vgm-files.nix` → `.#vgm`; the archive.org item is disk images, so the rips come from the VGMRips pack, pinned track-by-track
- [-] look into security options. like, nspawn container or something.