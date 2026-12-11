// What survives a reload: /home/user and sideloaded apps, in IndexedDB.
// /tmp and the bundled rootfs are rebuilt at every start.

const DB = 'wlinux';
const FILES = 'files'; // key: path under /home/user → {type, data?, target?, mtime (ns, a decimal string)}
const APPS = 'apps'; // key: app name → {wasm, toml}

const req = (r) => new Promise((resolve, reject) => {
  r.onsuccess = () => resolve(r.result);
  r.onerror = () => reject(r.error);
});

const done = (tx) => new Promise((resolve, reject) => {
  tx.oncomplete = () => resolve();
  tx.onerror = tx.onabort = () => reject(tx.error ?? new Error('transaction aborted'));
});

export class Store {
  /** @param {IDBDatabase} db */
  constructor(db) {
    this.db = db;
  }

  /** @returns {Promise<Store|null>} null where there is no IndexedDB */
  static async open() {
    if (typeof indexedDB === 'undefined') return null;
    const open = indexedDB.open(DB, 1);
    open.onupgradeneeded = () => {
      open.result.createObjectStore(FILES);
      open.result.createObjectStore(APPS);
    };
    return new Store(await req(open));
  }

  /** @returns {Promise<{path: string, type: 'file'|'dir'|'symlink', data?: Uint8Array, target?: string, mtime: string}[]>} */
  async files() {
    const tx = this.db.transaction(FILES, 'readonly');
    const store = tx.objectStore(FILES);
    const [keys, values] = await Promise.all([req(store.getAllKeys()), req(store.getAll())]);
    return keys.map((path, i) => ({ path, ...values[i] }));
  }

  /** @returns {Promise<{name: string, wasm: Uint8Array, toml: string}[]>} */
  async apps() {
    const tx = this.db.transaction(APPS, 'readonly');
    const store = tx.objectStore(APPS);
    const [keys, values] = await Promise.all([req(store.getAllKeys()), req(store.getAll())]);
    return keys.map((name, i) => ({ name, ...values[i] }));
  }

  /**
   * One transaction: delete each path in `gone` with everything below it,
   * then write each record in `put`.
   */
  async sync(gone, put) {
    const tx = this.db.transaction(FILES, 'readwrite');
    const store = tx.objectStore(FILES);
    for (const path of gone) {
      store.delete(path);
      store.delete(IDBKeyRange.bound(`${path}/`, `${path}/￿`));
    }
    for (const r of put) {
      const { path, ...value } = r;
      store.put(value, path);
    }
    await done(tx);
  }

  async putApp(name, wasm, toml) {
    const tx = this.db.transaction(APPS, 'readwrite');
    tx.objectStore(APPS).put({ wasm, toml }, name);
    await done(tx);
  }

  async deleteApp(name) {
    const tx = this.db.transaction(APPS, 'readwrite');
    tx.objectStore(APPS).delete(name);
    await done(tx);
  }
}
