// The page's single MegaGRRL serial link, shared by every hardware-passthrough
// source (the Audio panel's engine music and the M86 player's module playback).
//
// A WebSerial port can only be open once: two independent clients would each
// call requestPort()+open() on the same device, and the second open() fails
// with "Failed to open serial port". Instead, sources register and take turns
// OWNING the link:
//
//   * `acquire(owner)` — call it synchronously from the checkbox change event
//     (that is the user gesture WebSerial's requestPort needs). If the link is
//     already up it is reused — no second picker, no second open(). START is
//     idempotent (PROTOCOL.md §4.1: stop -> reset chips -> clear stream ->
//     start), so a new owner always begins from a clean chip state. The
//     previous owner's `onStandDown` fires first, so its capture stops before
//     the device resets.
//   * `release(owner)` — a no-op unless `owner` currently owns the link (a
//     stood-down source must not close the link out from under its thief);
//     otherwise STOP + close.
//   * `feed(owner, bytes)` — bytecode from the owner only; anything else is
//     dropped (a source that was just stood down may still have a block in
//     flight, and its registers must not reach the device).
//   * Link status (`onStatus`) routes to whoever owns the link.
//
// The link closes on the last release, so the device is free for other tools
// and a later acquire asks for the port again.

import { MegaGRRL } from './megagrrl.js';

const LABELS = { engine: 'Audio panel', m86: 'M86 player' };

class HWLink {
  constructor() {
    this.hw = new MegaGRRL();
    this.owner = null;             // owner name, or null when the link is free
    this.handlers = new Map();     // owner -> { onStatus?, onStandDown? }
    this.connecting = null;        // in-flight connect promise (guards races)
    this.releasing = null;         // in-flight disconnect promise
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

  async acquire(owner) {
    // Don't race our own recent release (toggle off, then straight back on).
    if (this.releasing) await this.releasing.catch(() => {});
    // Don't double-request the port while another source is still connecting.
    if (this.connecting) await this.connecting.catch(() => {});
    // Hand-over: the current owner stands down before the chips reset.
    if (this.owner && this.owner !== owner) {
      const prev = this.handlers.get(this.owner);
      this.owner = null;
      if (prev && prev.onStandDown) prev.onStandDown(owner);
    }
    this.hw.onStatus = this._routeStatus(owner);
    if (!this.hw.connected) {
      this.connecting = this.hw.connect().finally(() => { this.connecting = null; });
      await this.connecting;
    }
    try {
      await this.hw.start(); // idempotent: resets the chips and clears the stream
    } catch (e) {
      await this.hw.disconnect().catch(() => {});
      throw e;
    }
    this.owner = owner;
  }

  // Give up ownership. Returns the disconnect promise (optional to await).
  release(owner) {
    if (this.owner !== owner) return Promise.resolve(); // stolen or never owned
    this.owner = null;
    this.hw.onStatus = null;
    this.releasing = this.hw.disconnect().finally(() => { this.releasing = null; });
    return this.releasing;
  }

  // Queue captured bytecode. Only the current owner's bytes get through.
  feed(owner, bytes) {
    if (this.owner !== owner || !this.hw.connected) return;
    this.hw.feed(bytes);
  }

  get connected() {
    return this.hw.connected;
  }
}

export const hwLink = new HWLink();
