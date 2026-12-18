// Save-game storage: the browser's stand-in for C's on-disk FLAG%02u save
// files (`savedata.c` opens them in the game directory). The engine queues
// save-file writes; the worker drains them after every run-type call and
// pushes { type: 'save', writes } to the main thread. Each write is
// { name, data } with `data` base64-encoded — save files are binary.
//
// We persist each file to IndexedDB ('yuno-saves' database) and re-register
// it with the engine, so later reads see the new bytes. On page load, saved
// files are registered on top of the shipped ones (main.js runTitleScript),
// so the player resumes where they left off.

export function base64ToBytes(b64) {
  const bin = atob(b64);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

function openDb() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open('yuno-saves', 1);
    req.onupgradeneeded = () => {
      if (!req.result.objectStoreNames.contains('saves')) {
        req.result.createObjectStore('saves', { keyPath: 'name' });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export class SaveStore {
  constructor(callEngine) {
    this.callEngine = callEngine;
    // Serialize: overlapping writes to the same file must reach the engine
    // in order, or a stale re-registration could win.
    this.chain = Promise.resolve();
  }

  // Persist one save file and re-register it with the engine. The timestamp
  // feeds the save manager's "last saved" column.
  async persist(name, bytes) {
    const db = await openDb();
    await new Promise((resolve, reject) => {
      const tx = db.transaction('saves', 'readwrite');
      tx.objectStore('saves').put({ name, bytes, updated: Date.now() });
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    db.close();
    await this.callEngine('register_file', [name, bytes]);
    console.log(`[saves] persisted ${name} (${bytes.length} bytes)`);
  }

  // Handle a batch of engine writes: [{ name, data(base64) }].
  handleWrites(writes) {
    this.chain = this.chain.then(async () => {
      for (const w of writes) {
        await this.persist(w.name, base64ToBytes(w.data));
      }
    });
    return this.chain.catch((e) => {
      console.error(`[saves] persist failed: ${e}`);
    });
  }

  // Register every saved file on top of the shipped ones (page load).
  async registerAll() {
    const db = await openDb();
    const entries = await new Promise((resolve, reject) => {
      const tx = db.transaction('saves', 'readonly');
      const req = tx.objectStore('saves').getAll();
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    db.close();
    for (const e of entries) {
      await this.callEngine('register_file', [e.name, e.bytes]);
    }
    if (entries.length) {
      console.log(`[saves] restored ${entries.length} save file(s) from IndexedDB`);
    }
    return entries.length;
  }

  // Every browser-saved file with its bytes and last-write time, for the
  // save manager's list.
  async list() {
    const db = await openDb();
    const entries = await new Promise((resolve, reject) => {
      const tx = db.transaction('saves', 'readonly');
      const req = tx.objectStore('saves').getAll();
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    db.close();
    return entries.map((e) => ({ name: e.name, bytes: e.bytes, updated: e.updated || null }));
  }

  // Delete one browser save: the IndexedDB entry plus the engine-side
  // overlay and registry copy, so the game sees the slot as missing.
  async remove(name) {
    const db = await openDb();
    await new Promise((resolve, reject) => {
      const tx = db.transaction('saves', 'readwrite');
      tx.objectStore('saves').delete(name);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    db.close();
    await this.callEngine('forget_save', [name]);
    await this.callEngine('unregister_file', [name]);
  }

  // Delete every browser save. Returns how many were removed.
  async clearAll() {
    const db = await openDb();
    const entries = await new Promise((resolve, reject) => {
      const tx = db.transaction('saves', 'readonly');
      const req = tx.objectStore('saves').getAll();
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    db.close();
    for (const e of entries) {
      await this.remove(e.name);
    }
    console.log(`[saves] cleared ${entries.length} browser save(s)`);
    return entries.length;
  }
}