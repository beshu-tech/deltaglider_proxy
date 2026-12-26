/**
 * R28-4: a replication rule of the classic page opens its Verify tab from the "⋯" menu and from `?verify=<rule>`
 * (the link of the new interface); a lifecycle rule has no such item.
 */
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { JobRow } from '../jobsView';
import { LifecycleRulesPanel, ReplicationRulesPanel } from '../components/jobs/RulesPanel';
import { mockRuleEditorRequests } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const row = (kind: 'replication' | 'lifecycle'): JobRow => ({
  id: `${kind}:nightly`, kind, name: 'nightly',
  scope: { bucket: 'releases', target: 'downloads' }, trigger: 'continuous', enabled: true, paused: false,
  status: 'idle', progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 }, detail: {},
});

function serve(kind: 'replication' | 'lifecycle') {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [row(kind)] }));
  http.on('GET', /\/_\/api\/admin\/jobs\/.*\/runs/, json({ runs: [] }));
  http.on('GET', /\/_\/api\/admin\/jobs\/.*\/failures/, json({ failures: [] }));
  http.on('GET', /\/_\/api\/admin\/jobs\/.*\/verify/, json({ status: 'idle' }));
  http.on('GET', '/_/api/admin/config/section/storage', json({
    replication: { enabled: true, rules: [{ name: 'nightly', enabled: true, source: { bucket: 'releases', prefix: '' }, destination: { bucket: 'downloads', prefix: '' } }] },
    lifecycle: { enabled: true, rules: [] },
  }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  mockRuleEditorRequests(http);
}
afterEach(() => vi.unstubAllGlobals());
beforeEach(() => serve('replication'));

test('the "⋯" menu of a replication rule has Verify Copies, which opens the Verify tab', async () => {
  const user = userEvent.setup();
  renderWithQuery(<ReplicationRulesPanel />);
  await screen.findAllByText('nightly');
  const saved = screen.getAllByRole('row').find((r) => /^nightly/.test(r.textContent ?? ''))!;
  await user.click(within(saved).getByRole('button', { name: /^More actions for / }));
  await user.click(await screen.findByRole('menuitem', { name: /Verify Copies/ }));
  const drawer = await screen.findByRole('dialog');
  expect(within(drawer).getByRole('tab', { name: 'Verify', selected: true })).toBeInTheDocument();
  expect(await within(drawer).findByText('Audit replication parity')).toBeInTheDocument();
});

test('?verify=<rule> opens the Verify tab of that rule', async () => {
  renderWithQuery(<ReplicationRulesPanel search="?verify=nightly" />);
  const drawer = await screen.findByRole('dialog');
  expect(await within(drawer).findByRole('tab', { name: 'Verify', selected: true })).toBeInTheDocument();
});

test('a lifecycle rule has no Verify Copies', async () => {
  vi.unstubAllGlobals();
  serve('lifecycle');
  const user = userEvent.setup();
  renderWithQuery(<LifecycleRulesPanel />);
  await screen.findAllByText('nightly');
  const saved = screen.getAllByRole('row').find((r) => /^nightly/.test(r.textContent ?? ''))!;
  await user.click(within(saved).getByRole('button', { name: /^More actions for / }));
  await screen.findByRole('menuitem', { name: /Clone/ });
  expect(screen.queryByRole('menuitem', { name: /Verify Copies/ })).toBeNull();
});
