// R63-2: classic Preview shows a result only after Check, and only for the address that was checked.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

test('R63-2 Preview says nothing while the address is typed; a result stays with the address that was checked', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/ext-auth/providers', json([{ id: 7, name: 'corp', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Corp SSO', client_id: 'cid', client_secret: '****', issuer_url: 'https://idp.acme.example', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1' }]));
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([]));
  http.on('GET', '/_/api/admin/ext-auth/identities', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('POST', '/_/api/admin/ext-auth/mappings/preview', json({ group_ids: [1, 2], group_names: ['sso-rx', 'sso-ro'] }));
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  const field = await screen.findByPlaceholderText('Test email address...');
  await user.type(field, 'x');
  expect(screen.queryByRole('status')).toBeNull();
  expect(screen.queryByText(/No (email rule|matching groups)/)).toBeNull();
  await user.type(field, '.dev@example.com');
  await user.click(screen.getByRole('button', { name: 'Check' }));
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('This address gets the groups sso-rx, sso-ro.'));
  await user.type(field, 'm');
  expect(screen.queryByRole('status')).toBeNull();
  expect(screen.queryByText(/No (email rule|matching groups)/)).toBeNull();
});
