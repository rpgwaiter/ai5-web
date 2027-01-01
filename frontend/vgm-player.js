// M86 music player test tool: audition .M86 modules through the game's own
// native OPNA playback (the PLAY6 driver port), so the tool shows exactly what
// the game plays. The per-channel mixer below also drives the in-game music
// chip, so levels tuned here apply to the game as well.
//
// The player (`M86PlayerWasm` in crates/yuno-web) runs in a dedicated worker
// (`vgm-worker.js`), so the heavy `generate()` work never blocks the main
// thread. This module fetches the module bytes (dev-server /m86 route, or a
// locally picked file) plus the drum kit, ships them to the worker, and pumps
// the stereo frames it sends back into Web Audio through a ScriptProcessor.
// The audio callback only resamples from a pre-buffered source — it never
// waits on the chip.
//
// MegaGRRL passthrough (`enableHw`): with hardware mode on, the worker mutes
// the local frames and returns the module's encoded chip writes instead, fed
// to the device's real YM2608 over WebSerial; local output goes silent. The
// serial link is shared with the Audio panel's toggle (hw-link.js): enabling
// this hands the device over from the engine, which stands down. The link
// queues bytecode off the pump's path, so it never stalls audio.
//
// Resampling: the player emits at 44 100; AudioContexts are usually 48 000.
// Output frames advance the source position by rate/ctxRate and linearly
// interpolate, so pitch and tempo stay correct at any context rate. The source
// buffer is bounded: consumed frames are dropped each callback, so long tracks
// stay in KB. Looping tracks play until stopped.

import { hwLink } from './hw-link.js';

const CHUNK = 4096;     // frames generated per refill
const HW_RACE_INFLIGHT = 4; // generate requests in flight while racing capture to the device
// Lookahead cap for the hw race, in queued bytecode bytes. The race generates
// ~74x realtime (4 chunks of 4096 frames per 5 ms tick) but the device only
// consumes at the music's bytecode density (measured 950–2900 B/s over the
// real tracks) — unbounded, the feed queue hits QUEUE_LIMIT (1 MiB) within
// 5–15 s and drops the backlog, and looping tracks (done() never fires) would
// generate forever. Capping the queued lookahead at 128 KiB ≈ 45–140 s of
// music keeps the race's jitter absorption (its whole point) while pacing
// generation to the device's own consumption rate.
const HW_AHEAD = 128 * 1024;
const BUF_CAP = 16384;  // initial source-buffer capacity, in frames
const DROP_KEEP = 1024; // frames kept when dropping the consumed prefix

function fmtTime(sec) {
  const s = Math.max(0, Math.floor(sec));
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, '0')}`;
}

// Mixer units the page exposes: FM1-6, ADPCM-A/B, SSG (one gain for all three
// SSG channels). `ch` is the FM channel argument for the setters; null for the
// single-gain units. Each slider drives BOTH this tool's player and the
// in-game music chip, so levels tuned here carry over to the game.
const MIXER_UNITS = [
  { id: 'fm1', label: 'FM1', method: 'set_fm_gain', ch: 0 },
  { id: 'fm2', label: 'FM2', method: 'set_fm_gain', ch: 1 },
  { id: 'fm3', label: 'FM3', method: 'set_fm_gain', ch: 2 },
  { id: 'fm4', label: 'FM4', method: 'set_fm_gain', ch: 3 },
  { id: 'fm5', label: 'FM5', method: 'set_fm_gain', ch: 4 },
  { id: 'fm6', label: 'FM6', method: 'set_fm_gain', ch: 5 },
  { id: 'adpcma', label: 'ADPCM-A', method: 'set_adpcm_a_gain', ch: null },
  { id: 'adpcmb', label: 'ADPCM-B', method: 'set_adpcm_b_gain', ch: null },
  { id: 'ssg', label: 'SSG', method: 'set_ssg_gain', ch: null },
];

const GAIN_KEY = 'ai5.vgmGains'; // remembered across sessions

function loadStoredGains() {
  try {
    return JSON.parse(localStorage.getItem(GAIN_KEY)) ?? {};
  } catch {
    return {};
  }
}

export class VgmPlayerTool {
  constructor() {
    this.worker = null;      // chip-generation worker (created on first load)
    this._readyResolve = null; // resolves when the worker's wasm is up
    this.bytes = null;       // raw .M86 bytes (Play restarts from these)
    this.kit = null;         // drum-kit image (fetched once, reused per load)
    this.callEngine = null;  // engine RPC (set by initVgmPlayer); drives the in-game mixer
    this.name = '';
    this.ctx = null;         // AudioContext (created on first play)
    this.processor = null;   // ScriptProcessor pump
    this.src = new Float32Array(BUF_CAP * 2); // stereo interleaved f32
    this.srcLen = 0;         // frames currently in src
    this.srcPos = 0;         // float read position, in frames
    this.playedFrames = 0;   // output frames since play (status line)
    this.ratio = 1;          // source frames consumed per output frame
    this.need = CHUNK + 8;   // source frames to keep buffered
    this.target = 0;         // source frames buffered ahead (set on play)
    this.topUpTimer = null;  // async buffer top-up loop handle
    this.hwRace = null;      // hardware-mode capture race loop handle
    this.ended = false;
    this.onEnded = null;     // status callback when the stream runs out
    this.gains = {};         // per-unit mixer percent, reapplied on every load
    // worker plumbing
    this.reqSeq = 0;         // id counter for request/response correlation
    this.awaiters = new Map(); // id -> { resolve, reject } for awaited replies
    this.pendingGen = 0;     // generate requests in flight in the worker
    this.streamDone = false; // worker reported the module stream exhausted
    this.rate = 0;           // output rate, reported by the worker on load
    // MegaGRRL hardware passthrough (see enableHw/disableHw). The serial link
    // is shared with the Audio panel's toggle (hw-link.js): acquiring hands
    // the device over from whoever owns it, and being acquired-away fires
    // onStandDown so capture stops and the toggle unchecks itself.
    this.hwOn = false;         // capture active
    this.onHwStatus = null;    // status callback for the panel's diag line
    this.onHwStandDown = null; // callback(by) when another source takes the link
    hwLink.register('m86', {
      onStatus: (state, detail) => {
        if (this.onHwStatus) this.onHwStatus(state, detail);
        // A lost link mid-playback must not look like playback: the race
        // would silently drop every block. Stop it; Play restarts cleanly
        // (and re-STARTs the device) once the link is back.
        if (state === 'down' && this.hwRace) this.stop();
      },
      onStandDown: (by) => {
        this.hwOn = false;
        this.stop(); // a capture race must not keep rendering for a lost link
        if (this.worker) this.worker.postMessage({ type: 'hw', on: false });
        if (this.onHwStandDown) this.onHwStandDown(by);
      },
    });
  }

  // Set one mixer unit's gain (percent). Stored on the tool so every load
  // (Play reloads the bytes) re-applies it to the worker's fresh player, and
  // pushed to the engine so the in-game music uses the same levels.
  setGain(unit, pct) {
    this.gains[unit] = pct;
    const spec = MIXER_UNITS.find((u) => u.id === unit);
    if (!spec) return;
    // This tool's player (dev worker).
    if (this.worker) {
      this.worker.postMessage({ type: 'gain', method: spec.method, ch: spec.ch, pct });
    }
    // The in-game mixer (engine worker), so tuned levels carry over to the game.
    if (this.callEngine) {
      const fn = 'mixer_' + spec.method; // set_fm_gain -> mixer_set_fm_gain
      const args = spec.ch === null || spec.ch === undefined ? [pct] : [spec.ch, pct];
      this.callEngine(fn, args).catch(() => {}); // engine may be mid-startup; ignore
    }
  }

  // Start the chip worker on first use and resolve once its wasm is up.
  ensureWorker() {
    if (this.worker) return Promise.resolve();
    this.worker = new Worker(new URL('./vgm-worker.js', import.meta.url), { type: 'module' });
    this.worker.onmessage = (ev) => this.onWorkerMessage(ev.data);
    return new Promise((resolve, reject) => {
      this._readyResolve = resolve;
      this._readyReject = reject;
      this.worker.onerror = (e) => {
        console.error('[vgm-worker]', e.message || e);
        this._readyResolve = null;
        const rj = this._readyReject; this._readyReject = null;
        if (rj) rj(new Error(`chip worker failed: ${e.message || e}`));
      };
    });
  }

  // Route a worker reply. `ready` releases ensureWorker; `error` rejects the
  // matching awaited request (or just logs); `loaded` records the track info;
  // anything else is a `generate` reply and is appended to the source buffer.
  onWorkerMessage(msg) {
    if (msg.type === 'ready') {
      const r = this._readyResolve; this._readyResolve = null;
      if (r) r();
      return;
    }
    if (msg.type === 'error') {
      const a = this.awaiters.get(msg.id);
      if (a) { this.awaiters.delete(msg.id); a.reject(new Error(msg.message)); }
      else if (this._readyReject) { // worker failed before it was ready
        const rj = this._readyReject; this._readyReject = null; this._readyResolve = null;
        rj(new Error(msg.message));
      } else console.error('[vgm-worker error]', msg.message);
      return;
    }
    if (msg.type === 'loaded') {
      this.rate = msg.rate;
      const a = this.awaiters.get(msg.id);
      if (a) { this.awaiters.delete(msg.id); a.resolve(msg); }
      return;
    }
    // generate reply: { id, audio (transferable ArrayBuffer|null), done, hw? }
    this.pendingGen--;
    this.streamDone = msg.done;
    // In hardware mode the local audio is muted and the device's chip clock is
    // the master: drop the rendered PCM (it would only grow the source buffer
    // without ever being heard) and keep just the bytecode.
    if (msg.audio && !this.hwOn) this.appendAudio(new Int16Array(msg.audio));
    // Hardware passthrough: feed this block's bytecode to the shared link.
    // It queues off the pump's path, so audio never stalls. The hwOn gate
    // drops blocks still in flight when capture was turned off or the link
    // was taken away by the other source.
    if (msg.hw && msg.hw.byteLength && this.hwOn) hwLink.feed('m86', new Uint8Array(msg.hw));
    const a = this.awaiters.get(msg.id);
    if (a) { this.awaiters.delete(msg.id); a.resolve(msg); }
  }

  // Post a message that expects a correlated reply, and promise it.
  requestAwaited(msg) {
    return new Promise((resolve, reject) => {
      const id = ++this.reqSeq;
      msg.id = id;
      this.awaiters.set(id, { resolve, reject });
      this.worker.postMessage(msg);
    });
  }

  // Ask the worker to render `frames` stereo frames. `awaited` requests return
  // a promise (used for the pre-play pre-buffer); fire-and-forget requests just
  // append when their reply lands. Either way pendingGen bounds in-flight work.
  requestGenerate(frames, awaited = false) {
    this.pendingGen++;
    if (awaited) return this.requestAwaited({ type: 'generate', frames });
    const id = ++this.reqSeq;
    this.worker.postMessage({ type: 'generate', id, frames });
  }

  // Append freshly generated frames to the source buffer (growth-guarded;
  // the capacity in practice is never exceeded).
  appendAudio(chunk) {
    const frames = chunk.length >> 1;
    if (this.srcLen + frames + 1 > (this.src.length >> 1)) {
      const grown = new Float32Array((this.srcLen + frames + 1 + CHUNK) * 2);
      grown.set(this.src.subarray(0, this.srcLen * 2));
      this.src = grown;
    }
    for (let i = 0; i < chunk.length; i++) {
      this.src[(this.srcLen << 1) + i] = chunk[i] / 32768;
    }
    this.srcLen += frames;
  }

  // Load an M86 module (plus the drum kit, fetched once and cached) into the
  // worker. Throws on bad data. The worker builds a fresh player, so Play
  // always restarts the track.
  async load(m86Bytes, name) {
    await this.ensureWorker();
    this.name = name;
    this.bytes = m86Bytes;
    if (!this.kit) {
      const kitRes = await fetch('/m86/kit.bin');
      if (kitRes.ok) this.kit = new Uint8Array(await kitRes.arrayBuffer());
    }
    await this.requestAwaited({ type: 'load', bytes: m86Bytes, kit: this.kit ?? new Uint8Array(0) });
    // The worker's player is brand new; re-apply the mixer gains to it (and
    // the in-game mixer) so tuned levels survive the reload.
    for (const u of MIXER_UNITS) this.setGain(u.id, this.gains[u.id] ?? 100);
    this.reset();
  }

  // Play from the top. `ctx` should already exist (created synchronously in
  // the click handler so the browser counts it as a user gesture); if not,
  // one is created here. Reloading the bytes gives a fresh player state, so
  // Play always restarts the track.
  async play(ctx) {
    if (!this.bytes) throw new Error('no M86 loaded');
    this.stop(); // never run two pumps
    await this.load(this.bytes, this.name);
    if (!ctx) ctx = this.ctx = new AudioContext();
    this.ctx = ctx;
    if (ctx.state === 'suspended') ctx.resume();
    // Hardware mode: no audio pump at all — the device's chips are the only
    // output, and the capture race below feeds them ahead of real time.
    if (this.hwOn) {
      // Idempotent START: re-arms the device after a Stop() halted its driver
      // (and after any external stand-down), so Play always begins clean.
      await hwLink.acquire('m86');
      this.startHwRace();
      return;
    }
    this.ratio = this.rate / ctx.sampleRate;
    this.need = Math.ceil(2048 * Math.max(this.ratio, 1)) + 8;
    // Pre-buffer ~0.5 s in the worker before the pump starts, so the audio
    // callback never has to wait on generation — that is what used to stall
    // the pump and drop audio.
    this.target = Math.ceil(this.rate * 0.5);
    await this.requestGenerate(this.target, true);
    this.processor = ctx.createScriptProcessor(2048, 2, 2);
    this.processor.onaudioprocess = (e) => this.render(e);
    this.processor.connect(ctx.destination);
    this.startTopUp();
  }

  // Stop the pump. The loaded track is kept; Play restarts it from the top.
  stop() {
    this.stopTopUp();
    if (this.hwRace) { clearTimeout(this.hwRace); this.hwRace = null; }
    if (this.processor) {
      try { this.processor.disconnect(); } catch { /* already gone */ }
      this.processor.onaudioprocess = null;
      this.processor = null;
    }
  }

  // Keep the source buffer filled to `target` frames. Each tick asks the
  // worker for a few more chunks — bounded by `pendingGen` so we never flood
  // it — and then yields; the audio callback only resamples. Runs while a
  // pump exists.
  startTopUp() {
    const tick = () => {
      if (!this.processor) return; // stopped
      let guard = 4;
      while (this.srcLen - this.srcPos < this.target && !this.streamDone && this.pendingGen < 3 && guard-- > 0) {
        this.requestGenerate(CHUNK);
      }
      this.topUpTimer = setTimeout(tick, 25);
    };
    this.topUpTimer = setTimeout(tick, 0);
  }

  stopTopUp() {
    if (this.topUpTimer) { clearTimeout(this.topUpTimer); this.topUpTimer = null; }
  }

  // Hardware-mode capture race: render the module as fast as the worker can
  // and push every block's bytecode to the device, instead of pacing capture
  // to the (muted) audio clock. The bytecode is self-timed — the device's
  // driver executes waits off its own chip clock — so arriving early is free,
  // and the 40 KB device queue plus stop-and-wait flow control absorb worker
  // and main-thread jitter that used to starve the chips and pulse the music.
  // "Early" is bounded by HW_AHEAD: past that lookahead the race waits for
  // the device to consume, which also paces looping tracks (they never reach
  // done(), so without the cap the queue would grow until the link's stall
  // backstop dropped the backlog mid-song).
  startHwRace() {
    this.stopTopUp();
    this.streamDone = false;
    this.ended = false;
    const tick = () => {
      if (!this.hwOn) { this.hwRace = null; return; } // capture toggled off mid-race
      let guard = 4;
      while (!this.streamDone && this.pendingGen < HW_RACE_INFLIGHT
             && hwLink.bufferedBytes() < HW_AHEAD && guard-- > 0) {
        this.requestGenerate(CHUNK);
      }
      if (this.streamDone && this.pendingGen === 0) {
        // Whole module handed to the device; it is finishing from its buffer.
        this.hwRace = null;
        if (!this.ended) {
          this.ended = true;
          if (this.onEnded) this.onEnded();
        }
        return;
      }
      this.hwRace = setTimeout(tick, 5);
    };
    this.hwRace = setTimeout(tick, 0);
  }

  reset() {
    this.srcLen = 0;
    this.srcPos = 0;
    this.playedFrames = 0;
    this.ended = false;
    // The freshly loaded player is by definition not finished; a stale
    // streamDone from the previous track's last generate reply must not
    // suppress the top-up loop.
    this.streamDone = false;
  }

  // One pump callback: resample `src` into the output buffer at the
  // context's rate; silence (and the ended flag) once the stream runs out.
  render(e) {
    const out = e.outputBuffer;
    const n = out.length;
    const left = out.getChannelData(0);
    const right = out.getChannelData(1);

    // Drop the consumed prefix so the buffer stays bounded on long tracks.
    if (this.srcPos > DROP_KEEP + this.need) {
      const drop = Math.floor(this.srcPos) - DROP_KEEP;
      this.src.copyWithin(0, drop * 2);
      this.srcLen -= drop;
      this.srcPos -= drop;
    }

    let w = 0;
    while (w < n) {
      if (this.srcLen - this.srcPos < 1) {
        // Buffer ran dry — the top-up loop is refilling it. Silence the rest
        // of this block; the callback stays fast because it never runs the
        // chip generator here.
        for (; w < n; w++) { left[w] = 0; right[w] = 0; }
        if (this.streamDone && !this.ended) {
          this.ended = true;
          if (this.onEnded) this.onEnded();
        }
        return;
      }
      const i0 = Math.floor(this.srcPos);
      const i1 = Math.min(i0 + 1, this.srcLen - 1);
      const frac = this.srcPos - i0;
      const a = i0 * 2, b = i1 * 2;
      left[w] = this.src[a] + (this.src[b] - this.src[a]) * frac;
      right[w] = this.src[a + 1] + (this.src[b + 1] - this.src[a + 1]) * frac;
      this.srcPos += this.ratio;
      this.playedFrames++;
      w++;
    }
  }

  // Elapsed playback time, in seconds (output frames / context rate).
  elapsed() {
    return this.ctx ? this.playedFrames / this.ctx.sampleRate : 0;
  }

  // ---- MegaGRRL hardware passthrough --------------------------------------

  // Take the shared serial link (a device must already be selected via the
  // "Select device…" button — acquire() never pops the picker) and turn
  // capture on. START resets the device's chips, so a previous owner is stood
  // down first. The worker stores the flag and applies it to the live player
  // (and to any player loaded later).
  async enableHw() {
    await hwLink.acquire('m86');
    this.hwOn = true;
    await this.ensureWorker(); // wasm up before we message it
    this.worker.postMessage({ type: 'hw', on: true });
    // Speaker playback and push-to-device are mutually exclusive: capture
    // mutes the local output and the worker's position would jump, so stop
    // any running pump — Play restarts cleanly in hardware mode.
    if (this.processor) this.stop();
  }

  // Turn capture off and release the link. A race in flight fed a
  // half-rendered player state, so stop cleanly; Play reloads from the top.
  async disableHw() {
    const racing = !!this.hwRace;
    this.hwOn = false;
    if (racing) this.stop();
    if (this.worker) this.worker.postMessage({ type: 'hw', on: false });
    await hwLink.release('m86');
  }
}

// Wire the "M86 player (OPNA test)" dev panel: track dropdown (dev server
// /api/m86-list), local file picker, Play/Stop buttons, status line. `callEngine`
// is the engine RPC so the channel mixer also drives the in-game music chip.
export function initVgmPlayer(callEngine) {
  const trackSel = document.getElementById('vgm-track');
  const fileInp = document.getElementById('vgm-file');
  const playBtn = document.getElementById('vgm-play-btn');
  const stopBtn = document.getElementById('vgm-stop-btn');
  const status = document.getElementById('vgm-status');
  if (!trackSel || !playBtn || !status) return; // panel not in this page

  const tool = new VgmPlayerTool();
  tool.callEngine = callEngine;
  tool.onEnded = () => {
    status.textContent = tool.hwOn
      ? `${tool.name}: pushed to MegaGRRL — device is finishing its buffer`
      : `${tool.name}: ended (${fmtTime(tool.elapsed())})`;
  };

  // Channel mixer: one slider per unit, seeded from localStorage and
  // applied live (the tool re-applies them on every load, including the
  // reload Play does).
  const mixer = document.getElementById('vgm-mixer');
  const resetBtn = document.getElementById('vgm-gain-reset-btn');
  const stored = loadStoredGains();
  const sliders = {};
  for (const u of MIXER_UNITS) {
    const pct = stored[u.id] ?? 100;
    tool.setGain(u.id, pct);
    const label = document.createElement('label');
    label.textContent = u.label;
    const slider = document.createElement('input');
    slider.type = 'range';
    slider.min = '0';
    slider.max = '100';
    slider.value = String(pct);
    slider.title = `${u.label} output level (100% = chip's original level)`;
    slider.addEventListener('input', () => {
      const v = Number(slider.value);
      tool.setGain(u.id, v);
      const all = loadStoredGains();
      all[u.id] = v;
      localStorage.setItem(GAIN_KEY, JSON.stringify(all));
    });
    label.append(slider);
    mixer?.append(label);
    sliders[u.id] = slider;
  }
  resetBtn?.addEventListener('click', () => {
    for (const u of MIXER_UNITS) {
      tool.setGain(u.id, 100);
      sliders[u.id].value = '100';
    }
    localStorage.removeItem(GAIN_KEY);
    status.textContent = 'gains reset to 100%';
  });

  // MegaGRRL hardware passthrough. Device selection is its own step (the
  // "Select device…" button — WebSerial's picker needs a user gesture, and
  // the checkbox must not double as the picker). While the box is checked the
  // module's chip writes go to the device's real YM2608 and local output is
  // silent; if the device is not connected, Play is BLOCKED with an error —
  // there is deliberately no silent fallback to the speakers. The serial link
  // is shared with the Audio panel's toggle (hw-link.js): enabling this takes
  // the device from the engine, which stands down (its toggle unchecks
  // itself); enabling the engine's toggle takes it back.
  const hwToggle = document.getElementById('vgm-hw-output');
  const hwSelect = document.getElementById('vgm-hw-select');
  const hwStatus = document.getElementById('vgm-hw-status');
  const hwConnectedText = () => (tool.processor
    ? 'connected — music to device'
    : 'connected — press Play to send this module to the device');
  if (hwToggle) {
    tool.onHwStatus = (state, detail) => {
      if (hwStatus) hwStatus.textContent = detail ? `${state}: ${detail}` : state;
    };
    tool.onHwStandDown = (by) => {
      hwToggle.checked = false;
      if (hwStatus) hwStatus.textContent = `stood down — ${hwLink.label(by)} has the device; this module's music back on local speakers`;
    };
    hwToggle.addEventListener('change', async () => {
      if (hwToggle.checked) {
        if (!hwLink.connected) {
          // No device picked yet: record the intent (stay checked) and say
          // what to do. Play stays blocked until the link is up.
          if (hwStatus) hwStatus.textContent = 'no MegaGRRL device selected — click "Select device…" first; Play will not fall back to the speakers';
          return;
        }
        try {
          await tool.enableHw();
          if (hwStatus) hwStatus.textContent = hwConnectedText();
        } catch (e) {
          console.error('[hw] m86: connect failed', e);
          // Stay checked (the intent stands); Play is blocked until this
          // clears — e.g. pick a device, or select "Live Stream" on the box.
          if (hwStatus) hwStatus.textContent = String(e.message || e);
        }
      } else {
        await tool.disableHw();
        if (hwStatus) hwStatus.textContent = '';
      }
    });
  }
  if (hwSelect) {
    hwSelect.addEventListener('click', async () => {
      hwSelect.disabled = true; // ECHO verification can take up to 25 s
      try {
        const r = await hwLink.selectDevice();
        if (r === 'disconnected') {
          if (hwToggle?.checked) {
            hwToggle.checked = false;
            await tool.disableHw().catch(() => {});
          }
          if (hwStatus) hwStatus.textContent = 'MegaGRRL disconnected';
          return;
        }
        if (hwStatus) hwStatus.textContent = 'MegaGRRL selected — tick "music to MegaGRRL" to route audio';
        // Box already checked (intent recorded while nothing was selected)?
        // Connect now — acquire() needs no picker, so no gesture required.
        if (hwToggle?.checked && !tool.hwOn) {
          try {
            await tool.enableHw();
            if (hwStatus) hwStatus.textContent = hwConnectedText();
          } catch (e) {
            if (hwStatus) hwStatus.textContent = String(e.message || e);
          }
        }
      } catch (e) {
        if (hwStatus) hwStatus.textContent = String(e.message || e);
      } finally {
        hwSelect.disabled = false;
      }
    });
  }

  // Track list from the dev server; the file picker covers other setups.
  // Labels carry the friendly title when known — "Celes (YUNO153.M86)" —
  // while the option VALUE stays the filename (loadFromServer fetches
  // /m86/<name>, and Play reads trackSel.value).
  fetch('/api/m86-list')
    .then((r) => r.json())
    .then(({ files, titles = {} }) => {
      if (!files.length) {
        trackSel.disabled = true;
        status.textContent = 'no modules on the dev server — use the file picker';
        return;
      }
      for (const f of files) {
        const t = titles[f.toUpperCase()];
        trackSel.append(new Option(t ? `${t} (${f})` : f, f));
      }
      status.textContent = `${files.length} modules available`;
    })
    .catch(() => {
      trackSel.disabled = true;
      status.textContent = 'track list unavailable — use the file picker';
    });

  async function loadFromServer(name) {
    const res = await fetch(`/m86/${encodeURIComponent(name)}`);
    if (!res.ok) throw new Error(`/m86/${name}: HTTP ${res.status}`);
    await tool.load(new Uint8Array(await res.arrayBuffer()), name);
  }

  playBtn.addEventListener('click', () => {
    // MegaGRRL output requested but the link is down: fail loudly instead of
    // playing on the speakers (the box stays checked; fix the link, then Play).
    if (hwToggle?.checked && !tool.hwOn) {
      if (hwLink.hw?.recovering) {
        status.textContent = 'blocked: MegaGRRL link is down and reconnecting… ' +
          '— Play works again once it is back (or click "Select device…")';
      } else {
        status.textContent = `blocked: MegaGRRL output is on but not connected — ${hwStatus?.textContent || 'select the device, then try again'}`;
      }
      return;
    }
    // Create/resume the AudioContext synchronously: the click is the user
    // gesture the autoplay policy wants (same reasoning as audio.js).
    if (!tool.ctx) tool.ctx = new AudioContext();
    if (tool.ctx.state === 'suspended') tool.ctx.resume();
    (async () => {
      try {
        const name = trackSel.disabled ? null : trackSel.value;
        if (name) {
          await loadFromServer(name);
        } else if (fileInp.files.length) {
          const f = fileInp.files[0];
          await tool.load(new Uint8Array(await f.arrayBuffer()), f.name);
        } else {
          status.textContent = 'pick a track or a file first';
          return;
        }
        await tool.play(tool.ctx);
        status.textContent = `playing ${tool.name}${tool.hwOn ? ' — music to MegaGRRL' : ''}`;
      } catch (err) {
        status.textContent = `error: ${err}`;
        console.warn(`[m86] ${err}`);
      }
    })();
  });

  stopBtn.addEventListener('click', () => {
    tool.stop();
    // Hardware mode: halt the device too, or the last note it was given
    // rings forever (the chip sustains until told otherwise).
    if (tool.hwOn) hwLink.stopPlayback('m86');
    status.textContent = tool.name ? `stopped ${tool.name}` : 'stopped';
  });

  fileInp.addEventListener('change', async () => {
    const f = fileInp.files[0];
    if (!f) return;
    try {
      await tool.load(new Uint8Array(await f.arrayBuffer()), f.name);
      status.textContent = `loaded ${f.name} — press Play`;
    } catch (err) {
      status.textContent = `error: ${err}`;
    }
  });
}