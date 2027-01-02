// YU-NO Web Engine frontend entry point.
//
// The wasm engine runs in a Web Worker (engine_worker.js), not on the main
// thread. Long runs — the title intro in particular — execute there, so the
// page never freezes (no "unresponsive page" dialogs) and key presses are
// relayed to the engine immediately instead of being lost while the intro hoged
// the thread. This file draws the engine's framebuffer to the canvas, feeds
// cached game files into the engine, and renders the syscall trace debug
// window; all engine calls go through `callEngine` (a promise-based RPC to the
// worker).

import { GameFileDownloader } from './downloader.js';
import { AudioPlayer } from './audio.js';
import { OpnaEngine } from './opna.js';
import { hwLink } from './hw-link.js';
import { SaveStore, base64ToBytes } from './saves.js';
import { StateStore } from './states.js';
import { streamScript, streamParkedChunks, CHUNK_MS } from './streaming.js';
import { initVgmPlayer } from './vgm-player.js';

const canvas = document.getElementById('game-canvas');
const gameStatus = document.getElementById('game-status');
const downloadAllBtn = document.getElementById('download-all');
const voiceDlBtn = document.getElementById('voice-dl-btn');
const debugModeBtn = document.getElementById('debug-mode');
const runTitleBtn = document.getElementById('run-title-btn');
const clearTraceBtn = document.getElementById('clear-trace-btn');
const traceEl = document.getElementById('syscall-trace');
const traceCountEl = document.getElementById('syscall-count');
const engineBusyEl = document.getElementById('engine-busy');
const gameHudEl = document.getElementById('game-hud');
const variantSelect = document.getElementById('variant-select');
const fxInvertBox = document.getElementById('fx-invert');
const fxShotBtn = document.getElementById('fx-shot-btn');
const debugDumpBtn = document.getElementById('debug-dump-btn');
const zoomOutBtn = document.getElementById('zoom-out-btn');
const zoomInBtn = document.getElementById('zoom-in-btn');
const zoomLabel = document.getElementById('zoom-label');
const fullscreenBtn = document.getElementById('fullscreen-btn');
const gameFrameEl = document.getElementById('game-frame');
const voiceToggle = document.getElementById('voice-toggle');
const downloader = new GameFileDownloader();
// BGM/SE playback lives on the main thread (Web Audio); the worker drains
// the engine's audio events and pushes them here.
const audioPlayer = new AudioPlayer(callEngine);
// Voice clips cached from the game zip answer through the provider; null
// falls back to the dev server's /voice route (see audio.js / downloader.js).
audioPlayer.voiceProvider = (url) => downloader.voiceClipForUrl(url);
// Single audio engine: the worker's mixer (YM2608 music, in-engine SE,
// pushed voice PCM) with the main-thread pump playing the mixed stream.
// Web Audio needs a user gesture, so the pump starts on the first input.
// MegaGRRL passthrough: with hardware mode on, the engine mutes local music
// and captures the OPNA writes instead; every rendered block also carries the
// encoded bytecode, fed to the shared serial link (which streams it stop-and-
// wait off the pump's path, so SE/voice never stall behind serial). The link
// is shared with the M86 player's toggle (hw-link.js): whoever was enabled
// last owns the device; the other stands down.
let hwOn = false;
let hwErr = '';
const mixPump = new OpnaEngine(async (frames) => {
  const data = await callEngine('mixer_generate', [frames]);
  if (hwOn) {
    // Poll after generate so this block's writes are already encoded; a
    // failed poll must not drop the audio block.
    try {
      const bc = await callEngine('mixer_hw_poll', []);
      if (bc && bc.length) hwLink.feed('engine', bc);
    } catch { /* keep the audio stream alive */ }
  }
  return data;
});
// Hardware status/errors get their own line: the audio diag line below is
// rewritten every second, which collapses a text selection mid-copy.
const hwStatusEl = document.getElementById('hw-status');
function renderHwStatus() {
  if (hwStatusEl) hwStatusEl.textContent = hwErr;
}
// Hardware output toggle. Device selection is separate (the "Select device…"
// button below runs the WebSerial picker); this checkbox only routes an
// already-selected link. Enabling captures the current track's chip state
// (the engine re-applies the driver's init writes mid-song); disabling stops
// capture and resets the device's chips.
const hwToggle = document.getElementById('hw-output');
hwLink.register('engine', {
  onStatus: (state, detail) => {
    if (state === 'up') hwErr = '';
    else if (detail) hwErr = detail;
    renderHwStatus();
  },
  onStandDown: (by) => {
    // The M86 player took the link: stop capture before its START resets
    // the chips, so no stale game writes leak into the new source's music.
    // Local music resumes here (capture off) — say so, it reads as "the
    // music came back on the speakers" otherwise.
    hwOn = false;
    if (hwToggle) hwToggle.checked = false;
    hwErr = `stood down — ${hwLink.label(by)} has the device; game music back on local speakers`;
    renderHwStatus();
    callEngine('mixer_set_hw_capture', [false]).catch(() => {});
  },
});
if (hwToggle) {
  hwToggle.addEventListener('change', async () => {
    if (hwToggle.checked) {
      if (!hwLink.connected) {
        // No device picked yet: fail loudly instead of leaving the box
        // checked while game music keeps playing on the speakers.
        hwToggle.checked = false;
        hwErr = 'no MegaGRRL device selected — click "Select device…" first ' +
          '(game music stays on the speakers until a device is selected)';
        renderHwStatus();
        return;
      }
      try {
        hwErr = '';
        await hwLink.acquire('engine');
        await callEngine('mixer_set_hw_capture', [true]);
        hwOn = true;
      } catch (e) {
        console.error('[hw] engine: connect failed', e);
        hwToggle.checked = false;
        hwOn = false;
        hwErr = String(e.message || e);
        renderHwStatus();
      }
    } else {
      hwOn = false;
      hwErr = '';
      renderHwStatus();
      callEngine('mixer_set_hw_capture', [false]).catch(() => {});
      hwLink.release('engine');
    }
  });
}
// Dedicated device picker: opens + verifies the serial link (ECHO) without
// touching playback. The click is the user gesture WebSerial's picker needs.
const hwSelectBtn = document.getElementById('hw-select');
if (hwSelectBtn) {
  hwSelectBtn.addEventListener('click', async () => {
    hwSelectBtn.disabled = true; // ECHO verification can take up to 25 s
    try {
      const r = await hwLink.selectDevice();
      if (r === 'disconnected') {
        hwErr = 'MegaGRRL disconnected';
        renderHwStatus();
        return;
      }
      // Box already checked (intent recorded while nothing was selected)?
      // Route now — acquire() needs no picker, so no extra gesture required.
      if (hwToggle?.checked && !hwOn) {
        try {
          hwErr = '';
          await hwLink.acquire('engine');
          await callEngine('mixer_set_hw_capture', [true]);
          hwOn = true;
        } catch (e) {
          hwErr = String(e.message || e);
        }
      } else {
        hwErr = 'MegaGRRL selected — tick "music to MegaGRRL (serial)" to route game music';
      }
      renderHwStatus();
    } catch (e) {
      hwErr = String(e.message || e);
      renderHwStatus();
    } finally {
      hwSelectBtn.disabled = false;
    }
  });
}
let mixStarted = false;
function startMixPump() {
  if (mixStarted) return;
  mixStarted = true;
  // The mixer renders at MIX_RATE (44 100); run the context at the same
  // rate so blocks play at true speed/pitch and decoded voice PCM (which
  // arrives at the context rate) needs no resampling either.
  const ctx = new AudioContext({ sampleRate: 44_100 });
  if (ctx.state === 'suspended') ctx.resume();
  mixPump.start(ctx);
}
document.addEventListener('pointerdown', startMixPump, { once: true });
document.addEventListener('keydown', startMixPump, { once: true });
// Build stamp: visible in the audio diag readout and the console, so a
// stale page (cached modules or an old server build) is obvious at a glance.
const BUILD_STAMP = 'audio-diag-v1';
console.log(`[ui] build ${BUILD_STAMP}`);
// Page footer build stamp: the manual tag plus the server's auto code stamp
// (newest mtime among served frontend/wasm files) and process uptime, so a
// stale page — cached modules or an old server — is obvious at a glance.
fetch('/api/build-info')
  .then((r) => (r.ok ? r.json() : Promise.reject(new Error(`HTTP ${r.status}`))))
  .then((info) => {
    const el = document.getElementById('build-stamp');
    if (!el) return;
    const up = Math.max(0, Math.floor((info.serverUpMs ?? 0) / 1000));
    const upText = up >= 3600
      ? `${Math.floor(up / 3600)}h${Math.floor((up % 3600) / 60)}m`
      : up >= 60 ? `${Math.floor(up / 60)}m${up % 60}s` : `${up}s`;
    const code = info.code ? new Date(info.code).toLocaleString() : 'unknown';
    el.textContent = `build ${BUILD_STAMP} · code ${code} · server up ${upText}`;
    console.log(`[ui] ${el.textContent}`);
  })
  .catch((err) => {
    const el = document.getElementById('build-stamp');
    if (el) el.textContent = `build ${BUILD_STAMP} · build-info unavailable (${err.message})`;
  });
const audioDiag = document.getElementById('audio-diag');
// The wasm's own capture flag, polled each tick: if the page says hw on but
// the engine's wasm says off, the worker is running a stale wasm (page loaded
// before the capture build) — the one way the toggle can connect yet never
// silence local music. null = not asked yet / engine absent.
let hwWasmOn = null;
setInterval(() => {
  if (!audioDiag || !mixPump) return;
  if (worker && hwOn) {
    callEngine('mixer_hw_capture_on', []).then((v) => { hwWasmOn = !!v; }).catch(() => {});
  } else {
    hwWasmOn = null;
  }
  const st = mixPump.stats;
  audioDiag.textContent =
    `build ${BUILD_STAMP} | music: ${audioPlayer.lastBgm ?? audioPlayer.lastBgmErr ?? 'none yet'}` +
    ` | pump: ${st.blocks} blk/s peak ${st.peak.toFixed(2)} underruns ${st.underruns} q${mixPump.queue.length}` +
    ` | hw: ${hwOn ? 'on' : 'off'}` +
    (hwOn && hwWasmOn === false ? ' (wasm says OFF — reload the page)' : '');
}, 1000);
// Mix export: record 4 s of the pump's output for offline diagnosis.
const mixExportBtn = document.getElementById('mix-export-btn');
if (mixExportBtn) {
  mixExportBtn.addEventListener('click', () => {
    if (!mixPump.running) {
      audioDiag.textContent = 'pump not running yet — click the page once first';
      return;
    }
    mixPump.startRecording(4);
    mixExportBtn.disabled = true;
    audioDiag.textContent = 'recording 4 s of mix…';
    setTimeout(() => {
      const blob = mixPump.stopRecording();
      mixExportBtn.disabled = false;
      if (!blob) {
        audioDiag.textContent = 'nothing recorded';
        return;
      }
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = 'yuno-mix.wav';
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 5000);
      audioDiag.textContent = 'exported yuno-mix.wav (4 s)';
    }, 4000);
  });
}
// Per-source gain sliders (TODO "VGM": arbitrary per-source mixing, e.g.
// voices louder than music). Groups: 0 music, 1 SE, 2 voice.
for (const [id, group] of [['gain-music', 0], ['gain-se', 1], ['gain-voice', 2]]) {
  const el = document.getElementById(id);
  if (!el) continue;
  const label = document.getElementById(`${id}-val`);
  const apply = () => {
    const v = parseFloat(el.value);
    audioPlayer.setGain(group, v);
    if (label) label.textContent = `${Math.round(v * 100)}%`;
  };
  el.addEventListener('input', apply);
  // Defer the initial sync: `apply` reaches callEngine's SLOW_FNS set,
  // which is not initialized until later in this module (TDZ).
  queueMicrotask(apply);
}
// M86 player test panel: audition m86/ modules through the game's native OPNA
// playback. Self-contained — it wires its own DOM and works without the dev
// server's /m86 routes via its local file picker. `callEngine` lets the
// channel mixer also drive the in-game music chip.
// Defer the initial wiring: seeding the channel sliders reaches callEngine's
// SLOW_FNS set, which is not initialized until later in this module (TDZ) —
// same reason as the gain sliders above.
queueMicrotask(() => initVgmPlayer(callEngine));
// Save games persist to IndexedDB (the browser's stand-in for C's on-disk
// FLAG%02u files); the worker pushes write batches here.
const saveStore = new SaveStore(callEngine);

// ------------------------------------------------------------- engine worker

let worker = null;          // the engine Worker (null until loadEngine)
let rpcId = 0;              // increments per RPC so responses can be matched
const pending = new Map();  // rpc id -> { resolve, reject }

// Long engine operations get a pulsing "engine busy" indicator on the page:
// input presses that resume the VM (which can take seconds when the menu
// action crossfades palettes or runs a scene) and the title script run. Quick
// status RPCs don't count, so the indicator doesn't flicker on every refresh.
// `run_chunk` stays out: it is bounded (~CHUNK_MS) and fires every frame
// during streaming — the rendered frames are the feedback there, and marking
// each one slow would flicker the indicator.
const SLOW_FNS = new Set(['press', 'run_script', 'run_script_bounded']);
let engineBusy = 0;         // slow operations in flight

// Engine state mirrored on the main thread, refreshed after each run/press.
// Gating input on `engineParked` synchronously avoids a worker round-trip per
// key press (and lets us log *why* a press was dropped).
let engineParked = false;
let engineStatus = 'not started';
let engineParkReason = null;
// True while the engine is streaming chunk-by-chunk (the intro cutscene or a
// menu-action scene). Presses that arrive mid-stream are queued into the
// engine (push_input) so the running script's check_input polls consume them
// — that is how a cutscene is interrupted — instead of being dropped.
let streamingActive = false;
// True until the disclaimer popup is dismissed. While it is up the overlay
// covers the page and #launcher/#app are `inert` (index.html), and the global
// key handler below bails out, so no game input reaches the engine.
let disclaimerUp = true;

// Call an engine function in the worker and await its result. `args` is an
// array; `transfer` (optional) lists ArrayBuffers to move rather than copy —
// used for the multi-megabyte game archives so the main thread doesn't stall.
function callEngine(fn, args, transfer) {
  const slow = SLOW_FNS.has(fn);
  if (slow) {
    engineBusy++;
    updateBusyIndicator();
  }
  return new Promise((resolve, reject) => {
    const id = ++rpcId;
    pending.set(id, { resolve, reject });
    worker.postMessage({ id, fn, args }, transfer || []);
  }).finally(() => {
    if (slow) {
      engineBusy--;
      updateBusyIndicator();
    }
  });
}

// Show/hide the pulsing engine-busy indicator below the canvas. While slow
// operations are in flight the presses pile up in the worker's queue with no
// visible feedback; the indicator makes that period visible and disappears
// when the worker catches up.
function updateBusyIndicator() {
  if (!engineBusyEl) return;
  if (engineBusy > 0) {
    engineBusyEl.hidden = false;
    engineBusyEl.textContent = engineBusy > 1
      ? `Engine busy — ${engineBusy} operations in flight…`
      : 'Engine busy — processing…';
  } else {
    engineBusyEl.hidden = true;
  }
}

// Pull the worker's current status/park state into the mirrored variables.
async function refreshEngineState() {
  if (!worker) return;
  engineStatus = await callEngine('last_run_status', []);
  engineParked = await callEngine('is_parked', []);
  engineParkReason = await callEngine('park_reason', []);
}

// Pull the engine's current game state (script, ip, park/menu state, cursor,
// registered files) into the HUD strip below the canvas. The HUD has a fixed
// height, so updating it never reflows the page.
async function refreshGameHud() {
  if (!gameHudEl || !worker) return;
  try {
    gameHudEl.textContent = await callEngine('get_game_state', []);
  } catch (err) {
    gameHudEl.textContent = `game state error: ${err}`;
  }
}

// ------------------------------------------------------------- game cursor
//
// The game's cursor images are pre-extracted from AI5WIN.EXE by the
// `cursor_extract` example into frontend/cursors/ (git-ignored: game assets
// never get committed). C hands these bitmaps to the OS as hardware cursors
// (`cursor.c`: cursor_load/show/hide); the browser equivalent is a CSS
// `cursor: url(...)` on the canvas, switched when the game changes the active
// image via System.Cursor.function[4] (cursor_load(param * 2, 2, NULL)).
// The PNGs are plain static files, so page elements outside the canvas can
// reuse them too.

let cursorImages = null;    // image index -> { file, hotspot_x, hotspot_y }
let cursorState = null;     // last parsed get_cursor_state
let cursorFrame = 0;        // animation frame while animating
let cursorAnimTimer = null;
let lastCursorCss = null;

async function loadCursorImages() {
  try {
    const res = await fetch('cursors/manifest.json');
    if (!res.ok) throw new Error(`HTTP ${res.status}`);
    const manifest = await res.json();
    cursorImages = {};
    for (const c of manifest.cursors) cursorImages[c.index] = c;
    downloader.log(`loaded ${manifest.cursors.length} cursor image(s) from ${manifest.source}`);
    updateCursor();
  } catch (err) {
    cursorImages = null;
    downloader.log(`cursor images unavailable (${err}); canvas keeps the system pointer`);
  }
}

// "loaded=true visible=true current=6 frames=2 animating=false" -> object
// with typed fields.
function parseCursorState(s) {
  const out = {};
  for (const part of String(s).split(' ')) {
    const eq = part.indexOf('=');
    if (eq > 0) out[part.slice(0, eq)] = part.slice(eq + 1);
  }
  out.loaded = out.loaded === 'true';
  out.visible = out.visible === 'true';
  out.animating = out.animating === 'true';
  out.current = parseInt(out.current || '0', 10);
  out.frames = parseInt(out.frames || '2', 10);
  return out;
}

function cursorCss(index) {
  const c = cursorImages && cursorImages[index];
  if (!c) return null;
  return `url("cursors/${c.file}") ${c.hotspot_x} ${c.hotspot_y}, auto`;
}

// Apply the game's cursor to the canvas. C's rules (cursor.c): hidden -> no
// cursor at all; unloaded -> the system arrow; loaded -> cursors[current +
// frame], alternating frames while animating (anim_cb fires every
// frame_time ms; YU-NO's pairs default to 500 ms).
function renderCursor() {
  if (!cursorState) return;
  let css = 'auto';
  if (!cursorState.visible) css = 'none';
  else if (cursorState.loaded && cursorImages) {
    const idx = cursorState.current +
      (cursorState.animating && cursorState.frames > 1 ? cursorFrame : 0);
    css = cursorCss(idx) || 'auto';
  }
  if (css !== lastCursorCss) {
    canvas.style.cursor = css;
    lastCursorCss = css;
  }
}

// Poll the engine's cursor state and keep the canvas CSS cursor in sync.
function updateCursor() {
  if (!worker) return;
  callEngine('get_cursor_state', []).then((s) => {
    cursorState = parseCursorState(s);
    const animatable = cursorState.loaded && cursorState.animating &&
      cursorState.frames > 1 && cursorImages && cursorImages[cursorState.current + 1];
    if (animatable && !cursorAnimTimer) {
      cursorAnimTimer = setInterval(() => {
        cursorFrame ^= 1;
        renderCursor();
      }, 500);
    } else if (!animatable && cursorAnimTimer) {
      clearInterval(cursorAnimTimer);
      cursorAnimTimer = null;
      cursorFrame = 0;
    }
    renderCursor();
  }).catch(() => {});
}

// Draw the engine framebuffer to the canvas. `pixels` is a byte array of
// little-endian BGRA u32 values (as returned by run_script/tick), 4 bytes per
// pixel. The FX toggle inverts the colors at display time — the same effect
// the engine's SYS 10 fn 6 applies to surfaces — so screenshots can capture
// either variant.
let lastFramebuffer = null;
let fxInvert = localStorage.getItem('fx-invert') === '1';

function drawFramebuffer(pixels) {
  const ctx = canvas.getContext('2d');
  const image = ctx.createImageData(canvas.width, canvas.height);
  const data = image.data;
  const count = Math.min(pixels.length / 4, canvas.width * canvas.height);

  for (let i = 0; i < count; i++) {
    const r = pixels[i * 4 + 2]; // R
    const g = pixels[i * 4 + 1]; // G
    const b = pixels[i * 4 + 0]; // B
    data[i * 4 + 0] = fxInvert ? 255 - r : r;
    data[i * 4 + 1] = fxInvert ? 255 - g : g;
    data[i * 4 + 2] = fxInvert ? 255 - b : b;
    data[i * 4 + 3] = 0xff;      // A (always opaque)
  }
  ctx.putImageData(image, 0, 0);
  lastFramebuffer = pixels;
}

// ------------------------------------------------------------- play loop

// Browser keys to engine input codes (ai5_core::input), matching
// input_event_from_keycode in external/ai5-sdl2/src/input.c.
const KEY_CODES = {
  Enter: 0, NumpadEnter: 0,   // RETURN / KP_ENTER -> ACTIVATE
  Escape: 1,                   // ESCAPE -> CANCEL
  ArrowUp: 2, ArrowDown: 3, ArrowLeft: 4, ArrowRight: 5,
  ShiftLeft: 6, ShiftRight: 6, // SHIFT
  ControlLeft: 7, ControlRight: 7, // CTRL
  Space: 9,                    // SPACE
  Backspace: 10,
  PageUp: 11, PageDown: 12,
  KeyL: 13,                    // 'l' -> L
  KeyS: 14,                    // 's' -> S
  Tab: 15,
};

// Engine input code names, for readable input logging. Index = ai5_core code.
const CODE_NAMES = [
  'ACTIVATE', 'CANCEL', 'UP', 'DOWN', 'LEFT', 'RIGHT', 'SHIFT', 'CTRL',
  null, 'SPACE', 'BACKSPACE', 'PAGE_UP', 'PAGE_DOWN', 'L', 'S', 'TAB',
];

function inputName(code) {
  return CODE_NAMES[code] || `code ${code}`;
}

// Input-relay debug logging: written to the on-screen debug log *and* the
// browser console, so the whole path (capture -> map -> gate -> relay -> tick)
// is visible whether or not devtools are open.
function logInput(message) {
  downloader.log(`[input] ${message}`);
}

function updatePlayStatus() {
  if (engineStatus === 'parked') {
    gameStatus.textContent =
      `Waiting for input (${engineParkReason || 'parked'}) — Enter/click=confirm, arrows=move, Esc/right-click=cancel`;
  } else if (engineStatus === 'finished') {
    gameStatus.textContent = 'Script finished — see the syscall trace below.';
  } else if (engineStatus === 'not started') {
    gameStatus.textContent = engineStatus;
  } else {
    gameStatus.textContent = `Stopped: ${engineStatus}`;
  }
}

// Feed one press to the parked VM (in the worker), resume it, and redraw.
// The resume is streamed chunk-by-chunk (streamParkedChunks), so a long
// resume like the title intro plays frame-by-frame instead of freezing the
// screen while one blocking tick runs millions of VM steps.
async function handleInput(code, keyName) {
  const label = keyName ? `${keyName} → ${inputName(code)} (${code})`
                        : `${inputName(code)} (${code})`;

  if (!worker) {
    logInput(`${label}: engine worker not loaded — ignored`);
    return;
  }
  // Mid-stream (a cutscene or scene is playing): queue the press into the
  // engine so the running script's check_input polls consume it. That is how
  // the cutscene is interrupted; starting a second chunk loop here would
  // interleave two run_chunk streams in the worker.
  if (streamingActive) {
    logInput(`${label}: QUEUED for interrupt (a run is streaming)`);
    callEngine('push_input', [code])
      .then(() => logInput(`${label}: queued in the engine`))
      .catch((err) => logInput(`${label}: queue failed: ${err}`));
    return;
  }
  if (!engineParked) {
    // `engineParked` only refreshes after runs, so it can lag the worker:
    // a refresh racing a run that ends parked leaves it stale-false while
    // the engine sits at a menu, and both the click relay and the idle
    // ticker close on that stale value. Re-check before dropping a press
    // so a click at a live menu is never lost.
    try {
      await refreshEngineState();
    } catch { /* fall through and drop */ }
    if (!engineParked) {
      logInput(`${label}: DROPPED — engine is not parked (last status: ${engineStatus})`);
      return;
    }
  }
  logInput(`${label}: RELAYED to engine (parked: ${engineParkReason || 'unknown'})`);

  // `press` queues the key and resumes one bounded chunk atomically in the
  // worker; `streamParkedChunks` then pulls the remaining chunks so the whole
  // resume renders. `streamingActive` makes further presses queue instead
  // (interrupts — see above) until this stream ends.
  streamingActive = true;
  callEngine('press', [code, CHUNK_MS])
    .then((fb) => {
      if (fb && fb.length) drawFramebuffer(fb);
      return streamParkedChunks(callEngine, drawFramebuffer);
    })
    .then(() => {
      streamingActive = false;
      logInput(`${label}: engine consumed it and redrew`);
      refreshEngineState().then(updatePlayStatus).catch(() => { /* status refresh is best-effort */ });
      refreshGameHud();
    })
    .catch((err) => {
      streamingActive = false;
      logInput(`${label}: tick failed: ${err}`);
      gameStatus.textContent = `tick failed: ${err}`;
      callEngine('take_syscall_trace', []).then(renderTrace).catch(() => { /* engine absent */ });
    });
}

// Idle menu ticker: while the engine sits parked at a menu, C's menu_exec
// keeps calling the menu-update procedure (39) every frame even with no
// input (`vm_call_procedure(39)` + `vm_delay(16)`, menu.c:96/119) — that is
// what tracks mouse hover and refreshes the menu. The port parks instead of
// spinning, so this timer advances the menu loop one bounded chunk at a
// time. If a menu action kicks off real work (a cutscene), stream it to
// completion like any other resume.
const IDLE_TICK_MS = 33;
let idleTimer = null;
let idleTicking = false;

function startIdleTicking() {
  if (idleTimer === null) idleTimer = setInterval(idleTick, IDLE_TICK_MS);
}

// Heartbeat: `engineParked` gates both the click relay and the idle menu
// ticker, but it only refreshes after a run ends. A slow periodic refresh
// keeps that gate honest so a stale value can never close both paths while
// the engine sits parked at a menu.
let heartbeatBusy = false;
function startEngineHeartbeat() {
  setInterval(async () => {
    if (!worker || heartbeatBusy) return;
    heartbeatBusy = true;
    try {
      await refreshEngineState();
      updatePlayStatus();
    } catch { /* best effort: the next beat retries */ }
    heartbeatBusy = false;
  }, 500);
}

async function idleTick() {
  // Only tick while the engine sits parked at a menu and no other run is
  // streaming; `streamingActive` also makes presses queue instead of
  // interleaving a second chunk loop (see handleInput).
  if (!worker || streamingActive || idleTicking) return;
  if (!engineParked || engineParkReason !== 'Menu') return;
  idleTicking = true;
  streamingActive = true;
  try {
    const fb = await callEngine('run_chunk', [CHUNK_MS]);
    if (fb && fb.length) drawFramebuffer(fb);
    const done = await callEngine('stream_done', []);
    if (!done) await streamParkedChunks(callEngine, drawFramebuffer);
  } catch (err) {
    downloader.log(`[idle] menu tick failed: ${err}`);
  } finally {
    idleTicking = false;
    streamingActive = false;
    await refreshEngineState();
    updatePlayStatus();
  }
}

// ------------------------------------------------------------- syscall trace

let traceTotal = 0;

function renderTrace(lines) {
  for (const line of lines) {
    const div = document.createElement('div');
    div.className = 'trace-line';
    if (line.includes('-> UNIMPLEMENTED') || line.includes('-> INVALID') || line.includes('not implemented')) {
      div.classList.add('trace-err');
    } else if (line.includes('-> OK')) {
      div.classList.add('trace-ok');
    }
    div.textContent = line;
    traceEl.appendChild(div);
    traceTotal++;
  }
  // Keep the DOM bounded during long runs.
  while (traceEl.childElementCount > 2000) traceEl.removeChild(traceEl.firstChild);
  traceEl.scrollTop = traceEl.scrollHeight;
  traceCountEl.textContent = `${traceTotal} events`;
}

function clearTrace() {
  traceEl.innerHTML = '';
  traceTotal = 0;
  traceCountEl.textContent = '0 events';
}

// ------------------------------------------------------------- script running

// Pull a cached file from IndexedDB into the engine's file registry (in the
// worker). The buffer is *transferred*, not copied: BG.ARC is ~23 MB and a
// structured-clone copy on the main thread would stall the page.
// Game variants: which physical archives back the engine's fixed logical
// archive names (MES.ARC / DATA.ARC / BG.ARC). Japanese uses the original
// AI5WIN files; English is the TLWiki translation (z*-prefixed archives),
// matching AI5ENG.INI's ARCMESNAME/ARCDATANAME/ARCBGNAME.
const VARIANTS = {
  jp: { label: 'Japanese', mes: 'MES.ARC', data: 'DATA.ARC', bg: 'BG.ARC' },
  en: { label: 'English', mes: 'zMES.ARC', data: 'zDATA.ARC', bg: 'zBG.ARC' },
};

// Tombstoned (deleted) save slots, upper-case. Loaded from IndexedDB at boot
// and after every delete so the boot registration and the needed-files set can
// skip them; a deleted slot must not be resurrected from the server's copy.
let deletedSaves = new Set();
async function loadDeletedSaves() {
  deletedSaves = new Set(await saveStore.deletedNames());
  return deletedSaves;
}

// The files the page actually plans to use for the selected variant: its
// three archives plus the first save slot. The downloader's "Download all"
// fetches only this set — legacy music files are gone from the server and
// voice clips stay opt-in via their own button. Slots the player deleted are
// tombstoned (saves.js) and stay out of the set so they are not re-fetched.
function neededGameFiles() {
  const variant = VARIANTS[variantSelect ? variantSelect.value : 'jp'] || VARIANTS.jp;
  return [variant.mes, variant.data, variant.bg, 'FLAG00'].filter(
    (n) => !deletedSaves.has(n.toUpperCase()),
  );
}
downloader.setNeeded(neededGameFiles());
variantSelect?.addEventListener('change', () => downloader.setNeeded(neededGameFiles()));
// Tombstones load async; re-apply the needed set once they are known.
loadDeletedSaves().then(() => downloader.setNeeded(neededGameFiles()));

// Register a cached file with the engine. `cacheName` is the file as stored
// in IndexedDB; `engineName` is the logical name the engine reads under
// (they differ when a variant's z* files fill the engine's fixed slots).
async function registerCachedFile(cacheName, engineName = cacheName) {
  const buffer = await downloader.getFile(cacheName);
  if (!buffer) {
    throw new Error(`${cacheName} is not cached yet — download files first`);
  }
  const size = buffer.byteLength;
  await callEngine('register_file', [engineName, new Uint8Array(buffer)], [buffer]);
  downloader.log(`Registered ${engineName} from ${cacheName} (${size} bytes)`);
}

// Load a font face (OFL-licensed, served from /fonts/) into the engine.
async function registerFont(path, fn) {
  const resp = await fetch(path);
  if (!resp.ok) {
    throw new Error(`${path}: HTTP ${resp.status}`);
  }
  const bytes = new Uint8Array(await resp.arrayBuffer());
  await callEngine(fn, [bytes]);
  downloader.log(`Registered font ${path}`);
}

async function runTitleScript() {
  if (!worker) {
    gameStatus.textContent = 'Engine not loaded yet';
    return;
  }
  runTitleBtn.disabled = true;
  try {
    const variant = VARIANTS[variantSelect ? variantSelect.value : 'jp'] || VARIANTS.jp;
    gameStatus.textContent = `Registering ${variant.label} game files…`;
    // The engine reads its archives under fixed logical names, so each
    // variant's physical files are registered under those names.
    await registerCachedFile(variant.mes, 'MES.ARC');
    await registerCachedFile(variant.data, 'DATA.ARC');
    await registerCachedFile(variant.bg, 'BG.ARC');
    // FLAG00 (save data) is optional. When present, the title screen shows
    // the full menu (resume/erase/copy/rename) over the sunset backdrop;
    // without it the game boots "fresh" (reduced menu). A missing save warns.
    // A deleted (tombstoned) slot is treated as missing, not resurrected.
    await loadDeletedSaves();
    if (!deletedSaves.has('FLAG00')) {
      try {
        await registerCachedFile('FLAG00');
      } catch {
        downloader.log('FLAG00 not cached — booting without save data');
      }
    }
    // The other save slots work the same way: C opens FLAG%02u on demand
    // from the game directory, which the browser cannot, so register
    // whatever the player has cached. Slots never downloaded are skipped.
    for (let slot = 1; slot < 100; slot++) {
      const name = `FLAG${String(slot).padStart(2, '0')}`;
      if (deletedSaves.has(name)) continue;
      const buffer = await downloader.getFile(name);
      if (buffer) {
        await callEngine('register_file', [name, new Uint8Array(buffer)], [buffer]);
      }
    }
    // Save games from earlier sessions (IndexedDB) land on top of the
    // shipped files, so the player resumes where they left off (docs §7).
    await saveStore.registerAll();
    await refreshSaves();
    await registerFont('/fonts/DotGothic16-Regular.ttf', 'register_font_small');
    await registerFont('/fonts/Kosugi-Regular.ttf', 'register_font_large');
    // The English TLWiki build draws text through C's `yuno_eng` path (per-
    // glyph pixel widths, no auto-wrap). C pairs it with msgothic.ttc face
    // 1 (MS PGothic, text.c gfx_text_init); the dev server serves the
    // user's copy from Games/YUNO when present, else the OFL fallback.
    const english = variant === VARIANTS.en;
    if (english) {
      const resp = await fetch('/fonts/msgothic.ttc');
      if (resp.ok) {
        const bytes = new Uint8Array(await resp.arrayBuffer());
        await callEngine('register_font_eng', [bytes]);
        downloader.log('Registered font /fonts/msgothic.ttc (MS PGothic face)');
      } else {
        await registerFont('/fonts/Kosugi-Regular.ttf', 'register_font_eng');
      }
    }
    await callEngine('set_yuno_english', [english]);
    // Load the PC-98 OPNA SE bank before the title script runs (SE can fire
    // during the intro). Non-fatal: SE stays silent if it is absent.
    await audioPlayer.loadEffectBank();
    gameStatus.textContent = `Running ${variant.label} title script… (in the engine worker — the page stays responsive)`;
    logInput('starting title script run (START.MES) in the engine worker');
    // Stream the intro in chunked runs (streaming.js): each chunk renders one
    // frame, so the cutscene plays visibly like a video instead of appearing
    // all at once when the title menu parks. `streamingActive` lets presses
    // mid-stream queue as interrupts, so the cutscene can be skipped with a
    // key or click (as in C).
    streamingActive = true;
    await streamScript(callEngine, drawFramebuffer, 'MES.ARC', 'START.MES');
    // The VM exists now; re-apply the saved voice-overlay choice (the flag
    // is per-VM, and the toggle is a no-op before the first run).
    audioPlayer.setVoiceEnabled(voiceToggle.checked);
    logInput('title script streamed to the menu park');
    await refreshEngineState();
    updatePlayStatus();
    renderTrace(await callEngine('take_syscall_trace', []));
    await refreshGameHud();
    logInput('title script run finished; engine state refreshed');
  } catch (err) {
    gameStatus.textContent = `run_script failed: ${err}`;
    downloader.log(`run_script error: ${err}`);
    // Still show whatever trace the VM produced before failing.
    try { renderTrace(await callEngine('take_syscall_trace', [])); } catch { /* engine absent */ }
  } finally {
    runTitleBtn.disabled = false;
    streamingActive = false;
  }
}

// ------------------------------------------------------------- engine loading

// Start the engine worker and wait until it has instantiated the wasm.
async function loadEngine() {
  worker = new Worker(new URL('./engine_worker.js', import.meta.url), { type: 'module' });

  let readyResolve, errorReject;
  const ready = new Promise((resolve, reject) => {
    readyResolve = resolve;
    errorReject = reject;
  });

  worker.onmessage = (ev) => {
    const data = ev.data;
    if (data.type === 'ready') {
      readyResolve(data.framebuffer_size);
      return;
    }
    if (data.type === 'error') {
      errorReject(new Error(data.message));
      return;
    }
    if (data.type === 'audio') {
      audioPlayer.handleEvents(data.events);
      return;
    }
    if (data.type === 'save') {
      saveStore.handleWrites(data.writes).then(() => refreshSaves());
      return;
    }
    const p = pending.get(data.id);
    if (!p) return; // stale or unknown response
    pending.delete(data.id);
    if (data.error) p.reject(new Error(data.error));
    else p.resolve(data.result);
  };
  worker.onerror = (e) => errorReject(new Error(e.message || 'engine worker error'));

  // Wait for instantiation, with a timeout so a hung load surfaces instead of
  // blocking the page forever.
  const framebufferSize = await Promise.race([
    ready,
    new Promise((_, reject) =>
      setTimeout(() => reject(new Error('engine worker did not become ready (timeout)')), 20000)),
  ]);
  downloader.log(`WASM engine loaded in worker (framebuffer: ${framebufferSize} bytes)`);
}

// Keep the primary download button in sync with aggregate download state.
function updateDownloadButton() {
  const allDone = downloader.allDone();
  downloadAllBtn.disabled = allDone;
  downloadAllBtn.textContent = allDone ? 'Needed files cached' : 'Download needed files';
  // Once everything is cached again, a pending game-files fingerprint (set
  // when the server's version changed and stale entries were invalidated)
  // becomes the one the cache matches.
  if (allDone) downloader.commitVersion();
  // Voice lines are a separate, optional download: own button, own state.
  // Hidden until the server offers any clips. Clips also arrive from the
  // /voice route as they play, so this is a convenience bulk fetch, not a
  // requirement for voice playback.
  const voice = downloader.voiceStats();
  const voiceDone = voice.count > 0 && voice.done >= voice.count;
  voiceDlBtn.hidden = voice.count === 0;
  voiceDlBtn.disabled = voice.count === 0 || voiceDone;
  voiceDlBtn.textContent = voiceDone
    ? 'Voice lines cached'
    : `Download voice lines (${downloader.formatSize(voice.size)})`;
}

wireDebugToggle();
function wireDebugToggle() {
  debugModeBtn.addEventListener('change', () => {
    document.body.classList.toggle('debug-mode', debugModeBtn.checked);
  });
}

wireFxToolbar();
function wireFxToolbar() {
  fxInvertBox.checked = fxInvert;
  fxInvertBox.addEventListener('change', () => {
    fxInvert = fxInvertBox.checked;
    localStorage.setItem('fx-invert', fxInvert ? '1' : '0');
    if (lastFramebuffer) drawFramebuffer(lastFramebuffer);
  });
  fxShotBtn.addEventListener('click', () => {
    canvas.toBlob((blob) => {
      if (!blob) return;
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = `yuno-${new Date().toISOString().replace(/[:.]/g, '-')}.png`;
      a.click();
      URL.revokeObjectURL(url);
    }, 'image/png');
  });
  debugDumpBtn.addEventListener('click', () => {
    dumpDebugState().catch((err) => {
      gameStatus.textContent = `debug dump failed: ${err}`;
    });
  });
}

// Debug dump for offline analysis of rendering bugs (e.g. the menu
// corruption): captures the engine's raw framebuffer — BGRA with the FX
// inversion NOT applied, so the dump shows the engine's true output rather
// than the inverted display — as a lossless PNG, alongside the engine debug
// state, cursor state, and the syscall trace as it stands at capture time
// (`take_syscall_trace` drains the engine's trace, so this records the
// syscalls since the last render). A scaled page screenshot is not precise
// enough to diff a corrupted menu against a clean render; this is.
async function dumpDebugState() {
  let framebufferPng = null;
  if (lastFramebuffer && lastFramebuffer.length) {
    const off = document.createElement('canvas');
    off.width = canvas.width;
    off.height = canvas.height;
    const octx = off.getContext('2d');
    const image = octx.createImageData(off.width, off.height);
    const data = image.data;
    const fb = lastFramebuffer;
    const count = Math.min(fb.length / 4, off.width * off.height);
    for (let i = 0; i < count; i++) {
      data[i * 4 + 0] = fb[i * 4 + 2]; // R
      data[i * 4 + 1] = fb[i * 4 + 1]; // G
      data[i * 4 + 2] = fb[i * 4 + 0]; // B
      data[i * 4 + 3] = 0xff;          // A
    }
    octx.putImageData(image, 0, 0);
    framebufferPng = off.toDataURL('image/png');
  }

  let gameState = null;
  let cursorState = null;
  let trace = null;
  let parked = null;
  let engineError = null;
  try {
    gameState = await callEngine('get_game_state', []);
    cursorState = await callEngine('get_cursor_state', []);
    trace = await callEngine('take_syscall_trace', []);
    parked = await callEngine('is_parked', []);
  } catch (err) {
    engineError = String(err);
  }

  // The input log is DOM-only (a 200-line ring in #debug-log); without it a
  // stuck capture cannot show whether presses were relayed, queued or
  // dropped, which is exactly what an input-path investigation needs.
  const logEl = document.getElementById('debug-log');
  const inputLog = logEl
    ? Array.from(logEl.children).map((el) => el.textContent)
    : [];

  const dump = {
    timestamp: new Date().toISOString(),
    note: 'framebuffer_png is the raw engine output (FX inversion not applied); ' +
      'syscall_trace is drained at capture time; input_log is the on-page ' +
      'press log (relayed/queued/dropped) at capture time.',
    variant: variantSelect ? variantSelect.value : null,
    fxInvert,
    zoom: zoomLabel ? zoomLabel.textContent : null,
    fullscreen: document.fullscreenElement === gameFrameEl,
    engineParked: parked,
    engineParkReason,
    engineStatus,
    streamingActive,
    framebufferBytes: lastFramebuffer ? lastFramebuffer.length : 0,
    engineError,
    framebuffer_png: framebufferPng,
    game_state: gameState,
    cursor_state: cursorState,
    syscall_trace: trace,
    input_log: inputLog,
  };
  const blob = new Blob([JSON.stringify(dump, null, 2)], { type: 'application/json' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = `yuno-debug-${new Date().toISOString().replace(/[:.]/g, '-')}.json`;
  a.click();
  URL.revokeObjectURL(url);
  logInput('debug dump downloaded');
}

wireDisplayToolbar();
function wireDisplayToolbar() {
  // The buffer is 640x400; the zoom buttons rescale it at true aspect and
  // fullscreen fits it to the viewport. Mouse mapping goes through
  // getBoundingClientRect, so any scale stays correct.
  let zoomScale = 1;
  function applyCanvasSize() {
    const fullscreen = document.fullscreenElement === gameFrameEl;
    const scale = fullscreen
      ? Math.min((window.innerWidth - 24) / 640, (window.innerHeight - 24) / 400)
      : zoomScale;
    canvas.style.width = `${Math.round(640 * scale)}px`;
    canvas.style.height = `${Math.round(400 * scale)}px`;
    zoomLabel.textContent = `${Math.round(scale * 100)}%`;
  }
  zoomOutBtn.addEventListener('click', () => {
    zoomScale = Math.max(0.25, zoomScale - 0.25);
    applyCanvasSize();
  });
  zoomInBtn.addEventListener('click', () => {
    zoomScale = Math.min(2, zoomScale + 0.25);
    applyCanvasSize();
  });
  fullscreenBtn.addEventListener('click', () => {
    if (document.fullscreenElement) document.exitFullscreen();
    else gameFrameEl.requestFullscreen();
  });
  document.addEventListener('fullscreenchange', applyCanvasSize);
  applyCanvasSize();
  // Fan-pack voice overlay: playback is off until this toggle is on. The
  // flag gates both the engine's SYS-Voice path and the SE-routed
  // `VOICE_*\####.wav` clips the English build scripts ask for
  // (docs/voice-lines.md).
  voiceToggle.checked = localStorage.getItem('voice-on') === '1';
  audioPlayer.voiceEnabled = voiceToggle.checked;
  voiceToggle.addEventListener('change', () => {
    localStorage.setItem('voice-on', voiceToggle.checked ? '1' : '0');
    audioPlayer.setVoiceEnabled(voiceToggle.checked);
  });
}

// ------------------------------------------------------------- save manager

const saveListEl = document.getElementById('save-list');
const saveRefreshBtn = document.getElementById('save-refresh-btn');
const saveImportBtn = document.getElementById('save-import-btn');
const saveImportFile = document.getElementById('save-import-file');
const saveDlAllBtn = document.getElementById('save-dl-all-btn');
const saveClearBtn = document.getElementById('save-clear-btn');

// Save slots the engine can see, unioned with the browser's saved copies.
// Tombstoned (deleted) slots are excluded so a deleted save stays gone from
// the list even while the server still ships it.
async function saveSlotNames() {
  const engine = JSON.parse(await callEngine('list_saves'));
  const browser = await saveStore.list();
  const deleted = await loadDeletedSaves();
  const names = new Set();
  for (const n of engine) if (!deleted.has(n.toUpperCase())) names.add(n.toUpperCase());
  for (const e of browser) if (!deleted.has(e.name.toUpperCase())) names.add(e.name.toUpperCase());
  return [...names].sort();
}

function saveRowMeta(name, entry) {
  if (!entry) return 'game files';
  const kb = Math.max(1, Math.round(entry.bytes.length / 1024));
  const when = entry.updated ? new Date(entry.updated).toLocaleString() : '—';
  return `browser · ${kb} KB · ${when}`;
}

// List every save slot: name, where it lives, size and last write.
async function refreshSaves() {
  const browser = await saveStore.list();
  const byName = new Map();
  for (const e of browser) byName.set(e.name.toUpperCase(), e);
  const names = await saveSlotNames();
  saveListEl.textContent = '';
  if (!names.length) {
    saveListEl.textContent = 'No saves yet — save in game, or import a file.';
    return;
  }
  for (const name of names) {
    const row = document.createElement('div');
    row.className = 'save-row';
    const nm = document.createElement('span');
    nm.className = 'save-name';
    nm.textContent = name;
    const meta = document.createElement('span');
    meta.className = 'save-meta';
    meta.textContent = saveRowMeta(name, byName.get(name));
    const dl = document.createElement('button');
    dl.textContent = '⬇';
    dl.title = `Download ${name}`;
    dl.dataset.name = name;
    dl.dataset.act = 'dl';
    const del = document.createElement('button');
    del.textContent = '🗑';
    del.title = `Delete ${name} from the browser`;
    del.dataset.name = name;
    del.dataset.act = 'del';
    row.append(nm, meta, dl, del);
    saveListEl.append(row);
  }
}

// Download one slot through the engine's own view (this run's overlay wins
// over the shipped file), so what lands on disk is exactly what the game
// reads. Save files carry no extension in C; keep the slot name as-is.
async function downloadSave(name) {
  const b64 = await callEngine('read_save', [name]);
  if (!b64) {
    downloader.log(`save ${name} missing — nothing to download`);
    return;
  }
  const bytes = base64ToBytes(b64);
  const url = URL.createObjectURL(new Blob([bytes]));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  URL.revokeObjectURL(url);
}

async function downloadAllSaves() {
  for (const name of await saveSlotNames()) {
    await downloadSave(name);
  }
}

// Delete from every browser store: the save database, the game-file cache
// (shipped saves live there), and the engine's overlay and registry. A
// tombstone is recorded so the server-shipped copy is not re-fetched.
async function deleteSave(name) {
  await saveStore.remove(name);
  await downloader.deleteFile(name);
  await loadDeletedSaves();
  downloader.setNeeded(neededGameFiles());
  await refreshSaves();
}

async function clearBrowserSaves() {
  if (!confirm('Delete every browser-side save?')) return;
  await saveStore.clearAll();
  await refreshSaves();
}

wireSavePanel();
function wireSavePanel() {
  saveRefreshBtn.addEventListener('click', refreshSaves);
  saveDlAllBtn.addEventListener('click', downloadAllSaves);
  saveClearBtn.addEventListener('click', clearBrowserSaves);
  saveImportBtn.addEventListener('click', () => saveImportFile.click());
  saveImportFile.addEventListener('change', async () => {
    const file = saveImportFile.files[0];
    if (!file) return;
    const name = file.name.replace(/\.[^.]+$/, '').toUpperCase();
    await saveStore.persist(name, new Uint8Array(await file.arrayBuffer()));
    saveImportFile.value = '';
    await refreshSaves();
  });
  saveListEl.addEventListener('click', async (ev) => {
    const btn = ev.target.closest('button');
    if (!btn) return;
    if (btn.dataset.act === 'dl') await downloadSave(btn.dataset.name);
    else if (btn.dataset.act === 'del') await deleteSave(btn.dataset.name);
  });
  refreshSaves();
}

// ------------------------------------------------------------- save states

const stateListEl = document.getElementById('state-list');
const stateCaptureBtn = document.getElementById('state-capture-btn');
const stateLoadBtn = document.getElementById('state-load-btn');
const stateLoadFile = document.getElementById('state-load-file');
const stateClearBtn = document.getElementById('state-clear-btn');
const stateStore = new StateStore(callEngine);

// Emulator-style whole-VM snapshots (docs §7; port-only debug feature).
// Capture keeps the snapshot in IndexedDB; Load restores it into the
// running engine; the buttons export snapshots as plain files.

async function refreshStates() {
  const recs = await stateStore.list();
  stateListEl.textContent = '';
  if (!recs.length) {
    stateListEl.textContent = 'No snapshots yet — capture one while the game runs.';
    return;
  }
  for (const rec of recs) {
    const row = document.createElement('div');
    row.className = 'save-row';
    const nm = document.createElement('span');
    nm.className = 'save-name';
    nm.textContent = rec.name;
    const meta = document.createElement('span');
    meta.className = 'save-meta';
    const kb = Math.max(1, Math.round(rec.bytes.length / 1024));
    meta.textContent = `${kb} KB · ${new Date(rec.updated).toLocaleString()}`;
    const load = document.createElement('button');
    load.textContent = 'Load';
    load.title = `Restore ${rec.name} into the running engine`;
    load.dataset.name = rec.name;
    load.dataset.act = 'load';
    const dl = document.createElement('button');
    dl.textContent = '⬇';
    dl.title = `Download ${rec.name}`;
    dl.dataset.name = rec.name;
    dl.dataset.act = 'dl';
    const del = document.createElement('button');
    del.textContent = '🗑';
    del.title = `Delete ${rec.name}`;
    del.dataset.name = rec.name;
    del.dataset.act = 'del';
    row.append(nm, meta, load, dl, del);
    stateListEl.append(row);
  }
}

async function downloadState(rec) {
  const url = URL.createObjectURL(new Blob([rec.bytes]));
  const a = document.createElement('a');
  a.href = url;
  a.download = `${rec.name}.state`;
  a.click();
  URL.revokeObjectURL(url);
}

wireStatePanel();
function wireStatePanel() {
  stateCaptureBtn.addEventListener('click', async () => {
    const rec = await stateStore.capture();
    if (rec) await refreshStates();
  });
  stateLoadBtn.addEventListener('click', () => stateLoadFile.click());
  stateLoadFile.addEventListener('change', async () => {
    const file = stateLoadFile.files[0];
    if (!file) return;
    const status = await stateStore.load(new Uint8Array(await file.arrayBuffer()));
    downloader.log(`state file load: ${status}`);
    stateLoadFile.value = '';
    await refreshStates();
  });
  stateClearBtn.addEventListener('click', async () => {
    if (!confirm('Delete every stored save state?')) return;
    await stateStore.clearAll();
    await refreshStates();
  });
  stateListEl.addEventListener('click', async (ev) => {
    const btn = ev.target.closest('button');
    if (!btn) return;
    const rec = (await stateStore.list()).find((r) => r.name === btn.dataset.name);
    if (!rec) return;
    if (btn.dataset.act === 'load') {
      const status = await stateStore.load(rec.bytes);
      downloader.log(`state load: ${status}`);
      await refreshStates();
    } else if (btn.dataset.act === 'dl') {
      await downloadState(rec);
    } else if (btn.dataset.act === 'del') {
      await stateStore.remove(rec.name);
      await refreshStates();
    }
  });
  refreshStates();
}

// Disclaimer gate: hide the overlay and lift `inert` from #launcher/#app so
// the rest of the page becomes interactive, and flip `disclaimerUp` so the
// global key handler stops bailing out. The overlay shows by default (index
// .html) once per page load; dismissing is the only way through.
function wireDisclaimer() {
  const overlay = document.getElementById('disclaimer-overlay');
  const dismissBtn = document.getElementById('disclaimer-dismiss-btn');
  if (!overlay || !dismissBtn) return;
  dismissBtn.addEventListener('click', () => {
    overlay.style.display = 'none';
    document.getElementById('launcher').removeAttribute('inert');
    document.getElementById('app').removeAttribute('inert');
    disclaimerUp = false;
  });
}

async function main() {
  wireDisclaimer();
  downloadAllBtn.addEventListener('click', () => {
    downloader.downloadAll().catch((e) => downloader.log(`download failed: ${e}`));
  });
  voiceDlBtn.addEventListener('click', () => {
    downloader.downloadVoice().catch((e) => downloader.log(`voice download failed: ${e}`));
  });
  downloader.onUpdate = updateDownloadButton;
  runTitleBtn.addEventListener('click', runTitleScript);
  clearTraceBtn.addEventListener('click', clearTrace);
  // Ctrl is level-triggered in C: `sys_wait` (src/sys.c:387) returns while
  // CTRL is held, so holding Ctrl fast-skips dialogue. The port's input queue
  // is edge-triggered (one press is consumed by one skip), so while Ctrl is
  // held we re-feed CTRL to emulate the continuous skip.
  const CTRL_HOLD_INTERVAL_MS = 40;
  let ctrlHoldTimer = null;
  window.addEventListener('keydown', (ev) => {
    // The disclaimer gate is up: no game input until it is dismissed.
    if (disclaimerUp) return;
    const code = KEY_CODES[ev.code];
    if (code === undefined) return;
    if (code === 7) { // CTRL — hold to fast-skip
      if (!ev.repeat) {
        handleInput(7, ev.code); // the press itself skips one step
        if (ctrlHoldTimer === null) {
          ctrlHoldTimer = setInterval(() => handleInput(7, 'ctrl-hold'), CTRL_HOLD_INTERVAL_MS);
        }
      }
      // Only swallow the key when the engine can actually act on it.
      if (engineParked) ev.preventDefault();
      return;
    }
    // C gates each action with input_wait_until_up (input.c): one physical
    // press is one action. Browser auto-repeat would queue extra presses,
    // so only the first keydown counts.
    if (ev.repeat) return;
    // Only swallow the key when the engine can actually act on it.
    if (engineParked) ev.preventDefault();
    handleInput(code, ev.code);
  });
  window.addEventListener('keyup', (ev) => {
    if (KEY_CODES[ev.code] === 7 && ctrlHoldTimer !== null) {
      clearInterval(ctrlHoldTimer);
      ctrlHoldTimer = null;
    }
  });
  // Focus loss can swallow the keyup; stop the hold-feed so a stuck Ctrl
  // doesn't keep skipping dialogue in the background.
  window.addEventListener('blur', () => {
    if (ctrlHoldTimer !== null) {
      clearInterval(ctrlHoldTimer);
      ctrlHoldTimer = null;
    }
  });
  // C's mouse_event (input.c): left button DOWN -> ACTIVATE, right button
  // DOWN -> CANCEL; other buttons are ignored. mousedown (not click) fires
  // for the right button in every browser and matches C's MOUSEBUTTONDOWN.
  canvas.addEventListener('mousedown', (ev) => {
    // Include the game-space position in the press log: a stuck menu is
    // otherwise ambiguous between "clicked the wrong row" and "the click
    // never reached the engine's hit-test".
    const rect = canvas.getBoundingClientRect();
    const gx = Math.floor((ev.clientX - rect.left) * canvas.width / rect.width);
    const gy = Math.floor((ev.clientY - rect.top) * canvas.height / rect.height);
    const where = `@${gx},${gy}`;
    if (ev.button === 0) handleInput(0, `left-click ${where}`);
    else if (ev.button === 2) handleInput(1, `right-click ${where}`);
  });
  canvas.addEventListener('contextmenu', (ev) => ev.preventDefault());
  // Feed the mouse position to the engine so mouse-driven menu logic
  // (Util.check_cursor waits for the cursor to come to rest) sees real
  // movement. C reads the hardware cursor; the port has none, so the browser's
  // pointer position is relayed instead. The canvas is CSS-scaled (the zoom
  // controls set its size), so map through getBoundingClientRect. Only send
  // when the game-space position actually changes.
  let lastCursorX = -1;
  let lastCursorY = -1;
  canvas.addEventListener('mousemove', (ev) => {
    if (!worker) return;
    const rect = canvas.getBoundingClientRect();
    const gx = Math.floor((ev.clientX - rect.left) * canvas.width / rect.width);
    const gy = Math.floor((ev.clientY - rect.top) * canvas.height / rect.height);
    if (gx === lastCursorX && gy === lastCursorY) return;
    lastCursorX = gx;
    lastCursorY = gy;
    callEngine('set_cursor_pos', [gx, gy]);
  });

  try {
    await downloader.init();
  } catch (err) {
    gameStatus.textContent = `game files unavailable: ${err}`;
    downloader.log(`downloader init failed: ${err}`);
  }

  try {
    await loadEngine();
    gameStatus.textContent = 'Engine loaded. Cache files, then press "Run title script".';
    // Game cursor: pre-extracted PNGs (cursor_extract example); the canvas
    // CSS cursor follows the engine's active image (get_cursor_state).
    loadCursorImages();
    // The menu loop needs idle frames to track the mouse (C runs the menu
    // update proc every frame); the ticker only acts while parked at a menu.
    startIdleTicking();
    startEngineHeartbeat();
    // Keep the HUD (mouse-cursor position, animation frame counts, menu state)
    // live: the engine state changes between key presses (idle menu updates,
    // cutscene frames), so refresh it periodically instead of only after runs.
    setInterval(() => { refreshGameHud().catch(() => {}); updateCursor(); }, 250);
  } catch (err) {
    gameStatus.textContent = `WASM load failed: ${err}`;
    downloader.log(`WASM load error: ${err}`);
  }
}

main();