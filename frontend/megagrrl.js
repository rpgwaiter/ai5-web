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
// Open options. `flowControl: "none"` is deliberate: a previous session (or
// tool) can leave the CRTSCTS flag set on the tty, and with CTS floating LOW
// on this board that gates TX forever — writes vanish into a buffer that
// never drains, close() hangs on the blocked writer, and the port stays
// wedged (the "device has been lost" era). Asking for "none" explicitly
// clears the flag where the browser supports the option; WebIDL ignores
// unknown dictionary members, so browsers whose SerialOptions lack
// flowControl simply do the plain open.
const OPEN_OPTS = { baudRate: BAUD, flowControl: 'none' };

// Chromium-based browsers on Linux: builds compiled against glibc >= 2.42
// headers silently mis-program the UART for WebSerial. glibc 2.42 redefined
// the Bxxx macros from legacy termios constants (B921600 = 0o10007) to
// literal baud values (B921600 = 921600), and Chromium's
// BitrateToSpeedConstant() ORs that literal straight into c_cflag — verified
// via strace + post-open termios dump: requesting 921600 lands the wire at
// 19200/9600, the device hears garbage and never ACKs. Flathub's
// ungoogled-chromium is affected (SDK 26.08, no distro patch); patched distro
// builds (Arch carries glibc-2.42-baud-rate-fix.patch) and vendor binaries
// built on older sysroots may work. Firefox >= 151 (Rust implementation) is
// unaffected — verified end-to-end at 921600. This only shapes the failure
// message; we never hard-gate on UA, so Chromium builds that do work keep
// working.
function linuxChromiumUA() {
  const ua = navigator.userAgent || '';
  return /Linux/.test(ua) && /Chrome\/\d/.test(ua);
}

const PKT = { ECHO: 0x01, CMD: 0x02, START: 0x03, STOP: 0x04 };
const ST = { OK: 0, CRC: 1, BIG: 2, FULL: 3, TIMEOUT: 4, BADTYPE: 5, INACTIVE: 6 };
const CHUNK = 480;            // < 512 max payload (verified)
const ACK_TIMEOUT = 4000;
const SEND_TRIES = 5;
// FULL is flow control, not a link error: the device ring (40 KB) accepts a
// 480 B packet only once the driver has consumed ~480 B, and music bytecode
// drains slowly (measured worst stretch < 480 B over the six real tracks:
// ~1.1 s; average densities 950–2900 B/s). So a FULL retry must NOT spend
// the SEND_TRIES error budget — 5 FULL tries free only ~280 B, which can
// never unblock a full ring, and the resulting throw tears the link down
// ~1 s into playback (the Firefox underrun bug; Chromium's baud bug merely
// throttles the feed enough to hide it). FULL_TRIES is a wedge detector only:
// ~2 min at 50 ms backoff, ~100x the worst measured legitimate stall.
const FULL_TRIES = 2400;
const QUEUE_LIMIT = 1 << 20;  // 1 MiB of bytecode; overflow => link is dead

// Wire tracing (debug aid): with `window.__mgTrace = true` set in the
// console before selecting a device, every byte written/read on the serial
// link is logged as hex. Helps tell "device never got my bytes" from "device
// answered but I parsed it wrong" from "baud mismatch garbage".
const TRACE = () => typeof window !== 'undefined' && window.__mgTrace === true;
// Feed telemetry (debug aid): `window.__mgFeedStats = true` before Play arms a
// per-packet delivery trace on the link; `window.__mgFeed()` (installed by
// hw-link.js) returns a live snapshot. Root-causes the "passthrough plays 5-10%
// slow" report: the device plays data-gated when its ring starves (the chip
// holds its last state through a stall, so notes sustain longer and the tempo
// drops while pitch stays correct). If that is what is heard, delivered bytes/s
// must sit below the song's consumption rate R (~2727 B/s avg, 4053 peak over
// the real tracks) and the host queue drains toward zero. See TODO.md "tempo".
const FEED_STATS_ON = () => typeof window !== 'undefined' && window.__mgFeedStats === true;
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
    this.pendingBytes = 0;    // running total of queued chunk lengths
    this.epoch = 0;           // queue generation: bumped by clearQueue; an
                              // in-flight drain aborts and hands off to a
                              // fresh drain for the new generation
    this.sending = false;     // consumer task in flight
    this.connected = false;
    this.selecting = false;    // a select() is in flight (guards double-clicks)
    this.recovering = false;   // auto-reconnect after a USB drop is running
    this.strayBytes = 0;       // reader saw bytes that never formed an ACK
    this.lastAckAt = 0;        // ms of the last valid ACK (heartbeat liveness)
    this.heartbeat = null;     // zombie-link detector interval handle
    // Optional status callback: (state, detail) for the UI diag line.
    this.onStatus = null;
    // Feed telemetry (debug aid; see FEED_STATS_ON). `bytes` counts CMD payload
    // bytes the device has ACKed OK — actually delivered, not just queued.
    // `t0` is the ms of the first delivered CMD byte of the session (reset by
    // start()). `samples` is a per-packet {t,bytes,pending,fulls} trace, only
    // recorded while window.__mgFeedStats is set; bounded, newest last.
    this.deliveryStats = { t0: 0, bytes: 0, fulls: 0, errRetries: 0, rttSum: 0, rttN: 0, rttMax: 0, samples: [] };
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
      let readErr = null;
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
                this.lastAckAt = Date.now(); // any ACK proves the link is live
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
        // Port closed / reader cancelled / device lost — fall through to cleanup.
        if (TRACE()) console.warn('[mg-wire] reader error:', e);
        readErr = e;
      } finally {
        this.readerActive = false;
        // A reader that ends while the link is supposed to be up means the
        // USB side went away (unplug / bus drop): tear down and reconnect.
        // Carry Chrome's own wording when it gives one ("The device has
        // been lost.") so the panel shows what actually happened.
        if (this.connected) {
          this.onLinkLost(readErr?.message ? `link lost (${readErr.message})` : 'link lost');
        }
      }
    })();
  }

  // `stale` (optional): a predicate the caller uses to retire this send —
  // when it fires the packet is NOT (re)written and sendPacket resolves
  // null instead of an ACK. Only the drain task passes it, so a song swap
  // mid-FULL-retry can't keep pushing the previous song's bytes into the
  // device START has just reset.
  async sendPacket(type, payload, { timeout = ACK_TIMEOUT, tries = SEND_TRIES, stale = null } = {}) {
    const pkt = packet(type, payload);
    let i = 0;   // error retries spent (no ACK / stale / CRC)
    let full = 0; // FULL retries — flow control, separate budget (see FULL_TRIES)
    for (;;) {
      if (stale?.()) return null;
      const ackP = this.waitForAck(timeout); // arm BEFORE writing
      const writeAt = performance.now();
      await this.writer.write(pkt);
      const ack = await ackP;
      if (!ack || ack.type !== type) { // no ACK / stale -> retry (error budget)
        this.deliveryStats.errRetries++;
        if (++i >= tries) break;
        continue;
      }
      if (ack.status === ST.FULL) {
        // Device ring full: back off and resend the same packet. This is the
        // driver catching up, not a failure — keep the error budget intact.
        this.deliveryStats.fulls++;
        if (++full >= FULL_TRIES) break;
        await sleep(50);
        continue;
      }
      if (type === PKT.CMD) this._feedDelivered(payload.length, performance.now() - writeAt);
      return ack;
    }
    throw new Error(full >= FULL_TRIES
      ? `type 0x${type.toString(16)}: device ring full for ${Math.round((FULL_TRIES * 50) / 1000)}s — not draining`
      : `type 0x${type.toString(16)} failed after ${tries} tries`);
  }

  // ---- feed telemetry (debug aid; see FEED_STATS_ON) ----------------------
  //
  // Counters are always kept (a few adds per packet); the per-packet sample
  // trace is only recorded while window.__mgFeedStats is set, so a production
  // page pays ~nothing. feedStats() snapshots everything for the console.

  _feedReset() {
    this.deliveryStats = { t0: 0, bytes: 0, fulls: 0, errRetries: 0, rttSum: 0, rttN: 0, rttMax: 0, samples: [] };
  }

  // One CMD packet ACKed OK: it and its payload reached the device. `rttMs` is
  // that successful write's latency. Records a sample when tracing is armed.
  _feedDelivered(nBytes, rttMs) {
    const f = this.deliveryStats;
    const now = performance.now();
    if (!f.t0) f.t0 = now;
    f.bytes += nBytes;
    f.rttSum += rttMs; f.rttN++;
    if (rttMs > f.rttMax) f.rttMax = rttMs;
    if (FEED_STATS_ON()) {
      f.samples.push({ t: +((now - f.t0) / 1000).toFixed(3), bytes: f.bytes, pending: this.pendingBytes, fulls: f.fulls });
      if (f.samples.length > 4000) f.samples.splice(0, 2000); // ~5 min of packets
    }
  }

  // Snapshot for `window.__mgFeed()`. `avgRateBps` is the session-wide average
  // delivered B/s; for the instantaneous rate take consecutive `recent`
  // samples (Δbytes/Δt) and watch `pendingBytes`: a queue draining toward zero
  // while the rate sags below R is the data-gated (slow) playback signature.
  feedStats() {
    const f = this.deliveryStats;
    const el = f.t0 ? (performance.now() - f.t0) / 1000 : 0;
    return {
      elapsedSec: +el.toFixed(2),
      deliveredBytes: f.bytes,
      avgRateBps: el ? Math.round(f.bytes / el) : 0,
      fulls: f.fulls,
      errRetries: f.errRetries,
      avgAckRttMs: f.rttN ? +(f.rttSum / f.rttN).toFixed(2) : 0,
      maxAckRttMs: Math.round(f.rttMax),
      pendingBytes: this.pendingBytes,
      sampleCount: f.samples.length,
      recent: f.samples.slice(-12),
      // Full (bounded) per-packet trace, live by reference: consecutive entries
      // give the windowed delivery rate (Δbytes/Δt) across the whole session.
      samples: f.samples,
    };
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
      // A manual select supersedes any auto-reconnect in flight.
      this.stopRecovery();
      // Open the picker FIRST, before touching any old port: requestPort()
      // needs the click's transient user activation, and tearing a zombie
      // port down first (STOP retries alone can burn ~20 s) can outlive that
      // window — Chrome then rejects the call and the click looks like it
      // never happened. Picker-first also means the dialog answers instantly,
      // which is what the button promises.
      let port;
      let viaGranted = false;
      try {
        port = await navigator.serial.requestPort({
          filters: [{ usbVendorId: 0x1a86, usbProductId: 0x7523 }], // CH340G
        });
      } catch (e) {
        const msg = String(e?.message ?? e);
        if (/No port selected/i.test(msg)) {
          // The picker closed without handing us a port. Users report this
          // even when they DID click the device: a stale USB list after an
          // unplug/replug, or a selection Chrome dropped, surfaces as this
          // same rejection. Before giving up, reuse the port this origin was
          // already granted — that needs no gesture and no picker, so the
          // click still ends in a connected device.
          console.warn('[megagrrl] device picker dismissed — falling back to the granted port', e);
          port = await this.grantedCh340();
          if (!port) {
            throw new Error('device picker dismissed — click "Select device…", ' +
              'then pick the CH340 "USB Serial" device in the dialog');
          }
          viaGranted = true;
        } else if (/user gesture/i.test(msg)) {
          // Transient activation lapsed (the page was busy between the click
          // and requestPort): the click was real, just too old for Chrome.
          throw new Error('the browser dropped the device picker (it must open ' +
            'right after a click) — click "Select device…" again');
        } else {
          throw e;
        }
      }
      // Only now tear down anything half-open from a previous session (a
      // port that was opened but never answered ECHO, or whose reader died):
      // a locked or zombie port would make open() fail with "already open".
      if (this.port || this.readerActive) {
        try { await this.disconnect(); } catch { /* zombie: already gone */ }
      }
      await this.openAndVerify(port);
      if (viaGranted) {
        console.warn('[megagrrl] reconnected via the previously granted port (picker skipped)');
      }
    } finally {
      this.selecting = false;
    }
  }

  // An already-granted CH340 (selected in an earlier session): attached and
  // usable without the picker or a user gesture. Null when none is granted.
  async grantedCh340() {
    try {
      const ports = await navigator.serial.getPorts();
      for (const p of ports) {
        const i = p.getInfo?.() ?? {};
        if (i.usbVendorId === 0x1a86 && i.usbProductId === 0x7523) return p;
      }
      return null;
    } catch {
      return null;
    }
  }

  // Another granted CH340 handle for the same device. Chrome can hand out a
  // SerialPort object that went stale when the USB device dropped: open() on
  // it fails forever, while a handle from getPorts() (built against the live
  // USB state) still works. Returns one that isn't `except`, or null.
  async _freshCh340(except) {
    try {
      const ports = await navigator.serial.getPorts();
      for (const p of ports) {
        if (p === except) continue;
        const i = p.getInfo?.() ?? {};
        if (i.usbVendorId === 0x1a86 && i.usbProductId === 0x7523) return p;
      }
    } catch { /* getPorts unavailable */ }
    return null;
  }

  // Drop a dead handle's grant (best effort). The device itself is fine —
  // this only clears Chrome's unusable cached entry so the next select
  // starts from a clean grant instead of a zombie.
  async _forgetPort(port) {
    try { await port?.forget?.(); } catch { /* already gone */ }
  }

  // Open a chosen port and verify it with ECHO (budget ms). Shared by the
  // picker flow and the USB-drop auto-reconnect, which reuses the already
  // granted port from getPorts() — so reconnecting after a replug needs no
  // user gesture. Assigns this.port on success; on failure releases whatever
  // was opened and throws. `allowForget` (default true) permits dropping a
  // dead handle's grant when no fresh one exists — the recovery loop passes
  // false so an unplug/replug never kills the gesture-free auto-reconnect.
  async openAndVerify(port, echoBudgetMs = 25000, allowForget = true) {
    // `recovery` callers pass allowForget=false: a failed open there must
    // NOT forget the grant, or an unplug/replug would kill auto-reconnect
    // (the grant is what makes the reconnect gesture-free). The manual
    // select flow may forget — it can always re-pick afterwards.
    let opened;
    try {
      await port.open(OPEN_OPTS);
      opened = port;
    } catch (e) {
      const msg = String(e?.message ?? e);
      console.error('[megagrrl] port open failed', e);
      if (/already open/i.test(msg)) {
        // The grant is fine; ANOTHER tab/window (or a previous page load)
        // legitimately holds the device open. Retrying here can't help.
        throw new Error(`the serial port is already open (${msg}) — close the ` +
          `other tab/window that has the MegaGRRL connected, then retry`);
      }
      // Zombie handle: the USB device dropped at some point and Chrome's
      // cached SerialPort for it is dead — open() on it fails forever even
      // though the device itself answers fine (verified: the board ACKs ECHO
      // in ms while a stale page handle stays unopenable). Try a fresh
      // handle from the granted list — same device, built against the live
      // USB state — before giving up on this one.
      let healed = null;
      for (let i = 0; i < 2 && !healed; i++) {
        const fresh = await this._freshCh340(port);
        if (!fresh) break;
        try {
          await fresh.open(OPEN_OPTS);
          healed = fresh;
        } catch (e2) {
          console.warn('[megagrrl] fresh-handle open failed', e2);
        }
      }
      if (!healed) {
        if (allowForget) {
          // No fresh handle exists: drop the dead grant so the next select
          // (or a page reload) starts from a clean state instead of
          // re-hitting the zombie, and say exactly what to do.
          await this._forgetPort(port);
          throw new Error(`the browser's handle for this device went stale after ` +
            `the disconnect (${msg}) — reload the page (F5), then click ` +
            `"Select device…" again; the grant survives the reload`);
        }
        // Recovery path: keep the grant, throw, and let the retry loop try
        // again — a replug brings a live handle back through getPorts().
        throw new Error(`cannot open the serial port yet (${msg}) — retrying`);
      }
      opened = healed;
      console.warn('[megagrrl] stale port handle healed via a fresh granted handle');
    }
    // Deliberately NOT touching DTR/RTS after open: on this board's classic
    // two-transistor auto-reset circuit, Chrome's post-open state (both
    // lines asserted) is harmless, but driving them to DIFFERENT levels —
    // e.g. parking RTS low — is exactly the combination that holds the
    // ESP32 in reset and would silence ECHO for the whole session. Same
    // rule as the CLI tools (PROTOCOL.md): open the port, leave lines alone.
    this.port = opened;
    this.writer = opened.writable.getWriter();
    this.strayBytes = 0;
    this.startReader();
    if (TRACE()) console.log('[mg-wire] port open, polling ECHO at', BAUD);
    const deadline = Date.now() + echoBudgetMs;
    let tries = 0;
    let stray = 0; // bytes the reader saw that never formed a valid ACK
    try {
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
          this.lastAckAt = Date.now();
          this.startHeartbeat();
          return;
        }
        await sleep(300);
      }
    } catch (e) {
      // The device vanished mid-verification (write threw NetworkError):
      // release the half-open port — a dangling opened port with a writer
      // lock would make the next open() fail with "already open".
      await this.disconnect().catch(() => {});
      throw e;
    }
    // ECHO never answered: release the port so a retry can re-open it
    // (an open-but-dead port would fail the next open() with "Failed to open").
    await this.disconnect();
    const hint = linuxChromiumUA()
      ? ' — note: this Chromium build on Linux likely has the glibc >= 2.42 ' +
        'baud bug (921600 requested, wire lands at 19200/9600, device silent). ' +
        'Firefox 151+ is the supported browser and is verified working.'
      : '';
    throw new Error(stray > 32
      ? `device never answered ECHO — link garbled: ${stray} stray bytes on RX, ` +
        'suspect an RX baud mismatch on this end (device side is answering fine)' + hint
      : 'device never answered ECHO — power-cycle it, then retry' + hint);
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
    this.stopHeartbeat();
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
          // or the poll fails fast and the loop just retries. allowForget=
          // false: a failed open here must never drop the grant, or the
          // replug that follows could no longer auto-reconnect.
          await this.openAndVerify(port, 3000, false);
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

  // Zombie-link detection: a dead USB instance can leave Chrome's port open
  // with writes vanishing and NO reader-end / disconnect event — the page
  // would then wait on ACKs that never come while the device keeps playing
  // its ring buffer. While connected, fire an ECHO every 3 s (the device
  // answers in ~5 ms); on ACK silence >8 s, send one probe ECHO and watch
  // for ANY ACK for 2 s (throttled background tabs stay safe: the probe,
  // not the cadence, decides). No ACK to the probe = zombie -> link loss
  // and reconnect.
  startHeartbeat() {
    this.stopHeartbeat();
    this.heartbeat = setInterval(async () => {
      if (!this.connected) { this.stopHeartbeat(); return; }
      try {
        if (Date.now() - this.lastAckAt > 8000) {
          await this.writer?.write(packet(PKT.ECHO, new Uint8Array(0)));
          const t = Date.now();
          for (let i = 0; i < 20 && this.connected; i++) {
            if (this.lastAckAt > t) break; // any ACK since the probe = alive
            await new Promise((r) => setTimeout(r, 100));
          }
          if (!this.connected) return;
          if (this.lastAckAt > t) return;
          this.stopHeartbeat();
          this.onLinkLost('link unresponsive — reconnecting…');
          return;
        }
        // Idle link (no recent ACK): elicit one. Traffic already flowing
        // (recent ACKs) needs no probe and must not perturb the sender.
        if (Date.now() - this.lastAckAt > 2500) {
          await this.writer?.write(packet(PKT.ECHO, new Uint8Array(0)));
        }
      } catch { /* link gone; reader/disconnect events handle it */ }
    }, 3000);
  }

  stopHeartbeat() {
    if (this.heartbeat) { clearInterval(this.heartbeat); this.heartbeat = null; }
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
    // Session boundary: discard any undelivered bytecode from the previous
    // session. START resets the device's chips and ring, so stale bytes
    // delivered afterwards would land on a blank chip — the old song's tail
    // without its patch/volume setup, i.e. most instruments silent (the
    // song-swap bug). The in-flight drain task aborts at its next epoch
    // check (mid-packet FULL retries included); at most the one packet
    // already on the wire can still land, and the device's ring reset drops
    // it if the driver hasn't consumed it yet.
    this.clearQueue();
    this._feedReset(); // fresh session: new delivery stats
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
    // Session boundary: the queued bytecode belongs to the session that just
    // ended. STOP resets the device's chips, so delivering it afterwards
    // would write the old song's tail onto a blank chip.
    this.clearQueue();
    try { await this.sendPacket(PKT.STOP); } catch { /* link may be gone */ }
  }

  // Drop undelivered bytecode (session boundary: start/stop/disconnect, or
  // the stall backstop). The epoch bump aborts any in-flight drain task at
  // its next check — including mid-packet FULL retries — so a wedged-device
  // drain can't keep re-writing the old session's bytes after the device has
  // been reset. If the queue is refilled (a new session), the aborted task
  // hands off to a fresh drain instead of stranding the bytes.
  clearQueue() {
    this.queue.length = 0;
    this.pendingBytes = 0;
    this.epoch++;
  }

  async disconnect() {
    this.stopHeartbeat();
    await this.stop();
    this.clearQueue();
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
    this.pendingBytes += bytes.length;
    if (this.pendingBytes > QUEUE_LIMIT) {
      // The device is not consuming (unplugged / wedged): drop the backlog
      // and flag it — replaying stale bytecode would play the wrong tune.
      this.clearQueue();
      this.status('device not consuming — link stalled');
      return;
    }
    this.drain();
  }

  // Bytecode queued for delivery (the packet currently on the wire aside).
  // Feeders pace themselves against this so a fast producer can't run away
  // from the device's consumption rate (the hw race's lookahead cap).
  bufferedBytes() {
    return this.pendingBytes;
  }

  async drain() {
    if (this.sending) return;
    this.sending = true;
    // This task belongs to the queue generation it started in. clearQueue()
    // (session boundary, stall backstop) bumps the epoch: the task then
    // stops writing — including aborting a FULL-retry send mid-packet —
    // and hands off below if a newer generation has queued work.
    const epoch = this.epoch;
    const stale = () => this.epoch !== epoch;
    try {
      while (this.queue.length && this.connected && !stale()) {
        const chunk = this.queue.shift();
        this.pendingBytes -= chunk.length;
        for (let off = 0; off < chunk.length; off += CHUNK) {
          if (!this.connected || stale()) break;
          await this.sendPacket(PKT.CMD, chunk.subarray(off, Math.min(off + CHUNK, chunk.length)), { stale });
          if (stale()) break;
        }
      }
    } catch (e) {
      this.clearQueue();
      // A write/ACK failure mid-stream means the link is gone (unplug, bus
      // drop, zombie link): tear down and auto-reconnect. Flipping
      // `connected` here instead would strand the port AND win the race
      // against the port's disconnect event — onLinkLost() would then see
      // "already down, idle" and skip recovery entirely (the stranded-link
      // bug that left "The device has been lost" stuck on the panel).
      this.onLinkLost(String(e?.message ?? e));
    } finally {
      this.sending = false;
    }
    // Handoff: a newer generation queued work while we were sending — its
    // feed() calls were rejected by the `sending` guard above. Pick it up
    // now, or the bytes sit until the next feed().
    if (this.connected && this.epoch !== epoch && this.queue.length) this.drain();
  }

  status(detail) {
    if (this.onStatus) this.onStatus(this.connected ? 'up' : 'down', detail);
  }
}