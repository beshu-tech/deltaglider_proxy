// R17-F: the classic lists that can pass 50 rows have a filter (the shared ListFilter).
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BucketsPanel from '../components/BucketsPanel';
import { LifecycleRulesPanel, ReplicationRulesPanel } from '../components/jobs/RulesPanel';
import SessionsPanel from '../components/SessionsPanel';
import type { JobRow } from '../jobsView';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { eff } from '../test/encryption';

const pad = (i: number) => String(i).padStart(4, '0');
// More than the 50 rows where the filter starts, and enough for 10 matches of `bk-007`.
const N = 90;
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

const jobRow = (kind: 'replication' | 'lifecycle', i: number): JobRow => ({
  id: `${kind}:${kind === 'replication' ? 'rep' : 'lc'}-rule-${pad(i)}`,
  kind,
  name: `${kind === 'replication' ? 'rep' : 'lc'}-rule-${pad(i)}`,
  scope: { bucket: `bk-${pad(i)}`, ...(kind === 'replication' ? { target: 'mirror' } : {}) },
  trigger: 'scheduled',
  enabled: true,
  paused: false,
  status: 'idle',
  progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 },
  detail: {},
});
const rules = (kind: 'replication' | 'lifecycle') =>
  Array.from({ length: N }, (_, i) =>
    kind === 'replication'
      ? { name: `rep-rule-${pad(i)}`, enabled: true, source: { bucket: `bk-${pad(i)}`, prefix: '' }, destination: { bucket: 'mirror', prefix: '' }, interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [] }
      : { name: `lc-rule-${pad(i)}`, enabled: true, bucket: `bk-${pad(i)}`, prefix: 'logs/', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 },
  );

test.each([
  ['replication', ReplicationRulesPanel, 'rep'],
  ['lifecycle', LifecycleRulesPanel, 'lc'],
] as const)('%s: the rule list has a filter that narrows it and says when none match', async (kind, Panel, short) => {
  http.on('GET', '/_/api/admin/jobs', () => json({ jobs: Array.from({ length: N }, (_, i) => jobRow(kind, i)) }));
  http.on('GET', '/_/api/admin/config/section/storage', json({ [kind]: { enabled: true, tick_interval: '30s', rules: rules(kind) } }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  renderWithQuery(<Panel />);
  const filter = await screen.findByRole('textbox', { name: 'Filter rules' });
  await screen.findByText(`${short}-rule-0000`);
  const count = () => document.querySelectorAll('.dg-record-row').length;
  expect(count()).toBe(N);
  // One change event per query: each render of the rule rows costs ~15 ms a row, and 20 keystrokes plus 3 clears re-rendered them all (7 s at idle, over 60 s under load).
  const query = (text: string) => fireEvent.change(filter, { target: { value: text } });
  query('rule-0042');
  expect(count()).toBe(1);
  query('bk-007');
  expect(count()).toBe(10);
  query('zzzz');
  expect(count()).toBe(0);
  expect(screen.getByText('No rule matches “zzzz”')).toBeInTheDocument();
});

test('Buckets: the list has a filter that narrows it', async () => {
  const names = Array.from({ length: N }, (_, i) => `bk-${pad(i)}-bucket`);
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75, backends: [], bucket_policies: {} }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: names.map((name) => ({ name, backend_name: 'default', effective_encryption: eff({ backend: 'default' }) })) }));
  http.on('GET', '/_/api/admin/config/section/storage', json({ buckets: {} }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('GET', '/_/api/admin/encryption-witness', json(null));
  renderWithQuery(<BucketsPanel />);
  const user = userEvent.setup();
  const filter = await screen.findByRole('textbox', { name: 'Filter buckets' });
  const cards = () => screen.queryAllByRole('button', { name: /^bk-\d{4}-bucket / });
  expect(cards()).toHaveLength(N);
  await user.type(filter, 'bk-0042');
  expect(cards()).toHaveLength(1);
  await user.clear(filter);
  await user.type(filter, 'zzzz');
  expect(cards()).toHaveLength(0);
  expect(screen.getByText('No bucket matches “zzzz”')).toBeInTheDocument();
});

test('Sessions: the list has a filter that narrows the signed-in users', async () => {
  const session = (i: number) => ({ id: `s-${pad(i)}`, auth: 'iam', admin_gui: true, identity: `user-${pad(i)}`, ip: '10.0.0.7', age_secs: 90 + i, current: false });
  http.on('GET', '/_/api/admin/sessions', json({ sessions: Array.from({ length: 60 }, (_, i) => session(i)) }));
  http.on('GET', '/_/api/admin/config', json({ config_sync_bucket: 'dgp-sync' }));
  http.on('GET', '/_/api/admin/users', json([]));
  renderWithQuery(<SessionsPanel />);
  const user = userEvent.setup();
  const filter = await screen.findByRole('textbox', { name: 'Filter sessions' });
  expect(screen.getAllByRole('region', { name: /^Sessions of user-/ })).toHaveLength(60);
  await user.type(filter, 'user-0007');
  expect(screen.getAllByRole('region', { name: /^Sessions of user-/ })).toHaveLength(1);
  await user.clear(filter);
  await user.type(filter, 'zzzz');
  expect(screen.queryAllByRole('region', { name: /^Sessions of user-/ })).toHaveLength(0);
  expect(screen.getByText('No session matches “zzzz”')).toBeInTheDocument();
});
