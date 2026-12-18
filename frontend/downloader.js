// YU-NO Web Engine - game file downloader and IndexedDB cache manager.
//
// Streams game files from the dev server over WebSocket (frontend/server.js).
// Downloads are serialized server-side per connection, so binary frames always
// belong to the file announced by the most recent 'download-start' message.
// Completed files are cached in IndexedDB (localStorage would cap us at ~5 MB;
// MUSIC.ARC alone is ~1.7 GB).
//
// UI shape: top-level files get their own rows; directories (e.g. VOICE_A with
// thousands of small files) are summarized as a single aggregate row. The
// primary interaction is one "Download all" button; per-file buttons only
// appear in debug mode.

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
  }

  async init() {
    this.openIndexedDB();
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

  putFile(name, blob) {
    if (!this.db) return Promise.resolve();
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readwrite');
      tx.objectStore(STORE).put({ name, blob, size: blob.size, timestamp: Date.now() });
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

  // Read a cached file back as an ArrayBuffer (used to feed the wasm engine).
  getFile(name) {
    if (!this.db) return Promise.resolve(null);
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readonly');
      const req = tx.objectStore(STORE).get(name);
      req.onsuccess = async () => {
        const record = req.result;
        if (!record) { resolve(null); return; }
        resolve(await record.blob.arrayBuffer());
      };
      req.onerror = () => reject(req.error);
    });
  }

  // Batched writes: directory members arrive thousands at a time; one
  // transaction per batch keeps IndexedDB from thrashing.
  async flushPendingPuts() {
    if (this.pendingPuts.length === 0 || !this.db) return;
    const batch = this.pendingPuts.splice(0, this.pendingPuts.length);
    return new Promise((resolve, reject) => {
      const tx = this.db.transaction(STORE, 'readwrite');
      const store = tx.objectStore(STORE);
      for (const { name, blob } of batch) {
        store.put({ name, blob, size: blob.size, timestamp: Date.now() });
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
    const url = `ws://${location.hostname}:8082`;
    this.log(`Connecting to ${url} ...`);
    this.ws = new WebSocket(url);
    this.ws.binaryType = 'arraybuffer';

    this.ws.onopen = () => {
      this.connected = true;
      this.log('WebSocket connected');
      this.setStatus('Connected');
      this.send({ type: 'list' });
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
      this.setStatus('Disconnected — retrying in 2s');
      this.log('WebSocket closed');
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = setTimeout(() => this.connect(), 2000);
    };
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
  }

  // ---------------------------------------------------------------- Actions

  // Queue every file that is not already cached or finished. The server
  // serializes downloads per connection, so this streams one file at a time.
  downloadAll() {
    let queued = 0;
    for (const file of this.files) {
      const key = `f:${file.name}`;
      if (this.queued.has(key)) continue;
      if (this.cached.has(file.name) || this.state.get(file.name)?.done) continue;
      this.queued.add(key);
      this.send({ type: 'download', name: file.name });
      queued++;
    }
    for (const dir of this.dirs) {
      const key = `d:${dir.name}`;
      if (this.queued.has(key)) continue;
      if ((this.cachedDirCounts.get(dir.name) || 0) >= dir.count || this.dirDone.has(dir.name)) continue;
      this.queued.add(key);
      this.send({ type: 'download-dir', name: dir.name });
      queued++;
    }
    this.log(`Queued ${queued} item(s) for download`);
  }

  allDone() {
    const filesDone = this.files.every((f) =>
      this.cached.has(f.name) || this.state.get(f.name)?.done);
    const dirsDone = this.dirs.every((d) =>
      this.dirDone.has(d.name) || (this.cachedDirCounts.get(d.name) || 0) >= d.count);
    return this.files.length + this.dirs.length > 0 && filesDone && dirsDone;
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
      btn.addEventListener('click', () => this.send({ type: 'download', name: file.name }));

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
      btn.addEventListener('click', () => this.send({ type: 'download-dir', name: dir.name }));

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
    if (badge) badge.textContent = complete ? 'cached ✓' : (ds.doneFiles ? `${ds.doneFiles}/${ds.count}` : '');
  }

  markRowCached(name) {
    const badge = document.getElementById(`badge-${name}`);
    if (badge) badge.textContent = 'cached ✓';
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