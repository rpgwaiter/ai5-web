// Chunked streaming loop for long script runs (the title intro).
//
// The intro animates inside the engine over a few seconds. `run_script`
// returns only the final framebuffer, so the page used to show the menu pop
// in after the intro had already played offscreen. Instead the VM runs in
// real-time-bounded chunks (`run_script_bounded` / `run_chunk`): each chunk
// renders one frame, and the loop repeats until the VM truly parks (menu
// input) or the run finishes/errors (`stream_done`).
//
// Split out of main.js so the loop is unit-testable without a browser (see
// streaming.test.mjs): main.js supplies `callEngine` (the worker RPC) and
// `drawFrame`.

// Engine real-time budget per chunk, in ms. The animation engine advances in
// 16 ms frames, so a ~33 ms chunk lands every animation frame in some
// rendered chunk (~30 fps presentation).
export const CHUNK_MS = 33;

// Safety net for the RPC loop. Every chunk advances the VM by at least one
// statement unless it parks, so the engine's own step cap (500M statements,
// `DEFAULT_STEP_LIMIT`) fires first in practice and surfaces as an error;
// this bounds a pathological "parks but never advances" script.
export const MAX_CHUNKS = 20_000;

// Run `archive`/`entry` in the worker in streaming mode.
//
// `callEngine(fn, args)` is the promise-based worker RPC; `drawFrame(pixels)`
// renders one BGRA framebuffer (byte array). Resolves with the number of
// frames rendered; throws if the engine errors.
export async function streamScript(callEngine, drawFrame, archive, entry) {
  let frames = 0;
  let pixels = await callEngine('run_script_bounded', [archive, entry, CHUNK_MS]);
  if (pixels && pixels.length) {
    drawFrame(pixels);
    frames++;
  }
  // Keep pulling chunks while the VM is parked mid-stream on its budget.
  // A real input park or a finished/errored run stops the loop.
  let done = await callEngine('stream_done', []);
  for (let i = 0; !done && i < MAX_CHUNKS; i++) {
    pixels = await callEngine('run_chunk', [CHUNK_MS]);
    if (pixels && pixels.length) {
      drawFrame(pixels);
      frames++;
    }
    done = await callEngine('stream_done', []);
  }
  if (!done) {
    throw new Error(`streaming hit the chunk cap (${MAX_CHUNKS}) without the VM parking`);
  }
  return frames;
}