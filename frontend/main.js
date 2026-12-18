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
import { streamScript, streamParkedChunks, CHUNK_MS } from './streaming.js';

const canvas = document.getElementById('game-canvas');
const gameStatus = document.getElementById('game-status');
const downloadAllBtn = document.getElementById('download-all');
const debugModeBtn = document.getElementById('debug-mode');
const runTitleBtn = document.getElementById('run-title-btn');
const clearTraceBtn = document.getElementById('clear-trace-btn');
const traceEl = document.getElementById('syscall-trace');
const traceCountEl = document.getElementById('syscall-count');
const engineBusyEl = document.getElementById('engine-busy');
const gameHudEl = document.getElementById('game-hud');
const variantSelect = document.getElementById('variant-select');
const downloader = new GameFileDownloader();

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

// Draw the engine framebuffer to the canvas. `pixels` is a byte array of
// little-endian BGRA u32 values (as returned by run_script/tick), 4 bytes per
// pixel.
function drawFramebuffer(pixels) {
  const ctx = canvas.getContext('2d');
  const image = ctx.createImageData(canvas.width, canvas.height);
  const data = image.data;
  const count = Math.min(pixels.length / 4, canvas.width * canvas.height);

  for (let i = 0; i < count; i++) {
    data[i * 4 + 0] = pixels[i * 4 + 2]; // R
    data[i * 4 + 1] = pixels[i * 4 + 1]; // G
    data[i * 4 + 2] = pixels[i * 4 + 0]; // B
    data[i * 4 + 3] = 0xff;              // A (always opaque)
  }
  ctx.putImageData(image, 0, 0);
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
function handleInput(code, keyName) {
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
    logInput(`${label}: DROPPED — engine is not parked (last status: ${engineStatus})`);
    return;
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
    try {
      await registerCachedFile('FLAG00');
    } catch {
      downloader.log('FLAG00 not cached — booting without save data');
    }
    await registerFont('/fonts/DotGothic16-Regular.ttf', 'register_font_small');
    await registerFont('/fonts/Kosugi-Regular.ttf', 'register_font_large');
    gameStatus.textContent = `Running ${variant.label} title script… (in the engine worker — the page stays responsive)`;
    logInput('starting title script run (START.MES) in the engine worker');
    // Stream the intro in chunked runs (streaming.js): each chunk renders one
    // frame, so the cutscene plays visibly like a video instead of appearing
    // all at once when the title menu parks. `streamingActive` lets presses
    // mid-stream queue as interrupts, so the cutscene can be skipped with a
    // key or click (as in C).
    streamingActive = true;
    await streamScript(callEngine, drawFramebuffer, 'MES.ARC', 'START.MES');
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

// Keep the primary "Download all" button in sync with aggregate download state.
function updateDownloadButton() {
  const allDone = downloader.allDone();
  downloadAllBtn.disabled = allDone;
  downloadAllBtn.textContent = allDone ? 'All files cached ✓' : 'Download all';
}

wireDebugToggle();
function wireDebugToggle() {
  debugModeBtn.addEventListener('change', () => {
    document.body.classList.toggle('debug-mode', debugModeBtn.checked);
  });
}

async function main() {
  downloadAllBtn.addEventListener('click', () => downloader.downloadAll());
  downloader.onUpdate = updateDownloadButton;
  runTitleBtn.addEventListener('click', runTitleScript);
  clearTraceBtn.addEventListener('click', clearTrace);
  window.addEventListener('keydown', (ev) => {
    // C gates each action with input_wait_until_up (input.c): one physical
    // press is one action. Browser auto-repeat would queue extra presses,
    // so only the first keydown counts.
    if (ev.repeat) return;
    const code = KEY_CODES[ev.code];
    if (code === undefined) return;
    // Only swallow the key when the engine can actually act on it.
    if (engineParked) ev.preventDefault();
    handleInput(code, ev.code);
  });
  // C's mouse_event (input.c): left button DOWN -> ACTIVATE, right button
  // DOWN -> CANCEL; other buttons are ignored. mousedown (not click) fires
  // for the right button in every browser and matches C's MOUSEBUTTONDOWN.
  canvas.addEventListener('mousedown', (ev) => {
    if (ev.button === 0) handleInput(0, 'left-click');
    else if (ev.button === 2) handleInput(1, 'right-click');
  });
  canvas.addEventListener('contextmenu', (ev) => ev.preventDefault());
  // Feed the mouse position to the engine so mouse-driven menu logic
  // (Util.check_cursor waits for the cursor to come to rest) sees real
  // movement. C reads the hardware cursor; the port has none, so the browser's
  // pointer position is relayed instead. The canvas is CSS-scaled (a 640x400
  // buffer shown at 640x480), so map through getBoundingClientRect. Only send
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
    gameStatus.textContent = `IndexedDB unavailable: ${err}`;
  }

  try {
    await loadEngine();
    gameStatus.textContent = 'Engine loaded. Cache files, then press "Run title script".';
    // Keep the HUD (mouse-cursor position, animation frame counts, menu state)
    // live: the engine state changes between key presses (idle menu updates,
    // cutscene frames), so refresh it periodically instead of only after runs.
    setInterval(() => { refreshGameHud().catch(() => {}); }, 250);
  } catch (err) {
    gameStatus.textContent = `WASM load failed: ${err}`;
    downloader.log(`WASM load error: ${err}`);
  }
}

main();