// YU-NO Web Engine frontend entry point.
// Loads the wasm-bindgen glue for the Rust engine, draws its framebuffer to
// the canvas, and starts the game-file downloader (WebSocket -> IndexedDB).

import { GameFileDownloader } from './downloader.js';

const canvas = document.getElementById('game-canvas');
const gameStatus = document.getElementById('game-status');
const downloadAllBtn = document.getElementById('download-all');
const debugModeBtn = document.getElementById('debug-mode');
const downloader = new GameFileDownloader();

// Draw a BGRA u32 pixel buffer (as returned by the Rust engine) to the canvas.
function drawFramebuffer(pixels) {
  const ctx = canvas.getContext('2d');
  const image = ctx.createImageData(canvas.width, canvas.height);
  const data = image.data;
  const count = Math.min(pixels.length, canvas.width * canvas.height);

  for (let i = 0; i < count; i++) {
    const bgra = pixels[i] >>> 0;
    data[i * 4 + 0] = (bgra >> 16) & 0xff; // R <- low byte of engine pixel
    data[i * 4 + 1] = (bgra >> 8) & 0xff; // G
    data[i * 4 + 2] = bgra & 0xff;         // B
    data[i * 4 + 3] = 0xff;                 // A (always opaque)
  }
  ctx.putImageData(image, 0, 0);
}

async function loadEngine() {
  // wasm-bindgen emits an ES-module wrapper; importing it handles instantiation
  // and imports correctly (direct WebAssembly.instantiate does not).
  const { default: init, run_script, get_framebuffer_size } =
    await import('/wasm/yuno_web.js');
  await init('/wasm/yuno_web_bg.wasm');
  downloader.log(`WASM engine loaded (framebuffer: ${get_framebuffer_size()} bytes)`);

  // The title script needs game files inside the engine's virtual FS; that
  // bridge (IndexedDB -> engine reads) is not wired up yet, so this is
  // expected to fail until then. Keep it non-fatal.
  try {
    const pixels = run_script('mes://MES.ARC');
    if (pixels && pixels.length) {
      drawFramebuffer(pixels);
      gameStatus.textContent = 'Script executed — framebuffer drawn.';
      downloader.log('run_script returned a framebuffer');
    }
  } catch (err) {
    gameStatus.textContent = `Engine loaded; script failed (no virtual FS yet): ${err}`;
    downloader.log(`run_script error: ${err}`);
  }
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

  try {
    await downloader.init();
  } catch (err) {
    gameStatus.textContent = `IndexedDB unavailable: ${err}`;
  }

  try {
    await loadEngine();
  } catch (err) {
    gameStatus.textContent = `WASM load failed: ${err}`;
    downloader.log(`WASM load error: ${err}`);
  }
}

main();