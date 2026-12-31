// Arbitration tests for the shared MegaGRRL serial link (frontend/hw-link.js).
//
// The page shares ONE WebSerial connection between the Audio panel's engine
// music and the M86 player; two independent clients would fight over the port
// ("Failed to open serial port"). These tests drive the link against the fake
// device from megagrrl.test.mjs and check the ownership rules:
//
//   1. acquire(): connects (ECHO poll), sends START, takes ownership;
//   2. hand-over: a second acquire stands the first owner down, reuses the
//      open port (no second ECHO/open) and sends another START (chips reset);
//   3. feed(): only the owner's bytecode reaches the device;
//   4. release(): a non-owner's release is a no-op; the owner's release sends
//      STOP and closes the link.
//
// Run: node frontend/hw-link.test.mjs

import { pathToFileURL } from 'node:url';

import { hwLink } from './hw-link.js';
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

async function testAcquireConnectsAndStarts() {
  const device = makeDevice();
  installSerial(device);
  const statuses = [];
  hwLink.register('engine', {
    onStatus: (state, detail) => statuses.push([state, detail]),
  });
  await hwLink.acquire('engine');
  check(hwLink.owner === 'engine', 'acquire(): takes ownership');
  check(countType(device, 0x01) === 1, 'acquire(): one ECHO poll (port opened once)');
  check(countType(device, 0x03) === 1, 'acquire(): START sent');
  check(statuses.some(([s]) => s === 'up'), 'acquire(): status routed to the owner');
  await hwLink.release('engine');
  check(hwLink.owner === null && !hwLink.connected, 'release(): link closed afterwards');
}

async function testHandOverReusesThePort() {
  const device = makeDevice();
  installSerial(device);
  const stoodDown = [];
  hwLink.register('engine', { onStandDown: (by) => stoodDown.push(by) });
  hwLink.register('m86', {});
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
  await hwLink.acquire('engine');
  await hwLink.acquire('m86'); // engine stood down
  await hwLink.release('engine'); // not the owner: must NOT close the link
  check(hwLink.owner === 'm86' && hwLink.connected,
    'release(): non-owner release is a no-op');
  check(countType(device, 0x04) === 0, 'release(): no STOP while the link is owned');
  await hwLink.release('m86');
  check(hwLink.owner === null && !hwLink.connected,
    'release(): owner release closes the link');
  check(countType(device, 0x04) === 1, 'release(): STOP sent on close');
  hwLink.feed('m86', new Uint8Array([0x56, 0x07, 0x3e]));
  await sleep(100);
  check(device.receivedCmds.length === 0, 'feed(): dropped once the link is closed');
}

async function main() {
  await testAcquireConnectsAndStarts();
  await testHandOverReusesThePort();
  await testOnlyTheOwnerFeeds();
  await testReleaseOwnershipRules();
  if (failures) {
    console.error(`\n${failures} failure(s)`);
    process.exit(1);
  }
  console.log('\nall hw-link tests passed');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();
