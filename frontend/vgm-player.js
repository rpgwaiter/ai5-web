// VGM player test tool: audition .vgm/.vgz rips through the OPNA chip
// emulator without waiting for the PC-98 music-data extraction.
//
// The wasm side (`VgmPlayerWasm` in crates/yuno-web) parses a VGM and
// replays its YM2608 register-write log; this module fetches the bytes
// (dev-server /vgm route, or a locally picked file), gunzips .vgz with
// DecompressionStream, and pumps generated stereo frames into Web Audio
// through a ScriptProcessor — the same pattern as opna.js.
//
// Resampling: the player emits at the recording's header rate (normally
// 44 100); AudioContexts are usually 48 000. Output frames advance the
// source position by rate/ctxRate and linearly interpolate, so pitch and
// tempo stay correct at any context rate. The source buffer is bounded:
// consumed frames are dropped each callback, so long tracks stay in KB.

import { loadWasm } from './opna.js';

const CHUNK = 4096;     // frames generated per refill
const BUF_CAP = 16384;  // initial source-buffer capacity, in frames
const DROP_KEEP = 1024; // frames kept when dropping the consumed prefix

function isGzip(bytes) {
  return bytes.length >= 2 && bytes[0] === 0x1f && bytes[1] === 0x8b;
}

async function gunzip(bytes) {
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('gzip'));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

function fmtTime(sec) {
  const s = Math.max(0, Math.floor(sec));
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, '0')}`;
}

// Mixer units the page exposes: FM1-6, ADPCM-A/B, SSG (one gain for all
// twelve SSG channels). `ch` is the FM channel argument for the wasm
// setters; null for the single-gain units.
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
    this.player = null;     // wasm VgmPlayerWasm
    this.bytes = null;      // raw .vgm bytes (Play restarts from these)
    this.name = '';
    this.ctx = null;        // AudioContext (created on first play)
    this.processor = null;  // ScriptProcessor pump
    this.src = new Float32Array(BUF_CAP * 2); // stereo interleaved f32
    this.srcLen = 0;        // frames currently in src
    this.srcPos = 0;        // float read position, in frames
    this.playedFrames = 0;  // output frames since play (status line)
    this.ratio = 1;         // source frames consumed per output frame
    this.need = CHUNK + 8;  // source frames to keep buffered
    this.target = 0;        // source frames buffered ahead (set on play)
    this.topUpTimer = null; // async buffer top-up loop handle
    this.ended = false;
    this.onEnded = null;    // status callback when the stream runs out
    this.gains = {};        // per-unit mixer percent, reapplied on every load
  }

  // Set one mixer unit's gain (percent). Stored on the tool so every load
  // (Play reloads the bytes) re-applies it to the fresh wasm player.
  setGain(unit, pct) {
    this.gains[unit] = pct;
    const spec = MIXER_UNITS.find((u) => u.id === unit);
    if (!spec || !this.player) return;
    if (spec.ch === null) this.player[spec.method](pct);
    else this.player[spec.method](spec.ch, pct);
  }

  // Load VGM bytes (raw .vgm or gzipped .vgz). Throws on bad data.
  async load(bytes, name) {
    if (isGzip(bytes)) bytes = await gunzip(bytes);
    const mod = await loadWasm();
    const player = new mod.VgmPlayerWasm();
    player.load(bytes); // throws (JsValue) when the bytes are not a VGM
    this.player = player;
    this.bytes = bytes;
    this.name = name;
    this.reset();
    for (const u of MIXER_UNITS) this.setGain(u.id, this.gains[u.id] ?? 100);
  }

  // Play from the top. `ctx` should already exist (created synchronously in
  // the click handler so the browser counts it as a user gesture); if not,
  // one is created here. Reloading the bytes gives a fresh player state, so
  // Play always restarts the track.
  async play(ctx) {
    if (!this.bytes) throw new Error('no VGM loaded');
    this.stop(); // never run two pumps
    await this.load(this.bytes, this.name);
    if (!ctx) ctx = this.ctx = new AudioContext();
    this.ctx = ctx;
    if (ctx.state === 'suspended') ctx.resume();
    this.ratio = this.player.rate() / ctx.sampleRate;
    this.need = Math.ceil(2048 * Math.max(this.ratio, 1)) + 8;
    // Keep ~0.5 s of source buffered up front and refill it from a separate
    // loop, so the audio callback never has to run the (slow) chip generator
    // itself — that is what used to stall the pump and drop audio.
    this.target = Math.ceil(this.player.rate() * 0.5);
    while (this.srcLen - this.srcPos < this.target && !this.player.done()) this.refill();
    this.processor = ctx.createScriptProcessor(2048, 2, 2);
    this.processor.onaudioprocess = (e) => this.render(e);
    this.processor.connect(ctx.destination);
    this.startTopUp();
  }

  // Stop the pump. The loaded track is kept; Play restarts it from the top.
  stop() {
    this.stopTopUp();
    if (this.processor) {
      try { this.processor.disconnect(); } catch { /* already gone */ }
      this.processor.onaudioprocess = null;
      this.processor = null;
    }
  }

  // Keep the source buffer filled to `target` frames without ever running the
  // chip generator inside the audio callback. Each tick tops up a little and
  // then yields, so generation shares the main thread instead of blocking the
  // pump. Runs only while a pump exists.
  startTopUp() {
    const tick = () => {
      if (!this.processor) return; // stopped
      let guard = 4;
      while (this.srcLen - this.srcPos < this.target && !this.player.done() && guard-- > 0) {
        this.refill();
      }
      this.topUpTimer = setTimeout(tick, 25);
    };
    this.topUpTimer = setTimeout(tick, 0);
  }

  stopTopUp() {
    if (this.topUpTimer) { clearTimeout(this.topUpTimer); this.topUpTimer = null; }
  }

  reset() {
    this.srcLen = 0;
    this.srcPos = 0;
    this.playedFrames = 0;
    this.ended = false;
  }

  // Append freshly generated frames to the source buffer (growth-guarded;
  // the capacity in practice is never exceeded).
  refill() {
    const chunk = this.player.generate(CHUNK); // interleaved i16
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
        if (this.player && this.player.done() && !this.ended) {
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

  // Declared track length at the recording's rate, in seconds.
  duration() {
    return this.player ? this.player.total_samples() / this.player.rate() : 0;
  }
}

// Wire the "VGM player (OPNA test)" dev panel: track dropdown (dev server
// /api/vgm-list), local file picker, Play/Stop buttons, status line.
export function initVgmPlayer() {
  const trackSel = document.getElementById('vgm-track');
  const fileInp = document.getElementById('vgm-file');
  const playBtn = document.getElementById('vgm-play-btn');
  const stopBtn = document.getElementById('vgm-stop-btn');
  const status = document.getElementById('vgm-status');
  if (!trackSel || !playBtn || !status) return; // panel not in this page

  const tool = new VgmPlayerTool();
  tool.onEnded = () => {
    status.textContent = `${tool.name}: ended (${fmtTime(tool.elapsed())})`;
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

  // Track list from the dev server; the file picker covers other setups.
  fetch('/api/vgm-list')
    .then((r) => r.json())
    .then(({ files }) => {
      if (!files.length) {
        trackSel.disabled = true;
        status.textContent = 'no tracks on the dev server — use the file picker';
        return;
      }
      for (const f of files) trackSel.append(new Option(f, f));
      status.textContent = `${files.length} tracks available`;
    })
    .catch(() => {
      trackSel.disabled = true;
      status.textContent = 'track list unavailable — use the file picker';
    });

  async function loadFromServer(name) {
    const res = await fetch(`/vgm/${encodeURIComponent(name)}`);
    if (!res.ok) throw new Error(`/vgm/${name}: HTTP ${res.status}`);
    await tool.load(new Uint8Array(await res.arrayBuffer()), name);
  }

  playBtn.addEventListener('click', () => {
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
        status.textContent = `playing ${tool.name} (${fmtTime(tool.duration())})`;
      } catch (err) {
        status.textContent = `error: ${err}`;
        console.warn(`[vgm] ${err}`);
      }
    })();
  });

  stopBtn.addEventListener('click', () => {
    tool.stop();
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