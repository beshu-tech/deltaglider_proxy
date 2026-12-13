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
});
afterEach(() => vi.unstubAllGlobals());

test('the new Settings screen asks for the admin password before it calls the admin API', async () => {
  const user = userEvent.setup();
  renderWithQuery(
    <GatedSettingsScreen route={{ page: 'backends' }} navigate={vi.fn()} onBack={vi.fn()} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />,
  );
  const password = await screen.findByLabelText('Admin password');
  expect(http.calls.some((c) => c.path.startsWith('/_/api/admin/backends'))).toBe(false);

  http.on('POST', '/_/api/admin/login', json({ ok: true }));
  // The gate restores the browser's S3 session after the sign-in.
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: '' }));
  await user.type(password, 'testpass');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  expect(await screen.findByRole('heading', { level: 1, name: 'Backends' })).toBeInTheDocument();
});
