// OPNA sound engine: real-time playback of the YM2608 chip emulator.
//
// The chip itself lives in Rust (`crates/opna`, ported from ymfm) and is
// exposed to the page through the same wasm module the engine worker uses
// (`/wasm/yuno_web.js` -> `OpnaChip`). Web Audio must run on the main thread,
// so this module owns a ScriptProcessor pump that pulls rendered stereo
// samples from the chip and feeds them to an AudioContext.
//
// Status: the chip <-> Web Audio wiring is complete and runs, but there is no
// PC-98 music-data source yet — the original PC-98 game drives the chip from
// its own sound-driver code, and those register sequences have not been
// extracted. Until something calls `feedWrites()` (or `chip.write()`), the
// engine renders silence. See TODO.md ("OPNA emulator instead of .ogg").
// VGM rips can be auditioned on the page regardless: vgm-player.js (the
// "VGM player" dev panel) plays .vgm/.vgz files through the wasm
// VgmPlayerWasm export.
//
// Sample-rate caveat: the chip counts samples in FM-sample units and does not
// know the host clock, so `generate()` frames are played back at the
// AudioContext's rate. Pitch/timing calibration against the chip's master
// clock is a TODO for when real music data lands.

// The wasm module is loaded lazily (only when OPNA mode is first selected) so
// the main thread never pays for the engine wasm unless it is used. The worker
// loads its own instance; this is a second, independent one. Shared with
// vgm-player.js (the VGM test panel), which needs the same module for its
// VgmPlayerWasm export.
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

export class OpnaEngine {
  constructor() {
    this.chip = null;        // wasm OpnaChip instance
    this.ctx = null;         // AudioContext it renders into
    this.processor = null;   // ScriptProcessorNode pump
    this.running = false;
    this.starting = false;   // synchronous guard against double-start races
    this.loadError = null;   // set if the wasm module fails to load
  }

  // Start rendering into `ctx`. Idempotent while already running or starting
  // (the wasm load is async, so overlapping calls must not create two pumps).
  async start(ctx) {
    if (this.running || this.starting) return true;
    this.starting = true;
    this.ctx = ctx;
    let mod;
    try {
      mod = await loadWasm();
    } catch (err) {
      this.loadError = String(err);
      this.starting = false;
      console.warn(`[opna] wasm load failed: ${err}`);
      return false;
    }
    if (!this.chip) this.chip = new mod.OpnaChip();
    // 2048-frame blocks; two output channels, no inputs (pure source).
    this.processor = ctx.createScriptProcessor(2048, 2, 2);
    this.processor.onaudioprocess = (e) => this.render(e);
    this.processor.connect(ctx.destination);
    this.running = true;
    this.starting = false;
    return true;
  }

  // Stop the pump (chip state is kept; restart reuses it).
  stop() {
    if (this.processor) {
      try { this.processor.disconnect(); } catch { /* already gone */ }
      this.processor.onaudioprocess = null;
      this.processor = null;
    }
    this.running = false;
  }

  // Feed a register write (address-port offset, byte) to the chip. This is
  // the entry point a PC-98 sound driver's output would flow through; nothing
  // calls it yet because the PC-98 music data has not been extracted.
  feedWrites(addr, data) {
    if (this.chip) this.chip.write(addr, data);
  }

  // One pump callback: render `frames` stereo frames from the chip into the
  // output buffer. The chip returns interleaved i16 (L, R, L, R, ...).
  render(e) {
    const out = e.outputBuffer;
    const frames = out.length;
    const left = out.getChannelData(0);
    const right = out.getChannelData(1);
    const samples = this.chip.generate(frames);
    for (let i = 0; i < frames; i++) {
      left[i] = samples[2 * i] / 32768;
      right[i] = samples[2 * i + 1] / 32768;
    }
  }
}