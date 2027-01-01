// The page's single MegaGRRL serial link, shared by every hardware-passthrough
// source (the Audio panel's engine music and the M86 player's module playback).
//
// Device selection is its own step, bound to a "Select device…" button:
// `selectDevice()` runs the WebSerial picker (needs a user gesture), opens the
// port and verifies it with ECHO — nothing else. Sources then take turns
// OWNING an already-selected link:
//
//   * `acquire(owner)` — START the session for `owner` (idempotent:
//     PROTOCOL.md §4.1 stop -> reset chips -> clear stream -> start), so a new
//     owner always begins from a clean chip state. Requires a device to have
//     been selected first; it never pops the picker itself. The previous
//     owner's `onStandDown` fires first, so its capture stops before the
//     device resets.
//   * `release(owner)` — a no-op unless `owner` currently owns the link (a
//     stood-down source must not close the link out from under its thief);
//     otherwise STOP, but keep the port open so the device stays selected.
//   * `feed(owner, bytes)` — bytecode from the owner only; anything else is
//     dropped (a source that was just stood down may still have a block in
//     flight, and its registers must not reach the device).
//   * Link status (`onStatus`) routes to whoever owns the link.
//
// The port stays open until "Select device…" is clicked again (or the device
// is unplugged), so re-enabling a panel never re-prompts.

import { MegaGRRL } from './megagrrl.js';

const LABELS = { engine: 'Audio panel', m86: 'M86 player' };

class HWLink {
  constructor() {
    this.hw = new MegaGRRL();
    this.owner = null;             // owner name, or null when the link is free
    this.handlers = new Map();     // owner -> { onStatus?, onStandDown? }
    this.releasing = null;         // in-flight STOP promise
  }

  // Register a source's callbacks. Idempotent; safe to call on every enable.
  register(owner, handlers) {
    this.handlers.set(owner, handlers);
  }

  label(owner) {
    return LABELS[owner] ?? owner;
  }

  // Route link status to one source's onStatus (bound at acquire time, so a
  // stood-down source stops receiving status the moment it loses the link).
  _routeStatus(owner) {
    return (state, detail) => {
      const h = this.handlers.get(owner);
      if (h && h.onStatus) h.onStatus(state, detail);
    };
  }

  // Dedicated device picker — bound to the "Select device…" button (a user
  // gesture, which WebSerial's requestPort requires). Selecting only opens
  // and verifies the link (ECHO); it does NOT start playback or take
  // ownership. Clicking it again while a device is selected disconnects.
  async selectDevice() {
    if (this.releasing) await this.releasing.catch(() => {});
    if (this.hw.connected) {
      await this.hw.disconnect();
      this.hw.onStatus = null;
      this.owner = null; // disconnecting drops ownership too
      return 'disconnected';
    }
    // A link that died under its owner (unplug, zombie teardown, failed
    // auto-reconnect) leaves the owner set but useless — "already has the
    // device" would be a lie and would brick the button. Stand the stale
    // owner down silently; the panel's toggle stays checked, and its handler
    // re-acquires right after this select completes.
    if (this.owner && !this.hw.connected) this.owner = null;
    if (this.owner) throw new Error(`the ${this.label(this.owner)} panel already has the device`);
    this.hw.onStatus = null; // no owner yet; the button reports the result itself
    await this.hw.select();
    return 'selected';
  }

  async acquire(owner) {
    // Don't race our own recent release (toggle off, then straight back on).
    if (this.releasing) await this.releasing.catch(() => {});
    // Hand-over: the current owner stands down before the chips reset.
    if (this.owner && this.owner !== owner) {
      const prev = this.handlers.get(this.owner);
      this.owner = null;
      if (prev && prev.onStandDown) prev.onStandDown(owner);
    }
    // Routing is explicit: a device must already be selected via the
    // "Select device…" button. Never pop the picker from here — the old
    // implicit flow made "checked but never connected" silently fall back
    // to the speakers.
    if (!this.hw.connected) {
      throw new Error('no MegaGRRL device selected — click "Select device…" first');
    }
    this.hw.onStatus = this._routeStatus(owner);
    try {
      await this.hw.start(); // idempotent: resets the chips and clears the stream
    } catch (e) {
      this.hw.onStatus = null;
      throw e;
    }
    this.owner = owner;
    // Confirm the clean start to the owner. Without this, a status emitted
    // during start()'s INACTIVE wait ("select Live Stream on the device…")
    // would linger on the panel even after the session came up — the link
    // connects in selectDevice() now, before any owner exists to hear it.
    this.hw.status('connected');
  }

  // Give up ownership: stop playback but KEEP the port open, so the device
  // stays selected for the next enable (selection lives on its own button).
  release(owner) {
    if (this.owner !== owner) return Promise.resolve(); // stolen or never owned
    this.owner = null;
    this.hw.onStatus = null;
    this.releasing = this.hw.stop().finally(() => { this.releasing = null; });
    return this.releasing;
  }

  // Stop the owner's session WITHOUT releasing the port or ownership: send
  // STOP so the device halts the driver and resets its chips — otherwise the
  // last note written to the YM2608 rings forever after a local Stop. A later
  // acquire() re-STARTs idempotently (PROTOCOL.md §4.1), so Play just works.
  stopPlayback(owner) {
    if (this.owner !== owner) return Promise.resolve();
    return this.hw.stop().catch(() => {});
  }

  // Queue captured bytecode. Only the current owner's bytes get through.
  feed(owner, bytes) {
    if (this.owner !== owner || !this.hw.connected) return;
    this.hw.feed(bytes);
  }

  // Bytecode queued on the link for delivery (0 when idle/disconnected).
  // Fast producers (the hw race) pace their lookahead against this.
  bufferedBytes() {
    return this.hw.bufferedBytes();
  }

  get connected() {
    return this.hw.connected;
  }
}

export const hwLink = new HWLink();

// Debug hook for the passthrough tempo investigation (see megagrrl.js
// FEED_STATS_ON): set `window.__mgFeedStats = true` before Play to arm a
// per-packet delivery trace, then call `window.__mgFeed()` any time for a
// snapshot (delivered bytes/s, FULL/RTT counters, host-queue depth, recent
// samples). A rate sagging below R with `pendingBytes` draining is the
// data-gated slow-playback signature.
if (typeof window !== 'undefined') window.__mgFeed = () => hwLink.hw.feedStats();
