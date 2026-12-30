/**
 * The server clears a stored client secret when the issuer URL or the network
 * policy changes and no new secret comes with it. The provider form says so
 * next to the issuer field before the save, and the note goes when the issuer
 * is back or a secret is typed.
 */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const PROVIDER = {
  id: 7,
  name: 'corp-sso',
  provider_type: 'oidc',
  enabled: true,
  priority: 0,
  display_name: 'Corp SSO',
  client_id: 'dgp',
  client_secret: '****',
  issuer_url: 'https://idp.acme.example',
  scopes: 'openid email profile',
  extra_config: {},
  created_at: '2026-09-01 00:00:00',
  updated_at: '2026-09-01 00:00:00',
};

const NOTE = /clears the stored client secret/i;

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/ext-auth/providers', json([PROVIDER]));
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([]));
  http.on('GET', '/_/api/admin/ext-auth/identities', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

async function openProvider() {
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.click(await screen.findByText('Corp SSO'));
  return user;
}

test('an untouched form shows no note', async () => {
  await openProvider();
  expect(screen.queryByText(NOTE)).not.toBeInTheDocument();
});

test('a moved issuer with a blank secret shows the note, a typed secret hides it', async () => {
  const user = await openProvider();
  const issuer = screen.getByDisplayValue('https://idp.acme.example');
  await user.clear(issuer);
  await user.type(issuer, 'https://login.other.example');
  // Once, under the secret field: the field where the fix is typed.
  expect(await screen.findAllByText(NOTE)).toHaveLength(1);
  await user.type(screen.getByPlaceholderText('Unchanged'), 'typed-again');
  expect(screen.queryByText(NOTE)).not.toBeInTheDocument();
});

test('a stale save is refused, and "Load current values" starts the form again from the stored provider', async () => {
  const PATH = '/_/api/admin/ext-auth/providers';
  let stored = { ...PROVIDER, version: 'p1' };
  http.on('GET', PATH, () => json([stored]));
  http.on('PUT', `${PATH}/7`, (req) => () => {
    if (req.headers['if-match'] !== `"${stored.version}"`) return json({ error: 'stale_version', message: 'the provider changed' }, 409);
    stored = { ...stored, ...(req.body as object), version: 'p3' };
    return json(stored);
  });
  const user = await openProvider();
  await user.type(screen.getByDisplayValue('Corp SSO'), ' mine');
  stored = { ...stored, display_name: 'Theirs', version: 'p2' };
  await user.click(screen.getByRole('button', { name: /^Save/ }));
  await user.click(await screen.findByRole('button', { name: 'Load current values' }));
  await user.type(await screen.findByDisplayValue('Theirs'), '!');
  await user.click(screen.getByRole('button', { name: /^Save/ }));
  await waitFor(() => expect(stored.display_name).toBe('Theirs!'));
  expect(http.callsTo('PUT', `${PATH}/7`).map((c) => c.headers['if-match'])).toEqual(['"p1"', '"p2"']);
});

test('R53-1 classic: the banner of a refused save names the field that another admin changed, with the provider label', async () => {
  const PATH = '/_/api/admin/ext-auth/providers';
  let stored = { ...PROVIDER, version: 'p1' };
  http.on('GET', PATH, () => json([stored]));
  http.on('PUT', `${PATH}/7`, () => json({ error: 'stale_version', message: 'the provider changed' }, 409));
  const user = await openProvider();
  await user.type(screen.getByDisplayValue('Corp SSO'), ' mine');
  stored = { ...stored, client_id: 'theirs', extra_config: { allow_local: true }, version: 'p2' };
  await user.click(screen.getByRole('button', { name: /^Save/ }));
  expect(await screen.findByText('Another admin changed the provider Corp SSO (client ID, network setting) after you opened it, so nothing was saved')).toBeInTheDocument();
});
