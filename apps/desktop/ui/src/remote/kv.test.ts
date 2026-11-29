import { afterEach, describe, expect, it, vi } from 'vitest';
import { kvSet } from './kv';

describe('IndexedDB persistence', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('resolves writes only after the transaction commits', async () => {
    const request = { result: undefined as unknown, onsuccess: null as (() => void) | null, onerror: null as (() => void) | null };
    const transaction = {
      oncomplete: null as (() => void) | null,
      onerror: null as (() => void) | null,
      onabort: null as (() => void) | null,
      objectStore: () => ({ put: () => request }),
    };
    const db = { transaction: () => transaction, close: vi.fn() };
    vi.stubGlobal('indexedDB', { open: () => {
      const openRequest = { result: db, onsuccess: null as (() => void) | null, onerror: null as (() => void) | null };
      queueMicrotask(() => openRequest.onsuccess?.());
      return openRequest;
    } });

    const write = kvSet('paired', { token: 'saved' });
    await Promise.resolve();
    await Promise.resolve();
    const requestSuccess = () => request.onsuccess?.();
    const transactionComplete = () => transaction.oncomplete?.();
    requestSuccess();
    let resolved = false;
    void write.then(() => { resolved = true; });
    await Promise.resolve();
    expect(resolved).toBe(false);
    transactionComplete();
    await expect(write).resolves.toBeUndefined();
    expect(db.close).toHaveBeenCalledOnce();
  });

  it('rejects an aborted write even after the request succeeds', async () => {
    const request = { result: undefined, onsuccess: null as (() => void) | null, onerror: null };
    const transaction = {
      oncomplete: null,
      onerror: null,
      onabort: null as (() => void) | null,
      objectStore: () => ({ put: () => request }),
    };
    const db = { transaction: () => transaction, close: vi.fn() };
    vi.stubGlobal('indexedDB', { open: () => {
      const r = { result: db, onsuccess: null as (() => void) | null, onerror: null };
      queueMicrotask(() => r.onsuccess?.());
      return r;
    } });
    const write = kvSet('paired', {});
    await Promise.resolve();
    await Promise.resolve();
    request.onsuccess?.();
    transaction.onabort?.();
    await expect(write).rejects.toThrow('IndexedDB transaction aborted.');
  });
});
