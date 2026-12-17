// Node-level test of the streaming loop — no browser needed. Mocks the
// worker RPC (`callEngine`) and drives `streamScript` through the scenarios
// that matter:
//
//   1. a budget-parking intro that ends on a menu park: frames render in
//      order, the chunk budget is passed through, and the loop stops on
//      `stream_done`;
//   2. a run that finishes on the first chunk: no extra RPCs;
//   3. an engine error mid-stream: it propagates after the frames already
//      rendered;
//   4. a VM that never parks: the chunk cap stops the loop with an error.
//
// Run: node frontend/streaming.test.mjs

import { streamScript, CHUNK_MS, MAX_CHUNKS } from './streaming.js';

let failures = 0;

function check(cond, msg) {
  if (cond) {
    console.log(`ok  - ${msg}`);
  } else {
    failures++;
    console.error(`FAIL- ${msg}`);
  }
}

// Mock engine worker. `script` maps method name -> scripted sequence; each
// call shifts the next entry. Entries that are functions are invoked as
// `fn(args)`; `Error` entries are thrown. Records every call.
function mockEngine(script) {
  const calls = [];
  const callEngine = async (fn, args) => {
    calls.push({ fn, args });
    const queue = script[fn];
    if (!queue || queue.length === 0) throw new Error(`unexpected engine call: ${fn}`);
    const next = queue.shift();
    if (next instanceof Error) throw next;
    return typeof next === 'function' ? next(args) : next;
  };
  return { callEngine, calls };
}

const FRAME = new Uint8Array([1, 2, 3, 4]);

// Scenario 1: budget-parking intro, then a menu park.
{
  const { callEngine, calls } = mockEngine({
    run_script_bounded: [FRAME],
    stream_done: [false, false, true],
    run_chunk: [FRAME, FRAME],
  });
  const drawn = [];
  const frames = await streamScript(callEngine, (p) => drawn.push(p), 'MES.ARC', 'START.MES');
  check(frames === 3, 'all three frames counted');
  check(drawn.length === 3, 'drawFrame called once per rendered chunk');
  check(calls[0].fn === 'run_script_bounded', 'first call is run_script_bounded');
  check(calls[0].args[0] === 'MES.ARC' && calls[0].args[1] === 'START.MES', 'archive/entry passed through');
  check(calls[0].args[2] === CHUNK_MS, 'first chunk budget is CHUNK_MS');
  const chunkCalls = calls.filter((c) => c.fn === 'run_chunk');
  check(chunkCalls.length === 2, 'one run_chunk per pending budget park');
  check(chunkCalls.every((c) => c.args[0] === CHUNK_MS), 'every chunk uses CHUNK_MS');
  const doneCalls = calls.filter((c) => c.fn === 'stream_done');
  check(doneCalls.length === 3, 'stream_done checked after the first chunk and after each chunk');
  check(
    calls.map((c) => c.fn).join(',') ===
      'run_script_bounded,stream_done,run_chunk,stream_done,run_chunk,stream_done',
    'call order: first chunk, then (chunk, done) until done'
  );
}

// Scenario 2: a short run that finishes on the first chunk.
{
  const { callEngine, calls } = mockEngine({
    run_script_bounded: [FRAME],
    stream_done: [true],
  });
  let drawn = 0;
  const frames = await streamScript(callEngine, () => drawn++, 'MES.ARC', 'START.MES');
  check(frames === 1 && drawn === 1, 'finished run: one frame, no chunks');
  check(!calls.some((c) => c.fn === 'run_chunk'), 'no run_chunk after the VM is done');
}

// Scenario 3: an engine error mid-stream propagates after the frames already
// rendered (the page shows the error and the trace).
{
  const boom = new Error('VM error mid-chunk');
  const { callEngine } = mockEngine({
    run_script_bounded: [FRAME],
    stream_done: [false],
    run_chunk: [boom],
  });
  let drawn = 0;
  let threw = null;
  try {
    await streamScript(callEngine, () => drawn++, 'MES.ARC', 'START.MES');
  } catch (e) {
    threw = e;
  }
  check(threw === boom, 'engine error propagates out of streamScript');
  check(drawn === 1, 'frames rendered before the error stay rendered');
}

// Scenario 4: a VM that never parks hits the chunk cap and errors instead of
// streaming forever.
{
  const many = MAX_CHUNKS + 5;
  const { callEngine } = mockEngine({
    run_script_bounded: [FRAME],
    stream_done: Array(many).fill(() => false),
    run_chunk: Array(many).fill(() => FRAME),
  });
  let drew = 0;
  let threw = null;
  try {
    await streamScript(callEngine, () => drew++, 'MES.ARC', 'START.MES');
  } catch (e) {
    threw = e;
  }
  check(threw !== null && /chunk cap/.test(String(threw)), 'never-parking VM stops at the chunk cap');
  check(drew === MAX_CHUNKS + 1, 'cap reached after MAX_CHUNKS chunks plus the first frame');
}

if (failures > 0) {
  console.error(`\n${failures} check(s) failed`);
  process.exit(1);
}
console.log('\nall streaming-loop checks passed');