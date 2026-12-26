/** src/chunkRecovery.ts: one reload per page session, never a loop, also with blocked storage. */
import assert from 'node:assert/strict';
import { afterEach, beforeEach, test } from 'vitest';
import { clearChunkReloadFlag, recoverFromChunkError } from '../chunkRecovery';

function memoryStorage(): Storage {
  const m = new Map<string, string>();
  return {
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, String(v)),
    removeItem: (k: string) => void m.delete(k),
    clear: () => m.clear(),
    key: () => null,
    length: 0,
  };
}

let reloads = 0;
const reload = () => void (reloads += 1);
/** What a reloaded page has: the session flag, and no module state. */
const afterReload = () => {
  const flag = window.sessionStorage.getItem('dgp.chunkReloadSpent');
  clearChunkReloadFlag();
  if (flag) window.sessionStorage.setItem('dgp.chunkReloadSpent', flag);
};

beforeEach(() => {
  reloads = 0;
  Object.defineProperty(globalThis, 'window', { value: { sessionStorage: memoryStorage() }, configurable: true });
  clearChunkReloadFlag();
});
afterEach(() => Reflect.deleteProperty(globalThis, 'window'));

test('the first failure reloads once; more failures of the same page do not reload again', () => {
  assert.equal(recoverFromChunkError(reload), 'reloading');
  assert.equal(recoverFromChunkError(reload), 'reloading');
  assert.equal(reloads, 1);
});

test('after the reload a failure gives up, until the mounted page forgets the reload', () => {
  assert.equal(recoverFromChunkError(reload), 'reloading');
  afterReload();
  assert.equal(recoverFromChunkError(reload), 'failed');
  assert.equal(reloads, 1);
  clearChunkReloadFlag();
  assert.equal(recoverFromChunkError(reload), 'reloading');
  assert.equal(reloads, 2);
});

test('storage that cannot hold the flag never reloads (no loop)', () => {
  Reflect.deleteProperty(globalThis, 'window');
  assert.equal(recoverFromChunkError(reload), 'failed');
  assert.equal(reloads, 0);
});
