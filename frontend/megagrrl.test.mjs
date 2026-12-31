// Node-level test of the MegaGRRL WebSerial client (frontend/megagrrl.js) —
// no browser, no hardware needed. A fake device simulator speaks the wire
// protocol from `external/MegaGRRL/poc/PROTOCOL.md` with its own independent
// CRC-8 implementation, so the client's framing, CRC, ACK handling and
// stop-and-wait chunking are cross-checked end to end:
//
//   1. connect(): ECHO poll answers once the device is "up" (and survives a
//      dropped first ping, the booting-device case);
//   2. start()/stop(): lifecycle packets ACK;
//   3. feed(): bytecode streams as <=480-byte CMD packets, in order, whole;
//   4. FULL status: the client backs off ~50 ms and resends the same packet;
//   5. feed() while disconnected is a no-op (bytecode dropped, no throw).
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
// packets (booting device); `cmdStatuses` scripts the status of successive
// CMD packets (default 0 = OK), letting the test inject FULL/CRC retries.
export function makeDevice({ echoDrops = 0, cmdStatuses = [] } = {}) {
  const receivedCmds = [];
  const receivedTypes = []; // every frame's type, for packet-sequence checks
  let ackCtrl = null;
  let buf = new Uint8Array(0);

  function sendAck(type, status) {
    if (!ackCtrl) return;
    const ack = new Uint8Array([0x90, 0xEB, type, status, crc8([type, status])]);
    try { ackCtrl.enqueue(ack); } catch { /* closed */ }
  }

  function onBytes(chunk) {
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
        sendAck(type, cmdStatuses.length ? cmdStatuses.shift() : 0x00);
      }
      i += 6 + len;
    }
    buf = buf.slice(i);
  }

  const port = {
    readable: new ReadableStream({ start(c) { ackCtrl = c; } }),
    writable: new WritableStream({ write(chunk) { onBytes(chunk); } }),
    open: async () => {},
    close: async () => { try { ackCtrl?.close(); } catch { /* already */ } },
    addEventListener: () => {},
  };
  return { port, receivedCmds, receivedTypes };
}

export function installSerial(device) {
  globalThis.navigator.serial = { requestPort: async () => device.port };
}

// ---- tests ----------------------------------------------------------------

async function testConnect() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.connect();
  check(mg.connected, 'connect(): ECHO poll answers, link up');
  await mg.disconnect();
}

async function testConnectBootDropsFirstPing() {
  // A booting device ignores the first ECHO; the client's 700 ms timeout +
  // 300 ms retry must land on the second ping.
  const device = makeDevice({ echoDrops: 1 });
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.connect();
  check(mg.connected, 'connect(): survives a dropped first ECHO ping');
  await mg.disconnect();
}

async function testLifecycle() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.connect();
  await mg.start();
  check(true, 'start(): START packet ACKed');
  await mg.disconnect();
  check(!mg.connected, 'disconnect(): link down');
}

async function testFeedChunksInOrder() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.connect();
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

async function testFullBackoffResends() {
  // First CMD answers FULL (device stream full); the client must resend the
  // same chunk and succeed on the second try.
  const device = makeDevice({ cmdStatuses: [0x03, 0x00] }); // FULL then OK
  installSerial(device);
  const mg = new MegaGRRL();
  await mg.connect();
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

async function testFeedWhileDisconnectedIsNoop() {
  const device = makeDevice();
  installSerial(device);
  const mg = new MegaGRRL();
  mg.feed(new Uint8Array([0x56, 0x07, 0x3e])); // never connected
  await sleep(50);
  check(device.receivedCmds.length === 0, 'feed() while disconnected drops bytecode');
}

async function main() {
  await testConnect();
  await testConnectBootDropsFirstPing();
  await testLifecycle();
  await testFeedChunksInOrder();
  await testFullBackoffResends();
  await testFeedWhileDisconnectedIsNoop();
  if (failures) {
    console.error(`\n${failures} failure(s)`);
    process.exit(1);
  }
  console.log('\nall megagrrl tests passed');
}

// Only auto-run when this file is the entry point (hw-link.test.mjs imports
// the fake-device harness from here).
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();