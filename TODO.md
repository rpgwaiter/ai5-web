## needed to be playable

- [x] custom cursors
- [x] functional input
- [x] skip-able cutscenes
- [x] working audio
- [/] save game management
- [?] toggle-able voice lines — RE done, see `docs/voice-lines.md`: ai5-sdl2 has full voice support but YU-NO's scripts never call it (all 904 zMES entries scanned); the fan pack injects `oggjack.dll` (CreateFileA hook + in-memory OGG decode). Missing: the engine-internal trigger and the clip mapping. Options: deep RE of AI5WIN.EXE (+ wine API logging to capture the mapping), decorative approximation, or defer
- [/] save states
- [/] fix font rendering. characters look bad — face switched Thin→Kosugi; kerning/spacing fixed (face advances replace the MS PGothic-tuned table); blit made solid like C's indexed path; needs a browser check



## next steps after playable

- [ ] tools to edit game files and scenes to rearrange orders, remove scenes, edit text, etc
- [-] make a "censored" variant of the game that loads by default
- [ ] resizable and fullscreen options
- [-] download from archive.org instead of me
- [-] content warnings and game info on page load
- [-] lots of manual play testing
- [-] deploying to a live site
- [-] open sourcing the code, writing the final readme myself
- [ ] collapsable dev tool sections
- [ ] start version-ing our project (semver)
- [-] human code/repo cleanup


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


## bugs

- [x] palette swap bug with menu transparency
- [/] text wraps incorrectly onto extra lines (noticed on english patch) — root cause: port was missing C's `yuno_eng_draw_text` path; now ported, needs a browser check
- [/] when text wraps to a third line, the text on that line persists until reboot — same root cause; needs a browser check
- [?] sometimes launching the game gets stuck on "registering english game files" — user will trace if it happens again