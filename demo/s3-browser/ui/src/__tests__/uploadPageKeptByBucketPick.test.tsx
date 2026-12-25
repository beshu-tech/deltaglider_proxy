/**
 * Smoke run 51857053333: an account with no access opened the Upload page, its sign-in answer cleared the remembered bucket,
 * and the bucket list that came after it picked the first bucket and sent the page to that bucket's listing.
 * A bucket picked for the user keeps the page they are on; only a click on a bucket opens its listing.
 */
import { act, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const list = vi.hoisted(() => ({ release: () => {}, gate: Promise.resolve() }));

vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return {
    ...real,
    listObjects: async () => ({ objects: [], folders: [], isTruncated: false }),
    // The list answers after the identity does.
    listBuckets: async () => {
      await list.gate;
      return [{ name: 'releases', creationDate: '' }];
    },
    headObject: async () => ({ storageType: 'passthrough', storedSize: 0 }),
  };
});

import Root from '../Root';
import { disconnect } from '../s3client';
import ThemeProvider from '../ThemeProvider';

const SLOW = { timeout: 10_000 };
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  list.gate = new Promise<void>((r) => (list.release = r));
  http = mockFetch();
  for (const m of ['GET', 'POST', 'PUT', 'DELETE']) http.on(m, /./, json({}, 404));
  http.on('GET', '/_/api/admin/session/s3-credentials', json({
    endpoint: 'http://localhost:9000', region: 'us-east-1', bucket: 'releases', access_key_id: 'AK', secret_access_key: 'secret',
  }));
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: false }));
  http.on('GET', '/_/api/whoami', json({
    mode: 'iam', version: '2.3.3', auth_method: 'iam_browser', user: { name: 'noaccess', access_key_id: 'AK', is_admin: false, permissions: [] },
  }));
});
afterEach(() => {
  disconnect();
  vi.unstubAllGlobals();
});

test('an account with no access keeps the Upload page when the bucket list arrives after its identity', async () => {
  window.history.replaceState(null, '', '/_/upload?ui=classic');
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/whoami').length).toBeGreaterThan(0), SLOW);
  await screen.findByRole('heading', { level: 1, name: 'You cannot upload to this bucket' }, SLOW);
  await act(async () => {
    list.release();
    await new Promise((r) => setTimeout(r, 300));
  });
  expect(window.location.pathname).toBe('/_/upload');
  expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('You cannot upload to this bucket');
});
