// R54-4: the Connection box of a new user names a group only when the user is in it.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { UsersList } from '../next/UsersPage';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const G3 = { id: 3, name: 'g3x', description: '', permissions: [], member_ids: [], created_at: '', version: 'g1' };
const navigate = vi.fn();
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/admin/groups', json([G3]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('POST', '/_/api/admin/users', json({ id: 7, name: 'bot', access_key_id: 'AKBOT0000000001X', secret_access_key: 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123', enabled: true, created_at: '', permissions: [], group_ids: [] }, 201));
});
afterEach(() => vi.unstubAllGlobals());

test('the group was deleted before Create User: the dialog says the user is not in it, and the Access line names no group', async () => {
  http.on('PUT', '/_/api/admin/groups/3', gone('group'));
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>
        <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating onCreatingChange={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'bot');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Group' }), 'g3x');
  await user.click(within(dialog).getByRole('button', { name: 'Create User' }));
  const done = await screen.findByRole('dialog', { name: 'User Created' });
  expect(done).toHaveTextContent('The user is not in g3x: This group no longer exists.');
  expect(within(done).getByText('Access')).toBeInTheDocument();
  expect(done).not.toHaveTextContent(/Group g3x/);
});
