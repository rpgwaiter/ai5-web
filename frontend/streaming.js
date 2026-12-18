// Chunked streaming loop for long engine runs (the title intro) and for
// key-press resumes.
//
// The intro animates inside the engine over many seconds and runs tens of
// millions of VM steps. A single unbounded `tick` (or `run_script`) returns
// only the final framebuffer, so the page would either show the menu pop in
// after the intro had already played offscreen — or, worse, freeze while all
// those steps run in one blocking call. Instead the VM runs in real-time
// bounded chunks (`run_chunk`): each chunk renders one frame, and the loop
// repeats until the VM truly parks (menu input) or the run finishes/errors
// (`stream_done`).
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

// Pull bounded chunks from the parked/streaming VM until it stops, rendering
// one frame per chunk. Used to finish a script run and to stream a resume
// after a key press, so a long resume (the intro cutscene) plays visibly
// instead of freezing the screen in one blocking tick. `callEngine(fn, args)`
// is the promise-based worker RPC; `drawFrame(pixels)` renders one BGRA
// framebuffer (byte array). Resolves with the number of frames rendered;
// throws if the engine errors or the chunk cap is hit.
export async function streamParkedChunks(callEngine, drawFrame) {
  let frames = 0;
  let done = await callEngine('stream_done', []);
  for (let i = 0; !done && i < MAX_CHUNKS; i++) {
    const pixels = await callEngine('run_chunk', [CHUNK_MS]);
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

// Run `archive`/`entry` in the worker in streaming mode: the first bounded
// chunk (`run_script_bounded`) starts the script and renders a frame, then
// `streamParkedChunks` pulls the rest until the VM parks. Resolves with the
// number of frames rendered; throws if the engine errors.
export async function streamScript(callEngine, drawFrame, archive, entry) {
  const pixels = await callEngine('run_script_bounded', [archive, entry, CHUNK_MS]);
  let frames = 0;
  if (pixels && pixels.length) {
    drawFrame(pixels);
    frames++;
  }
  frames += await streamParkedChunks(callEngine, drawFrame);
  return frames;
}