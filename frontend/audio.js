// Audio player: Web Audio playback of BGM/SE tracks.
//
// The engine (in the worker) only tracks channel state and emits events
// (ai5-core `audio.rs`). Web Audio must run on the main thread, so this
// module handles the `{ type: 'audio', events }` messages the worker pushes:
// on a Play event it fetches the track WAV from the pre-extracted `audio/`
// directory (`audio_extract` on MUSIC.ARC / EFFECT.ARC — the 1.8 GB archive
// itself never enters the page), decodes it with `decodeAudioData`, and
// plays it through a per-channel gain node.
//
// Volume and fade gains are already linearised by the engine (0.0-1.0, the
// same curve as C's `get_linear_volume`). BGM loops forever (C:
// `Mix_PlayChannel(ch, chunk, -1)`); SE plays once. After decoding, the
// track length goes back to the engine (`audio_set_duration`) so one-shot
// SE playback can end — C's mixer knows that on its own.

import { OpnaEngine } from './opna.js';

// Channel -> extraction directory (`include/audio.h`: BGM, SE0-2, VOICE0-1).
// Voice channels (4/5) play fan-pack clips instead; see `voiceUrl`.
const CHANNEL_DIRS = ['music', 'effects', 'effects', 'effects'];
const CH_VOICE0 = 4;

// Decoded tracks are 15-65 MB each; keep the cache small.
const MAX_CACHED = 2;

export class AudioPlayer {
  constructor(callEngine) {
    this.callEngine = callEngine;
    this.ctx = null;          // AudioContext, created on first event
    this.gains = [];          // per-channel GainNode
    this.sources = [];        // per-channel AudioBufferSourceNode (null idle)
    this.generations = new Array(6).fill(0); // play generations, cancels stale fetches
    this.cache = new Map();   // url -> AudioBuffer
    // Optional host hook: (url) => clip bytes or null. Voice clips cached
    // in the game-file store answer through it; null falls back to the
    // dev-server /voice route below.
    this.voiceProvider = null;
    // Fan voice overlay toggle (main.js keeps it in sync with the UI and the
    // engine). Off means voice-named tracks are not played.
    this.voiceEnabled = false;
    // Sound engine: 'wav' (default, track files via Web Audio) or 'opna'
    // (YM2608 chip emulation via the wasm OpnaChip; see opna.js). The
    // selector in the UI persists the choice and calls setEngine.
    this.engine = 'wav';
    this.opna = null;        // OpnaEngine instance, created on first use
  }

  // Switch the sound engine. 'opna' stops any WAV sources and starts the
  // chip pump; 'wav' stops the pump and resumes track playback.
  setEngine(engine) {
    this.engine = engine;
    if (engine === 'opna') {
      // The pump needs a running AudioContext; creating/resuming it here is
      // the user gesture (the selector click) that satisfies autoplay policy.
      if (!this.ctx) this.ctx = new AudioContext();
      if (this.ctx.state === 'suspended') this.ctx.resume();
      for (let ch = 0; ch < 6; ch++) this.stopSource(ch);
      if (!this.opna) this.opna = new OpnaEngine();
      this.opna.start(this.ctx);
    } else if (this.opna) {
      this.opna.stop();
    }
  }

  handleEvents(events) {
    for (const ev of events) this.handleEvent(ev);
  }

  handleEvent(ev) {
    // Lazy AudioContext; resume when the browser suspended it (autoplay
    // policy — the page's first click is the user gesture).
    if (!this.ctx) this.ctx = new AudioContext();
    if (this.ctx.state === 'suspended') this.ctx.resume();

    switch (ev.kind) {
      case 'play':   this.play(ev); break;
      case 'stop':   this.stop(ev.channel); break;
      case 'volume': this.setVolume(ev.channel, ev.gain); break;
      case 'fade':   this.fade(ev.channel, ev.gain, ev.ms, ev.stop); break;
      default: console.warn(`[audio] unknown event kind: ${ev.kind}`);
    }
  }

  // A track is a fan voice clip when it arrives on a voice channel (SYS
  // Voice) or when the script names one explicitly — the English TLWiki
  // build plays `VOICE_A/B/C\####.wav` clips through an SE channel, exactly
  // the names oggjack.dll intercepts on Windows by looking for "voice".
  isVoiceTrack(ev) {
    return ev.channel >= CH_VOICE0 || /voice/i.test(ev.name);
  }

  urlFor(ev) {
    // Voice clips play through the /voice route, which normalises the hook's
    // lowercased names (docs/voice-lines.md), on any channel.
    if (this.isVoiceTrack(ev)) return this.voiceUrl(ev.name);
    const dir = CHANNEL_DIRS[ev.channel];
    if (!dir) {
      console.warn(`[audio] channel ${ev.channel} has no track source`);
      return null;
    }
    // Engine names match the archive entries; the extractor wrote them
    // upper-case, and C's archive lookup upper-cases too.
    return `/audio/${dir}/${ev.name.toUpperCase()}`;
  }

  // Fan-pack clips live under uppercase VOICE_* dirs. The file casing varies
  // — VOICE_A/B are all `####.ogg`, but VOICE_C also ships `A###.ogg` /
  // `B###.ogg` — and scripts reference them with that casing, so keep the
  // name as-is (the /voice route matches case-insensitively as a fallback).
  voiceUrl(name) {
    // The voice patch's names may use `\` separators and a `.wav` extension;
    // ai5-sdl2 converts `\` to `/` and swaps `.wav` -> `.ogg` (asset.c:146),
    // matching oggjack.dll's hook. Splice, don't append.
    const norm = name.replace(/\\/g, '/');
    const slash = norm.lastIndexOf('/');
    if (slash < 0) {
      console.warn(`[audio] voice name ${name} has no VOICE_* directory`);
      return null;
    }
    const dir = norm.slice(0, slash).toUpperCase();
    let file = norm.slice(slash + 1);
    const dot = file.lastIndexOf('.');
    if (dot >= 0) file = file.slice(0, dot) + '.ogg';
    else file += '.ogg';
    return `/voice/${dir}/${file}`;
  }

  play(ev) {
    // OPNA mode: the engine emits Windows-version track names, which have no
    // OPNA equivalent until the PC-98 music data is extracted (opna.js). The
    // chip pump renders instead, so track playback is skipped here.
    if (this.engine === 'opna') return;
    // Voice overlay: fan clips (however the script names them) only play
    // while the toggle is on. The engine gates its SYS-Voice path with the
    // same flag; these SE-routed clips are gated here.
    if (this.isVoiceTrack(ev) && !this.voiceEnabled) return;
    const url = this.urlFor(ev);
    if (!url) return;
    const ch = ev.channel;
    // C `channel_play` stops the channel first; bump the generation so an
    // in-flight fetch for the old track is discarded when it lands.
    this.stopSource(ch);
    const gen = ++this.generations[ch];
    this.loadAndStart(ch, url, gen, ch === 0 /* BGM loops */);
  }

  async loadAndStart(ch, url, gen, loop) {
    let buf = this.cache.get(url);
    if (!buf) {
      // Voice clips may come from the game-file cache instead of the
      // server; the host sets voiceProvider for that (see downloader.js).
      let bytes = null;
      if (this.voiceProvider) {
        try {
          bytes = await this.voiceProvider(url);
        } catch (err) {
          console.warn(`[audio] voice provider failed for ${url}: ${err}`);
        }
      }
      if (!bytes) {
        const res = await fetch(url);
        if (!res.ok) {
          // The engine still thinks the track is playing (docs §7 divergence).
          console.warn(`[audio] fetch ${url} failed: ${res.status}`);
          return;
        }
        bytes = await res.arrayBuffer();
      }
      buf = await this.ctx.decodeAudioData(bytes);
      this.cacheSet(url, buf);
    }
    if (this.generations[ch] !== gen) return; // a newer play replaced this one
    const src = this.ctx.createBufferSource();
    src.buffer = buf;
    src.loop = loop;
    src.connect(this.gainFor(ch));
    src.start();
    this.sources[ch] = src;
    // Tell the engine the track length so one-shot SE playback can end.
    this.callEngine('audio_set_duration', [ch, Math.round(buf.duration * 1000)]).catch(() => {});
  }

  stop(ch) {
    this.stopSource(ch);
    this.generations[ch]++; // discard any pending fetch
  }

  stopSource(ch) {
    const src = this.sources[ch];
    if (src) {
      try {
        src.stop();
      } catch {
        /* already ended */
      }
      this.sources[ch] = null;
    }
  }

  gainFor(ch) {
    if (!this.gains[ch]) {
      const g = this.ctx.createGain();
      g.connect(this.ctx.destination);
      this.gains[ch] = g;
    }
    return this.gains[ch];
  }

  setVolume(ch, gain) {
    const g = this.gainFor(ch);
    const now = this.ctx.currentTime;
    g.gain.cancelScheduledValues(now);
    g.gain.setValueAtTime(gain, now);
  }

  fade(ch, gain, ms, stop) {
    const g = this.gainFor(ch);
    const now = this.ctx.currentTime;
    g.gain.cancelScheduledValues(now);
    g.gain.setValueAtTime(g.gain.value, now);
    g.gain.linearRampToValueAtTime(gain, now + ms / 1000);
    if (stop) {
      // C: the fade ending stops the channel. Guard against a newer play
      // starting inside the fade window.
      const gen = this.generations[ch];
      setTimeout(() => {
        if (this.generations[ch] === gen) this.stopSource(ch);
      }, ms);
    }
  }

  cacheSet(url, buf) {
    if (this.cache.size >= MAX_CACHED) {
      const oldest = this.cache.keys().next().value;
      this.cache.delete(oldest);
    }
    this.cache.set(url, buf);
  }
}