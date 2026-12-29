/**
 * A created or duplicated user's generated secret is shown exactly once.
 *
 * Pins the browser-review blocker: selecting the new user writes ?user=<id>
 * into the URL, and the URL-sync effect then cleared the credentials, so the
 * secret flashed for one render and was gone. The secret now sits in a modal
 * that only the admin's explicit "I copied it" closes.
 */
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { NavigationContext } from '../NavigationContext';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECRET = 'wJalrXUtnFEMI-generated-secret-1234';

/** Feeds navigate() back into the panel's `search` prop, like the real router. */
function Host() {
  const [search, setSearch] = useState('');
  return (
    <NavigationContext.Provider
      value={{ subPath: 'access/users', navigate: (url) => setSearch(url.includes('?') ? url.slice(url.indexOf('?')) : '') }}
    >
      <UsersPanel search={search} />
      <output data-testid="url-search">{search}</output>
    </NavigationContext.Provider>
  );
}

let http: ReturnType<typeof mockFetch>;
let users: Array<Record<string, unknown>>;

beforeEach(() => {
  users = [
    { id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u1' },
  ];
  http = mockFetch();
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', () => json(users));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('POST', '/_/api/admin/users', () => {
    const created = { id: 2, name: 'ci-uploader', access_key_id: 'AKNEW', enabled: true, created_at: '', permissions: [], group_ids: [] };
    users = [...users, created];
    return json({ ...created, secret_access_key: SECRET });
  });
  http.on('POST', '/_/api/admin/users/1/clone', () => {
    const cloned = { id: 3, name: 'dana-copy', access_key_id: 'AKCLONE', enabled: true, created_at: '', permissions: [], group_ids: [] };
    users = [...users, cloned];
    return json({ ...cloned, secret_access_key: SECRET });
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
});

async function expectSecretModal(user: ReturnType<typeof userEvent.setup>, ak: string) {
  const dialog = await screen.findByRole('dialog', { name: /save these credentials/i });
  expect(within(dialog).getByText(SECRET)).toBeInTheDocument();
  expect(within(dialog).getByText(ak)).toBeInTheDocument();
  // The URL now names the new user; the secret must survive the URL-sync effect that follows.
  await waitFor(() => expect(screen.getByTestId('url-search')).toHaveTextContent(/user=/));
  await act(async () => {});
  expect(screen.getByRole('dialog', { name: /save these credentials/i })).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: /copy secret key/i })).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: /i copied it/i }));
  await waitFor(() => expect(screen.queryByText(SECRET)).not.toBeInTheDocument());
}

test('creating a user shows the generated secret until the admin dismisses it', async () => {
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  await user.click(await screen.findByRole('button', { name: /new/i }));
  // One input event: typing 11 keys re-rendered the whole form 11 times.
  await user.click(screen.getByPlaceholderText('For example ci-bot'));
  await user.paste('ci-uploader');
  await user.click(screen.getByRole('button', { name: /create user/i }));
  await expectSecretModal(user, 'AKNEW');
});

test('duplicating a user shows the fresh secret until the admin dismisses it', async () => {
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  await user.click(await screen.findByRole('button', { name: /^Duplicate .* with fresh credentials$/ }));
  await user.click(await screen.findByRole('button', { name: 'Duplicate user' }));
  await expectSecretModal(user, 'AKCLONE');
});

test('R51-2: classic Duplicate after another admin changed the source user names it, and the next press sends the stored version', async () => {
  http.on('POST', '/_/api/admin/users/1/clone', (req) => () => {
    const src = users.find((u) => u.id === 1) as { version: string };
    if (req.headers['if-match'] !== `"${src.version}"`) return json({ error: 'stale_version', message: 'changed after you loaded it' }, 409);
    return json({ id: 3, name: 'dana-copy', access_key_id: 'AKCLONE', enabled: true, created_at: '', permissions: [], group_ids: [], secret_access_key: SECRET });
  });
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  await user.click(await screen.findByRole('button', { name: /^Duplicate .* with fresh credentials$/ }));
  await screen.findByRole('button', { name: 'Duplicate user' });
  users = [{ ...users[0], permissions: [{ id: 9, effect: 'Allow', actions: ['*'], resources: ['*'] }], version: 'u1x' }];
  await user.click(screen.getByRole('button', { name: 'Duplicate user' }));
  expect(await screen.findByText(/Another admin changed the user dana \(Permissions\)/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Duplicate user' }));
  await expectSecretModal(user, 'AKCLONE');
  expect(http.callsTo('POST', '/_/api/admin/users/1/clone').map((c) => c.headers['if-match'])).toEqual(['"u1"', '"u1x"']);
});
