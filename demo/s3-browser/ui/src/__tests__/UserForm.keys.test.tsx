// Classic user editor: the key-change confirm says what the save does, a stand-in key shows no "Active" chip, and the form shows the stored row after a save.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { NavigationContext } from '../NavigationContext';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const DANA = { id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u1' };
const DUP = { ...DANA, name: 'dup-a', access_key_id: 'DISABLED-DUPLICATE-1a5e0123456789ab' };
let http: ReturnType<typeof mockFetch>;
let stored: Record<string, unknown>;

function setup(user: Record<string, unknown>) {
  stored = { ...user };
  http.on('GET', '/_/api/admin/users', () => json([stored]));
  http.on('PUT', '/_/api/admin/users/1', (req: RecordedRequest) => {
    const body = req.body as { name: string; access_key_id?: string; secret_access_key?: string };
    if (typeof body.access_key_id === 'string' && body.access_key_id.startsWith('DISABLED-DUPLICATE-')) return json({ error: 'a stand-in key cannot be set' }, 400);
    const standIn = String(stored.access_key_id).startsWith('DISABLED-DUPLICATE-');
    const ak = body.access_key_id ?? (standIn && body.secret_access_key ? 'AKFRESH0000000001' : stored.access_key_id);
    stored = { ...stored, name: body.name, access_key_id: ak, version: `${String(stored.version)}+` };
    return json({ ...stored, ...(body.secret_access_key ? { secret_access_key: body.secret_access_key } : {}) });
  });
  renderWithQuery(
    <NavigationContext.Provider value={{ subPath: 'access/users', navigate: () => {} }}>
      <UsersPanel search="?user=1" />
    </NavigationContext.Provider>,
  );
}

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('a generated secret: the confirm says that the page made it and that the access key ID stays', async () => {
  const user = userEvent.setup();
  setup(DANA);
  await screen.findByDisplayValue('dana');
  await user.click(screen.getByRole('button', { name: 'Generate random secret' }));
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent(/This page made a new random secret key/);
  expect(dialog).toHaveTextContent(/The access key ID stays/);
  expect(dialog).not.toHaveTextContent(/the one you typed/);
});

test('a typed secret: the confirm says so, and that the access key ID stays', async () => {
  const user = userEvent.setup();
  setup(DANA);
  await screen.findByDisplayValue('dana');
  await user.type(screen.getByPlaceholderText('Unchanged'), 'typed-secret-0123456789');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent(/The new secret key is the one you typed/);
  expect(dialog).toHaveTextContent(/The access key ID stays/);
});

test('a stand-in key: the header chip says that the key signs nothing, not "Active"', async () => {
  setup(DUP);
  const heading = await screen.findByRole('heading', { name: /Edit: dup-a/ });
  const header = heading.parentElement as HTMLElement;
  expect(within(header).queryByText('Active')).toBeNull();
  expect(within(header).getByText('Key signs nothing')).toBeInTheDocument();
});

test('a stand-in key: the confirm says that the access key ID is new too', async () => {
  const user = userEvent.setup();
  setup(DUP);
  await screen.findByDisplayValue('dup-a');
  await user.click(screen.getByRole('button', { name: 'Generate random secret' }));
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent(/a new access key ID/);
  expect(dialog).not.toHaveTextContent(/The access key ID stays/);
});

test('a stand-in key: after the save the form shows the new access key ID, and the next save sends no key', async () => {
  const user = userEvent.setup();
  setup(DUP);
  await screen.findByDisplayValue('dup-a');
  await user.click(screen.getByRole('button', { name: 'Generate random secret' }));
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('button', { name: 'Update credentials' }));
  await user.click(await screen.findByRole('button', { name: 'I copied it' }));
  await waitFor(() => expect(screen.getByLabelText('Access key ID')).toHaveValue('AKFRESH0000000001'));
  expect(screen.queryByText(/This access key signs nothing/)).toBeNull();
  const name = screen.getByDisplayValue('dup-a');
  await user.clear(name);
  await user.type(name, 'dup-b');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/users/1')).toHaveLength(2));
  const second = http.callsTo('PUT', '/_/api/admin/users/1')[1].body as Record<string, unknown>;
  expect(second).toMatchObject({ name: 'dup-b' });
  expect(second).not.toHaveProperty('access_key_id');
  expect(second).not.toHaveProperty('secret_access_key');
});
