/** R17-A, D, N, P and the session end: the screens say the real reason, and the page follows. */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { ToastProvider } from '../kit/Toast';
import { NavigationContext } from '../NavigationContext';
import { LifecyclePreviewDialog } from '../next/RuleDialogs';
import { UserDetail, UsersList } from '../next/UsersPage';
import { sessionEndKind } from '../sessionEnd';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const DANA = { id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [] };
const PREVIEW = '/_/api/admin/jobs/lifecycle%3Aexpire/preview';
const NOT_FOUND = { message: 'not found' };
let http: ReturnType<typeof mockFetch>;
let users: unknown[];

beforeEach(() => {
  http = mockFetch();
  users = [DANA];
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', () => json(users));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

function Host() {
  const [search, setSearch] = useState('?user=1');
  return (
    <NavigationContext.Provider value={{ subPath: 'access/users', navigate: (url) => setSearch(url.includes('?') ? url.slice(url.indexOf('?')) : '') }}>
      <UsersPanel search={search} />
    </NavigationContext.Provider>
  );
}

test('R17-A classic: Save on a user deleted elsewhere says so and the row leaves the list', async () => {
  http.on('PUT', '/_/api/admin/users/1', () => {
    users = [];
    return json(NOT_FOUND, 404);
  });
  const user = userEvent.setup();
  renderWithQuery(<Host />);
  const name = await screen.findByDisplayValue('dana');
  await user.type(name, '2');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  expect(await screen.findByText('This user no longer exists.')).toBeInTheDocument();
  expect(await screen.findByText('Create the first user')).toBeInTheDocument();
  expect(screen.queryByDisplayValue('dana2')).toBeNull();
});

test('R17-D next: Disable on a user deleted elsewhere says so, offers no Retry, and the user leaves the list', async () => {
  http.on('PUT', '/_/api/admin/users/1', () => {
    users = [];
    return json(NOT_FOUND, 404);
  });
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await user.click(await screen.findByRole('button', { name: 'dana Menu' }));
  await user.click(screen.getByRole('menuitem', { name: /^Disable/ }));
  expect(await screen.findByText('This user no longer exists.')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  await waitFor(() => expect(screen.queryByRole('link', { name: 'dana' })).toBeNull());
});

test('R18-4 next: Disable on the page of a user deleted elsewhere names the user, leaves the page and drops the row', async () => {
  http.on('PUT', '/_/api/admin/users/1', () => {
    users = [];
    return json(NOT_FOUND, 404);
  });
  const navigate = vi.fn();
  const user = userEvent.setup();
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <UserDetail name="dana" navigate={navigate} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await user.click(await screen.findByRole('switch', { name: /Enabled/ }));
  expect(await screen.findByText('This user no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.stringContaining('/users'), { replace: true }));
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('R17-N: a preview that fails for good ends with a full stop and offers no Retry', async () => {
  http.on('GET', PREVIEW, json({ running: false, objects_scanned: 0, objects_affected: 0 }));
  http.on('POST', PREVIEW, json({ message: 'Bucket nope does not exist.' }, 404));
  renderWithQuery(
    <ToastProvider>
      <LifecyclePreviewDialog id="lifecycle:expire" name="expire" onClose={vi.fn()} onSessionExpired={vi.fn()} />
    </ToastProvider>,
  );
  const dialog = await screen.findByRole('dialog');
  expect(await within(dialog).findByText('Bucket nope does not exist.')).toBeInTheDocument();
  expect(within(dialog).queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('R17-N: a preview that may work later keeps Retry, with a full stop', async () => {
  http.on('GET', PREVIEW, json({ running: false, objects_scanned: 0, objects_affected: 0 }));
  http.on('POST', PREVIEW, json({ error: 'internal', message: 'internal server error; the server log has the details' }, 500));
  renderWithQuery(
    <ToastProvider>
      <LifecyclePreviewDialog id="lifecycle:expire" name="expire" onClose={vi.fn()} onSessionExpired={vi.fn()} />
    </ToastProvider>,
  );
  const dialog = await screen.findByRole('dialog');
  expect(await within(dialog).findByText('The proxy hit an internal error. The proxy log has the details.')).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Retry' })).toBeInTheDocument();
});

test('R17-B/G: the session end is told apart by whoami: demoted, disabled, or no session', async () => {
  const live = { mode: 'iam', version: '1' };
  http.on('GET', '/_/api/whoami', json({ ...live, user: { name: 'dana', access_key_id: 'AKDANA', is_admin: false, enabled: true } }));
  expect(await sessionEndKind()).toBe('not-admin');
  http.on('GET', '/_/api/whoami', json({ ...live, user: { name: 'dana', access_key_id: 'AKDANA', is_admin: false, enabled: false } }));
  expect(await sessionEndKind()).toBe('disabled');
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: null }));
  expect(await sessionEndKind()).toBe('ended');
});
