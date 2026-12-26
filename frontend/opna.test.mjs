// Node-level test of the mixer pump (frontend/opna.js) — no browser needed.
//
// The pump consumes interleaved i16 blocks (frames * 2 samples) from the
// `pull` callback and fills AudioContext output buffers in frames. These
// checks guard the frame/sample indexing: mixing the two units used to walk
// past the end of a block, replay/skip segments and emit undefined (NaN)
// samples — the "extremely loud and distorted" static. They also guard the
// queue-saturation stop: a full queue must not keep requesting blocks.

import { OpnaEngine } from './opna.js';

let failures = 0;
function check(ok, msg) {
  if (ok) {
    console.log(`ok - ${msg}`);
  } else {
    failures++;
    console.error(`not ok - ${msg}`);
  }
}

const tick = () => new Promise((r) => setTimeout(r, 0));

// Two stereo blocks of 8 frames each: block 0 ramps 1000..1700 (L), block 1
// counts 5000..5007 (L); R is the negation in both.
function block(base) {
  const d = new Int16Array(16);
  for (let f = 0; f < 8; f++) {
    const v = base + f * (base === 1000 ? 100 : 1);
    d[f * 2] = v;
    d[f * 2 + 1] = -v;
  }
  return d;
}
const b0 = block(1000);
const b1 = block(5000);
const silence = new Int16Array(16);

// Blocks served in order; once exhausted, silence.
const supplied = [b0, b1];
let pulls = 0;
const eng = new OpnaEngine(() => {
  pulls++;
  return Promise.resolve(supplied.shift() ?? silence);
});

function fakeEvent(frames) {
  const L = new Float32Array(frames);
  const R = new Float32Array(frames);
  return {
    outputBuffer: { length: frames, getChannelData: (i) => (i === 0 ? L : R) },
    L,
    R,
  };
}

eng.running = true; // skip start(): no AudioContext/ScriptProcessor in node
eng.pump();
await tick();
await tick();
check(eng.queue.length >= 2, 'blocks queued up to the saturation cap');

// Three 4-frame callbacks: first half of block 0, second half, then block 1.
const e1 = fakeEvent(4);
eng.render(e1);
check(
  e1.L[0] === 1000 / 32768 && e1.L[3] === 1300 / 32768,
  'first callback plays block-0 frames 0..3',
);
check(e1.R[0] === -1000 / 32768, 'right channel mirrored');

const e2 = fakeEvent(4);
eng.render(e2);
check(
  e2.L[0] === 1400 / 32768 && e2.L[3] === 1700 / 32768,
  'second callback continues block 0 (no repeat/skip)',
);

const e3 = fakeEvent(4);
eng.render(e3);
check(
  e3.L[0] === 5000 / 32768 && e3.L[3] === 5003 / 32768,
  'third callback starts block 1 exactly at the boundary',
);

check(
  [e1, e2, e3].every((e) => [...e.L, ...e.R].every((v) => !Number.isNaN(v))),
  'no NaN samples anywhere',
);

// Drain the rest of block 1, then an empty queue renders silence.
const e4 = fakeEvent(4);
eng.render(e4);
check(e4.L[0] === 5004 / 32768, 'fourth callback finishes block 1');
const e5 = fakeEvent(4);
eng.render(e5);
check(
  e5.L.every((v) => v === 0) && e5.R.every((v) => v === 0),
  'underrun renders silence',
);

// Saturation: with the queue full, idle time must not request more blocks.
// (First tick lets any pull already in flight land and saturate the queue.)
await tick();
const before = pulls;
await tick();
check(pulls === before, 'saturated queue stops requesting blocks');

if (failures > 0) {
  console.error(`\n${failures} check(s) failed`);
  process.exit(1);
}
console.log('\nall pump checks passed');