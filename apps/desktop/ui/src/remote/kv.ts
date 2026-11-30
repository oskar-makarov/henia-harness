// A tiny IndexedDB key-value store for the phone app: its device key (a non-extractable
// CryptoKey, which IndexedDB can hold but localStorage cannot), the pairing and the lock.
const DB = 'henia-remote';
const STORE = 'kv';

function open(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(DB, 1);
    let expired = false;
    const timeout = setTimeout(() => { expired = true; reject(new Error('Device storage did not open in time.')); }, 15_000);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE);
    request.onsuccess = () => { clearTimeout(timeout); if (expired) request.result.close(); else resolve(request.result); };
    request.onerror = () => { clearTimeout(timeout); reject(request.error); };
    request.onblocked = () => { clearTimeout(timeout); expired = true; reject(new Error('Device storage is blocked by another page.')); };
  });
}

async function run<T>(mode: IDBTransactionMode, work: (s: IDBObjectStore) => IDBRequest | IDBRequest[]): Promise<T> {
  const db = await open();
  try {
    return await new Promise<T>((resolve, reject) => {
      const transaction = db.transaction(STORE, mode);
      const request = work(transaction.objectStore(STORE));
      const requests = Array.isArray(request) ? request : [request];
      const timeout = setTimeout(() => { reject(new Error('Device storage transaction timed out.')); try { transaction.abort?.(); } catch { /* Already ended. */ } }, 15_000);
      const results: unknown[] = [];
      requests.forEach((item, index) => {
        item.onsuccess = () => { results[index] = item.result; };
        item.onerror = () => { clearTimeout(timeout); reject(item.error); };
      });
      transaction.oncomplete = () => { clearTimeout(timeout); resolve((Array.isArray(request) ? results : results[0]) as T); };
      transaction.onerror = () => { clearTimeout(timeout); reject(transaction.error); };
      transaction.onabort = () => { clearTimeout(timeout); reject(transaction.error ?? new Error('IndexedDB transaction aborted.')); };
    });
  } finally {
    db.close();
  }
}

export const kvGet = <T>(key: string) => run<T | undefined>('readonly', (s) => s.get(key));
export const kvSet = (key: string, value: unknown) => run<void>('readwrite', (s) => s.put(value, key));
/** Writes several keys in one transaction, keeping the others. */
export const kvPut = (entries: [string, unknown][]) => run<unknown[]>('readwrite', (s) => entries.map(([key, value]) => s.put(value, key))).then(() => undefined);
export const kvClear = () => run<void>('readwrite', (s) => s.clear());
export const kvRead = (keys: string[]) => run<unknown[]>('readonly', (s) => keys.map((key) => s.get(key)));
/** A reload must see either the old identity or the complete replacement, never half a pair. */
export const kvReplace = (entries: [string, unknown][]) => run<unknown[]>('readwrite', (s) => [s.clear(), ...entries.map(([key, value]) => s.put(value, key))]).then(() => undefined);
