// The Objects sidebar's New Bucket… link (?new=bucket) opens the New Bucket dialog; closing it takes the request out of the URL.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import SettingsPage from '../next/SettingsPage';
import { newBucketHref } from '../next/settingsNav';
import { settingsRoute } from '../nextUi';
import { eff } from '../test/encryption';
import { giveSessionKeys } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { useUrlRouter } from '../useUrlRouter';

beforeEach(() => {
  const http = mockFetch();
  giveSessionKeys();
  vi.stubGlobal('isSecureContext', true);
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], default_backend: 'local', backends: [], bucket_policies: {} }));
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify({ buckets: {} }), { status: 200, headers: { 'content-type': 'application/json', etag: '"v1"' } }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', backend_name: 'local', effective_encryption: eff({ backend: 'local' }) }] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [{ name: 'local', type: 'filesystem' }], default_backend: 'local' }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

function Harness() {
  const r = useUrlRouter();
  const route = settingsRoute(r.subPath);
  return (
    <ToastProvider>
      {route ? <SettingsPage route={route} search={r.search} navigate={r.navigate} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} /> : <p>Elsewhere</p>}
    </ToastProvider>
  );
}

test('the link opens the New Bucket dialog, and Cancel removes the request from the URL', async () => {
  window.history.replaceState(null, '', newBucketHref());
  renderWithQuery(<Harness />);
  const dialog = await screen.findByRole('dialog', { name: 'New Bucket' });
  expect(dialog).toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'New Bucket' })).toBeNull());
  expect(window.location.search).not.toContain('new=bucket');
});

test('Settings › Buckets without the request opens no dialog', async () => {
  window.history.replaceState(null, '', '/_/admin/storage/buckets?ui=next');
  renderWithQuery(<Harness />);
  await screen.findByRole('heading', { name: 'Buckets' });
  expect(screen.queryByRole('dialog', { name: 'New Bucket' })).toBeNull();
});
