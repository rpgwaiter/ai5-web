// Arbitration tests for the shared MegaGRRL serial link (frontend/hw-link.js).
//
// The page shares ONE WebSerial connection between the Audio panel's engine
// music and the M86 player; two independent clients would fight over the port
// ("Failed to open serial port"). These tests drive the link against the fake
// device from megagrrl.test.mjs and check the ownership rules:
//
//   1. selectDevice(): picker -> open -> ECHO verify; acquire() then STARTs
//      and takes ownership (acquire never pops the picker itself);
//   2. hand-over: a second acquire stands the first owner down, reuses the
//      open port (no second ECHO/open) and sends another START (chips reset);
//   3. feed(): only the owner's bytecode reaches the device;
//   4. release(): a non-owner's release is a no-op; the owner's release sends
//      STOP but KEEPS the port open (the device stays selected); clicking
//      "Select device…" again is what disconnects;
//   5. a stale owner (link died under it — unplug / zombie teardown) is
//      stood down by selectDevice() instead of bricking the button with
//      "the X panel already has the device".
//
// Run: node frontend/hw-link.test.mjs

import { pathToFileURL } from 'node:url';

import { hwLink } from './hw-link.js';
import { MegaGRRL } from './megagrrl.js';
import { makeDevice, installSerial } from './megagrrl.test.mjs';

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

const countType = (device, t) => device.receivedTypes.filter((x) => x === t).length;

// hwLink is a module singleton: leave it exactly as a fresh page would.
async function resetHwLink() {
  hwLink.owner = null;
  hwLink.releasing = null;
  hwLink.handlers.clear();
  if (hwLink.hw) {
    try { await hwLink.hw.disconnect(); } catch { /* already gone */ }
    hwLink.hw = new MegaGRRL();
  }
}

async function testSelectThenAcquireStarts() {
  const device = makeDevice();
  installSerial(device);
  const statuses = [];
  hwLink.register('engine', {
    onStatus: (state, detail) => statuses.push([state, detail]),
  });
  await hwLink.selectDevice();
  check(hwLink.connected, 'selectDevice(): picker -> open -> ECHO verify');
  check(countType(device, 0x01) === 1, 'selectDevice(): one ECHO poll (port opened once)');
  await hwLink.acquire('engine');
  check(hwLink.owner === 'engine', 'acquire(): takes ownership');
  check(countType(device, 0x03) === 1, 'acquire(): START sent');
  check(statuses.some(([s]) => s === 'up'), 'acquire(): status routed to the owner');
  await hwLink.release('engine');
  check(countType(device, 0x04) === 1, 'release(): STOP sent on release');
  check(hwLink.owner === null && hwLink.connected,
    'release(): port stays open — the device remains selected');
  const r = await hwLink.selectDevice();
  check(r === 'disconnected' && !hwLink.connected,
    'selectDevice() while connected: disconnects (the button toggle)');
}

async function testHandOverReusesThePort() {
  const device = makeDevice();
  installSerial(device);
  const stoodDown = [];
  hwLink.register('engine', { onStandDown: (by) => stoodDown.push(by) });
  hwLink.register('m86', {});
  await hwLink.selectDevice();
  await hwLink.acquire('engine');
  await hwLink.acquire('m86'); // hand-over while the engine owns the link
  check(stoodDown.length === 1 && stoodDown[0] === 'm86',
    'hand-over: previous owner stood down (told who took it)');
  check(hwLink.owner === 'm86', 'hand-over: new owner holds the link');
  check(countType(device, 0x01) === 1,
    'hand-over: port reused — no second ECHO/open (the old failure mode)');
  check(countType(device, 0x03) === 2,
    'hand-over: second START sent (chips reset for the new source)');
  await hwLink.release('m86');
}

async function testOnlyTheOwnerFeeds() {
  const device = makeDevice();
  installSerial(device);
  hwLink.register('engine', {});
  hwLink.register('m86', {});
  await hwLink.selectDevice();
  await hwLink.acquire('engine');
  hwLink.feed('m86', new Uint8Array([0x56, 0x07, 0x3e])); // wrong owner: dropped
  hwLink.feed('engine', new Uint8Array([0x56, 0x07, 0x3f])); // owner: delivered
  const ok = await waitFor(() => device.receivedCmds.length >= 1, 'feed(): owner block delivered');
  await sleep(150); // give a wrongly-queued block time to (wrongly) arrive too
  check(ok && device.receivedCmds.length === 1,
    'feed(): only the owner\'s bytecode reaches the device');
  if (ok) {
    const c = device.receivedCmds[0];
    check(c.length === 3 && c[2] === 0x3f, 'feed(): the delivered bytes are the owner\'s');
  }
  await hwLink.release('engine');
}

async function testReleaseOwnershipRules() {
  const device = makeDevice();
  installSerial(device);
  hwLink.register('engine', {});
  hwLink.register('m86', {});
  await hwLink.selectDevice();
  await hwLink.acquire('engine');
  await hwLink.acquire('m86'); // engine stood down
  await hwLink.release('engine'); // not the owner: must NOT touch the link
  check(hwLink.owner === 'm86' && hwLink.connected,
    'release(): non-owner release is a no-op');
  check(countType(device, 0x04) === 0, 'release(): no STOP while the link is owned');
  await hwLink.release('m86');
  check(hwLink.owner === null && hwLink.connected,
    'release(): owner release stops playback but keeps the port open');
  check(countType(device, 0x04) === 1, 'release(): STOP sent on release');
  hwLink.feed('m86', new Uint8Array([0x56, 0x07, 0x3e]));
  await sleep(100);
  check(device.receivedCmds.length === 0, 'feed(): dropped once ownership is gone');
}

async function testStaleOwnerIsStoodDownBySelect() {
  // The link died under its owner (unplug / zombie teardown / failed
  // auto-reconnect): owner is still set but useless. selectDevice() must
  // stand it down and proceed — not throw "already has the device".
  const device = makeDevice();
  installSerial(device);
  hwLink.register('engine', {});
  await hwLink.selectDevice();
  await hwLink.acquire('engine');
  await hwLink.hw.disconnect(); // the link dies; the owner flag stays set
  hwLink.owner = 'engine';      // stale ownership: link gone, flag not
  const device2 = makeDevice(); // the fake port is single-use: fresh device
  installSerial(device2);
  const r = await hwLink.selectDevice(); // must not throw
  check(r === 'selected' && hwLink.connected,
    'selectDevice(): stale owner stood down, fresh select connects');
  check(hwLink.owner === null, 'selectDevice(): stale ownership cleared');
}

async function main() {
  await resetHwLink();
  await testSelectThenAcquireStarts();
  await resetHwLink();
  await testHandOverReusesThePort();
  await resetHwLink();
  await testOnlyTheOwnerFeeds();
  await resetHwLink();
  await testReleaseOwnershipRules();
  await resetHwLink();
  await testStaleOwnerIsStoodDownBySelect();
  await resetHwLink();
  if (failures) {
    console.error(`\n${failures} failure(s)`);
    process.exit(1);
  }
  console.log('\nall hw-link tests passed');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();