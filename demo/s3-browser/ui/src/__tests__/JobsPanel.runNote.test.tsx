/** R34-2: a running job shows no retry note from an earlier stop, in the classic list row and in its drawer. */
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { RunEntry } from '../adminApi';
import JobsPanel from '../components/jobs/JobsPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const NOTE = 'copy bigc/data/e000.bin -> releases/cp34i/e000.bin: the backend was busy — the job runs again (retry 1 of 5)';
const row: RunEntry = {
  id: 'maintenance:9',
  job_id: 'maintenance:9',
  origin: 'admin',
  kind: 'copy',
  name: 'bigc',
  scope: { bucket: 'bigc' },
  trigger: 'oneoff',
  status: 'running',
  progress: { processed: 0, total: 150, bytes: 0, failed: 0, skipped: 0 },
  last_error: NOTE,
  detail: {},
};

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [row] }));
  http.on('GET', '/_/api/admin/jobs/maintenance%3A9/runs', json({ runs: [] }));
  http.on('GET', '/_/api/admin/jobs/maintenance%3A9/failures', json({ failures: [] }));
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: 'default' }));
});
afterEach(() => vi.unstubAllGlobals());

test('the row of a running job shows no note of an earlier stop', async () => {
  renderWithQuery(<JobsPanel />);
  await screen.findAllByText(/running/i);
  expect(screen.queryByText(/retry 1 of 5/)).toBeNull();
});

test('the drawer of a running job shows no error alert for the note either', async () => {
  const user = userEvent.setup();
  renderWithQuery(<JobsPanel />);
  await user.click((await screen.findAllByText(/running/i))[0]);
  await screen.findByRole('tab', { name: 'Runs' });
  expect(screen.queryByText(/retry 1 of 5/)).toBeNull();
});

test('the row of a stopped job shows the reason that the runs list carries (R61-2)', async () => {
  const why = 'AccessDenied: the user who started this job is disabled, gone or changed; start the job again as that user';
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [{ ...row, kind: 'delete', status: 'failed', last_error: why }] }));
  renderWithQuery(<JobsPanel />);
  expect(await screen.findByText(/the user who started this job is disabled/)).toBeInTheDocument();
});
