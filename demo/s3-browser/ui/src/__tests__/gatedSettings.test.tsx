import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import GatedSettingsScreen from '../screens/GatedSettingsScreen';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/whoami', json({ mode: 'open', user: null }));
  // An open-mode browser connect: a valid session, but not an admin one.
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: false }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('the new Settings screen asks for the admin password before it calls the admin API', async () => {
  const user = userEvent.setup();
  renderWithQuery(
    <GatedSettingsScreen target={{ kind: 'page', route: { page: 'backends' }, canonical: null }} navigate={vi.fn()} onBack={vi.fn()} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />,
  );
  const password = await screen.findByLabelText('Admin Password');
  expect(http.calls.some((c) => c.path.startsWith('/_/api/admin/backends'))).toBe(false);

  http.on('POST', '/_/api/admin/login', json({ ok: true }));
  // The gate restores the browser's S3 session after the sign-in.
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: '' }));
  await user.type(password, 'testpass');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  expect(await screen.findByRole('heading', { level: 1, name: 'Backends' })).toBeInTheDocument();
});

test.each([
  ['a file-browser session', { valid: true, admin_gui: false }],
  ['an admin-GUI session whose user lost admin', { valid: true, admin_gui: true }],
])('an IAM user who is not an admin, with %s, gets Access Denied on the new Settings screen and no admin request', async (_name, session) => {
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: { name: 'dana', access_key_id: 'AKDANA', is_admin: false, permissions: [] } }));
  http.on('GET', '/_/api/admin/session', json(session));
  renderWithQuery(
    <GatedSettingsScreen target={{ kind: 'page', route: { page: 'users' }, canonical: null }} navigate={vi.fn()} onBack={vi.fn()} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />,
  );
  expect(await screen.findByText('Access Denied')).toBeInTheDocument();
  expect(screen.queryByLabelText('Admin Password')).toBeNull();
  expect(screen.queryByRole('heading', { level: 1, name: 'Users' })).toBeNull();
  expect(http.calls.filter((c) => c.path.startsWith('/_/api/admin/') && c.path !== '/_/api/admin/session')).toEqual([]);
});
