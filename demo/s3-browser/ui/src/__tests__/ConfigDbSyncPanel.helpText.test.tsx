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
      json({ status: { healthy: false, pending_upload: true, push_error: 'Upload of the config DB to the sync bucket failed: NoSuchKey', pull_error: null, last_error_at: 1_798_700_000, last_pull_ok_at: null, last_push_ok_at: null } }),
    );
  renderWithQuery(<ConfigDbSyncPanel />);
  expect(await screen.findByText('Failing · dgp-iam-state')).toBeInTheDocument();
  expect(screen.getByText(/Upload of the config DB to the sync bucket failed: NoSuchKey/)).toBeInTheDocument();
  expect(screen.queryByText(/Active/)).toBeNull();
});

test('a healthy sync shows Active', async () => {
  mockFetch()
    .on('GET', '/_/api/admin/config/section/advanced', json({ config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [], config_sync_bucket: 'dgp-iam-state' }))
    .on('GET', '/_/api/admin/config/sync', json({ status: { healthy: true, pending_upload: false, push_error: null, pull_error: null, last_error_at: null, last_pull_ok_at: 1, last_push_ok_at: 1 } }));
  renderWithQuery(<ConfigDbSyncPanel />);
  expect(await screen.findByText('Active · dgp-iam-state')).toBeInTheDocument();
});
