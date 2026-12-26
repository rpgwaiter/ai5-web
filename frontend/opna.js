// Mixer pump: real-time playback of the engine-side audio mixer.
//
// The mixer itself lives in Rust/wasm inside the engine worker (`crates/
// yuno-web`'s `mixer.rs`: YM2608 emulation for music, PCM SE clips decoded
// in-engine, voice PCM the page pushes after decoding the fan-pack OGGs,
// summed with one gain per source — TODO "VGM", all playback in-engine).
// Web Audio must run on the main thread, so this module owns a
// ScriptProcessor pump that pulls rendered stereo blocks from the worker via
// a `pull(frames) -> Promise<Int16Array>` callback and feeds an AudioContext.
//
// Blocks are 4096 frames (~93 ms); the pump keeps up to four in flight and
// falls back to silence on underrun, so a busy worker never blocks the
// audio thread.

let wasmPromise = null;

export function loadWasm() {
  if (!wasmPromise) {
    wasmPromise = import('/wasm/yuno_web.js').then(async (mod) => {
      await mod.default('/wasm/yuno_web_bg.wasm');
      return mod;
    });
  }
  return wasmPromise;
}

const BLOCK_FRAMES = 4096;
const MAX_QUEUED = 4;

export class OpnaEngine {
  constructor(pull) {
    this.pull = pull;          // (frames) => Promise<Int16Array stereo>
    this.ctx = null;
    this.processor = null;
    this.queue = [];           // [{ data, pos, length }]
    this.pending = false;
    this.running = false;
    this.starting = false;
    this.loadError = null;
    // Telemetry: one stats line per second plus slow-pull warnings, so a
    // distorted/quiet report can be triaged from the console alone.
    this.stats = { blocks: 0, underruns: 0, peak: 0 };
    this.lastStatsLog = 0;
  }

  // Start pumping into `ctx`. Idempotent while running or starting.
  async start(ctx) {
    if (this.running || this.starting) return true;
    this.starting = true;
    this.ctx = ctx;
    // The wasm module is only needed on the worker side; the pump talks to
    // the worker through `pull`, but loading it here keeps the first-block
    // latency off the audio callback.
    try {
      await loadWasm();
    } catch (err) {
      this.loadError = String(err);
      console.warn('[mix] wasm load failed: ' + err);
    }
    this.processor = this.ctx.createScriptProcessor(2048, 2, 2);
    this.processor.onaudioprocess = (e) => this.render(e);
    this.processor.connect(this.ctx.destination);
    this.running = true;
    this.starting = false;
    this.pump();
    return true;
  }

  stop() {
    if (this.processor) {
      try { this.processor.disconnect(); } catch { /* already gone */ }
      this.processor.onaudioprocess = null;
      this.processor = null;
    }
    this.queue = [];
    this.running = false;
  }

  // Keep at most MAX_QUEUED blocks in flight; one request at a time.
  pump() {
    if (this.pending || !this.running) return;
    // Full queue: stop requesting. Without this guard the resolve->finally->
    // pump chain re-requests forever once the queue saturates (the shift
    // below frees a slot every time), flooding the worker with pulls while
    // nothing consumes the queue.
    if (this.queue.length >= MAX_QUEUED) return;
    this.pending = true;
    const t0 = performance.now();
    this.pull(BLOCK_FRAMES)
      .then((data) => {
        const dt = performance.now() - t0;
        if (dt > 200) console.warn(`[mix] slow pull: ${dt.toFixed(0)}ms`);
        if (!this.running) return;
        // Track positions in FRAMES: `data` is interleaved i16, so its
        // length is frames * 2. Mixing the two units used to walk past the
        // end of the buffer and emit undefined (NaN) samples.
        this.queue.push({ data, pos: 0, frames: data.length >> 1 });
        while (this.queue.length > MAX_QUEUED) this.queue.shift();
      })
      .catch((err) => console.warn('[mix] pull failed: ' + err))
      .finally(() => {
        this.pending = false;
        if (this.running) this.pump();
      });
  }

  render(e) {
    const n = e.outputBuffer.length; // frames
    const L = e.outputBuffer.getChannelData(0);
    const R = e.outputBuffer.getChannelData(1);
    let have = 0;
    while (have < n && this.queue.length) {
      const blk = this.queue[0];
      const take = Math.min(n - have, blk.frames - blk.pos);
      for (let i = 0; i < take; i++) {
        L[have + i] = blk.data[blk.pos * 2 + i * 2] / 32768;
        R[have + i] = blk.data[blk.pos * 2 + i * 2 + 1] / 32768;
      }
      blk.pos += take;
      have += take;
      if (blk.pos >= blk.frames) this.queue.shift();
    }
    if (this.rec) this.rec.record(L, R, have, n);
    if (have < n) this.stats.underruns++;
    let peak = 0;
    for (let i = 0; i < have; i++) {
      const a = Math.abs(L[i]);
      const b = Math.abs(R[i]);
      if (a > peak) peak = a;
      if (b > peak) peak = b;
    }
    this.stats.blocks++;
    if (peak > this.stats.peak) this.stats.peak = peak;
    const now = performance.now();
    if (now - this.lastStatsLog > 1000) {
      console.log(
        `[mix] ${this.stats.blocks} blocks/s peak=${this.stats.peak.toFixed(2)} ` +
        `underruns=${this.stats.underruns} queue=${this.queue.length}`,
      );
      this.stats = { blocks: 0, underruns: 0, peak: 0 };
      this.lastStatsLog = now;
    }
    for (let i = have; i < n; i++) {
      L[i] = 0;
      R[i] = 0;
    }
    this.pump();
  }

  // ---- Mix export: capture what reaches the AudioContext ----
  //
  // Records the pump's output (post-mixer, pre-device) to a WAV so a
  // distorted or silent page can be exported and analyzed natively instead
  // of described by ear. 44 100 Hz stereo 16-bit, matching MIX_RATE.
  startRecording(maxSeconds = 4) {
    const max = maxSeconds * 44100;
    const chunks = [];
    let frames = 0;
    this.rec = {
      chunks,
      record(L, R, have, n) {
        if (frames >= max) return;
        const take = Math.min(n, max - frames);
        const blk = new Int16Array(take * 2);
        for (let i = 0; i < take; i++) {
          const l = i < have ? L[i] : 0;
          const r = i < have ? R[i] : 0;
          blk[i * 2] = (l > 1 ? 1 : l < -1 ? -1 : l) * 32767 | 0;
          blk[i * 2 + 1] = (r > 1 ? 1 : r < -1 ? -1 : r) * 32767 | 0;
        }
        chunks.push(blk);
        frames += take;
      },
    };
  }

  stopRecording() {
    const rec = this.rec;
    this.rec = null;
    if (!rec || !rec.chunks.length) return null;
    return encodeWav(rec.chunks, 44100);
  }
}

function encodeWav(chunks, rate) {
  let total = 0;
  for (const c of chunks) total += c.length;
  const pcm = new Int16Array(total);
  let o = 0;
  for (const c of chunks) {
    pcm.set(c, o);
    o += c.length;
  }
  const bytes = pcm.length * 2;
  const buf = new ArrayBuffer(44 + bytes);
  const dv = new DataView(buf);
  const put = (off, str) => {
    for (let i = 0; i < str.length; i++) dv.setUint8(off + i, str.charCodeAt(i));
  };
  put(0, 'RIFF');
  dv.setUint32(4, 36 + bytes, true);
  put(8, 'WAVE');
  put(12, 'fmt ');
  dv.setUint32(16, 16, true);
  dv.setUint16(20, 1, true); // PCM
  dv.setUint16(22, 2, true); // stereo
  dv.setUint32(24, rate, true);
  dv.setUint32(28, rate * 4, true);
  dv.setUint16(32, 4, true);
  dv.setUint16(34, 16, true);
  put(36, 'data');
  dv.setUint32(40, bytes, true);
  new Int16Array(buf, 44).set(pcm);
  return new Blob([buf], { type: 'audio/wav' });
}