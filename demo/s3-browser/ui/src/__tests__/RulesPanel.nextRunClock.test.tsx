// R30-5: the classic rule row reads the exact clock, so its "next run in" text matches the new interface.
import { screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { JobRow } from '../jobsView';
import { ReplicationRulesPanel } from '../components/jobs/RulesPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// 12:03:20, three minutes and twenty seconds past a five-minute mark.
const NOW = Date.UTC(2026, 11, 26, 12, 3, 20);
const rule: JobRow = {
  id: 'replication:nightly-dr',
  kind: 'replication',
  name: 'nightly-dr',
  scope: { bucket: 'releases', target: 'db-archive' },
  trigger: 'interval',
  enabled: true,
  paused: false,
  status: 'completed',
  progress: { processed: 0, skipped: 0, failed: 0, bytes: 0, deleted: 0 },
  last_run_at: NOW / 1000 - 600,
  next_due_at: NOW / 1000 + 17 * 60,
  detail: {},
};

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(NOW);
  const http = mockFetch();
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [rule] }));
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

test('a rule due in 17 minutes says "~17 min", whatever the minute of the clock', async () => {
  renderWithQuery(<ReplicationRulesPanel />);
  await screen.findByText('nightly-dr');
  const row = screen.getAllByText('nightly-dr').map((e) => e.closest('[role="row"]')).find((r): r is HTMLElement => !!r)!;
  expect(within(row).getByText(/next run in/)).toHaveTextContent('next run in ~17 min');
});
