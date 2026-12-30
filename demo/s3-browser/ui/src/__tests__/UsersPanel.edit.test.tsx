/**
 * F23 (epic #146): saving a user edit is ONE request. A rename and a new
 * access key used to go as `PUT /users/:id` and then `POST …/rotate-keys`;
 * the second one could be refused (the key belongs to another user) after the
 * first had committed, and the form showed only the error while the rename
 * was live. Now both go in the one `PUT`; a refusal applies nothing.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { NavigationContext } from '../NavigationContext';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

function Host() {
  const [search, setSearch] = useState('?user=1');
  return (
    <NavigationContext.Provider
      value={{ subPath: 'access/users', navigate: (url) => setSearch(url.includes('?') ? url.slice(url.indexOf('?')) : '') }}
    >
      <UsersPanel search={search} />
    </NavigationContext.Provider>
  );
}

const DANA = { id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u1' };
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', json([DANA]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('POST', '/_/api/admin/users/1/rotate-keys', () => {
    throw new Error('the user edit must not rotate the keys with a second request');
  });
});
afterEach(() => vi.unstubAllGlobals());

async function renameAndRekey(newName: string, newKey: string) {
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  const name = await screen.findByDisplayValue('dana');
  await user.clear(name);
  await user.type(name, newName);
  const key = screen.getByPlaceholderText('AKDANA');
  await user.clear(key);
  await user.type(key, newKey);
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  // New keys ask first: the new secret is shown only once.
  await user.click(await screen.findByRole('button', { name: 'Update credentials' }));
}

test('a rename with a new access key is one PUT carrying both', async () => {
  http.on('PUT', '/_/api/admin/users/1', (req: RecordedRequest) =>
    json({ ...DANA, name: (req.body as { name: string }).name, access_key_id: 'AKNEWKEY0000000001', secret_access_key: 'fresh-secret' }),
  );
  await renameAndRekey('dana2', 'AKNEWKEY0000000001');
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/users/1')).toHaveLength(1));
  expect(http.callsTo('PUT', '/_/api/admin/users/1')[0].body).toMatchObject({ name: 'dana2', access_key_id: 'AKNEWKEY0000000001' });
  expect(http.callsTo('POST', '/_/api/admin/users/1/rotate-keys')).toHaveLength(0);
});

test('a refused edit shows the refusal and sends nothing else', async () => {
  http.on('PUT', '/_/api/admin/users/1', json({ error: 'A user with this access key id exists' }, 409));
  await renameAndRekey('dana2', 'AKTAKEN000000000001');
  expect((await screen.findAllByText(/access key id exists/i)).length).toBeGreaterThan(0);
  expect(http.callsTo('PUT', '/_/api/admin/users/1')).toHaveLength(1);
  expect(http.callsTo('POST', '/_/api/admin/users/1/rotate-keys')).toHaveLength(0);
});

test('a save holds the version the form was opened with, also after the list was read again: an older one is refused; the next save sends the answered one', async () => {
  let stored: Record<string, unknown> = { ...DANA, version: 'v1' };
  http.on('GET', '/_/api/admin/users', () => json([stored]));
  let reply = () => json({ error: 'stale_version', message: 'the user changed after you loaded it, so nothing was saved. Reload it and make your change again' }, 409);
  http.on('PUT', '/_/api/admin/users/1', () => reply());
  const user = userEvent.setup();
  const { client } = renderWithQuery(<Host />);
  const name = await screen.findByDisplayValue('dana');
  await user.type(name, '2');
  stored = { ...DANA, enabled: false, version: 'v2' };
  await client.invalidateQueries();
  const save = screen.getByRole('button', { name: 'Save user' });
  await user.click(save);
  const reload = await screen.findByRole('button', { name: 'Load current values' });
  const versions = () => http.callsTo('PUT', '/_/api/admin/users/1').map((c) => c.headers['if-match']);
  // The form's v1 is older than the list the page shows: refused before it is sent.
  expect(versions()).toEqual([]);

  // The way on: the form starts again from the stored row.
  await user.click(reload);
  await waitFor(() => expect(screen.getByRole('textbox', { name: /^Name/ })).toHaveValue('dana'));
  expect(screen.queryByRole('button', { name: 'Load current values' })).toBeNull();
  reply = () => {
    stored = { ...DANA, name: 'dana2', version: 'v3' };
    return json(stored);
  };
  const saveAgain = () => user.click(screen.getByRole('button', { name: 'Save user' }));
  await user.type(screen.getByRole('textbox', { name: /^Name/ }), '2');
  await saveAgain();
  await waitFor(() => expect(versions()).toEqual(['"v2"']));
  await user.type(screen.getByRole('textbox', { name: /^Name/ }), '3');
  await saveAgain();
  await waitFor(() => expect(versions()).toEqual(['"v2"', '"v3"']));
});

test('a new secret goes with one save only: the next save does not rotate it again', async () => {
  let stored: Record<string, unknown> = DANA;
  http.on('GET', '/_/api/admin/users', () => json([stored]));
  http.on('PUT', '/_/api/admin/users/1', (req: RecordedRequest) => {
    const { secret_access_key: secret, ...rest } = req.body as Record<string, unknown>;
    stored = { ...stored, ...rest, version: `v${http.callsTo('PUT', '/_/api/admin/users/1').length + 1}` };
    return json({ ...stored, ...(secret ? { secret_access_key: secret } : {}) });
  });
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  await screen.findByDisplayValue('dana');
  await user.type(screen.getByPlaceholderText('Unchanged'), 'a-new-secret-0123456789');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  await user.click(await screen.findByRole('button', { name: 'Update credentials' }));
  await waitFor(() => expect(screen.getByPlaceholderText('Unchanged')).toHaveValue(''));
  await user.type(screen.getByRole('textbox', { name: /^Name/ }), '2');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/users/1')).toHaveLength(2));
  const [first, second] = http.callsTo('PUT', '/_/api/admin/users/1').map((c) => c.body);
  expect(first).toMatchObject({ secret_access_key: 'a-new-secret-0123456789' });
  expect(second).not.toHaveProperty('secret_access_key');
});

test('Delete user of the signed-in user: the refusal text shows in the form (UX r9 #15)', async () => {
  const user = userEvent.setup();
  http.on(
    'DELETE',
    '/_/api/admin/users/1',
    json({ error: 'own_identity', message: 'You cannot delete dana: you are signed in as this user' }, 409),
  );
  renderWithQuery(<Host />);
  await screen.findByDisplayValue('dana');
  await user.click(screen.getByRole('button', { name: 'Delete user' }));
  await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Delete' }));
  expect((await screen.findAllByText(/You cannot delete dana: you are signed in as this user/)).length).toBeGreaterThan(0);
});

test('R54-5 a key ID or secret under 16 characters shows its rule before the confirm, and sends nothing', async () => {
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  const key = await screen.findByPlaceholderText('AKDANA');
  await user.clear(key);
  await user.type(key, 'abc');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  expect(await screen.findByText(/access key ID must have at least 16 characters/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Update credentials' })).toBeNull();
  await user.clear(key);
  await user.type(key, 'AKDANA');
  await user.type(screen.getByPlaceholderText('Unchanged'), 'short');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  expect(await screen.findByText(/secret access key must have at least 16 characters/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Update credentials' })).toBeNull();
  expect(http.callsTo('PUT', '/_/api/admin/users/1')).toHaveLength(0);
});

test('R54-5 the confirm of a typed secret does not say the secret is shown only once', async () => {
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  await screen.findByDisplayValue('dana');
  await user.type(screen.getByPlaceholderText('Unchanged'), 'a-typed-secret-of-enough-length');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  const confirm = await screen.findByRole('dialog');
  expect(confirm).toHaveTextContent('Update the credentials?');
  expect(confirm).not.toHaveTextContent('shown only once');
});
