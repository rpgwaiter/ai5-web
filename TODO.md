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
- [ ] fix input queue. only 1 input should ever be queued at a time, and it should be the most recent input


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
- [ ] benchmarking tools + optimizations
- [ ] TAS tools i guess (play.rs is most of this functionality already)
- [-] OPNA emulator instead of .ogg — the YM2608 chip emulator is done and tested (`crates/opna`, ported from ymfm; FM+SSG+ADPCM, 37 unit tests, builds for wasm32), wired into the page as `OpnaChip` (`crates/yuno-web`) with a sound-engine selector (Audio panel: Track WAVs vs OPNA) and a real-time pump (`frontend/opna.js`). Remaining: the PC-98 game drives the chip from its own sound-driver code, so the register sequences aren't extracted yet — until something feeds `OpnaChip.write()`, the OPNA engine renders silence. Also needs master-clock/sample-rate calibration for pitch-accurate music.
  - Music-data extraction (the hard part): `Games/YUNO-pc98/` has the game in d88/hfe/mfi/scp image formats. Format probe (2026-12-19): `hfe` = HxC "HXCHFEV3", `mfi` = "MAMEFLOPPYIMAGE", `scp` = "SCP" (62 MB), `d88` = "HxCFE" indexed variant. A raw strings scan of the images shows no recognizable FAT directory entries — only repetitive binary patterns — so the payload looks compressed/packed or on a non-standard PC-98 layout. Next steps: parse an image format to a clean sector stream, locate the filesystem, find the music/sound-driver data, and either port the sound driver or pre-resolve OPNA register sequences. The bin+cue audio tracks (2-10) are plain CD-DA PCM, not chip data, so they don't help here.


## MegaGRRL hardware passthrough

- [x] Firefox underrun bug ("buffer fills fast then is never replenished; last chip note hangs; no serial rx") — root cause: the M86 hw race feeds the whole track's bytecode at ~74x realtime (4 chunks of 4096 frames per 5 ms tick), so the device's 40 KB ring fills in <1 s; afterwards each 480 B CMD packet needs >=481 B of freed ring, but music bytecode drains at only 950–2900 B/s (measured worst legitimate stall over the six real tracks: 1.1 s). `sendPacket` spent `SEND_TRIES` (5) on FULL — ~300 ms frees only ~262–285 B, never enough — threw, and `drain()` tore the link down ~1 s into playback. Fix: FULL is flow control, not an error — it retries on a separate budget (`FULL_TRIES`, ~2 min wedge detector) without spending the error budget (no-ACK/CRC still capped at 5). Browser-independent; Chromium's baud bug (~19200) only throttled the feed enough to hide it. Regression tests: `FULL storm` + `no-ACK bounded` in `frontend/megagrrl.test.mjs`.
- [x] Unbounded feed queue on looping tracks — the race generates ~74x realtime vs the device's 950–2900 B/s consumption, and all six test modules loop (`done()` never fires; hw_dump hits the 200k-chunk cap), so the queue hit the 1 MiB `QUEUE_LIMIT` within ~5–15 s of playback: backlog dropped mid-song ("device not consuming — link stalled") plus a phase jump at every drop. Fix: the race's lookahead is capped at `HW_AHEAD` (128 KiB ≈ 45–135 s of music, via `hwLink.bufferedBytes()`), pacing generation to the device's own consumption rate; `QUEUE_LIMIT` stays as the last-resort wedge backstop. Tests: `bufferedBytes` accounting + `QUEUE_LIMIT` backstop.
- [x] Song swap kills most instruments (hw passthrough) — root cause: the client-side feed queue keeps the old song's undelivered lookahead (up to `HW_AHEAD` = 128 KiB ≈ 45–140 s of bytecode) across a swap; `acquire()` → START resets the device's chips and ring, then the old tail is delivered onto the *blank* chip — missing its opening patch/volume/key state, so most instruments stay silent and the new song sits behind it. Fix: `clearQueue()` at every session boundary — `start()` (swap/re-acquire), `stop()` (Stop button, ownership release), `disconnect()`, and the `QUEUE_LIMIT` backstop — plus a queue `epoch`: an in-flight drain task (including one stuck in FULL retries, which can now last ~2 min) aborts at its next check and hands off to a fresh drain if a newer generation queued work, so old bytes never hit the wire after the boundary. Local (speaker) path was already clean — the worker builds a fresh chip per load — but `reset()` now also clears `streamDone` so a stale end-of-stream flag can't suppress the new track's top-up. Tests: `start/stop discards queued bytecode`, `stale drain aborts + hands off` (FULL-retry mid-packet abort, no A bytes after the boundary) in `frontend/megagrrl.test.mjs`.
- [ ] A/B on the MegaGRRL itself (Firefox >= 151, YUNO_14 passthrough vs hardware VGM rip) — buffer-refill fix confirmed on hardware ("the buffer is refilling now"); still needs a full-track listen-through + loop-continuity check.
- [ ] Songs play ~5–10% slow through MegaGRRL passthrough (user report) — bytecode timing is **proven correct over the full track**; the open question is now feed delivery vs device execution. **Full-track verification:** the committed `vgm/*.vgm.writes.txt` logs only span ~20 s (they were produced by `crates/pmd/examples/pipeline_trace.rs` under a `secs` cap); regenerated "14 Activation" for the full ~130 s (79,083 writes) and re-ran the order-preserving per-(addr,data)-key zip, time-bucketed (`/tmp/opencode/tempo_full.py`): the low-count-key median ratio is **flat at 1.0016 in every 20 s window** (1.0022 / 1.0015 / 1.0016 / 1.0016 / 1.0016 / 1.0016 / 1.0016) — no uniform scale error, no progressive drift. The match is genuine, not circular: `pipeline_trace` replays a rip's *own* wait timeline (timestamps = native samples / 998400) and `vgm/MANIFEST.txt` shows the rips come from the vgmrips.net 'Dekyo-NO' pack, not our engine. (Earlier 20-s A/B with `tempo_ab.py`: YUNO_13 ↔ "14 Activation" slope t_ours/t_rip 1.0009, YUNO_07B ↔ "07 Ayumi" 1.0015; `hw_tempo` bounded render 0.9995 over 60 s.) Ruled out: wait encoder, tick interleaving, `advance_output`, WebSerial feed pacing. MegaGRRL firmware timing is sample-accurate by design (cycle-counted; the 13-cycles-per-400k trim makes 240e6/5442 land on exactly 44100 Hz), and the YM2608's pitch comes from its own clock generator — so ESP32 CPU speed would scale tempo only. ~~Remaining suspects are device-side: (a) the device **pitch option** (`Pitch_Adjust` → `Driver_SpeedMult`; -50..-100 = exactly 5–10% slow, re-applied at boot from saved options, and it drags pitch down too via `Clk_AdjustMult`), or (b) **CPU below 240 MHz** (tempo slow, pitch normal, native SD-card VGMs slow too). Diagnostic: does the passthrough audio sound *flat* as well as slow (→ pitch), and are native VGMs also slow (→ CPU clock)?~~ **User answered the diagnostic: pitch sounds normal (not flat) and native SD-card VGMs play at the correct rate → both device-side suspects (a) pitch option and (b) CPU clock are ruled out.** Feed-path measurements (YUNO_13): device consumption R = 2727 B/s average (60 s window), peak 4053 B/s in the densest 1-s window; wait-length distribution is tightly clustered (43.8% of waits = 789 samples / 17.89 ms, 17.8% = 788), no short-wait clustering that would stress the driver's one-command-per-iteration loop. A steady-state feed simulation (`/tmp/opencode/feed_sim.py`: 40 KB ring, 480 B stop-and-wait packets, 50 ms FULL backoff, per-second consumption from the real dump) shows **zero underruns and playback ratio 1.0000 even with ACK RTT swept to 100 ms** — the ring stays full and delivery converges to R, so mild feed starvation is not the mechanism. **Leading mechanism — underrun freeze:** when the 40 KB ring starves, the driver does *not* advance `Driver_NextSample` on underrun (`driver.c:1570-1581`), so the YM2608 holds its last written state through the stall — notes sustain longer, tempo drops, pitch stays correct. That is exactly the user's slow + normal-pitch report, and `usblive.c:176-187` confirms the underrun spin ("UNDER none" at ~92 KB/s) is a real, observed device state. **But the ring arithmetic doesn't close:** 40 KB = 14.7 s at the measured R = 2727 B/s (peak 4053 in the densest 1-s window), so a *full* ring only drains if delivery D < ~0.878R (→ >12% slow, or none at all), and the feed sim (`/tmp/opencode/feed_sim.py`) keeps the ring full with zero underruns even sweeping ACK RTT to 100 ms. For a *uniform* 5–10% slow the ring would have to stay (near-)empty from the start — sustained D < R, which the sim never produces. Host chain, device pitch, device CPU and (per the sim) steady-state ring starvation are all excluded, so either a real-world feed factor the sim misses (main-thread jitter delaying `drain()`, ACK spikes, worker stalls) is draining the ring, or the 5–10% figure needs re-measuring. **Next step (instrumentation landed this session):** `window.__mgFeedStats = true` arms a per-packet delivery trace and `window.__mgFeed()` snapshots delivered B/s, FULL/error/RTT counters, queue depth + recent samples (`frontend/megagrrl.js` + `hw-link.js`; tests `telemetry` in `megagrrl.test.mjs`). Run a track on hardware with the flag set: delivered B/s sagging below R while `pendingBytes` drains toward zero = data-gated (feed-side); a flat ~R with the queue stable = look to device/execution or re-check how the 5–10% was measured. There is still no CLI streamer (`hw_dump.rs` mentions one; `poc/serial_test.py` carries the old 5-retry-on-FULL bug) — a proper one would give a browser-free A/B. Note `frontend/vgm-map.json` maps YUNO_13 ↔ "14 Activation" (YUNO_14 is "15 Sword Cape").
- [ ] "14 Activation" FM3 misses a string of notes midway through on our OPNA emulator (`vgm/14 Activation.vgm`) — compare module write stream vs rip around the dropout (tie/loop handling, 0x91/`cmd64_loop` return-value divergence); hardware A/B would pin it.
- [ ] YUNO_11 ADPCM-A "still off beat" — user reports it persists despite the decrement-first rhythm fix above; paused pending a longer rip log (>20 s) and full-length 0x10 comparison.

## bugs

- [x] palette swap bug with menu transparency
- [/] text wraps incorrectly onto extra lines (noticed on english patch) — root cause: port was missing C's `yuno_eng_draw_text` path; now ported, needs a browser check
- [/] when text wraps to a third line, the text on that line persists until reboot — same root cause; needs a browser check
- [?] sometimes launching the game gets stuck on "registering english game files" — user will trace if it happens again
- [x] screenshot button doesnt work on firefox

## nix

- [x] add enableNginx option to the module with proper websocket hookups — WS moved to `/ws` on the main HTTP port (server.js upgrades the same server; downloader connects same-origin), so `enableNginx` + `nginxHttpPort` suffice: one `proxyPass` location with `proxyWebsockets`, node binds 127.0.0.1 only
- [x] make a package that extracts the .vgm files from the original game — `nix/vgm-files.nix` → `.#vgm`; the archive.org item is disk images, so the rips come from the VGMRips pack, pinned track-by-track
- [-] look into security options. like, nspawn container or something.


## VGM

I want to deprecate playing music files like .wav or .mp3 and move to live emulation of the pc98 game music. We have a lot of the code done already, but it needs to fully work

  - [x] ensure live emulation of music is done generally, and as the only source of music — BGM plays through the YM2608 emulator from vgm rips mapped by `frontend/vgm-map.json` (generated by `frontend/gen-vgm-map.mjs` from each rip's embedded source-file metadata); tracks the pack has no rip for stay silent (listed in docs/opna-music.md) instead of falling back to WAV
  - [x] deprecate the .wav player, dont serve those files to the webpage anymore — the Web Audio WAV player is gone; `server.js` no longer serves `audio/`; SE now decodes in-engine (registered SFX clips + EFFECT.ARC entries), voice OGGs still decode on the page (no Rust vorbis decoder) but are pushed into the engine mixer as PCM
  - [x] ensure looping is done properly — VgmPlayer rewinds at the 0x66 loop offset (opna tests `looping_track_rewinds_at_end_of_data`, `non_looping_track_finishes`); BGM cycles until the game stops it
  - [x] make tooling to compare our channel mixes with known good recordings — `cargo run -p opna --example vgm_compare -- track.vgm [--ref REF.wav] [--stems]`: renders the mix plus per-group stems and reports envelope-aligned correlation/RMS against a reference WAV (mp3-only previews need converting first)
  - [x] do all audio playback in-engine so to allow per-source audio mixing in the future. like, I want to be able to make the voices louder than the music or sound effects arbitrarily like a modern game — engine-side mixer (`crates/yuno-web/src/mixer.rs`) sums music/SE/voice with per-source gains (`mixer_set_gain`, UI sliders for music/SE/voice); the page only pumps the mixed stream
  - [x] YUNO_13 tracking is all over the place for all the instruments — two driver bugs, both verified against the "14 Activation" rip. (1) `cmd_lfo_param` (0x76–0x78) only stored LFO params; parts enabling the pitch LFO with a bare `76` (FM3–6) never stepped until a later `75 e0` set `lfo_f.p` via bit 5. Now sets `lfo_f.p/q/r` + `lfo_f.lfo` and reloads counters via `init_lfo_pqr` (C `fmp_cmd76_lfo_p`/`fmp_cmd_lfo`); FM3–6 vibrato bursts match the rip (188/188, 153/154, 119/120 writes in the 0.4–5.2 s region). (2) `fmp_part_pit` checked-then-decremented the delay/speed gates, halving a `speed=1` glide's write rate; now decrement-first per C, so FM1's `68 ... speed=1 rate=0xce` glissando ramps −50/tick exactly (`a1 6f 3d 0b d9 a7 75 43 11 df 8f`). Tests `bare_lfo_param_command_starts_vibrato`, `pitch_bend_speed_one_steps_every_tick`.
  - [x] YUNO_40 SSG short notes sound wrong — stale, closing. Sample-wise output matches the "48 School" rip exactly; no parse bug. (The 1/10 SSG level vs ymfm is a documented intentional divergence that fits the game masters, not a defect.)
  - [x] YUNO_39 FM1,FM6 notes sound harsh/shrill — inherent to the patch, not a divergence. Module and rip write identical patch values (FB=7, DT=7, AR=31, alg=5 — intentionally bright), and the driver's time-matched write-stream matches the rip. Emulator fidelity established on YUNO_06 below: FM-only spectra agree with ymfm within 1%. The harshness is the patch's intended character.
  - [x] YUNO_16 FM2 harsh, shrill — inherent to the patch, not a divergence. Same bright patch values (FB=7/DT=7) written identically by module and rip; driver output verified faithful. Emulator fidelity established on YUNO_06 below.
  - [x] YUNO_6 FM5,FM6 harsh, shrill — inherent to the patch, not a divergence. Directly verified: rendered "06 Hearth" through both opna and ymfm (reference emulator) on identical VGM input — FM-only stem spectra agree within 1% across all bands (centroid 623 vs 617 Hz), envelope NCC 0.968, driver writes match the rip. The earlier ~3× RMS gap was ymfm's peak normalization (`26000/max_scale`), not a level bug; undoing it leaves levels within 4%. FB=7/DT=7 are the intended bright patches.
  - [x] YUNO_07B ADPCM-A off beat — rhythm `len_cnt` decremented before the check (`fmp_part_cmd_rhythm`), one tick per drum removed; drum masks + spacing now match the rip within ±0.0008 s (test `rhythm_len_counts_down_before_next_hit`)
  - [x] YUNO_10 FM3 intro held notes — verified correct against hardware; the earlier "does not re-attack" reading was a debug-tool artifact, not a driver bug. Rendering FM3 in isolation through the production path (`fmch_wav`, render→generate order, same as `playback_render`) re-attacks at 0.54 s / 1.38 s / 4.46 s and tracks the "10 Mizuki" rip to a 2.9 % mean envelope difference over 18.5 s (926 windows; the only >30 % windows are ±20 ms ≈ 1-tick offsets at re-attack/release edges). The `pipeline_trace` op-state view uses generate→render order, in which each chunk's writes land one chunk late, so its envelope trace lags and reads "held, no re-attack"; per-channel audio stems (`fmch_wav` for the module, `vgmch_wav` for a rip) are the reliable A/B for envelope questions. opna's re-attack itself is pinned by `reattack_same_chunk_off_on` / `reattack_diff_chunk_off_on`.
  - [x] YUNO_11 ADPCM-A off beat — same decrement-first fix; masks + spacing match the rip within ±0.001 s
  - [x] YUNO_12 ADPCM-A off beat — same fix; rip only covers the 20 s drum-less intro, drum section (from ~31.6 s, len-5 notes) verified internally consistent