import { lazy, type ComponentType } from 'react';
import { readStorage, removeStorage, writeStorage } from './safeStorage';

const FLAG = 'dgp.chunkReloadSpent';
/** A page that shows no chunk error for this long has mounted for good. */
const MOUNT_OK_MS = 10_000;

let reloading = false;

export function clearChunkReloadFlag(): void {
  reloading = false;
  removeStorage(FLAG, 'session');
}

/** Reload once for a failed chunk; 'failed' when the one reload is spent or cannot be recorded. */
export function recoverFromChunkError(reload: () => void = () => window.location.reload()): 'reloading' | 'failed' {
  if (reloading) return 'reloading';
  if (readStorage(FLAG, 'session') !== null) return 'failed';
  writeStorage(FLAG, '1', 'session');
  // Storage that cannot hold the flag would reload forever.
  if (readStorage(FLAG, 'session') !== '1') return 'failed';
  reloading = true;
  reload();
  return 'reloading';
}

/** After a mount with no chunk error for a while, the spent reload is forgotten; the returned function cancels that. */
export function confirmMount(): () => void {
  const timer = setTimeout(clearChunkReloadFlag, MOUNT_OK_MS);
  return () => clearTimeout(timer);
}

/** The only way to lazy-load a screen: a failed chunk reloads the page once. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- `lazy` itself takes ComponentType<any>
export function lazyChunk<T extends ComponentType<any>>(load: () => Promise<{ default: T }>) {
  return lazy(async () => {
    try {
      const module = await load();
      // Vite resolves with undefined when vite:preloadError was handled: the reload is under way.
      if (module === undefined) return new Promise<never>(() => {});
      return module;
    } catch (error) {
      if (recoverFromChunkError() === 'reloading') return new Promise<never>(() => {});
      throw error;
    }
  });
}

/** Vite fires this when a chunk or its CSS fails to preload; a reload is the retry. */
export function installChunkRecovery(): void {
  window.addEventListener('vite:preloadError', (event) => {
    if (recoverFromChunkError() === 'reloading') event.preventDefault();
  });
}
