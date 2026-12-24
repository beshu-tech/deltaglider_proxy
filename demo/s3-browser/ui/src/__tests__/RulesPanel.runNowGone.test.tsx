/** R20 gone class, classic Rules: Run Now of a rule that another admin deleted says so and the row leaves the list. */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import type { JobRow } from '../jobsView';
import { LifecycleRulesPanel } from '../components/jobs/RulesPanel';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const ROW: JobRow = {
  id: 'lifecycle:expire-nightly-dumps', kind: 'lifecycle', name: 'expire-nightly-dumps',
  scope: { bucket: 'db-archive', prefix: 'nightly/' }, trigger: 'scheduled', enabled: true, paused: false,
  status: 'idle', progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 }, detail: {},
  last_run_at: 1000,
};
afterEach(() => vi.unstubAllGlobals());

test('Run Now of a deleted rule: the sentence shows, the dialog closes and the row goes', async () => {
  let rows = [ROW];
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config/section/storage', json({ lifecycle: { enabled: true, tick_interval: '1h', max_failures_retained: 100, rules: [] } }));
  http.on('GET', '/_/api/admin/jobs', () => json({ jobs: rows }));
  http.on('GET', /\/runs$/, json({ runs: [] }));
  http.on('GET', /\/failures$/, json({ failures: [] }));
  http.on('GET', /\/preview$/, json({ running: false, objects_scanned: 0, objects_affected: 0 }));
  http.on('POST', /\/preview/, () => json({
    computed_at: new Date().toISOString(), objects_scanned: 1, objects_affected: 1, objects_deleted: 1, bytes_affected: 1,
    stored_bytes_affected: 1,
    candidates: [{ bucket: 'db-archive', key: 'nightly/a', action: 'delete', size: 1, stored_size: 1, created_at: new Date().toISOString(), delete_source_after_success: false }],
  }));
  http.on('POST', /\/run-now$/, () => {
    rows = [];
    return gone('rule');
  });
  const user = userEvent.setup();
  renderWithQuery(<LifecycleRulesPanel />);
  const r = (await screen.findByText('expire-nightly-dumps')).closest('[role="row"]') as HTMLElement;
  await user.click(await within(r).findByRole('button', { name: 'Run Now: expire-nightly-dumps' }));
  const dlg = await screen.findByRole('dialog');
  const ok = await within(dlg).findByRole('button', { name: 'Run: delete 1 object' });
  await waitFor(() => expect(ok).toBeEnabled());
  await user.click(ok);
  expect(await screen.findByText(/This rule no longer exists/)).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  await waitFor(() => expect(screen.queryByText('expire-nightly-dumps')).toBeNull());
});
