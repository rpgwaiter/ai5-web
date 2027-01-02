// Engine worker: runs the wasm engine off the main thread.
//
// The title intro (and any long script run) executes *here*, so the page's
// main thread never blocks: no "unresponsive page" dialogs, and key presses
// are relayed to the engine immediately instead of being lost while the intro
// hogged the thread. The main thread talks to this worker with a tiny
// request/response protocol (see `callEngine` in main.js):
//
//   main -> worker:  { id, fn, args }
//   worker -> main:  { id, result }   or   { id, error }
//
// While the wasm is still loading the worker sends a control message instead
// of an id: { type: 'ready', framebuffer_size } on success, or
// { type: 'error', message } if instantiation fails.
//
// Audio: the worker has no audio access, so after every run-type call it
// drains the VM's audio events and pushes them to the main thread, which
// plays them with Web Audio: { type: 'audio', events }. The main thread
// reports decoded track lengths back with audio_set_duration.
//
// Saves work the same way: the VM queues save-file writes, the worker drains
// them after every run-type call and pushes { type: 'save', writes }
// ([{name, data(base64)}]); the main thread persists them to IndexedDB and
// re-registers them with the engine.
//
// `press` is a composite op: it queues a key and resumes the VM in one atomic
// step, so rapid key presses cannot interleave a push between another press's
// push and its tick.

import('/wasm/yuno_web.js').then(async (mod) => {
    await mod.default('/wasm/yuno_web_bg.wasm');
    console.log('[engine-worker] wasm engine instantiated');

    // One engine call. `press` = push_input(code) + run_chunk(chunk_ms), atomically.
    const call = (fn, args) => {
        if (fn === 'press') {
            // Log the exact moment the engine takes a key, so the relay path
            // is visible even apart from the main-thread logging. The resume
            // is one bounded chunk (run_chunk); the caller streams the rest
            // so a long resume like the intro renders frame-by-frame instead
            // of freezing the screen in a single blocking tick.
            console.log(`[engine-worker] relaying input code ${args[0]} to the VM (push_input + run_chunk)`);
            mod.push_input(args[0]);
            return mod.run_chunk(args[1]);
        }
        switch (fn) {
            case 'register_file':        return mod.register_file(args[0], args[1]);
            case 'register_font_small':  return mod.register_font_small(args[0]);
            case 'register_font_large':  return mod.register_font_large(args[0]);
            case 'register_font_eng':    return mod.register_font_eng(args[0]);
            case 'set_yuno_english':     return mod.set_yuno_english(args[0]);
            case 'run_script':           return mod.run_script(args[0], args[1]);
            case 'run_script_bounded':   return mod.run_script_bounded(args[0], args[1], args[2]);
            case 'run_chunk':            return mod.run_chunk(args[0]);
            case 'stream_done':          return mod.stream_done();
            case 'take_syscall_trace':   return mod.take_syscall_trace();
            case 'get_framebuffer_size': return mod.get_framebuffer_size();
            case 'push_input':           return mod.push_input(args[0]);
            case 'is_parked':            return mod.is_parked();
            case 'park_reason':          return mod.park_reason();
            case 'last_run_status':      return mod.last_run_status();
            case 'set_cursor_pos':       return mod.set_cursor_pos(args[0], args[1]);
            case 'set_voice_enabled':    return mod.set_voice_enabled(args[0]);
            case 'get_cursor_state':     return mod.get_cursor_state();
            case 'get_game_state':       return mod.get_game_state();
            case 'tick':                 return mod.tick();
            case 'audio_set_duration':   return mod.audio_set_duration(args[0], args[1]);
            case 'unregister_file':      return mod.unregister_file(args[0]);
            case 'read_save':            return mod.read_save(args[0]);
            case 'forget_save':          return mod.forget_save(args[0]);
            case 'list_saves':           return mod.list_saves();
            case 'save_state':            return mod.save_state();
            case 'load_state':            return mod.load_state(args[0]);
            // Engine-side audio mixer (TODO "VGM"): the worker owns the
            // mixer; the main-thread pump pulls rendered blocks and the page
            // only serves bytes (vgm rips, SFX clips, decoded voice PCM).
            case 'mixer_music_load':      return mod.mixer_music_load(args[0]);
            case 'mixer_module_load':     return mod.mixer_module_load(args[0], args[1]);
            case 'mixer_music_stop':      return mod.mixer_music_stop();
            case 'mixer_se_play_name':    return mod.mixer_se_play_name(args[0], args[1]);
            // PC-98 OPNA SE bank (EFFECT.DAT): loaded once at boot; `seNN.wav`
            // SE requests then render through the chip in-engine (drain_audio_events).
            case 'mixer_effect_bank_load': return mod.mixer_effect_bank_load(args[0]);
            case 'mixer_se_play_effect':  return mod.mixer_se_play_effect(args[0], args[1]);
            case 'mixer_se_stop':         return mod.mixer_se_stop(args[0]);
            case 'mixer_voice_push':      return mod.mixer_voice_push(args[0], args[1], args[2]);
            case 'mixer_voice_play':      return mod.mixer_voice_play(args[0]);
            case 'mixer_voice_stop':      return mod.mixer_voice_stop(args[0]);
            case 'mixer_set_gain':        return mod.mixer_set_gain(args[0], args[1]);
            case 'mixer_set_music_gain': return mod.mixer_set_music_gain(args[0]);
            case 'mixer_set_fm_gain':     return mod.mixer_set_fm_gain(args[0], args[1]);
            case 'mixer_set_ssg_gain':    return mod.mixer_set_ssg_gain(args[0]);
            case 'mixer_set_adpcm_a_gain': return mod.mixer_set_adpcm_a_gain(args[0]);
            case 'mixer_set_adpcm_b_gain': return mod.mixer_set_adpcm_b_gain(args[0]);
            case 'mixer_gain':            return mod.mixer_gain(args[0]);
            case 'mixer_set_volume':      return mod.mixer_set_volume(args[0], args[1]);
            case 'mixer_set_fade':        return mod.mixer_set_fade(args[0], args[1], args[2]);
            case 'mixer_set_voice_enabled': return mod.mixer_set_voice_enabled(args[0]);
            case 'mixer_generate':        return mod.mixer_generate(args[0]);
            // MegaGRRL hardware passthrough: the engine captures OPNA writes
            // while capture is on; the page polls the encoded bytecode and
            // streams it to the device over WebSerial (frontend/megagrrl.js).
            case 'mixer_set_hw_capture':  return mod.mixer_set_hw_capture(args[0]);
            case 'mixer_hw_capture_on':   return mod.mixer_hw_capture_on();
            case 'mixer_hw_poll':         return mod.mixer_hw_poll();
            default:
                throw new Error(`unknown engine call: ${fn}`);
        }
    };

    // Engine calls that advance the VM can produce audio events.
    const RUN_FNS = new Set(['run_script', 'run_script_bounded', 'run_chunk', 'press', 'tick']);

    self.onmessage = (ev) => {
        const { id, fn, args } = ev.data;
        try {
            const result = call(fn, args);
            self.postMessage({ id, result });
            if (RUN_FNS.has(fn)) {
                // The engine applies everything it plays itself (SE, music
                // stop/volume/fade, voice stops) and hands back only the
                // events the page must serve: BGM play (fetch the VGM rip)
                // and voice play (decode the fan-pack OGG).
                const events = JSON.parse(mod.drain_audio_events());
                if (events.length) {
                    self.postMessage({ type: 'audio', events });
                }
                // Save-file writes travel the same way; the main thread
                // persists them to IndexedDB and re-registers them.
                const writes = JSON.parse(mod.take_save_writes());
                if (writes.length) {
                    self.postMessage({ type: 'save', writes });
                }
            }
        } catch (e) {
            // wasm-bindgen surfaces a Rust `Err` as a thrown exception; report
            // it back so the page can show the VM's stop reason.
            console.error(`[engine-worker] ${fn} failed: ${e}`);
            self.postMessage({ id, error: String(e) });
        }
    };

    self.postMessage({ type: 'ready', framebuffer_size: mod.get_framebuffer_size() });
}).catch((e) => {
    console.error('[engine-worker] failed to load wasm:', e);
    self.postMessage({ type: 'error', message: String(e) });
});