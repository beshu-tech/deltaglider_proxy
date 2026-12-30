// Two admins, one row: Duplicate sends the version of the source and of what the copy gets; a stale one is refused and named.
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { GroupsList } from '../next/GroupsPage';
import { UsersList } from '../next/UsersPage';
import { json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { QueryClient } from '@tanstack/react-query';
import { holdRow } from '../queries/rowWrites';
import { useCloneUser } from '../queries/users';
import { renderHookWithQuery, renderWithQuery } from '../test/render';

const GROUPS = '/_/api/admin/groups';
const USERS = '/_/api/admin/users';
// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';
const WIDER = [{ id: 9, effect: 'Allow', actions: ['*'], resources: ['*'] }];
const g = (id: number, name: string, members: number[]) => ({ id, name, description: '', permissions: [], member_ids: members, created_at: '', version: `g${id}` });
const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCIUPLOADER01', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [1], version: 'u3' };
const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u4' };

let http: ReturnType<typeof mockFetch>;
const store = { users: [] as Array<Record<string, unknown>>, groups: [] as Array<Record<string, unknown>> };
const STALE = () => json({ error: 'stale_version', message: 'changed after you loaded it' }, 409);
const navigate = vi.fn();

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  vi.stubGlobal('isSecureContext', true);
  store.users = [CI, DANA];
  store.groups = [g(1, 'Engineering', [3]), g(2, 'Ops', [])];
  http.on('GET', USERS, () => json(store.users));
  http.on('GET', GROUPS, () => json(store.groups));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  // The clones check like the proxy: the source version, then the set and versions of what the copy gets.
  http.on('POST', `${USERS}/3/clone`, (req) => () => {
    const src = store.users.find((u) => u.id === 3) as typeof CI;
    const sent = (req.body as { groups?: Array<{ id: number; version: string }> }).groups ?? [];
    const sameSet = JSON.stringify(sent.map((r) => r.id).sort()) === JSON.stringify([...src.group_ids].sort());
    const fresh = sent.every((r) => store.groups.find((x) => x.id === r.id)?.version === r.version);
    if (req.headers['if-match'] !== `"${src.version}"` || !sameSet || !fresh) return STALE();
    return json({ ...src, id: 9, name: 'ci-uploader-copy', access_key_id: 'AKNEWCOPY0000001', secret_access_key: SECRET, version: 'u9' }, 201);
  });
  http.on('POST', `${GROUPS}/1/clone`, (req) => () => {
    const src = store.groups.find((x) => x.id === 1) as ReturnType<typeof g>;
    // The version covers the members: copy_members copies the stored ones.
    const copy = (req.body as { copy_members?: boolean }).copy_members === true;
    if (req.headers['if-match'] !== `"${src.version}"`) return STALE();
    return json({ ...src, id: 9, name: 'Engineering-copy', member_ids: copy ? src.member_ids : [], version: 'g9' }, 201);
  });
});
afterEach(() => vi.unstubAllGlobals());

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const users = () => screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
const groups = () => screenOf(<GroupsList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
const userClones = () => http.callsTo('POST', `${USERS}/3/clone`);
const groupClones = () => http.callsTo('POST', `${GROUPS}/1/clone`);

async function openDuplicateUser(user: ReturnType<typeof userEvent.setup>) {
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate User With Fresh Credentials…' }));
  return screen.findByRole('dialog', { name: 'Duplicate User ci-uploader' });
}

test('Duplicate User sends the version of the user and of each of its groups, never *', async () => {
  const user = userEvent.setup();
  users();
  const dialog = await openDuplicateUser(user);
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  await screen.findByRole('dialog', { name: 'User Duplicated' });
  expect(userClones().map((c) => [c.headers['if-match'], c.body])).toEqual([['"u3"', { name: 'ci-uploader-copy', groups: [{ id: 1, version: 'g1' }] }]]);
});

test('Duplicate User after another admin widened a group of the user is refused, names the group, and a new press sends the stored versions', async () => {
  const user = userEvent.setup();
  users();
  await screen.findByRole('button', { name: 'dana Menu' });
  await waitFor(() => expect(http.callsTo('GET', GROUPS).length).toBeGreaterThan(0));
  const dialog = await openDuplicateUser(user);
  store.groups = [{ ...g(1, 'Engineering', [3]), permissions: WIDER, version: 'g1x' }, g(2, 'Ops', [])];
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  expect(await within(dialog).findByText(/Another admin changed the group Engineering \(permissions\) after this page showed it, so nothing was saved\. The page shows the stored users and groups now: press Duplicate again/)).toBeInTheDocument();
  expect(screen.queryByRole('dialog', { name: 'User Duplicated' })).toBeNull();
  expect(userClones()).toHaveLength(1);
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  await screen.findByRole('dialog', { name: 'User Duplicated' });
  expect(userClones()[1].body).toEqual({ name: 'ci-uploader-copy', groups: [{ id: 1, version: 'g1x' }] });
});

test('Duplicate User after another admin added the user to a group is refused and names that group', async () => {
  const user = userEvent.setup();
  users();
  await screen.findByRole('button', { name: 'dana Menu' });
  await waitFor(() => expect(http.callsTo('GET', GROUPS).length).toBeGreaterThan(0));
  const dialog = await openDuplicateUser(user);
  store.users = [{ ...CI, group_ids: [1, 2] }, DANA];
  store.groups = [g(1, 'Engineering', [3]), g(2, 'Ops', [3])];
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  expect(await within(dialog).findByText(/Another admin changed the group Ops \(members: ci-uploader joined\) after this page showed it, so nothing was saved/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  await screen.findByRole('dialog', { name: 'User Duplicated' });
  expect(userClones()[1].body).toEqual({ name: 'ci-uploader-copy', groups: [{ id: 1, version: 'g1' }, { id: 2, version: 'g2' }] });
});

test('Duplicate User after another admin changed the source user names the changed field, as Disable does', async () => {
  const user = userEvent.setup();
  users();
  await screen.findByRole('button', { name: 'dana Menu' });
  await waitFor(() => expect(http.callsTo('GET', GROUPS).length).toBeGreaterThan(0));
  const dialog = await openDuplicateUser(user);
  store.users = [{ ...CI, permissions: WIDER, version: 'u3x' }, DANA];
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  expect(await within(dialog).findByText(/Another admin changed the user ci-uploader \(permissions\) after this page showed it, so nothing was saved\. The page shows the stored users and groups now: press Duplicate again/)).toBeInTheDocument();
});

test('Duplicate Group after another admin renamed the group names the new name', async () => {
  const user = userEvent.setup();
  groups();
  await user.click(await screen.findByRole('button', { name: 'Engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate Group Engineering' });
  store.groups = [{ ...g(1, 'Platform', [3]), version: 'g1x' }, g(2, 'Ops', [])];
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate Group' }));
  expect(await within(dialog).findByText(/Another admin changed the group Engineering \(name: now Platform\) after this page showed it/)).toBeInTheDocument();
});

test('Duplicate Group sends the version of the group and the members the page shows; a widened group is refused and named', async () => {
  const user = userEvent.setup();
  groups();
  await user.click(await screen.findByRole('button', { name: 'Engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate Group Engineering' });
  await user.click(within(dialog).getByRole('checkbox', { name: 'Copy the 1 member into the new group' }));
  store.groups = [{ ...g(1, 'Engineering', [3]), permissions: WIDER, version: 'g1x' }, g(2, 'Ops', [])];
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate Group' }));
  expect(await within(dialog).findByText(/Another admin changed the group Engineering \(permissions\) after this page showed it, so nothing was saved\. The page shows the stored group now: press Duplicate again/)).toBeInTheDocument();
  expect(groupClones().map((c) => [c.headers['if-match'], c.body])).toEqual([['"g1"', { name: 'Engineering-copy', copy_members: true }]]);
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate Group' }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups/Engineering-copy?ui=next'));
  expect(groupClones()[1].headers['if-match']).toBe('"g1x"');
});

test('Duplicate User with no group list on the page is refused and sends nothing: no version the page never showed', async () => {
  const { result } = renderHookWithQuery(() => useCloneUser());
  let error: unknown;
  await act(async () => {
    error = await result.current.mutateAsync({ user: holdRow(new QueryClient(), 'user', CI), name: 'ci-uploader-copy' }).catch((e: unknown) => e);
  });
  expect(String(error)).toMatch(/The page does not show every group of the user ci-uploader, so nothing was saved/);
  expect(userClones()).toHaveLength(0);
  expect(http.callsTo('GET', GROUPS)).toHaveLength(0);
});

// R51-1: Delete holds the row the dialog shows; a refusal holds the stored row, names the change, and the next press sends its version.
test('R51-1: Delete User after another admin changed the user names it, and the next press sends the stored version', async () => {
  http.on('DELETE', `${USERS}/4`, (req) => () => (req.headers['if-match'] === `"${(store.users.find((u) => u.id === 4) as typeof DANA).version}"` ? new Response(null, { status: 204 }) : STALE()));
  const user = userEvent.setup();
  users();
  await user.click(await screen.findByRole('button', { name: 'dana Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete User…' }));
  const dialog = await screen.findByRole('alertdialog', { name: 'Delete User dana?' });
  store.users = [CI, { ...DANA, enabled: false, version: 'u4x' }];
  await user.click(within(dialog).getByRole('button', { name: 'Delete User' }));
  expect(await within(dialog).findByText(/Another admin changed the user dana \(enabled\) after this page showed it, so nothing was deleted/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Delete User' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(http.callsTo('DELETE', `${USERS}/4`).map((c) => c.headers['if-match'])).toEqual(['"u4"', '"u4x"']);
});

test('R51-1: Delete Group after another admin changed the group names it, and the next press sends the stored version', async () => {
  http.on('DELETE', `${GROUPS}/2`, (req) => () => (req.headers['if-match'] === `"${(store.groups.find((x) => x.id === 2) as ReturnType<typeof g>).version}"` ? new Response(null, { status: 204 }) : STALE()));
  const user = userEvent.setup();
  groups();
  await user.click(await screen.findByRole('button', { name: 'Ops Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Group…' }));
  const dialog = await screen.findByRole('alertdialog', { name: 'Delete Group Ops?' });
  store.groups = [g(1, 'Engineering', [3]), { ...g(2, 'Ops', [4]), version: 'g2x' }];
  await user.click(within(dialog).getByRole('button', { name: 'Delete Group' }));
  expect(await within(dialog).findByText(/Another admin changed the group Ops \(members: dana joined\)/)).toBeInTheDocument();
  // The words follow the stored group: it has a member now.
  expect(dialog).toHaveTextContent(/1 member/);
  await user.click(within(dialog).getByRole('button', { name: 'Delete Group' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(http.callsTo('DELETE', `${GROUPS}/2`).map((c) => c.headers['if-match'])).toEqual(['"g2"', '"g2x"']);
});
