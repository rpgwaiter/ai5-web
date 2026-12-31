// M86 chip-generation worker: runs the OPNA emulator (the game's native
// PLAY6 driver port) off the main thread so heavy `generate()` calls never
// stall the audio pump or the page's other work (rendering, input relay, GC).
//
// The worker owns one `M86PlayerWasm`, from the same wasm module the engine
// worker loads — the game's own native music path, so the tool auditions
// exactly what the game plays. The main thread (`vgm-player.js`) talks to it
// with a small request/response protocol — ids correlate replies, the same
// shape as engine_worker.js:
//
//   main -> worker:  { type: 'load',     id, bytes, kit }   parse an M86 + drum kit
//                    { type: 'gain',     method, ch, pct }  mixer gain
//                    { type: 'hw',       on }               toggle MegaGRRL passthrough
//                    { type: 'generate', id, frames }       render stereo frames
//   worker -> main:  { type: 'ready' }                      wasm instantiated
//                    { type: 'loaded',   id, rate }
//                    { id, audio, done, hw? }               generated i16 + captured bytecode
//                    { type: 'error',    id, message }
//
// Generated audio travels as a detached ArrayBuffer (zero-copy transfer), so
// the main thread only appends and resamples — it never runs the chip. With
// hardware passthrough on (`hw`), each generate reply also carries the encoded
// MegaGRRL bytecode for that block (a second detached ArrayBuffer), which the
// main thread feeds to the device's serial client.

import('/wasm/yuno_web.js').then(async (mod) => {
    await mod.default('/wasm/yuno_web_bg.wasm');

    let player = null;
    // MegaGRRL hardware passthrough flag (see the `hw` message). Stored here
    // so a freshly loaded player picks it up; applied to the live player too.
    let hwCapture = false;

    self.onmessage = (ev) => {
        const msg = ev.data;
        try {
            switch (msg.type) {
                case 'load': {
                    // A fresh player per load, so Play always restarts the track.
                    player = new mod.M86PlayerWasm();
                    player.load(msg.bytes, msg.kit || new Uint8Array(0)); // throws (JsValue) on non-M86 bytes
                    // Re-apply hardware passthrough if it was enabled before this
                    // load (the fresh player starts with capture off).
                    if (hwCapture) player.set_hw_capture(true);
                    self.postMessage({
                        type: 'loaded',
                        id: msg.id,
                        rate: player.rate(),
                    });
                    break;
                }
                case 'hw': {
                    // Toggle MegaGRRL hardware passthrough: store the flag (so a
                    // later load picks it up) and apply it to the live player.
                    hwCapture = !!msg.on;
                    if (player) player.set_hw_capture(hwCapture);
                    break;
                }
                case 'gain': {
                    if (!player) break; // gains before load are re-sent after it
                    // FM gains take (channel, percent); ADPCM-A/B and SSG take
                    // just percent.
                    if (msg.ch === null || msg.ch === undefined) player[msg.method](msg.pct);
                    else player[msg.method](msg.ch, msg.pct);
                    break;
                }
                case 'generate': {
                    if (!player) {
                        self.postMessage({ id: msg.id, audio: null, done: true });
                        break;
                    }
                    const arr = player.generate(msg.frames); // interleaved i16
                    // Copy into a fresh transferable buffer: never hand wasm
                    // memory across the wire.
                    const out = new Int16Array(arr.length);
                    out.set(arr);
                    // Hardware passthrough: drain this block's encoded bytecode
                    // too, copied to its own transferable buffer. Under capture
                    // `arr` is silence — the music is on the device.
                    const transfer = [out.buffer];
                    let hwBuf = null;
                    if (hwCapture) {
                        const hw = player.hw_poll(); // Uint8Array over wasm memory
                        if (hw.length) {
                            hwBuf = new Uint8Array(hw.length);
                            hwBuf.set(hw);
                            transfer.push(hwBuf.buffer);
                        }
                    }
                    self.postMessage({
                        id: msg.id,
                        audio: out.buffer,
                        done: player.done(),
                        hw: hwBuf ? hwBuf.buffer : null,
                    }, transfer);
                    break;
                }
                default:
                    self.postMessage({ type: 'error', id: msg.id, message: `unknown worker call: ${msg.type}` });
            }
        } catch (e) {
            self.postMessage({ type: 'error', id: msg.id, message: String(e) });
        }
    };

    self.postMessage({ type: 'ready' });
}).catch((e) => {
    console.error('[vgm-worker] failed to load wasm:', e);
    self.postMessage({ type: 'error', message: String(e) });
});