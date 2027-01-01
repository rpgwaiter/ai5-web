// Node-level test of the MegaGRRL WebSerial client (frontend/megagrrl.js) —
// no browser, no hardware needed. A fake device simulator speaks the wire
// protocol from `external/MegaGRRL/poc/PROTOCOL.md` with its own independent
// CRC-8 implementation, so the client's framing, CRC, ACK handling and
// stop-and-wait chunking are cross-checked end to end:
//
//   1. select(): ECHO poll answers once the device is "up" (and survives a
//      dropped first ping, the booting-device case);
//   2. start()/stop(): lifecycle packets ACK;
//   3. feed(): bytecode streams as <=480-byte CMD packets, in order, whole;
//   4. FULL status: the client backs off ~50 ms and resends the same packet —
//      and a FULL storm (ring full, > SEND_TRIES FULLs) retries without
//      spending the error budget, while true no-ACK retries stay bounded;
//   5. feed() while disconnected is a no-op (bytecode dropped, no throw);
//   6. picker dismissed ("No port selected"): falls back to the already-
//      granted port when one exists, friendly error when none does;
//   7. device lost mid-stream ("The device has been lost."): write failures
//      tear down and auto-reconnect instead of stranding the link;
//   8. stale SerialPort handle (open() fails forever after a USB drop):
//      heal via a fresh granted handle; else forget the dead grant and say
//      "reload the page"; "already open" names the other tab instead.
//
// Run: node frontend/megagrrl.test.mjs
//
// The fake device and serial stub are exported so hw-link.test.mjs can reuse
// them; main() only runs when this file is the entry point.

import { pathToFileURL } from 'node:url';

import { MegaGRRL } from './megagrrl.js';

let failures = 0;
function check(ok, msg) {
  if (ok) {
    console.log(`ok - ${msg}`);
  } else {
    failures++;
    console.error(`not ok - ${msg}`);
  }
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function waitFor(cond, msg, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (cond()) return true;
    await sleep(10);
  }
  check(false, `${msg} (timed out)`);
  return false;
}

// ---- fake device ----------------------------------------------------------

// Independent CRC-8 (poly 0x07, init 0, no reflection/xorout — SMBUS).
function crc8(bytes) {
  let c = 0;
  for (const b of bytes) {
    c ^= b;
    for (let i = 0; i < 8; i++) c = (c & 0x80) ? (((c << 1) ^ 0x07) & 0xFF) : ((c << 1) & 0xFF);
  }
  return c;
}

// Simulates the board: parses EB 90 frames off the writable stream, answers
// with 90 EB ACKs on the readable stream. `echoDrops` ignores that many ECHO
// packets (booting device); `cmdDrops` ignores that many CMD packets (a wedged
// audio task: bytes received, no ACK ever — Infinity for "never");
// `cmdStatuses` scripts the status of successive CMD packets (default 0 = OK),
// letting the test inject FULL/CRC retries.
export function makeDevice({ echoDrops = 0, cmdDrops = 0, cmdStatuses = [], openFails = false } = {}) {
  const receivedCmds = [];
  const receivedTypes = []; // every frame's type, for packet-sequence checks
  let ackCtrl = null;
  let buf = new Uint8Array(0);
  let lostState = null; // set by lose(): simulates "The device has been lost"
  let forgetCalls = 0;

  function sendAck(type, status) {
    if (!ackCtrl) return;
    const ack = new Uint8Array([0x90, 0xEB, type, status, crc8([type, status])]);
    try { ackCtrl.enqueue(ack); } catch { /* closed */ }
  }

  function onBytes(chunk) {
    if (lostState) { // every write fails, like a vanished USB device
      const e = new Error(lostState.message ?? 'The device has been lost.');
      e.name = lostState.name ?? 'NetworkError';
      throw e;
    }
    const merged = new Uint8Array(buf.length + chunk.length);
    merged.set(buf); merged.set(chunk, buf.length);
    buf = merged;
    let i = 0;
    while (i + 6 <= buf.length) {
      if (buf[i] !== 0xEB || buf[i + 1] !== 0x90) { i++; continue; }
      const type = buf[i + 2];
      const len = buf[i + 3] | (buf[i + 4] << 8);
      if (i + 6 + len > buf.length) break; // incomplete frame
      const body = buf.subarray(i + 2, i + 5 + len); // TYPE+LEN+PAYLOAD
      const crc = buf[i + 5 + len];
      if (crc8(body) !== crc) { i++; continue; }     // corrupt: device stays silent
      const payload = buf.slice(i + 5, i + 5 + len);
      receivedTypes.push(type);
      if (type === 0x01) {                            // ECHO
        if (echoDrops > 0) echoDrops--; else sendAck(type, 0x00);
      } else if (type === 0x03 || type === 0x04) {    // START / STOP
        sendAck(type, 0x00);
      } else if (type === 0x02) {                     // CMD
        receivedCmds.push(payload);
        if (cmdDrops > 0) { cmdDrops--; }             // wedged: silent, no ACK
        else sendAck(type, cmdStatuses.length ? cmdStatuses.shift() : 0x00);
      }
      i += 6 + len;
    }
    buf = buf.slice(i);
  }

  const port = {
    readable: new ReadableStream({ start(c) { ackCtrl = c; } }),
    writable: new WritableStream({ write(chunk) { onBytes(chunk); } }),
    open: async () => {
      if (openFails) { // a stale handle: open() fails forever, device is fine
        const e = new Error('The device has been lost.');
        e.name = 'NetworkError';
        throw e;
      }
    },
    close: async () => { try { ackCtrl?.close(); } catch { /* already */ } },
    addEventListener: () => {},
    forget: async () => { forgetCalls++; },
    getInfo: () => ({ usbVendorId: 0x1a86, usbProductId: 0x7523 }),
  };
  // Simulate the USB device vanishing mid-session: from now on every write
  // fails with the NetworkError Chrome uses for a lost device.
  const lose = (message) => { lostState = { message }; };
  return { port, receivedCmds, receivedTypes, lose, forgetCalls: () => forgetCalls };
}

// Installs a fake navigator.serial. `pickerError` (when set) makes
// requestPort() reject with a NotFoundError carrying that message — the
// "picker dismissed" path. `granted` is what getPorts() returns: the ports
// this origin was already approved for (no picker, no gesture needed).
export function installSerial(device, { pickerError = null, granted = null } = {}) {
  globalThis.navigator.serial = {
    requestPort: async () => {
      if (pickerError) {
        const e = new Error(pickerError);
        e.name = 'NotFoundError';
        throw e;
      }
      return device.port;
    },
    getPorts: async () => granted ?? (device ? [device.port] : []),
  };
}

// ---- tests ----------------------------------------------------------------

async function testConnect() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  check(mg.connected, 'select(): ECHO poll answers, link up');
  await mg.disconnect();
}

async function testConnectBootDropsFirstPing() {
  // A booting device ignores the first ECHO; the client's 700 ms timeout +
  // 300 ms retry must land on the second ping.
  const device = makeDevice({ echoDrops: 1 });
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  check(mg.connected, 'select(): survives a dropped first ECHO ping');
  await mg.disconnect();
}

async function testLifecycle() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  check(true, 'start(): START packet ACKed');
  await mg.disconnect();
  check(!mg.connected, 'disconnect(): link down');
}

async function testFeedChunksInOrder() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  // 1200 bytes -> three CMD packets (480 + 480 + 240), stop-and-wait.
  const data = new Uint8Array(1200);
  for (let i = 0; i < data.length; i++) data[i] = (i * 7 + 3) & 0xff;
  mg.feed(data);
  const ok = await waitFor(() => device.receivedCmds.length === 3, 'feed(): three CMD packets');
  check(ok, 'feed(): three CMD packets delivered');
  if (ok) {
    const sizes = device.receivedCmds.map((c) => c.length);
    check(sizes[0] === 480 && sizes[1] === 480 && sizes[2] === 240,
      `feed(): chunk sizes 480/480/240 (got ${sizes.join('/')})`);
    const all = new Uint8Array(device.receivedCmds.reduce((n, c) => n + c.length, 0));
    let off = 0;
    for (const c of device.receivedCmds) { all.set(c, off); off += c.length; }
    check(all.every((b, i) => b === data[i]), 'feed(): stream whole and in order');
  }
  await mg.disconnect();
}

async function testFeedTelemetry() {
  // Debug telemetry for the passthrough slow-playback investigation: delivered
  // byte count + FULL/error/RTT counters are always kept; the per-packet sample
  // trace records only while window.__mgFeedStats is set. feedStats() exposes
  // both, and start() (a new session) resets them.
  const device = makeDevice();
  installSerial(device);
  globalThis.window = { __mgFeedStats: true }; // arm the sample trace
  try {
    const mg = new MegaGRRL();
    await mg.select();
    await mg.start();
    mg.feed(new Uint8Array(1200)); // -> three CMD packets (480 + 480 + 240)
    const ok = await waitFor(() => device.receivedCmds.length === 3, 'telemetry: three CMD packets');
    check(ok, 'telemetry: three CMD packets delivered');
    if (ok) {
      const s = mg.feedStats();
      check(s.deliveredBytes === 1200, `telemetry: deliveredBytes = 1200 (got ${s.deliveredBytes})`);
      check(s.fulls === 0 && s.errRetries === 0, 'telemetry: no FULL/error retries on a clean stream');
      check(s.avgRateBps > 0, `telemetry: avgRateBps > 0 (got ${s.avgRateBps})`);
      check(s.sampleCount === 3, `telemetry: one sample per packet (got ${s.sampleCount})`);
      const bytes = s.recent.map((x) => x.bytes);
      check(bytes.join(',') === '480,960,1200',
        `telemetry: cumulative sample bytes 480/960/1200 (got ${bytes.join(',')})`);
      check(s.avgAckRttMs >= 0 && s.maxAckRttMs >= 0 &&
            Number.isFinite(s.avgAckRttMs) && Number.isFinite(s.maxAckRttMs),
        'telemetry: ACK RTT counters sane');
      await mg.start(); // new session
      const s2 = mg.feedStats();
      check(s2.deliveredBytes === 0 && s2.sampleCount === 0, 'telemetry: start() resets delivery stats');
    }
    await mg.disconnect();
  } finally {
    delete globalThis.window; // don't leak the flag into other tests
  }
}

async function testFeedTelemetryCountsFullsAndGatesSamples() {
  // A FULL reply bumps `fulls` but is NOT delivered (only OK ACKs count toward
  // deliveredBytes); with the flag off, no samples are recorded at all.
  const device = makeDevice({ cmdStatuses: [0x03, 0x00] }); // FULL then OK
  installSerial(device);
  const mg = new MegaGRRL(); // no window.__mgFeedStats -> trace off
  await mg.select();
  await mg.start();
  mg.feed(new Uint8Array([0x56, 0x07, 0x3e, 0x61, 0x10, 0x00])); // 6 bytes
  const ok = await waitFor(() => device.receivedCmds.length === 2, 'telemetry2: chunk resent after FULL');
  check(ok, 'telemetry: FULL then OK resent');
  if (ok) {
    const s = mg.feedStats();
    check(s.fulls === 1, `telemetry: fulls = 1 (got ${s.fulls})`);
    check(s.deliveredBytes === 6, `telemetry: only the OK packet counts as delivered (got ${s.deliveredBytes})`);
    check(s.sampleCount === 0, 'telemetry: no samples recorded while the flag is off');
  }
  await mg.disconnect();
}

async function testFullBackoffResends() {
  // First CMD answers FULL (device stream full); the client must resend the
  // same chunk and succeed on the second try.
  const device = makeDevice({ cmdStatuses: [0x03, 0x00] }); // FULL then OK
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  mg.feed(new Uint8Array([0x56, 0x07, 0x3e, 0x61, 0x10, 0x00]));
  const ok = await waitFor(() => device.receivedCmds.length === 2, 'FULL: chunk resent');
  check(ok, 'FULL: client backs off and resends the same chunk');
  if (ok) {
    const a = device.receivedCmds[0], b = device.receivedCmds[1];
    check(a.length === b.length && a.every((x, i) => x === b[i]),
      'FULL: resend is byte-identical');
  }
  await mg.disconnect();
}

async function testFullStormSurvives() {
  // Regression for the Firefox underrun bug: once the device's 40 KB ring is
  // full, EVERY CMD answers FULL until the driver consumes ~480 B — on sparse
  // music bytecode that stretches past a second, i.e. well over SEND_TRIES
  // (5) FULLs. The old client spent its error budget on FULL and threw, so
  // drain() tore the link down ~1 s into playback (chip then hung on its last
  // note). FULL is flow control: the client must keep retrying, the link must
  // stay up, and the chunk must eventually get through.
  const FULLS = 30; // > SEND_TRIES; at ~50 ms backoff that's ~1.5 s of FULLs
  const device = makeDevice({ cmdStatuses: Array(FULLS).fill(0x03).concat([0x00]) });
  installSerial(device);
  const mg = new MegaGRRL();
  const statuses = [];
  mg.onStatus = (state, detail) => statuses.push([state, detail]);
  await mg.select();
  await mg.start();
  mg.feed(new Uint8Array([0x56, 0x07, 0x3e, 0x61, 0x10, 0x00]));
  const ok = await waitFor(() => device.receivedCmds.length === 2,
    'FULL storm: chunk gets through after more FULLs than SEND_TRIES', 10000);
  check(ok, 'FULL storm: client retries past SEND_TRIES instead of throwing');
  check(mg.connected, 'FULL storm: link stays up');
  check(!statuses.some(([s]) => s === 'down'), 'FULL storm: no teardown status');
  await mg.disconnect();
}

async function testNoAckRetriesStayBounded() {
  // The FULL budget is separate on purpose — genuine no-ACK retries must
  // STILL be bounded by SEND_TRIES, or a wedged device would spin forever
  // instead of surfacing the failure.
  const device = makeDevice({ cmdDrops: Infinity }); // bytes received, never ACKed
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  let err = null;
  const t0 = Date.now();
  try {
    await mg.sendPacket(0x02, new Uint8Array([0x56, 0x07, 0x3e]), { timeout: 60 });
  } catch (e) { err = e; }
  check(err && /failed after 5 tries/.test(err.message),
    `no-ACK: gives up after SEND_TRIES (got: ${err?.message ?? 'no throw'})`);
  check(device.receivedCmds.length === 5, 'no-ACK: exactly SEND_TRIES writes on the wire');
  check(Date.now() - t0 < 5000, 'no-ACK: gives up promptly, no infinite spin');
  await mg.disconnect();
}

async function testBufferedBytesAccountsQueue() {
  // bufferedBytes() is the pacing signal the hw race gates on: it must track
  // the queued bytecode exactly and drain back to zero once delivered.
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  mg.feed(new Uint8Array(1200));
  const ok = await waitFor(() => mg.bufferedBytes() === 0 && device.receivedCmds.length === 3,
    'bufferedBytes: drains to zero after delivery', 5000);
  check(ok, `bufferedBytes(): queue accounted, drains to 0 (got ${mg.bufferedBytes()})`);
  await mg.disconnect();
}

async function testQueueOverflowDropsBacklog() {
  // A wedged device (bytes received, never ACKed) must not grow the feed
  // queue without bound: past QUEUE_LIMIT the backlog is dropped and the
  // panel is told — replaying stale bytecode minutes later would play the
  // wrong tune. (The hw race's HW_AHEAD cap keeps this path rare in
  // practice; it is the last-resort backstop.)
  const device = makeDevice({ cmdDrops: Infinity });
  installSerial(device);
  const mg = new MegaGRRL();
  const statuses = [];
  mg.onStatus = (state, detail) => statuses.push([state, detail]);
  await mg.select();
  await mg.start();
  const chunk = new Uint8Array(4096).fill(0x56);
  let stalled = false;
  for (let i = 0; i < 400 && !stalled; i++) { // 1.6 MiB worst case
    mg.feed(chunk);
    stalled = statuses.some(([, d]) => /link stalled/.test(String(d)));
  }
  check(stalled, 'QUEUE_LIMIT: wedged device -> backlog dropped + status flagged');
  // The dropping feed clears the queue and returns; nothing re-queues after
  // it (drain is blocked on the wedged device), so the counter sits at zero.
  check(mg.bufferedBytes() === 0,
    `QUEUE_LIMIT: queue emptied by the drop (got ${mg.bufferedBytes()} B)`);
  await mg.disconnect();
}

async function testSessionBoundaryDiscardsStaleBytecode() {
  // Song-swap regression (hw passthrough): the feed queue holds undelivered
  // lookahead from the current song; a session restart — start() on re-acquire,
  // stop() on Stop — must discard it. Otherwise the old song's tail arrives at
  // the device AFTER START/STOP reset its chips: the tail lacks the opening
  // patch/volume/key state, so most instruments stay silent and the new song
  // sits behind it in the queue.
  const device = makeDevice({ cmdDrops: Infinity }); // wedged: backlog accumulates
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  for (let i = 0; i < 25; i++) mg.feed(new Uint8Array(4096)); // ~98 KB queued
  check(mg.bufferedBytes() > 64 * 1024, 'stale bytecode: backlog queued before the swap');
  await mg.start(); // song swap: play() -> acquire -> start()
  check(mg.bufferedBytes() === 0, "start(): discards the previous session's queued bytecode");
  for (let i = 0; i < 10; i++) mg.feed(new Uint8Array(4096));
  await mg.stop(); // Stop button: stopPlayback -> stop()
  check(mg.bufferedBytes() === 0, 'stop(): discards queued bytecode too');
  await mg.disconnect();
}

async function testSongSwapAbortsStaleDrainAndHandsOff() {
  // Epoch regression (hw passthrough): a drain stuck in FULL retries (device
  // ring full) must abort the moment the queue is cleared — mid-packet, not
  // just between chunks — so the old song's bytes stop hitting the wire after
  // a swap. And the new song's bytes must not strand behind the `sending`
  // guard (the stale task's drain() calls were rejected): the aborted task
  // has to hand off to a fresh drain.
  const device = makeDevice({ cmdStatuses: [0x03, 0x03, 0x03, 0x03] }); // 4 FULLs, then OK
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.select();
  await mg.start();
  mg.feed(new Uint8Array(960).fill(0xaa)); // song A: 2 packets
  await sleep(150); // the drain burns FULL retries on packet A1
  await mg.start(); // song swap: clearQueue bumps the epoch
  mg.feed(new Uint8Array(960).fill(0xbb)); // song B: rejected by the `sending` guard
  const ok = await waitFor(() => mg.bufferedBytes() === 0 &&
    device.receivedCmds.some((p) => p[0] === 0xbb),
    'swap: song B delivered after the stale drain aborted', 8000);
  check(ok, `swap: song B delivered (got ${mg.bufferedBytes()} B queued, ` +
    `${device.receivedCmds.length} packets received)`);
  // No A bytes on the wire after the first B byte: the aborted drain never
  // rewrote its stale packet past the boundary.
  const firstB = device.receivedCmds.findIndex((p) => p[0] === 0xbb);
  const lastA = device.receivedCmds.map((p) => p[0]).lastIndexOf(0xaa);
  check(firstB >= 0 && lastA < firstB,
    'swap: stale song A bytes stop hitting the wire at the boundary');
  await mg.disconnect();
}

async function testFeedWhileDisconnectedIsNoop() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  mg.feed(new Uint8Array([0x56, 0x07, 0x3e])); // never connected
  await sleep(50);
  check(device.receivedCmds.length === 0, 'feed() while disconnected drops bytecode');
}

async function testPickerDismissedFallsBackToGrantedPort() {
  // The picker closed without handing us a port ("No port selected") even
  // though the user meant to select — the real-world complaint. With a
  // granted CH340 on file, select() must reconnect through it (no picker,
  // no gesture) instead of reporting failure.
  const device = makeDevice();
  installSerial(device, { pickerError: 'No port selected by the user', granted: [device.port] });
  const mg = new MegaGRRL();
  await mg.select();
  check(mg.connected, 'select(): picker dismissed + granted port -> reconnects without the picker');
  await mg.disconnect();
}

async function testPickerDismissedNoGrantedPort() {
  // Picker dismissed and nothing granted: the friendly "click Select
  // device…" guidance must survive (no silent half-connect).
  const device = makeDevice();
  installSerial(device, { pickerError: 'No port selected by the user', granted: [] });
  const mg = new MegaGRRL();
  let err = null;
  try { await mg.select(); } catch (e) { err = e; }
  check(err && /device picker dismissed/.test(err.message),
    'select(): picker dismissed + no granted port -> friendly error');
  check(!mg.connected, 'select(): picker dismissed + no granted port -> stays down');
}

async function testDeviceLostMidStreamTriggersRecovery() {
  // The USB device vanishes mid-playback: Chrome errors the writer with
  // NetworkError "The device has been lost.". The client must tear the link
  // down and auto-reconnect — NOT just flip `connected` and strand the port
  // (the bug that left the raw Chrome error stuck on the panel, the button
  // bricked, and recovery skipped because onLinkLost saw "already down").
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  const statuses = [];
  mg.onStatus = (state, detail) => statuses.push([state, detail]);
  await mg.select();
  check(mg.connected, 'device-lost: link up before the drop');
  device.lose(); // the USB device vanishes under the writer
  mg.feed(new Uint8Array([0x56, 0x07, 0x3e]));
  const ok = await waitFor(() => !mg.connected && mg.recovering,
    'device-lost: teardown + auto-reconnect', 3000);
  check(ok, 'device-lost: write failure tears down and starts auto-reconnect');
  check(statuses.some(([s, d]) => s === 'down' && /device has been lost/i.test(String(d))),
    'device-lost: panel told what happened (Chrome\'s own wording)');
  mg.stopRecovery(); // don't leave the 60 s reconnect loop running
  await mg.disconnect();
}

async function testStaleHandleHealsViaFreshGrantedPort() {
  // Chrome handed out a SerialPort handle that went stale when the USB
  // device dropped: open() on it fails forever even though the device itself
  // is fine. select() must heal via a fresh granted handle, not give up.
  const zombie = makeDevice({ openFails: true });
  const fresh = makeDevice();
  installSerial(zombie, { granted: [zombie.port, fresh.port] });
  const mg = new MegaGRRL();
  await mg.select();
  check(mg.connected, 'stale handle: heals via a fresh granted handle and connects');
  check(mg.port === fresh.port, 'stale handle: the live handle is the one in use');
  check(zombie.forgetCalls() === 0, 'stale handle: healed via fresh handle — grant kept');
  await mg.disconnect();
}

async function testStaleHandleNoFreshForgetsAndSaysReload() {
  // Zombie handle and no fresh one on file: drop the dead grant (so the
  // next select starts clean) and say exactly what to do — reload.
  const zombie = makeDevice({ openFails: true });
  installSerial(zombie, { granted: [zombie.port] });
  const mg = new MegaGRRL();
  let err = null;
  try { await mg.select(); } catch (e) { err = e; }
  check(err && /reload the page/i.test(err.message),
    'stale handle + no fresh handle -> explicit reload-the-page guidance');
  check(zombie.forgetCalls() === 1, 'stale handle + no fresh handle -> dead grant forgotten');
  check(!mg.connected, 'stale handle + no fresh handle -> stays down');
}

async function testAlreadyOpenGivesTabGuidance() {
  // "Already open" is a DIFFERENT tab/window legitimately holding the
  // device: name it, and do NOT forget the grant (the other tab needs it).
  const busy = makeDevice();
  busy.port.open = async () => { throw new Error('The port is already open.'); };
  installSerial(busy, { granted: [busy.port] });
  const mg = new MegaGRRL();
  let err = null;
  try { await mg.select(); } catch (e) { err = e; }
  check(err && /other tab/i.test(err.message),
    'already-open -> guidance names the other tab/window');
  check(busy.forgetCalls() === 0, 'already-open -> grant NOT forgotten');
}

async function main() {
  await testConnect();
  await testConnectBootDropsFirstPing();
  await testLifecycle();
  await testFeedChunksInOrder();
  await testFeedTelemetry();
  await testFeedTelemetryCountsFullsAndGatesSamples();
  await testFullBackoffResends();
  await testFullStormSurvives();
  await testNoAckRetriesStayBounded();
  await testBufferedBytesAccountsQueue();
  await testQueueOverflowDropsBacklog();
  await testSessionBoundaryDiscardsStaleBytecode();
  await testSongSwapAbortsStaleDrainAndHandsOff();
  await testFeedWhileDisconnectedIsNoop();
  await testPickerDismissedFallsBackToGrantedPort();
  await testPickerDismissedNoGrantedPort();
  await testDeviceLostMidStreamTriggersRecovery();
  await testStaleHandleHealsViaFreshGrantedPort();
  await testStaleHandleNoFreshForgetsAndSaysReload();
  await testAlreadyOpenGivesTabGuidance();
  if (failures) {
    console.error(`\n${failures} failure(s)`);
    process.exit(1);
  }
  console.log('\nall megagrrl tests passed');
}

// Only auto-run when this file is the entry point (hw-link.test.mjs imports
// the fake-device harness from here).
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();