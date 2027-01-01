/**
 * Docs-audit finding 4: the Sync bucket help said "the most recently saved
 * copy wins". The sync is a three-way merge by name (config_db/iam_merge.rs):
 * edits from two instances both survive, and only a field changed on both
 * sides goes to the newer change.
 */
import { screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ConfigDbSyncPanel } from '../components/advancedPanels';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { FAILING_PUSH_ERROR, SYNC_STATUS_SERVER } from '../test/syncStatusFixture';

beforeEach(() => {
  mockFetch()
    .on('GET', '/_/api/admin/config/section/advanced', json({ config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('the Sync bucket help describes the merge, not last-writer-wins', async () => {
  renderWithQuery(<ConfigDbSyncPanel />);
  const help = await screen.findByText(/Every instance must point at the same bucket/);
  expect(help.textContent).not.toMatch(/most recently saved copy wins/);
  expect(help.textContent).toMatch(/merge/);
});

// R25-7: the chips offered example names that are not buckets of this instance.
test('the Sync bucket field offers no example names', async () => {
  renderWithQuery(<ConfigDbSyncPanel />);
  await screen.findByText(/Every instance must point at the same bucket/);
  expect(screen.queryByText('Try:')).toBeNull();
  expect(screen.queryByText('prod-dgp-config')).toBeNull();
});

// R59-2: the pill read "Active" while the uploads failed.
test('a sync whose upload fails shows Failing and the error, not Active', async () => {
  mockFetch()
    .on('GET', '/_/api/admin/config/section/advanced', json({ config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [], config_sync_bucket: 'dgp-iam-state' }))
    .on(
      'GET',
      '/_/api/admin/config/sync',
      json(SYNC_STATUS_SERVER.failing),
    );
  renderWithQuery(<ConfigDbSyncPanel />);
  expect(await screen.findByText('Failing · dgp-iam-state')).toBeInTheDocument();
  expect(screen.getByText(FAILING_PUSH_ERROR, { exact: false })).toBeInTheDocument();
  expect(screen.queryByText(/Active/)).toBeNull();
});

test('a healthy sync shows Active', async () => {
  mockFetch()
    .on('GET', '/_/api/admin/config/section/advanced', json({ config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [], config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config/sync', json(SYNC_STATUS_SERVER.healthy));
  renderWithQuery(<ConfigDbSyncPanel />);
  expect(await screen.findByText('Active · dgp-iam-state')).toBeInTheDocument();
});

// R61-5: a mode alarm is no failure: the sync runs and merges.
test('a mode alarm does not claim that the sync does not work', async () => {
  const conflict = 'The sync bucket is also used by instances in GUI mode. This instance is declarative.';
  mockFetch()
    .on('GET', '/_/api/admin/config/section/advanced', json({ config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [], config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config/sync', json({ ...SYNC_STATUS_SERVER.healthy, healthy: false, iam_mode_conflict: conflict }));
  renderWithQuery(<ConfigDbSyncPanel />);
  expect(await screen.findByText(conflict)).toBeInTheDocument();
  expect(screen.queryByText('The sync does not work')).toBeNull();
  expect(screen.getByText('The instances use different IAM modes')).toBeInTheDocument();
});

test('an upload error keeps the title that says the sync does not work', async () => {
  mockFetch()
    .on('GET', '/_/api/admin/config/section/advanced', json({ config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [], config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config/sync', json(SYNC_STATUS_SERVER.failing));
  renderWithQuery(<ConfigDbSyncPanel />);
  expect(await screen.findByText('The sync does not work')).toBeInTheDocument();
});
