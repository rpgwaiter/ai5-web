// VGM chip-generation worker: runs the YM2608 emulator off the main thread
// so heavy `generate()` calls never stall the audio pump or the page's other
// work (rendering, input relay, GC).
//
// The worker owns one `VgmPlayerWasm`, from the same wasm module the engine
// worker loads. The main thread (`vgm-player.js`) talks to it with a small
// request/response protocol — ids correlate replies, the same shape as
// engine_worker.js:
//
//   main -> worker:  { type: 'load',     id, bytes }        parse a VGM
//                    { type: 'gain',     method, ch, pct }  mixer gain
//                    { type: 'generate', id, frames }       render stereo frames
//   worker -> main:  { type: 'ready' }                      wasm instantiated
//                    { type: 'loaded',   id, rate, totalSamples }
//                    { id, audio, done }                    generated i16 (transferable)
//                    { type: 'error',    id, message }
//
// Generated audio travels as a detached ArrayBuffer (zero-copy transfer), so
// the main thread only appends and resamples — it never runs the chip.

import('/wasm/yuno_web.js').then(async (mod) => {
    await mod.default('/wasm/yuno_web_bg.wasm');

    let player = null;

    self.onmessage = (ev) => {
        const msg = ev.data;
        try {
            switch (msg.type) {
                case 'load': {
                    // A fresh player per load, so Play always restarts the track.
                    player = new mod.VgmPlayerWasm();
                    player.load(msg.bytes); // throws (JsValue) on non-VGM bytes
                    self.postMessage({
                        type: 'loaded',
                        id: msg.id,
                        rate: player.rate(),
                        totalSamples: player.total_samples(),
                    });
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
                    self.postMessage({ id: msg.id, audio: out.buffer, done: player.done() }, [out.buffer]);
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