// Classic Delete Provider confirm: the same facts as the next interface (the provider's name, and the sessions that end at once).
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const PROVIDER = {
  id: 7, name: 'corp-sso', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Corp SSO', client_id: 'dgp', client_secret: '****',
  issuer_url: 'https://idp.acme.example', scopes: 'openid email profile', extra_config: {}, created_at: '2026-09-01 00:00:00', updated_at: '2026-09-01 00:00:00', version: 'p1',
};

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/ext-auth/providers', json([PROVIDER]));
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([]));
  http.on('GET', '/_/api/admin/ext-auth/identities', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/users', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('the Delete Provider confirm names the provider and says that its sessions end at once', async () => {
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.click(await screen.findByText('Corp SSO'));
  await user.click(screen.getByRole('button', { name: 'Delete' }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent('Delete Provider Corp SSO?');
  expect(dialog).toHaveTextContent(/the sessions that signed in through it end at once/);
  expect(dialog).toHaveTextContent(/No other provider is enabled/);
});
