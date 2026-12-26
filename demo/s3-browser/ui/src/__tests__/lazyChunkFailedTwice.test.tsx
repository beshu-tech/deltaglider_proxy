/** A lazy chunk that fails again after the one reload ends in a plain error page, not a blank one. */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ComponentType } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import ChunkErrorBoundary from '../ChunkErrorBoundary';
import { clearChunkReloadFlag } from '../chunkRecovery';
import { AdminScreen } from '../screens/LazyScreens';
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

test('after the one reload a second failure shows a plain error with a Reload button, not a blank page', async () => {
  writeStorage('dgp.chunkReloadSpent', '1', 'session');
  render(
    <ChunkErrorBoundary>
      {bare(AdminScreen)}
    </ChunkErrorBoundary>,
  );
  expect(await screen.findByRole('alert')).toHaveTextContent('The page did not load');
  expect(reload).not.toHaveBeenCalled();
  await userEvent.click(screen.getByRole('button', { name: 'Reload' }));
  expect(reload).toHaveBeenCalledTimes(1);
  expect(readStorage('dgp.chunkReloadSpent', 'session')).toBeNull();
});

