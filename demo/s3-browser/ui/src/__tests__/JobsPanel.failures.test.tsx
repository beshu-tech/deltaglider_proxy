/**
 * A finished one-off job with per-object failures shows the failure count in
 * its row on the Jobs page, and the count opens the drawer on the Failures tab.
 */
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { RunEntry } from '../adminApi';
import JobsPanel from '../components/jobs/JobsPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const row: RunEntry = {
  id: 'maintenance:7',
  job_id: 'maintenance:7',
  origin: 'admin',
  kind: 'reencrypt',
  name: 'db-archive',
  scope: { bucket: 'db-archive' },
  trigger: 'oneoff',
  status: 'completed',
  progress: { processed: 40, bytes: 1024, failed: 3, skipped: 0 },
  last_error: "3 object(s) failed; the job's failures list names them",
  detail: {},
};

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [row] }));
  http.on('GET', '/_/api/admin/jobs/maintenance%3A7/runs', json({ runs: [] }));
  http.on(
    'GET',
    '/_/api/admin/jobs/maintenance%3A7/failures',
    json({ failures: [{ id: 1, occurred_at: 1, object_key: 'nightly/2026-06-10.dump', error: 'decrypt failed' }] }),
  );
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: 'default' }));
});
afterEach(() => vi.unstubAllGlobals());

test('the row shows the failure count and it opens the Failures tab', async () => {
  const user = userEvent.setup();
  renderWithQuery(<JobsPanel />);
  const link = await screen.findByRole('button', { name: 'Show failures of db-archive: 3 failed' });
  expect(link.closest('[role="row"]')).not.toBeNull();
  // R10-5: the count is shown once (in the meter); the link only says what it opens.
  expect(within(link).getByText('Show failures')).toBeInTheDocument();
  expect(within(link.closest('[role="row"]') as HTMLElement).getAllByText(/\b3 failed\b/)).toHaveLength(1);
  await user.click(link);
  expect(await screen.findByRole('tab', { name: 'Failures', selected: true })).toBeInTheDocument();
  expect(await screen.findByText('nightly/2026-06-10.dump')).toBeInTheDocument();
});
