// R21-2: Duplicate User with fresh credentials and Duplicate Group in the next row menus, with the rules of the classic dialog.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { GroupsList } from '../next/GroupsPage';
import { UsersList } from '../next/UsersPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';
const ENG = { id: 1, name: 'Engineering', description: '', permissions: [], member_ids: [3, 4], created_at: '', version: 'g1' };
const EMPTY = { id: 2, name: 'Ops', description: '', permissions: [], member_ids: [], created_at: '', version: 'g2' };
const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCIUPLOADER01', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [1], version: 'u3' };
const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: false, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [1], version: 'u4' };

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();
beforeEach(() => {
  http = mockFetch();
  navigate.mockReset();
  vi.stubGlobal('isSecureContext', true);
  http.on('GET', '/_/api/admin/users', json([CI, DANA]));
  http.on('GET', '/_/api/admin/groups', json([ENG, EMPTY]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const users = () => <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />;
const groups = () => <GroupsList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />;

test('Duplicate User: the name first, then the clone with the groups, and the new secret shows once', async () => {
  http.on('POST', '/_/api/admin/users/3/clone', json({ ...CI, id: 9, name: 'ci-uploader-copy', access_key_id: 'AKNEWCOPY0000001', secret_access_key: SECRET }, 201));
  const user = userEvent.setup();
  screenOf(users());
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate User With Fresh Credentials…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate User ci-uploader' });
  // The request waits for the name: nothing is created yet.
  expect(http.callsTo('POST', '/_/api/admin/users/3/clone')).toHaveLength(0);
  expect(within(dialog).getByRole('textbox', { name: /Name of the Copy/ })).toHaveValue('ci-uploader-copy');
  expect(within(dialog).getByText(/local user with new credentials, the same permission rules/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  await screen.findByRole('dialog', { name: 'User Duplicated' });
  expect(http.callsTo('POST', '/_/api/admin/users/3/clone')[0].body).toEqual({ name: 'ci-uploader-copy', groups: [{ id: 1, version: 'g1' }] });
  expect(screen.getByText('Keys for ci-uploader-copy')).toBeInTheDocument();
  expect(screen.getByText('AKNEWCOPY0000001')).toBeInTheDocument();
});

test('Duplicate User: a name in use or a bad name keeps the action off, with the rule of the classic dialog', async () => {
  const user = userEvent.setup();
  screenOf(users());
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate User With Fresh Credentials…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate User ci-uploader' });
  const name = within(dialog).getByRole('textbox', { name: /Name of the Copy/ });
  await user.clear(name);
  await user.type(name, 'dana');
  expect(within(dialog).getByRole('button', { name: 'Duplicate User' })).toBeDisabled();
  expect(await within(dialog).findByText('A user named dana exists. Choose another name')).toBeInTheDocument();
  await user.clear(name);
  await user.type(name, 'bad name!');
  expect(within(dialog).getByRole('button', { name: 'Duplicate User' })).toBeDisabled();
  expect(http.callsTo('POST', '/_/api/admin/users/3/clone')).toHaveLength(0);
});

test('Duplicate User: a refusal of the server shows in the dialog and nothing opens', async () => {
  http.on('POST', '/_/api/admin/users/3/clone', json({ error: 'conflict', message: 'A user with this name exists.' }, 409));
  const user = userEvent.setup();
  screenOf(users());
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate User With Fresh Credentials…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate User ci-uploader' });
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/exists/);
  expect(screen.queryByRole('dialog', { name: 'User Duplicated' })).toBeNull();
});

test('Duplicate Group: a group with members asks whether the copy gets them; the copy opens', async () => {
  http.on('POST', '/_/api/admin/groups/1/clone', json({ ...ENG, id: 9, name: 'Engineering-copy', member_ids: [3, 4] }, 201));
  const user = userEvent.setup();
  screenOf(groups());
  await user.click(await screen.findByRole('button', { name: 'Engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate Group Engineering' });
  expect(within(dialog).getByRole('textbox', { name: /Name of the Copy/ })).toHaveValue('Engineering-copy');
  await user.click(within(dialog).getByRole('checkbox', { name: 'Copy the 2 members into the new group' }));
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate Group' }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups/Engineering-copy?ui=next'));
  expect(http.callsTo('POST', '/_/api/admin/groups/1/clone')[0].body).toEqual({ name: 'Engineering-copy', copy_members: true });
});

test('Duplicate Group: a group with no members offers no member choice, and the copy starts with none', async () => {
  http.on('POST', '/_/api/admin/groups/2/clone', json({ ...EMPTY, id: 9, name: 'Ops-copy' }, 201));
  const user = userEvent.setup();
  screenOf(groups());
  await user.click(await screen.findByRole('button', { name: 'Ops Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate Group Ops' });
  expect(within(dialog).queryByRole('checkbox')).toBeNull();
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate Group' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/groups/2/clone')[0].body).toEqual({ name: 'Ops-copy' }));
});
