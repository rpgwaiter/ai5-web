// YU-NO Web Engine frontend entry point.
// Loads the wasm-bindgen glue for the Rust engine, draws its framebuffer to
// the canvas, feeds cached game files into the engine, and renders the syscall
// trace debug window.

import { GameFileDownloader } from './downloader.js';

const canvas = document.getElementById('game-canvas');
const gameStatus = document.getElementById('game-status');
const downloadAllBtn = document.getElementById('download-all');
const debugModeBtn = document.getElementById('debug-mode');
const runTitleBtn = document.getElementById('run-title-btn');
const clearTraceBtn = document.getElementById('clear-trace-btn');
const traceEl = document.getElementById('syscall-trace');
const traceCountEl = document.getElementById('syscall-count');
const downloader = new GameFileDownloader();

// Engine exports, filled in by loadEngine().
let engine = null;

// Draw the engine framebuffer to the canvas. `pixels` is a byte array of
// little-endian BGRA u32 values (as returned by run_script), 4 bytes per pixel.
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

function updatePlayStatus() {
  if (!engine) return;
  const status = engine.last_run_status();
  if (status === 'parked') {
    gameStatus.textContent =
      `Waiting for input (${engine.park_reason() || 'parked'}) — Enter/click=confirm, arrows=move, Esc/right-click=cancel`;
  } else if (status === 'finished') {
    gameStatus.textContent = 'Script finished — see the syscall trace below.';
  } else if (status === 'not started') {
    gameStatus.textContent = status;
  } else {
    gameStatus.textContent = `Stopped: ${status}`;
  }
}

// Feed one press to the parked VM, resume it, and redraw.
function handleInput(code) {
  if (!engine || !engine.is_parked()) return;
  engine.push_input(code);
  try {
    const fb = engine.tick();
    if (fb && fb.length) drawFramebuffer(fb);
    updatePlayStatus();
  } catch (err) {
    gameStatus.textContent = `tick failed: ${err}`;
    try { renderTrace(engine.take_syscall_trace()); } catch { /* engine absent */ }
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

// Pull a cached file from IndexedDB into the wasm file registry.
async function registerCachedFile(name) {
  const buffer = await downloader.getFile(name);
  if (!buffer) {
    throw new Error(`${name} is not cached yet — download files first`);
  }
  engine.register_file(name, new Uint8Array(buffer));
  downloader.log(`Registered ${name} (${buffer.byteLength} bytes) with the engine`);
}

// Load a font face (OFL-licensed, served from /fonts/) into the engine.
async function registerFont(path, register) {
  const resp = await fetch(path);
  if (!resp.ok) {
    throw new Error(`${path}: HTTP ${resp.status}`);
  }
  register(new Uint8Array(await resp.arrayBuffer()));
  downloader.log(`Registered font ${path}`);
}

async function runTitleScript() {
  if (!engine) {
    gameStatus.textContent = 'Engine not loaded yet';
    return;
  }
  runTitleBtn.disabled = true;
  try {
    await registerCachedFile('MES.ARC');
    await registerCachedFile('DATA.ARC');
    await registerCachedFile('BG.ARC');
    await registerFont('/fonts/DotGothic16-Regular.ttf', engine.register_font_small);
    await registerFont('/fonts/Kosugi-Regular.ttf', engine.register_font_large);
    const pixels = engine.run_script('MES.ARC', 'START.MES');
    if (pixels && pixels.length) {
      drawFramebuffer(pixels);
    }
    updatePlayStatus();
    renderTrace(engine.take_syscall_trace());
  } catch (err) {
    gameStatus.textContent = `run_script failed: ${err}`;
    downloader.log(`run_script error: ${err}`);
    // Still show whatever trace the VM produced before failing.
    try { renderTrace(engine.take_syscall_trace()); } catch { /* engine absent */ }
  } finally {
    runTitleBtn.disabled = false;
  }
}

// ------------------------------------------------------------- engine loading

async function loadEngine() {
  const mod = await import('/wasm/yuno_web.js');
  await mod.default('/wasm/yuno_web_bg.wasm');
  engine = {
    register_file: mod.register_file,
    unregister_file: mod.unregister_file,
    registered_files: mod.registered_files,
    register_font_small: mod.register_font_small,
    register_font_large: mod.register_font_large,
    run_script: mod.run_script,
    take_syscall_trace: mod.take_syscall_trace,
    // Play loop: the parked VM consumes these to accept input and resume.
    push_input: mod.push_input,
    is_parked: mod.is_parked,
    park_reason: mod.park_reason,
    tick: mod.tick,
    last_run_status: mod.last_run_status,
  };
  downloader.log(`WASM engine loaded (framebuffer: ${mod.get_framebuffer_size()} bytes)`);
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
    if (engine && engine.is_parked()) ev.preventDefault();
    handleInput(code);
  });
  // C's mouse_event (input.c): left button -> ACTIVATE, right button -> CANCEL.
  canvas.addEventListener('click', (ev) => handleInput(ev.button === 2 ? 1 : 0));
  canvas.addEventListener('contextmenu', (ev) => ev.preventDefault());

  try {
    await downloader.init();
  } catch (err) {
    gameStatus.textContent = `IndexedDB unavailable: ${err}`;
  }

  try {
    await loadEngine();
    gameStatus.textContent = 'Engine loaded. Cache files, then press "Run title script".';
  } catch (err) {
    gameStatus.textContent = `WASM load failed: ${err}`;
    downloader.log(`WASM load error: ${err}`);
  }
}

main();