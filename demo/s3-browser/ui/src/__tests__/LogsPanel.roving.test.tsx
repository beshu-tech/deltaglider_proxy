/** R19-10 (classic): the log lines are one tab stop; the arrow keys, Home, End and Page keys move between them. */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { LogEntry } from '../adminApi';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { mockLayout } from '../test/layout';
import LogsPanel from '../components/LogsPanel';
import { rovingTarget } from '../rovingList';

const lines: LogEntry[] = Array.from({ length: 5 }, (_, i) => ({
  seq: 5 - i, ts: '2026-10-30T10:00:00Z', level: 'INFO', target: 'deltaglider_proxy::api', message: `line number ${5 - i}`, fields: {},
}));

beforeEach(() => {
  mockLayout(30);
  mockFetch().on('GET', '/_/api/admin/logs', () => json({ entries: lines, limit: 2000, truncated: false, last_seq: 5, boot_id: 'b' }));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

test('rovingTarget: every key of the list, clamped, null for others', () => {
  const t = (k: string, at: number, n: number) => rovingTarget(k, at, n);
  expect([t('ArrowDown', 0, 5), t('ArrowDown', 4, 5), t('ArrowUp', 0, 5), t('ArrowUp', 3, 5)]).toEqual([1, 4, 0, 2]);
  expect([t('PageDown', 2, 30), t('PageDown', 25, 30), t('PageUp', 4, 30), t('Home', 9, 30), t('End', 3, 30)]).toEqual([12, 29, 0, 0, 29]);
  expect([t('a', 0, 5), t('Enter', 0, 5), t('ArrowDown', 0, 0)]).toEqual([null, null, null]);
});

test('one line holds the tab stop, the arrows and End move it, Home returns, Tab leaves the list', async () => {
  const user = userEvent.setup();
  renderWithQuery(
    <>
      <LogsPanel />
      <button>after</button>
    </>,
  );
  const rows = async () => (await screen.findAllByRole('button', { name: /line number/ }));
  expect(await rows()).toHaveLength(5);
  const stops = () => screen.getAllByRole('button', { name: /line number/ }).filter((r) => r.tabIndex === 0);
  expect(stops()).toHaveLength(1);
  stops()[0].focus();
  expect(screen.getByRole('button', { name: /line number 5/ })).toHaveFocus();
  await user.keyboard('{ArrowDown}{ArrowDown}');
  expect(screen.getByRole('button', { name: /line number 3/ })).toHaveFocus();
  expect(stops()).toHaveLength(1);
  expect(stops()[0]).toHaveFocus();
  await user.keyboard('{End}');
  await waitFor(() => expect(screen.getByRole('button', { name: /line number 1/ })).toHaveFocus());
  await user.keyboard('{Home}');
  await waitFor(() => expect(screen.getByRole('button', { name: /line number 5/ })).toHaveFocus());
  await user.keyboard('{ArrowDown}{Enter}');
  expect(screen.getByRole('button', { name: /line number 4/ })).toHaveAttribute('aria-expanded', 'true');
  await user.tab();
  expect(screen.getByRole('button', { name: 'after' })).toHaveFocus();
});
