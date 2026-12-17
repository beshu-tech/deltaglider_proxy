// R1-60: with the replication switch off, a rule that is on says it does not run (as Lifecycle does).
import { screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ReplicationRulesPanel } from '../components/jobs/RulesPanel';
import { mockRuleEditorRequests } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/storage';
const RULE = {
  name: 'mirror-releases', enabled: true, source: { bucket: 'releases', prefix: '' }, destination: { bucket: 'dr', prefix: '' },
  interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [], strict_content_diff: true,
};
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [], workers: { replication: { enabled: false } } }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  mockRuleEditorRequests(http);
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('the main switch off, a rule on: the page warns that no rule runs', async () => {
  http.on('GET', SECTION, json({ replication: { enabled: false, tick_interval: '30s', max_failures_retained: 100, rules: [RULE] } }));
  renderWithQuery(<ReplicationRulesPanel />);
  await waitFor(() => expect(screen.getByTestId('rules-scheduler-off')).toHaveTextContent('No replication rule runs on schedule or on events while “Run replication rules” is off.'));
});

test('the main switch on: no warning', async () => {
  http.on('GET', SECTION, json({ replication: { enabled: true, tick_interval: '30s', max_failures_retained: 100, rules: [RULE] } }));
  renderWithQuery(<ReplicationRulesPanel />);
  await screen.findByText('mirror-releases');
  expect(screen.queryByTestId('rules-scheduler-off')).toBeNull();
});
