// Save-state storage: emulator-style snapshots of the whole VM
// (`crates/ai5-core/src/state.rs`, docs §7 — a port-only debug feature;
// the C engine has no counterpart and restarts from the script). IndexedDB
// 'yuno-states' database; each record is { name, bytes, updated }.
//
// Snapshots stay in the browser so a debug jump survives a reload; the
// panel's download buttons export them as plain files.

function openDb() {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open('yuno-states', 1);
    req.onupgradeneeded = () => {
      if (!req.result.objectStoreNames.contains('states')) {
        req.result.createObjectStore('states', { keyPath: 'name' });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

export class StateStore {
  constructor(callEngine) {
    this.callEngine = callEngine;
  }

  // Snapshot the running VM and keep it in IndexedDB. Returns the record,
  // or null when the engine has no VM yet (before the first run).
  async capture() {
    const bytes = await this.callEngine('save_state');
    if (!bytes || !bytes.length) {
      console.warn('[states] engine has no state yet — nothing captured');
      return null;
    }
    const name = `state-${Date.now()}`;
    const db = await openDb();
    await new Promise((resolve, reject) => {
      const tx = db.transaction('states', 'readwrite');
      tx.objectStore('states').put({ name, bytes, updated: Date.now() });
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    db.close();
    console.log(`[states] captured ${name} (${bytes.length} bytes)`);
    return { name, bytes, updated: Date.now() };
  }

  // Every stored snapshot, oldest first.
  async list() {
    const db = await openDb();
    const entries = await new Promise((resolve, reject) => {
      const tx = db.transaction('states', 'readonly');
      const req = tx.objectStore('states').getAll();
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    db.close();
    return entries.sort((a, b) => a.updated - b.updated);
  }

  // Restore a snapshot into the running engine. Returns the engine's
  // status text ("OK" or the error); a truncated or foreign state fails
  // loudly inside the engine, never half-restores.
  async load(bytes) {
    const status = await this.callEngine('load_state', [bytes]);
    console.log(`[states] load: ${status}`);
    return status;
  }

  async remove(name) {
    const db = await openDb();
    await new Promise((resolve, reject) => {
      const tx = db.transaction('states', 'readwrite');
      tx.objectStore('states').delete(name);
      tx.oncomplete = () => resolve();
      tx.onerror = () => reject(tx.error);
    });
    db.close();
  }

  // Delete every stored snapshot. Returns how many were removed.
  async clearAll() {
    const db = await openDb();
    const entries = await new Promise((resolve, reject) => {
      const tx = db.transaction('states', 'readonly');
      const req = tx.objectStore('states').getAll();
      req.onsuccess = () => resolve(req.result);
      req.onerror = () => reject(req.error);
    });
    db.close();
    for (const e of entries) {
      await this.remove(e.name);
    }
    console.log(`[states] cleared ${entries.length} snapshot(s)`);
    return entries.length;
  }
}