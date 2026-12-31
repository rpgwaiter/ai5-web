// MegaGRRL hardware passthrough: WebSerial client for the OPNA board.
//
// The device (ESP32 + CH340G at 921600 8N1) synthesizes chip commands in
// real time on its own YM2608; the wire protocol is specified and verified in
// `external/MegaGRRL/poc/PROTOCOL.md` (§2 framing, §4 session, §5 bytecode,
// §6.2 the reference JS client this follows). The engine captures OPNA
// register writes while hardware mode is on (`mixer_set_hw_capture`); the
// page polls `mixer_hw_poll` after every rendered block and feeds the
// bytecode here.
//
// Design notes:
//
//   * `feed()` is non-blocking: chunks queue up and a single consumer task
//     drains them stop-and-wait (one CMD packet in flight, PROTOCOL.md §4.5 —
//     CMD order is musical order, never pipeline or reorder). The pump never
//     waits on the serial link, so SE/voice audio cannot stall behind it.
//   * FULL (device stream full) -> sleep 50 ms, resend; no ACK / CRC ->
//     resend; 4 s ACK timeout, 5 tries per packet (verified timings).
//   * Bytecode chunks split at any byte boundary: the device's command ring
//     buffer is contiguous across packets, so a `61 nn nn` wait may straddle
//     two CMD packets without confusion.
//   * Underruns (stream dry while playing) are non-fatal on the device; the
//     live-capture link keeps only ~one block buffered by construction, so a
//     busy page can hiccup. PROTOCOL.md §7.

const BAUD = 921600;
const PKT = { ECHO: 0x01, CMD: 0x02, START: 0x03, STOP: 0x04 };
const ST = { OK: 0, CRC: 1, BIG: 2, FULL: 3, TIMEOUT: 4, BADTYPE: 5, INACTIVE: 6 };
const CHUNK = 480;            // < 512 max payload (verified)
const ACK_TIMEOUT = 4000;
const SEND_TRIES = 5;
const QUEUE_LIMIT = 1 << 20;  // 1 MiB of bytecode; overflow => link is dead

// Wire tracing (debug aid): with `window.__mgTrace = true` set in the
// console before selecting a device, every byte written/read on the serial
// link is logged as hex. Helps tell "device never got my bytes" from "device
// answered but I parsed it wrong" from "baud mismatch garbage".
const TRACE = () => typeof window !== 'undefined' && window.__mgTrace === true;
const hexs = (u8) => Array.from(u8, (b) => b.toString(16).padStart(2, '0')).join(' ');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const EMPTY = new Uint8Array(0);

// CRC-8: poly 0x07, init 0x00, no reflection, no xorout (SMBUS).
function crc8(bytes) {
  let c = 0;
  for (const b of bytes) {
    c ^= b;
    for (let i = 0; i < 8; i++) c = (c & 0x80) ? (((c << 1) ^ 0x07) & 0xFF) : ((c << 1) & 0xFF);
  }
  return c;
}

function packet(type, payload = EMPTY) {
  const n = payload.length;
  if (n > 512) throw new Error('payload > 512');
  const p = new Uint8Array(6 + n);
  p[0] = 0xEB; p[1] = 0x90; p[2] = type;
  p[3] = n & 0xFF; p[4] = (n >> 8) & 0xFF;
  p.set(payload, 5);
  p[5 + n] = crc8(p.subarray(2, 5 + n)); // CRC over TYPE+LEN+PAYLOAD
  return p;
}

export class MegaGRRL {
  constructor() {
    this.port = null;
    this.writer = null;
    this.reader = null;
    this.ackHandler = null;
    this.readerActive = false;
    this.queue = [];          // pending CMD byte chunks (Uint8Array)
    this.sending = false;     // consumer task in flight
    this.connected = false;
    this.selecting = false;    // a select() is in flight (guards double-clicks)
    this.recovering = false;   // auto-reconnect after a USB drop is running
    this.strayBytes = 0;       // reader saw bytes that never formed an ACK
    // Optional status callback: (state, detail) for the UI diag line.
    this.onStatus = null;
  }

  // ---- link layer ---------------------------------------------------------

  // Arm the ACK listener BEFORE writing, so a fast ACK is never missed.
  waitForAck(timeoutMs) {
    return new Promise((resolve) => {
      let done = false;
      const timer = setTimeout(() => {
        if (!done) { done = true; this.ackHandler = null; resolve(null); }
      }, timeoutMs);
      this.ackHandler = (a) => {
        if (!done) { done = true; clearTimeout(timer); resolve(a); }
      };
    });
  }

  // Persistent reader: parse 5-byte ACKs (90 EB T S C), skip everything else
  // (boot logs, noise). Garbage resilience per PROTOCOL.md §4.2.
  startReader() {
    this.readerActive = true;
    this.reader = this.port.readable.getReader();
    const reader = this.reader;
    (async () => {
      let buf = new Uint8Array(0);
      try {
        while (true) {
          const { value, done } = await reader.read();
          if (done) { if (TRACE()) console.log('[mg-wire] reader ended'); break; }
          if (TRACE()) console.log('[mg-wire] rx:', hexs(value));
          const merged = new Uint8Array(buf.length + value.length);
          merged.set(buf); merged.set(value, buf.length);
          buf = merged;
          let i = 0;
          while (i + 5 <= buf.length) {
            if (buf[i] === 0x90 && buf[i + 1] === 0xEB) {
              const type = buf[i + 2], status = buf[i + 3], crc = buf[i + 4];
              if (crc8([type, status]) === crc) {
                const h = this.ackHandler; this.ackHandler = null;
                if (h) h({ type, status });
                i += 5;
                continue;
              }
            }
            i++; // skip garbage
            this.strayBytes++; // (RX-baud mismatch shows up as garbage, not silence)
          }
          buf = buf.slice(i);
          if (buf.length > 4096) buf = buf.slice(-16);
        }
      } catch (e) {
        // Port closed / reader cancelled — fall through to cleanup.
        if (TRACE()) console.warn('[mg-wire] reader error:', e);
      } finally {
        this.readerActive = false;
        // A reader that ends while the link is supposed to be up means the
        // USB side went away (unplug / bus drop): tear down and reconnect.
        if (this.connected) this.onLinkLost('link lost');
      }
    })();
  }

  async sendPacket(type, payload, { timeout = ACK_TIMEOUT, tries = SEND_TRIES } = {}) {
    const pkt = packet(type, payload);
    for (let i = 1; i <= tries; i++) {
      const ackP = this.waitForAck(timeout); // arm BEFORE writing
      await this.writer.write(pkt);
      const ack = await ackP;
      if (!ack || ack.type !== type) continue; // no ACK / stale -> retry
      if (ack.status === ST.FULL) { await sleep(50); continue; } // back off
      return ack;
    }
    throw new Error(`type 0x${type.toString(16)} failed after ${tries} tries`);
  }

  // ---- session ------------------------------------------------------------

  // Select a device: requestPort (user gesture!) -> open -> ECHO verify.
  // Does NOT start playback — that is `start()`, which the routing checkbox
  // triggers separately. The device may still be booting (~6 s); budget 25 s
  // (PROTOCOL.md §4.3).
  async select() {
    if (this.connected) return;
    if (this.selecting) throw new Error('device selection already in progress — wait for it to finish');
    this.selecting = true;
    try {
      // Recover from a half-open port (a previous selection that opened the
      // port but never got an ECHO answer, or whose reader died): close it
      // first, or open() below fails with "The port is already open".
      if (this.port) await this.disconnect();
      this.stopRecovery(); // a manual select supersedes any auto-reconnect
      let port;
      try {
        port = await navigator.serial.requestPort({
          filters: [{ usbVendorId: 0x1a86, usbProductId: 0x7523 }], // CH340G
        });
      } catch (e) {
        // The picker was dismissed without a selection (cancel/Escape/clicked
        // away). Say what to do instead of the raw browser message.
        if (/No port selected/i.test(String(e.message || e))) {
          console.warn('[megagrrl] device picker dismissed', e);
          throw new Error('device picker dismissed — click "Select device…", ' +
            'then pick the CH340 "USB Serial" device in the dialog');
        }
        throw e;
      }
      await this.openAndVerify(port);
    } finally {
      this.selecting = false;
    }
  }

  // Open a chosen port and verify it with ECHO (budget ms). Shared by the
  // picker flow and the USB-drop auto-reconnect, which reuses the already
  // granted port from getPorts() — so reconnecting after a replug needs no
  // user gesture. Assigns this.port on success; on failure releases whatever
  // was opened and throws.
  async openAndVerify(port, echoBudgetMs = 25000) {
    try {
      await port.open({ baudRate: BAUD });
    } catch (e) {
      // Two usual causes: the device is already open in another tab/window of
      // this browser (a port can only be open once), or the browser process
      // lacks permission on the node (dialout group not in its session, or a
      // udev rule is missing — see the MegaGRRL setup notes). Keep the
      // browser's own message so the raw error stays identifiable.
      console.error('[megagrrl] port open failed', e);
      throw new Error(`failed to open serial port (${e.message || e}) — ` +
        `either another tab/window still has the device open, or the browser ` +
        `lacks permission on it (dialout group / udev rule); close other tabs ` +
        `or apply the udev rule, then retry`);
    }
    // Deliberately NOT touching DTR/RTS after open: on this board's classic
    // two-transistor auto-reset circuit, Chrome's post-open state (both
    // lines asserted) is harmless, but driving them to DIFFERENT levels —
    // e.g. parking RTS low — is exactly the combination that holds the
    // ESP32 in reset and would silence ECHO for the whole session. Same
    // rule as the CLI tools (PROTOCOL.md): open the port, leave lines alone.
    this.port = port;
    this.writer = port.writable.getWriter();
    this.strayBytes = 0;
    this.startReader();
    if (TRACE()) console.log('[mg-wire] port open, polling ECHO at', BAUD);
    const deadline = Date.now() + echoBudgetMs;
    let tries = 0;
    let stray = 0; // bytes the reader saw that never formed a valid ACK
    while (Date.now() < deadline) {
      const ackP = this.waitForAck(700);
      const pkt = packet(PKT.ECHO, new Uint8Array(0));
      if (TRACE()) console.log(`[mg-wire] tx ECHO #${++tries}:`, hexs(pkt));
      await this.writer.write(pkt);
      const ack = await ackP;
      if (TRACE()) console.log('[mg-wire] ack:', ack ? `${ack.type.toString(16)}/${ack.status.toString(16)}` : 'none');
      stray = this.strayBytes;
      if (ack && ack.type === PKT.ECHO && ack.status === ST.OK) {
        this.connected = true;
        // Unplug/replug detection: the port event fires on USB removal and
        // the reader ends on its own; both funnel into onLinkLost, which
        // tears the zombie link down and auto-reconnects (see below).
        this.port.addEventListener('disconnect', () => this.onLinkLost('device unplugged'));
        this.status('connected');
        return;
      }
      await sleep(300);
    }
    // ECHO never answered: release the port so a retry can re-open it
    // (an open-but-dead port would fail the next open() with "Failed to open").
    await this.disconnect();
    throw new Error(stray > 32
      ? `device never answered ECHO — link garbled: ${stray} stray bytes on RX, ` +
        'suspect an RX baud mismatch on this end (device side is answering fine)'
      : 'device never answered ECHO — power-cycle it, then retry');
  }

  // ---- USB drop / replug survival -----------------------------------------
  //
  // Unplugging the CH340 (or a bus drop) leaves Chrome's open port a zombie:
  // open() succeeded, reads never come, and an ECHO poll would spin forever.
  // On the port's disconnect event — or a reader that ends on its own — tear
  // the link down and reconnect automatically: the device was granted to this
  // origin earlier, so getPorts() + open() need no user gesture. The ESP32
  // itself keeps running across the replug (USB-side only), so once the node
  // is back the session resumes without touching the device's menu.
  onLinkLost(reason) {
    if (!this.connected && this.recovering) return; // second signal (reader end)
    if (!this.connected && !this.recovering) return; // already down, idle
    this.connected = false;
    (async () => {
      try { await this.disconnect(); } catch { /* zombie: already gone */ }
      this.startRecovery();
    })();
    this.status(reason);
  }

  startRecovery() {
    if (this.recovering) return;
    this.recovering = true;
    this.status('device unplugged — reconnecting…');
    const deadline = Date.now() + 60000;
    const attempt = async () => {
      if (!this.recovering) return;
      if (Date.now() > deadline) {
        this.recovering = false;
        this.status('device still not back — click "Select device…" to retry');
        return;
      }
      try {
        const ports = await navigator.serial.getPorts();
        const port = ports.find((p) => {
          const i = p.getInfo?.() ?? {};
          return i.usbVendorId === 0x1a86 && i.usbProductId === 0x7523;
        });
        if (port) {
          // Short ECHO budget: while the node is still coming back the open
          // or the poll fails fast and the loop just retries.
          await this.openAndVerify(port, 3000);
          this.recovering = false;
          this.status('reconnected');
          return;
        }
      } catch { /* not back yet: retry below */ }
      setTimeout(() => { attempt(); }, 1500);
    };
    setTimeout(attempt, 1000);
  }

  stopRecovery() {
    this.recovering = false;
  }

  // START is gated device-side: the MegaGRRL only accepts it while the user
  // has selected "Live Stream" on its main menu (otherwise it ACKs INACTIVE).
  // Rather than failing instantly, wait for that selection - poll START every
  // 500 ms for up to ~60 s while keeping the link up (ECHO isn't needed; the
  // START poll itself keeps the session warm). The moment the screen is opened
  // on the device, START lands and playback is ready. Surfaces progress via
  // onStatus so the panel can show "select Live Stream on the device".
  async start() {
    if (!this.connected) {
      throw new Error('no MegaGRRL device selected — click "Select device…" first');
    }
    const deadline = Date.now() + 60000;
    for (;;) {
      const a = await this.sendPacket(PKT.START);
      if (a.status === ST.OK) return;
      if (a.status !== ST.INACTIVE) throw new Error(`START failed (status ${a.status})`);
      if (Date.now() > deadline) {
        throw new Error('live mode not selected on the device — open its main ' +
          'menu > "Live Stream", then press Play again');
      }
      this.status('select "Live Stream" on the MegaGRRL, then it will start…');
      await sleep(500);
    }
  }

  async stop() {
    // Port dead (unplugged, reader ended): nothing to stop, and sending
    // would just burn the retry budget on a closed link.
    if (!this.connected || !this.readerActive) return;
    try { await this.sendPacket(PKT.STOP); } catch { /* link may be gone */ }
  }

  async disconnect() {
    await this.stop();
    this.queue.length = 0;
    this.connected = false;
    try { this.writer?.releaseLock(); } catch { /* already gone */ }
    this.writer = null;
    // Cancel the reader BEFORE closing: an active read can make close() fail
    // and leave the port open, which would make the next open() fail with
    // "Failed to open serial port".
    try { await this.reader?.cancel(); } catch { /* already gone */ }
    this.reader = null;
    try { await this.port?.close(); } catch { /* already gone */ }
    this.port = null;
  }

  // ---- bytecode streaming ---------------------------------------------------

  // Queue captured bytecode for delivery. Non-blocking: a consumer task
  // drains the queue stop-and-wait, so the caller (the audio pump) never
  // waits on the serial link. Order is preserved; chunks may split waits.
  feed(bytes) {
    if (!this.connected || bytes.length === 0) return;
    this.queue.push(bytes);
    let len = 0;
    for (const c of this.queue) len += c.length;
    if (len > QUEUE_LIMIT) {
      // The device is not consuming (unplugged / wedged): drop the backlog
      // and flag it — replaying stale bytecode would play the wrong tune.
      this.queue.length = 0;
      this.status('device not consuming — link stalled');
      return;
    }
    this.drain();
  }

  async drain() {
    if (this.sending) return;
    this.sending = true;
    try {
      while (this.queue.length && this.connected) {
        const chunk = this.queue.shift();
        for (let off = 0; off < chunk.length; off += CHUNK) {
          if (!this.connected) break;
          await this.sendPacket(PKT.CMD, chunk.subarray(off, Math.min(off + CHUNK, chunk.length)));
        }
      }
    } catch (e) {
      this.queue.length = 0;
      this.status(String(e.message || e));
      this.connected = false;
    } finally {
      this.sending = false;
    }
  }

  status(detail) {
    if (this.onStatus) this.onStatus(this.connected ? 'up' : 'down', detail);
  }
}