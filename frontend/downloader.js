// YU-NO Web Engine - game file downloader and IndexedDB cache manager.
//
// Game files stream from the dev server over WebSocket (frontend/server.js,
// Games/YUNO/): downloads are serialized server-side per connection, so
// binary frames always belong to the file announced by the most recent
// 'download-start' message. Completed files are cached in IndexedDB
// (localStorage would cap us at ~5 MB; MUSIC.ARC alone is ~1.7 GB).
//
// Cache integrity is verified locally: every cached blob stores a SHA-256
// checksum and getFile() re-checks it on read (entries written before
// checksums existed are backfilled on first read). Freshness against the
// server is a separate, cheap check: the server fingerprints its game files
// (GET /api/game-files-version) and the fingerprint the cache matches lives
// in localStorage; when it changes, cached files whose size disagrees with
// the fresh listing are invalidated so "Download all" re-fetches them.
//
// UI shape: top-level files get their own rows; directories (e.g. VOICE_A
// with thousands of small files) are summarized as a single aggregate row.
// The primary action is the "Download all" button; per-file buttons only
// appear in debug mode.

// SHA-256 checksums cover cached files up to this size; bigger blobs skip
// hashing (materialising e.g. MUSIC.ARC would spike memory). The engine's
// archives and the voice clips are all well under it.
const HASH_MAX_BYTES = 64 * 1024 * 1024;
// localStorage key holding the game-files fingerprint the cache matches.
const VERSION_KEY = 'ai5.gameFilesVersion';
// Fan-pack voice directories — the opt-in bulk download.
const VOICE_DIRS = ['VOICE_A', 'VOICE_B', 'VOICE_C'];

const DB_NAME = 'yuno-game-files';
const DB_VERSION = 1;
const STORE = 'files';
const PUT_BATCH_SIZE = 1000; // flush IndexedDB writes this often during dir streams

export class GameFileDownloader {
  constructor() {
    this.ws = null;
    this.db = null;
    this.connected = false;

    this.files = [];               // top-level: [{name, size}]
    this.dirs = [];               // [{name, count, size}]
    this.state = new Map();       // name -> {size, received, done}
    this.dirState = new Map();    // dirName -> {received, doneFiles, count, size}
    this.dirDone = new Set();
    this.queued = new Set();      // guard against double-queuing
    this.cached = new Map();      // name -> size (IDB scan)
    this.cachedDirCounts = new Map(); // dirName -> record count in IDB

    this.current = null;          // { name, size, chunks, received }
    this.pendingPuts = [];        // batched IDB writes for dir members
    this.cacheCount = 0;          // incremental cache stats (IDB records)
    this.cacheBytes = 0;
    this.reconnectTimer = null;
    this.onUpdate = null;         // called after aggregate progress changes

    // The subset of server files the page actually plans to use (archives +
    // first save slot for the chosen variant). "Download all" fetches only
    // these; everything else on the server is legacy or opt-in (voice).
    this.needed = new Set();
    // WS lifecycle: the socket exists only for downloads. It opens on demand
    // (ensureOpen) and closes itself once the list + freshness check verified
    // the cache, so an idle page holds no socket. `wantOpen` distinguishes an
    // intentional close from a dropped connection (only the latter retries).
    this.wantOpen = false;
    this.connecting = null;
    this._openResolve = null;
    this._openReject = null;

    // Freshness state: the server's game-files fingerprint we cached
    // against. Set when the endpoint's fingerprint changes; committed to
    // localStorage once everything is cached again (commitVersion).
    this.pendingVersion = null;
  }

  // Declare which server files the page plans to use (main.js sets this per
  // game variant). Downloads and the "all done" state key off this set.
  setNeeded(names) {
    this.needed = new Set(names);
  }

  async init() {
    await this.openIndexedDB();
    // Open eagerly at boot (wantOpen so a failed first open retries), then
    // the post-verification close() puts the socket back to idle.
    this.wantOpen = true;
    this.connect();
  }

  // ---------------------------------------------------------------- IndexedDB

  openIndexedDB() {
    return new Promise((resolve, reject) => {
      const request = indexedDB.open(DB_NAME, DB_VERSION);
      request.onupgradeneeded = () => {
        const db = request.result;
        if (!db.objectStoreNames.contains(STORE)) {
          db.createObjectStore(STORE, { keyPath: 'name' });
        }
      };
      request.onsuccess = () => {
        this.db = request.result;
        this.log('IndexedDB opened');
        this.initialCacheScan();
        resolve();
      };
      request.onerror = () => {
        this.log(`IndexedDB error: ${request.error}`);
        reject(request.error);
      };
    });
  }

  // One-time scan of the cache: builds the cached maps and cache stats.
  // Large caches (MUSIC.ARC, voice dirs) take seconds to walk, so show a
  // live indicator instead of leaving "Cache: —" on screen the whole time.
  initialCacheScan() {
    if (!this.db) return;
    this.log('Cache check: scanning IndexedDB ...');
    this.renderCacheChecking();
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readonly');
      let count = 0;
      let bytes = 0;
      tx.objectStore(STORE).openCursor().onsuccess = (e) => {
        const cursor = e.target.result;
        if (cursor) {
          const { name, size } = cursor.value;
          count++;
          bytes += size;
          this.cached.set(name, size);
          const slash = name.indexOf('/');
          if (slash > 0) {
            const dir = name.slice(0, slash);
            this.cachedDirCounts.set(dir, (this.cachedDirCounts.get(dir) || 0) + 1);
          }
          // Refresh the indicator periodically so a long scan never looks stuck.
          if (count % 512 === 0) this.renderCacheChecking(count, bytes);
          cursor.continue();
        } else {
          this.cacheCount = count;
          this.cacheBytes = bytes;
          this.renderCacheStats();
          this.log(`Cache scan: ${count} records, ${this.formatSize(bytes)}`);
          for (const [dir] of this.cachedDirCounts) this.updateDirRow(dir);
          this.renderOverall();
          resolve();
        }
      };
      tx.objectStore(STORE).openCursor().onerror = () => reject(tx.error);
    });
  }

  // Cache one file: hash it first (skipped for oversized blobs), then write
  // to IndexedDB. The checksum is re-verified on every getFile().
  async putFile(name, blob) {
    if (!this.db) return;
    const sha256 = blob.size <= HASH_MAX_BYTES
      ? await this.checksumOfBytes(await blob.arrayBuffer())
      : null;
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readwrite');
      tx.objectStore(STORE).put({ name, blob, size: blob.size, timestamp: Date.now(), sha256 });
      tx.oncomplete = () => {
        this.cached.set(name, blob.size);
        this.cacheCount++;
        this.cacheBytes += blob.size;
        this.renderCacheStats();
        resolve();
      };
      tx.onerror = () => reject(tx.error);
    });
  }

  // SHA-256 of bytes as hex (webcrypto is available in the page).
  async checksumOfBytes(bytes) {
    const digest = await crypto.subtle.digest('SHA-256', bytes);
    let hex = '';
    for (const b of new Uint8Array(digest)) hex += b.toString(16).padStart(2, '0');
    return hex;
  }

  // Delete a cached file (the save manager removes shipped saves this way).
  deleteFile(name) {
    if (!this.db) return Promise.resolve(false);
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readwrite');
      const req = tx.objectStore(STORE).get(name);
      req.onsuccess = () => {
        const record = req.result;
        if (!record) { resolve(false); return; }
        tx.objectStore(STORE).delete(name);
        this.cached.delete(name);
        this.cacheCount--;
        this.cacheBytes -= record.size;
        this.renderCacheStats();
        tx.oncomplete = () => resolve(true);
      };
      req.onerror = () => reject(req.error);
    });
  }

  // Read a cached file back as an ArrayBuffer (used to feed the wasm engine
  // and the voice provider). Verification is entirely local: the bytes are
  // re-hashed and compared against the stored checksum; a mismatch drops
  // the record so the next download re-fetches a clean copy. Entries
  // written before checksums existed are backfilled on first read.
  getFile(name) {
    if (!this.db) return Promise.resolve(null);
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readonly');
      const req = tx.objectStore(STORE).get(name);
      req.onsuccess = async () => {
        const record = req.result;
        if (!record) { resolve(null); return; }
        const bytes = await record.blob.arrayBuffer();
        if (record.size <= HASH_MAX_BYTES) {
          const sha256 = await this.checksumOfBytes(bytes);
          if (record.sha256) {
            if (sha256 !== record.sha256) {
              this.log(`Checksum mismatch for ${name} — dropping corrupt cache entry`);
              this.deleteFile(name);
              resolve(null);
              return;
            }
          } else {
            this.backfillChecksum(name, sha256);
          }
        }
        resolve(bytes);
      };
      req.onerror = () => reject(req.error);
    });
  }

  // Store a checksum on a record that predates checksums (fire and forget).
  backfillChecksum(name, sha256) {
    const tx = this.db.transaction(STORE, 'readwrite');
    const req = tx.objectStore(STORE).get(name);
    req.onsuccess = () => {
      const record = req.result;
      if (record && !record.sha256) {
        record.sha256 = sha256;
        tx.objectStore(STORE).put(record);
      }
    };
  }

  // Batched writes: directory members arrive thousands at a time; one
  // transaction per batch keeps IndexedDB from thrashing. Checksums are
  // computed in parallel so a batch of small clips doesn't serialize the
  // hashing.
  async flushPendingPuts() {
    if (this.pendingPuts.length === 0 || !this.db) return;
    const batch = this.pendingPuts.splice(0, this.pendingPuts.length);
    const sums = await Promise.all(
      batch.map(async ({ blob }) =>
        blob.size <= HASH_MAX_BYTES ? this.checksumOfBytes(await blob.arrayBuffer()) : null)
    );
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readwrite');
      const store = tx.objectStore(STORE);
      for (let i = 0; i < batch.length; i++) {
        const { name, blob } = batch[i];
        store.put({ name, blob, size: blob.size, timestamp: Date.now(), sha256: sums[i] });
        this.cached.set(name, blob.size);
        this.cacheCount++;
        this.cacheBytes += blob.size;
        const slash = name.indexOf('/');
        if (slash > 0) {
          const dir = name.slice(0, slash);
          this.cachedDirCounts.set(dir, (this.cachedDirCounts.get(dir) || 0) + 1);
        }
      }
      this.renderCacheStats();
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
  }

  // ---------------------------------------------------------------- WebSocket

  connect() {
    // Same-origin /ws (the server upgrades the HTTP port); wss under https.
    const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`;
    this.log(`Connecting to ${url} ...`);
    this.ws = new WebSocket(url);
    this.ws.binaryType = 'arraybuffer';

    this.ws.onopen = () => {
      this.connected = true;
      this.log('WebSocket connected');
      this.setStatus('Connected');
      this.send({ type: 'list' });
      const r = this._openResolve; this._openResolve = null; this._openReject = null;
      if (r) r();
    };

    this.ws.onmessage = (event) => {
      if (typeof event.data === 'string') {
        this.handleControl(JSON.parse(event.data));
      } else {
        this.handleBinary(event.data);
      }
    };

    this.ws.onerror = () => this.log('WebSocket error');

    this.ws.onclose = () => {
      this.connected = false;
      this.current = null;
      const rj = this._openReject; this._openResolve = null; this._openReject = null;
      if (rj) rj(new Error('WebSocket closed before it opened'));
      clearTimeout(this.reconnectTimer);
      if (this.wantOpen) {
        // A download needed the socket and it dropped: retry.
        this.setStatus('Disconnected — retrying in 2s');
        this.log('WebSocket closed');
        this.reconnectTimer = setTimeout(() => this.connect(), 2000);
      } else {
        // Intentional close (cache verified, nothing downloading): stay down.
        this.setStatus('Idle — socket closed (reopens for downloads)');
      }
    };
  }

  // Open the socket on demand (the only reason it exists is downloading).
  // Resolves once connected; rejects if the open fails, so callers surface it.
  ensureOpen() {
    if (this.connected) return Promise.resolve();
    if (this.connecting) return this.connecting;
    this.wantOpen = true;
    this.connecting = new Promise((resolve, reject) => {
      this._openResolve = resolve;
      this._openReject = reject;
      this.connect();
    });
    return this.connecting.finally(() => { this.connecting = null; });
  }

  // Close the socket deliberately: verification is done and nothing is
  // transferring. A later download re-opens it via ensureOpen().
  close() {
    this.wantOpen = false;
    clearTimeout(this.reconnectTimer);
    try { this.ws?.close(); } catch { /* already gone */ }
  }

  // Verification finished (list + freshness check, nothing in flight): report
  // what is still missing and let the socket go.
  finishVerification() {
    const missing = [...this.needed].filter(
      (n) => !this.cached.has(n) && !this.state.get(n)?.done);
    this.setStatus(missing.length
      ? `Verified — missing: ${missing.join(', ')} (download to fetch)`
      : 'Verified — all needed files cached');
    this.close();
  }

  // Called after each completed transfer: when the queue drains and nothing
  // is in flight, verification state is stale — re-report and close.
  maybeFinishVerification() {
    if (this.current || this.pendingPuts.length > 0) return;
    if (this.connected && this.wantOpen) this.finishVerification();
  }

  send(obj) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(obj));
    }
  }

  handleControl(msg) {
    switch (msg.type) {
      case 'list':
        this.log(`File list: ${msg.files.length} top-level files, ${msg.dirs.length} dirs`);
        this.files = msg.files;
        this.dirs = msg.dirs || [];
        for (const d of this.dirs) {
          this.dirState.set(d.name, { received: 0, doneFiles: 0, count: d.count, size: d.size });
        }
        this.renderFileList();
        this.renderOverall();
        // Freshness check against the server's game-files fingerprint
        // (async; invalidates stale cache entries when it changed). Once it
        // settles and nothing is transferring, verification is done: report
        // the missing needed files and let the socket go idle.
        this.checkGameFilesVersion()
          .catch((err) => this.log(`version check failed: ${err}`))
          .finally(() => this.maybeFinishVerification());
        break;

      case 'download-start':
        this.log(`Downloading ${msg.name} (${this.formatSize(msg.size)})`);
        this.current = { name: msg.name, size: msg.size, chunks: [], received: 0 };
        this.state.set(msg.name, { size: msg.size, received: 0, done: false });
        this.renderRow(msg.name, 0, msg.size);
        this.renderOverall();
        break;

      case 'progress': {
        const st = this.state.get(msg.name);
        if (st && !st.done) {
          st.received = msg.received;
          this.renderRow(msg.name, msg.received, msg.total);
          this.renderOverall();
        }
        break;
      }

      case 'download-complete':
        this.onDownloadComplete(msg);
        break;

      case 'dir-complete':
        this.onDirComplete(msg);
        break;

      case 'error':
        this.log(`Server error${msg.name ? ` [${msg.name}]` : ''}: ${msg.message}`);
        this.current = null;
        break;
    }
  }

  handleBinary(buffer) {
    if (!this.current) {
      this.log(`Ignoring stray binary frame (${buffer.byteLength} bytes)`);
      return;
    }
    this.current.chunks.push(buffer);
    this.current.received += buffer.byteLength;
    // Per-row updates only matter for top-level files (dirs use aggregate rows)
    if (!this.current.name.includes('/')) {
      this.renderRow(this.current.name, this.current.received, this.current.size);
    }
    this.renderOverall();
  }

  async onDownloadComplete(msg) {
    const { name, size } = msg;
    if (!this.current || this.current.name !== name) return;
    const blob = new Blob(this.current.chunks, { type: 'application/octet-stream' });
    this.current = null;

    const st = this.state.get(name);
    if (st) {
      st.received = size;
      st.done = true;
    }

    if (name.includes('/')) {
      // Directory member: aggregate into the dir row, batch the IDB write.
      const dir = name.slice(0, name.indexOf('/'));
      const ds = this.dirState.get(dir);
      if (ds) {
        ds.doneFiles++;
        ds.received += size;
        this.updateDirRow(dir);
      }
      this.pendingPuts.push({ name, blob });
      if (this.pendingPuts.length >= PUT_BATCH_SIZE) {
        try {
          await this.flushPendingPuts();
        } catch (err) {
          this.log(`IndexedDB batch write failed: ${err}`);
        }
      }
      this.renderOverall();
      return;
    }

    // Top-level file
    if (blob.size !== size) {
      this.log(`Size mismatch for ${name}: got ${blob.size}, expected ${size}`);
      this.renderRow(name, 0, size);
      this.renderOverall();
      return;
    }

    try {
      await this.putFile(name, blob);
      this.log(`Cached ${name} (${this.formatSize(blob.size)}) in IndexedDB`);
      this.renderRow(name, size, size, true);
      this.markRowCached(name);
    } catch (err) {
      this.log(`IndexedDB write failed for ${name}: ${err}`);
    }
    this.renderOverall();
    this.maybeFinishVerification();
  }

  async onDirComplete(msg) {
    const { name } = msg;
    this.log(`Directory ${name} complete`);
    try {
      await this.flushPendingPuts();
    } catch (err) {
      this.log(`IndexedDB batch write failed: ${err}`);
    }
    this.dirDone.add(name);
    this.updateDirRow(name, true);
    this.renderOverall();
    this.maybeFinishVerification();
  }

  // ---------------------------------------------------------------- Actions

  // Queue every NEEDED file that is not already cached or finished. The
  // server serializes downloads per connection, so this streams one file at
  // a time. Legacy music files are gone from the server entirely; voice dirs
  // stay opt-in via their own button.
  async downloadAll() {
    await this.ensureOpen();
    let queued = 0;
    for (const name of this.needed) {
      const key = `f:${name}`;
      if (this.queued.has(key)) continue;
      if (this.cached.has(name) || this.state.get(name)?.done) continue;
      this.queued.add(key);
      this.send({ type: 'download', name });
      queued++;
    }
    this.log(`Queued ${queued} needed file(s) for download`);
    if (queued === 0) this.maybeFinishVerification();
  }

  // Everything the page plans to use is cached (or done in flight).
  allDone() {
    if (this.needed.size === 0) return false;
    for (const name of this.needed) {
      if (!this.cached.has(name) && !this.state.get(name)?.done) return false;
    }
    return true;
  }

  // Per-file button (debug mode): ask the server to stream one file.
  async downloadOne(name) {
    await this.ensureOpen();
    this.send({ type: 'download', name });
  }

  // Per-directory button (debug mode): stream every entry under the prefix.
  async downloadDirOne(dir) {
    await this.ensureOpen();
    this.send({ type: 'download-dir', name: dir });
  }

  // ---------------------------------------------------------------- voice lines

  // Fan-pack voice clips (VOICE_A/B/C) are opt-in: they are bulk-downloaded
  // only when the user asks for them. Without any of it, audio.js simply
  // plays clips from the dev server's /voice route as they come up.

  // Bulk download: queue the three voice directories from the server.
  async downloadVoice() {
    await this.ensureOpen();
    let queued = 0;
    for (const dir of VOICE_DIRS) {
      if (!this.dirs.some((d) => d.name === dir)) continue;
      this.downloadDirOne(dir);
      queued++;
    }
    this.log(`Queued ${queued} voice director(ies) for download`);
  }

  // Clip bytes for audio.js: a cached clip wins; otherwise null and
  // audio.js falls back to the dev server's /voice route.
  async voiceClipForUrl(url) {
    const name = url.replace(/^\/voice\//, '');
    if (!name || !VOICE_DIRS.some((d) => name.startsWith(`${d}/`))) return null;
    if (this.cached.has(name)) return this.getFile(name);
    return null;
  }

  // Voice cache stats for the button label: clips offered, total size,
  // and how many are already cached.
  voiceStats() {
    let count = 0;
    let size = 0;
    let done = 0;
    for (const dir of this.dirs) {
      if (!VOICE_DIRS.includes(dir.name)) continue;
      count += dir.count;
      size += dir.size;
      if (this.dirDone.has(dir.name) || (this.cachedDirCounts.get(dir.name) || 0) >= dir.count) done++;
    }
    return { count, size, done };
  }

  // ---------------------------------------------------------------- freshness

  // The dev server fingerprints its game files (GET /api/game-files-version:
  // a hash of every path/size/mtime). The fingerprint the current cache
  // matches lives in localStorage. When the server's fingerprint changes,
  // cached top-level files whose size disagrees with the fresh listing are
  // invalidated (and orphans — cached files the server no longer has — are
  // dropped) so "Download all" re-fetches them; directories only get a log
  // hint, since re-downloading a changed voice dir streams thousands of
  // clips and the user should decide that. Blob integrity itself is checked
  // locally on every read (getFile), so this covers only "the server
  // changed".
  async checkGameFilesVersion() {
    let version;
    try {
      const res = await fetch('/api/game-files-version');
      if (!res.ok) return;
      version = (await res.json()).version;
    } catch {
      return; // no endpoint (older server) or unreachable: skip silently
    }
    if (!version) return;
    const stored = localStorage.getItem(VERSION_KEY);
    if (stored === null) {
      localStorage.setItem(VERSION_KEY, version);
      this.log('Game-files version baseline recorded');
      return;
    }
    if (stored === version) return; // server unchanged: cache stays valid
    this.pendingVersion = version;
    this.log(`Game-files version changed (${stored.slice(0, 12)}… -> ${version.slice(0, 12)}…)`);
    const listing = new Set(this.files.map((f) => f.name));
    const stale = [];
    const orphans = [];
    for (const file of this.files) {
      const cachedSize = this.cached.get(file.name);
      if (cachedSize !== undefined && cachedSize !== file.size) stale.push(file.name);
    }
    for (const name of this.cached.keys()) {
      if (!name.includes('/') && !listing.has(name)) orphans.push(name);
    }
    let dropped = 0;
    for (const name of [...stale, ...orphans]) {
      if (await this.deleteFile(name)) dropped++;
    }
    if (stale.length) this.log(`Invalidated ${stale.length} stale cache entr(ies): ${stale.join(', ')}`);
    if (orphans.length) this.log(`Dropped ${orphans.length} cache entr(ies) no longer on the server`);
    const dirHints = [];
    for (const d of this.dirs) {
      const cachedCount = this.cachedDirCounts.get(d.name) || 0;
      if (cachedCount !== d.count) dirHints.push(`${d.name}/ ${cachedCount}/${d.count}`);
    }
    if (dirHints.length) this.log(`Directories differ from cache: ${dirHints.join(', ')} — re-download to refresh`);
    if (dropped > 0) {
      this.setStatus(`Game files changed on the server — ${dropped} cache entr${dropped === 1 ? 'y' : 'ies'} invalidated; Download all to refresh`);
      this.renderFileList();
    }
    if (this.onUpdate) this.onUpdate();
  }

  // Record the fingerprint the cache now matches. Called once everything
  // is cached again (main.js polls allDone() from the button-state
  // refresh); idempotent.
  commitVersion() {
    if (!this.pendingVersion) return;
    localStorage.setItem(VERSION_KEY, this.pendingVersion);
    this.log(`Game-files version updated to ${this.pendingVersion.slice(0, 12)}…`);
    this.pendingVersion = null;
  }

  // ---------------------------------------------------------------- UI

  setStatus(text) {
    const el = document.getElementById('conn-status');
    if (el) el.textContent = text;
  }

  renderCacheStats() {
    const el = document.getElementById('cache-stats');
    if (!el) return;
    el.classList.remove('checking');
    el.textContent = `Cache: ${this.cacheCount} files, ${this.formatSize(this.cacheBytes)}`;
  }

  // Indicator for the startup cache scan: pulses while the cursor walks the
  // store; the record count refreshes as records are found.
  renderCacheChecking(count = 0, bytes = 0) {
    const el = document.getElementById('cache-stats');
    if (!el) return;
    el.classList.add('checking');
    el.textContent = count
      ? `Checking cache… ${count.toLocaleString()} records (${this.formatSize(bytes)})`
      : 'Checking cache…';
  }

  log(message) {
    const el = document.getElementById('debug-log');
    if (el) {
      const line = document.createElement('div');
      line.className = 'log-entry';
      line.textContent = `[${new Date().toLocaleTimeString()}] ${message}`;
      el.appendChild(line);
      while (el.childElementCount > 200) el.removeChild(el.firstChild);
      el.scrollTop = el.scrollHeight;
      el.title = message;
    }
    console.log(message);
  }

  renderFileList() {
    const listEl = document.getElementById('file-list');
    if (!listEl) return;
    listEl.innerHTML = '';

    for (const file of this.files) {
      const row = document.createElement('div');
      row.className = 'file-row';
      row.id = `file-row-${file.name}`;

      const nameEl = document.createElement('span');
      nameEl.className = 'file-name';
      nameEl.textContent = file.name;
      nameEl.title = file.name;

      const sizeEl = document.createElement('span');
      sizeEl.className = 'file-size';
      sizeEl.textContent = this.formatSize(file.size);

      const barWrap = document.createElement('div');
      barWrap.className = 'progress-wrap';
      const bar = document.createElement('div');
      bar.className = 'progress-bar';
      bar.id = `progress-${file.name}`;
      barWrap.appendChild(bar);

      const badge = document.createElement('span');
      badge.className = 'file-badge';
      badge.id = `badge-${file.name}`;

      // Per-file download button: hidden unless debug mode is on.
      const btn = document.createElement('button');
      btn.textContent = 'download';
      btn.className = 'download-btn debug-btn';
      btn.addEventListener('click', () => this.downloadOne(file.name));

      // A warm cache shows its state immediately (badge + button label).
      if (this.cached.has(file.name)) {
        badge.textContent = 'cached';
        btn.textContent = 'redownload';
        btn.classList.add('cached');
      }

      row.append(nameEl, sizeEl, barWrap, badge, btn);
      listEl.appendChild(row);
    }

    // Directory summary rows (aggregate progress, no per-file listing)
    for (const dir of this.dirs) {
      const row = document.createElement('div');
      row.className = 'file-row dir-row';
      row.id = `dir-row-${dir.name}`;

      const nameEl = document.createElement('span');
      nameEl.className = 'file-name';
      nameEl.textContent = `${dir.name}/`;
      nameEl.title = `${dir.count} files`;

      const sizeEl = document.createElement('span');
      sizeEl.className = 'file-size';
      sizeEl.textContent = `${dir.count} files`;

      const barWrap = document.createElement('div');
      barWrap.className = 'progress-wrap';
      const bar = document.createElement('div');
      bar.className = 'progress-bar';
      bar.id = `dir-progress-${dir.name}`;
      barWrap.appendChild(bar);

      const badge = document.createElement('span');
      badge.className = 'file-badge';
      badge.id = `dir-badge-${dir.name}`;

      const btn = document.createElement('button');
      btn.textContent = 'download';
      btn.className = 'download-btn debug-btn';
      btn.addEventListener('click', () => this.downloadDirOne(dir.name));

      row.append(nameEl, sizeEl, barWrap, badge, btn);
      listEl.appendChild(row);
    }
  }

  renderRow(name, received, total, done = false) {
    const bar = document.getElementById(`progress-${name}`);
    if (!bar) return;
    const pct = total > 0 ? Math.min(100, (received / total) * 100) : 0;
    bar.style.width = `${pct.toFixed(1)}%`;
    bar.textContent = done ? '' : `${this.formatSize(received)} / ${this.formatSize(total)}`;
    bar.classList.toggle('done', done);
  }

  updateDirRow(dir, done = false) {
    const ds = this.dirState.get(dir);
    const bar = document.getElementById(`dir-progress-${dir}`);
    const badge = document.getElementById(`dir-badge-${dir}`);
    if (!ds) return;
    const complete = done || this.dirDone.has(dir) || (this.cachedDirCounts.get(dir) || 0) >= ds.count;
    if (bar) {
      const pct = ds.size > 0 ? Math.min(100, (ds.received / ds.size) * 100) : 0;
      bar.style.width = complete ? '100%' : `${pct.toFixed(1)}%`;
      bar.textContent = complete ? '' : `${ds.doneFiles}/${ds.count}`;
      bar.classList.toggle('done', complete);
    }
    if (badge) badge.textContent = complete ? 'cached' : (ds.doneFiles ? `${ds.doneFiles}/${ds.count}` : '');
  }

  markRowCached(name) {
    const badge = document.getElementById(`badge-${name}`);
    if (badge) badge.textContent = 'cached';
    const row = document.getElementById(`file-row-${name}`);
    const btn = row?.querySelector('.download-btn');
    if (btn) {
      btn.textContent = 'redownload';
      btn.classList.add('cached');
    }
  }

  // Aggregate progress across all files and dirs (cached counts as complete).
  renderOverall() {
    const bar = document.getElementById('overall-bar');
    const text = document.getElementById('overall-text');
    if (!bar || !text) return;

    let total = 0;
    let received = 0;
    let doneFiles = 0;
    let totalFiles = 0;

    for (const file of this.files) {
      total += file.size;
      totalFiles++;
      const st = this.state.get(file.name);
      if (this.cached.has(file.name) || st?.done) {
        received += file.size;
        doneFiles++;
      } else if (st) {
        received += st.received;
      }
    }

    for (const dir of this.dirs) {
      total += dir.size;
      totalFiles += dir.count;
      const ds = this.dirState.get(dir.name);
      const complete = this.dirDone.has(dir.name) || (this.cachedDirCounts.get(dir.name) || 0) >= dir.count;
      if (complete) {
        received += dir.size;
        doneFiles += dir.count;
      } else if (ds) {
        received += ds.received;
        doneFiles += ds.doneFiles;
      }
    }

    const pct = total > 0 ? (received / total) * 100 : 0;
    bar.style.width = `${pct.toFixed(1)}%`;
    bar.classList.toggle('done', totalFiles > 0 && doneFiles === totalFiles);
    text.textContent = totalFiles
      ? `${doneFiles}/${totalFiles} files · ${this.formatSize(received)} / ${this.formatSize(total)} (${pct.toFixed(1)}%)`
      : '—';
    if (this.onUpdate) this.onUpdate();
  }

  formatSize(bytes) {
    if (!bytes || bytes < 0) return '0 B';
    const units = ['B', 'KB', 'MB', 'GB'];
    const i = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
    const value = bytes / Math.pow(1024, i);
    return `${value >= 100 || i === 0 ? Math.round(value) : value.toFixed(1)} ${units[i]}`;
  }
}