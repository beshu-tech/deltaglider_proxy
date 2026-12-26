/** A lazy chunk that fails to load reloads the page once, then shows a plain error with a Reload button. */
import { render, screen, waitFor } from '@testing-library/react';
import { Suspense, type ComponentType } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { AdminScreen } from '../screens/LazyScreens';
import ChunkErrorBoundary from '../ChunkErrorBoundary';
import { clearChunkReloadFlag, installChunkRecovery, lazyChunk } from '../chunkRecovery';
import { readStorage, writeStorage } from '../safeStorage';

vi.mock('../components/AdminPage', () => {
  throw new Error('Failed to fetch dynamically imported module: AdminPage');
});

const bare = <P extends object>(C: ComponentType<P>) => <C {...({} as P)} />;
const reload = vi.fn();

beforeEach(() => {
  clearChunkReloadFlag();
  reload.mockClear();
  vi.stubGlobal('location', { ...window.location, reload });
  vi.spyOn(console, 'error').mockImplementation(() => {});
});
afterEach(() => vi.unstubAllGlobals());

test('a rejected import inside React.lazy reloads the page once and shows no error meanwhile', async () => {
  render(bare(AdminScreen));
  await waitFor(() => expect(reload).toHaveBeenCalledTimes(1));
  expect(readStorage('dgp.chunkReloadSpent', 'session')).not.toBeNull();
  expect(screen.queryByRole('alert')).toBeNull();
});

test('a vite:preloadError (a failed chunk CSS) reloads the page once and is handled', () => {
  installChunkRecovery();
  const first = new Event('vite:preloadError', { cancelable: true });
  window.dispatchEvent(first);
  expect(reload).toHaveBeenCalledTimes(1);
  expect(first.defaultPrevented).toBe(true);
  const second = new Event('vite:preloadError', { cancelable: true });
  window.dispatchEvent(second);
  expect(reload).toHaveBeenCalledTimes(1);
});

test('a chunk that Vite resolves with nothing (the preload error was handled) stays pending, with no error', async () => {
  const Gone = lazyChunk(() => Promise.resolve(undefined as never));
  render(
    <ChunkErrorBoundary>
      <Suspense fallback={<p>waiting</p>}>
        <Gone />
      </Suspense>
    </ChunkErrorBoundary>,
  );
  await new Promise((done) => setTimeout(done, 50));
  expect(screen.getByText('waiting')).toBeVisible();
  expect(screen.queryByRole('alert')).toBeNull();
});

test('a mounted page forgets the spent reload after 10 s with no error', () => {
  vi.useFakeTimers();
  try {
    writeStorage('dgp.chunkReloadSpent', '1', 'session');
    render(<ChunkErrorBoundary>ok</ChunkErrorBoundary>);
    vi.advanceTimersByTime(9_000);
    expect(readStorage('dgp.chunkReloadSpent', 'session')).toBe('1');
    vi.advanceTimersByTime(2_000);
    expect(readStorage('dgp.chunkReloadSpent', 'session')).toBeNull();
  } finally {
    vi.useRealTimers();
  }
});
