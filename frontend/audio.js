// Audio event router and byte provider.
//
// Playback itself is in-engine now (TODO "VGM"): the worker's wasm mixer
// holds the YM2608 music stream, the in-engine-decoded SE clips and the
// pushed voice PCM, and the main-thread pump (opna.js) plays the mixed
// output. The engine applies everything it can from the VM's audio events
// itself (`drain_audio_events`); what reaches this module are only the
// Play events whose data the page must supply:
//
//   BGM   (channel 0): fetch the VGM rip named by vgm-map.json and load it
//   SE    (channels 1-3): `SFX\...` clips are fetched from /sfx and
//         registered; `SE##.WAV` names resolve from EFFECT.ARC in-engine
//   voice (channels 4-5): decode the fan-pack OGG and push the PCM
//
// Stop/volume/fade events never arrive here — the engine applied them.
// Volume/fade gains from the game map onto the mixer's per-source gains;
// the UI's per-source sliders call `setGain`.

const CH_VOICE0 = 4;

export class AudioPlayer {
  constructor(callEngine) {
    this.callEngine = callEngine;
    this.ctx = null;           // AudioContext for OGG decoding only
    this.voicePcm = new Map(); // name -> { pcm: Int16Array, rate }
    this.sfxReady = new Set(); // SFX names already registered in-engine
    this.m86MapPromise = null;
    this.kitCache = null;
    this.gainsPromise = null;  // per-rip loudness calibration (vgm-gains.json)
    this.lastBgm = null;       // last successful BGM load, for the diag readout
    this.lastBgmErr = null;    // last BGM failure reason, ditto
    // Optional host hook: (url) => clip bytes or null. Voice clips cached
    // in the game-file store answer through it; null falls back to the
    // dev-server /voice route.
    this.voiceProvider = null;
    // Fan voice overlay toggle (main.js keeps it in sync with the UI and the
    // engine's SYS-Voice gate).
    this.voiceEnabled = false;
  }

  async handleEvents(events) {
    for (const ev of events) {
      try {
        await this.handleEvent(ev);
      } catch (err) {
        console.warn(`[audio] ${ev.kind} ch${ev.channel} ${ev.name ?? ''}: ${err}`);
      }
    }
  }

  async handleEvent(ev) {
    if (ev.kind !== 'play') return; // engine applied stop/volume/fade itself
    this.traceMedia(ev);
    if (ev.channel === 0) return this.playBgm(ev.name);
    if (ev.channel >= CH_VOICE0 || /voice/i.test(ev.name)) return this.playVoice(ev.name);
    return this.playSe(ev.channel, ev.name);
  }

  // ---- BGM: VGM rip through the engine's YM2608 emulation ----

  // Trace every media request so unmapped tracks (e.g. the main menu) are
  // visible in the console instead of failing silently.
  traceMedia(ev) {
    const line = `[audio] media ch=${ev.channel} name=${JSON.stringify(ev.name)}`;
    this.lastMedia = line;
    console.log(line);
  }

  async playBgm(name) {
    // Fully native: the M86 module is the music source (scripts -> name ->
    // module -> pmd interpreter -> OPNA chip). No pre-converted rips at
    // runtime; tracks without a module stay silent, as documented.
    const map = await this.m86Map();
    const mod = map[String(name).toUpperCase()];
    if (!mod) {
      this.lastBgmErr = `no module mapped for ${name}`;
      // Warn once per unmapped name: BGM play events can repeat (menu loops),
      // and a per-event warn spams the console for a documented, silent state.
      this._noModuleWarned ??= new Set();
      if (!this._noModuleWarned.has(name)) {
        this._noModuleWarned.add(name);
        console.warn(`[audio] no M86 module for ${name}; music silent`);
      }
      return;
    }
    this.lastBgm = `${name} -> ${mod}`;
    this.lastBgmErr = null;
    const loaded = await this.loadModule(String(name).toUpperCase());
    if (!loaded) return;
    // Loudness calibration measured against the known-good recordings.
    const gains = await this.vgmGains();
    await this.callEngine('mixer_set_music_gain', [gains[String(name).toUpperCase()] ?? 1]);
    // The M86 player tool's channel mixer also tunes the in-game chip; apply
    // the stored per-channel levels so the game matches what the tool shows.
    await this.applyChannelGains();
    // NOTE: no per-track FM patch table is applied. The M86 modules carry
    // their authentic patch data (the tone table the PLAY6 driver loads),
    // and the native driver port applies those patches itself.
  }

  // Per-channel music gains tuned in the M86 player tool (localStorage
  // 'ai5.vgmGains'), re-applied on every BGM load. The engine's mixer resets
  // to unity on reload, and the tool's live slider push can't reach an engine
  // that isn't up yet — this is the reliable path that keeps the game in
  // step with the tool.
  async applyChannelGains() {
    let stored = {};
    try {
      stored = JSON.parse(localStorage.getItem('ai5.vgmGains')) ?? {};
    } catch {
      return; // no stored gains; leave the engine at its defaults
    }
    const fmKeys = ['fm1', 'fm2', 'fm3', 'fm4', 'fm5', 'fm6'];
    for (let i = 0; i < fmKeys.length; i++) {
      await this.callEngine('mixer_set_fm_gain', [i, stored[fmKeys[i]] ?? 100]).catch(() => {});
    }
    await this.callEngine('mixer_set_adpcm_a_gain', [stored.adpcma ?? 100]).catch(() => {});
    await this.callEngine('mixer_set_adpcm_b_gain', [stored.adpcmb ?? 100]).catch(() => {});
    await this.callEngine('mixer_set_ssg_gain', [stored.ssg ?? 100]).catch(() => {});
  }

  patchesMap() {
    if (!this.patchesPromise) {
      this.patchesPromise = fetch('/patches.json').then((r) => (r.ok ? r.json() : {}));
    }
    return this.patchesPromise;
  }

  m86Map() {
    if (!this.m86MapPromise) {
      this.m86MapPromise = fetch('/m86-map.json').then((r) => (r.ok ? r.json() : {}));
    }
    return this.m86MapPromise;
  }

  async loadModule(track) {
    // Returns true when the module was handed to the engine.
    try {
      const map = await this.m86Map();
      const mod = map[track];
      if (!mod) return false;
      const modRes = await fetch('/m86/' + encodeURIComponent(mod));
      if (!modRes.ok) {
        console.warn(`[audio] module fetch ${mod}: ${modRes.status}`);
        return false;
      }
      const modBytes = new Uint8Array(await modRes.arrayBuffer());
      if (!this.kitCache) {
        const kitRes = await fetch('/m86/kit.bin');
        if (!kitRes.ok) {
          console.warn(`[audio] kit fetch: ${kitRes.status}`);
          return false;
        }
        this.kitCache = new Uint8Array(await kitRes.arrayBuffer());
      }
      await this.callEngine('mixer_module_load', [modBytes, this.kitCache]);
      console.log(`[audio] module ${mod} (${modBytes.length} B)`);
      return true;
    } catch (err) {
      console.warn(`[audio] module load failed for ${track}: ${err}`);
    }
    return false;
  }

  vgmGains() {
    if (!this.gainsPromise) {
      this.gainsPromise = fetch('/vgm-gains.json')
        .then((r) => (r.ok ? r.json() : {}))
        .catch(() => ({}));
    }
    return this.gainsPromise;
  }

  // ---- SE: register SFX bytes, then let the engine play them ----

  // The PC-98 OPNA sound-effect bank (EFFECT.DAT): 55 PLAY6 mini-modules, one
  // per `seNN.wav` slot. Loaded once at boot; after this the engine renders SE
  // requests through the YM2608 chip (docs/m86-format.md §EFFECT.DAT) instead
  // of the PCM path, which the web port does not serve. Failure is non-fatal:
  // SE simply stays silent, as before.
  async loadEffectBank() {
    if (this.effectBankLoaded) return;
    try {
      const res = await fetch('/effect.dat');
      if (!res.ok) {
        console.warn(`[audio] effect.dat fetch ${res.status}; SE silent`);
        return;
      }
      const bytes = new Uint8Array(await res.arrayBuffer());
      const n = await this.callEngine('mixer_effect_bank_load', [bytes]);
      this.effectBankLoaded = true;
      console.log(`[audio] OPNA effect bank loaded (${n} effects)`);
    } catch (err) {
      console.warn(`[audio] effect bank load failed: ${err}`);
    }
  }

  async playSe(ch, name) {
    if (!/^sfx[\\/]/i.test(name)) return; // SE##.WAV: EFFECT.ARC, in-engine
    if (this.sfxReady.has(name)) return;  // engine already decoded and played
    const base = name.split(/[\\/]/).pop();
    const res = await fetch('/sfx/' + encodeURIComponent(base));
    if (!res.ok) {
      console.warn(`[audio] fetch sfx ${base}: ${res.status}`);
      return;
    }
    const bytes = new Uint8Array(await res.arrayBuffer());
    this.sfxReady.add(name);
    await this.callEngine('register_file', [name, bytes], [bytes.buffer]);
    await this.callEngine('mixer_se_play_name', [ch, name]);
  }

  // ---- Voice: decode the fan-pack OGG on the page, push the PCM ----

  async playVoice(name) {
    if (!this.voiceEnabled) return;
    let entry = this.voicePcm.get(name);
    if (!entry) {
      const url = this.voiceUrl(name);
      if (!url) return;
      let bytes = null;
      if (this.voiceProvider) {
        try {
          bytes = await this.voiceProvider(url);
        } catch { /* fall back to the server route */ }
      }
      if (!bytes) {
        const res = await fetch(url);
        if (!res.ok) {
          console.warn(`[audio] fetch voice ${url}: ${res.status}`);
          return;
        }
        bytes = await res.arrayBuffer();
      }
      if (!this.ctx) this.ctx = new AudioContext();
      if (this.ctx.state === 'suspended') await this.ctx.resume();
      const buf = await this.ctx.decodeAudioData(bytes);
      const src = buf.getChannelData(0);
      const pcm = new Int16Array(src.length);
      for (let i = 0; i < src.length; i++) {
        const v = src[i];
        pcm[i] = (v > 1 ? 1 : v < -1 ? -1 : v) * 32767 | 0;
      }
      entry = { pcm, rate: this.ctx.sampleRate };
      this.voicePcm.set(name, entry);
    }
    // No transfer: the cached PCM stays owned by the page for repeats.
    console.log(`[audio] voice ${name} pushed (${entry.pcm.length} samples)`);
    await this.callEngine('mixer_voice_push', [name, entry.pcm, entry.rate]);
    await this.callEngine('mixer_voice_play', [name]);
  }

  // Fan-pack clips live under uppercase VOICE_* dirs; the patch's names may
  // use `\` separators and a `.wav` extension — ai5-sdl2 swaps in `.ogg`
  // (asset.c:146), matching oggjack.dll's hook. Splice, don't append.
  voiceUrl(name) {
    const norm = String(name).replace(/\\/g, '/');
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
    return `/voice/${dir}/${encodeURIComponent(file)}`;
  }

  // ---- UI hooks ----

  setVoiceEnabled(on) {
    this.voiceEnabled = on;
    this.callEngine('mixer_set_voice_enabled', [on]).catch(() => {});
  }

  // group: 0 music, 1 SE, 2 voice (mixer::GAIN_* order).
  setGain(group, gain) {
    this.callEngine('mixer_set_gain', [group, gain]).catch(() => {});
  }

  getGain(group) {
    return this.callEngine('mixer_gain', [group]).catch(() => 1);
  }
}