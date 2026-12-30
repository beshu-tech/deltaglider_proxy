// Two admins, one row: a membership write or a bulk enable sends the versions the page shows; a stale one is refused and named.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail } from '../next/GroupsPage';
import { UserDetail, UsersList, UsersSelectionBar } from '../next/UsersPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUPS = '/_/api/admin/groups';
const USERS = '/_/api/admin/users';
const STALE = () => json({ error: 'stale_version', message: 'the group changed after you loaded it, so nothing was saved' }, 409);
const ENG = { id: 1, name: 'engineering', description: '', permissions: [{ id: 5, effect: 'Allow', actions: ['read'], resources: ['*'] }], member_ids: [3], created_at: '', version: 'g1' };
const WIDER = [{ id: 9, effect: 'Allow', actions: ['*'], resources: ['*'] }];
const u = (id: number, name: string, enabled: boolean, groups: number[]) => ({ id, name, access_key_id: `AK${id}`, enabled, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: groups, version: `u${id}` });
const CI = u(3, 'ci-uploader', true, [1]);
const DANA = u(4, 'dana', false, []);
const EVE = u(5, 'eve', true, []);

let http: ReturnType<typeof mockFetch>;
const store = { group: { ...ENG } as Record<string, unknown>, users: [CI, DANA, EVE] as Array<Record<string, unknown>> };
let serial = 0;
/** What another admin does after the page read the group. */
const widen = () => {
  store.group = { ...store.group, permissions: WIDER, version: `gx${++serial}` };
};

beforeEach(() => {
  http = mockFetch();
  serial = 0;
  store.group = { ...ENG };
  store.users = [CI, DANA, EVE];
  http.on('GET', GROUPS, () => json([store.group]));
  http.on('GET', USERS, () => json(store.users));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  // The group PUT checks If-Match like the proxy: member_ids are outside the version.
  http.on('PUT', `${GROUPS}/1`, (req) => () => {
    if (req.headers['if-match'] !== `"${String(store.group.version)}"`) return STALE();
    const b = req.body as { add_member_ids?: number[]; remove_member_ids?: number[] };
    const members = new Set([...(store.group.member_ids as number[]), ...(b.add_member_ids ?? [])]);
    (b.remove_member_ids ?? []).forEach((id) => members.delete(id));
    store.group = { ...store.group, member_ids: [...members] };
    return json(store.group);
  });
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const groupPuts = () => http.callsTo('PUT', `${GROUPS}/1`);
const NAMED = /Another admin changed the group engineering \(permissions\) after this page showed it, so nothing was saved/;

test('group page: remove, Undo and Add Members send the version of the group the page shows, never *', async () => {
  const user = userEvent.setup();
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Remove ci-uploader' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(groupPuts()).toHaveLength(2));
  await user.click(screen.getByRole('button', { name: 'Add Members…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Members to engineering' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^dana/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Add Member' }));
  await waitFor(() => expect(groupPuts()).toHaveLength(3));
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"', '"g1"', '"g1"']);
});

test('group page: Add Members after another admin widened the group is refused and named; nothing else is sent until a new press', async () => {
  const user = userEvent.setup();
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Members…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Members to engineering' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^dana/ }));
  widen();
  await user.click(within(dialog).getByRole('button', { name: 'Add Member' }));
  expect(await within(dialog).findByText(NAMED)).toBeInTheDocument();
  expect(store.group.member_ids).toEqual([3]);
  expect(groupPuts()).toHaveLength(1);
  await user.click(within(dialog).getByRole('button', { name: 'Add Member' }));
  await waitFor(() => expect(store.group.member_ids).toEqual([3, 4]));
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"', `"${String(store.group.version)}"`]);
});

test('group page: Add Members after another admin renamed the group stays on the group, names the new name, and the address follows once the dialog is closed', async () => {
  const user = userEvent.setup();
  const navigate = vi.fn();
  screenOf(<GroupDetail name="engineering" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Members…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Members to engineering' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^dana/ }));
  store.group = { ...store.group, name: 'platform', version: 'gx1' };
  await user.click(within(dialog).getByRole('button', { name: 'Add Member' }));
  expect(await within(dialog).findByText(/Another admin changed the group engineering \(name: now platform\) after this page showed it, so nothing was saved/)).toBeInTheDocument();
  expect(screen.queryByText(/No Group Named/)).toBeNull();
  expect(navigate).not.toHaveBeenCalled();
  await user.click(within(dialog).getByRole('button', { name: 'Add Member' }));
  await waitFor(() => expect(store.group.member_ids).toEqual([3, 4]));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups/platform?ui=next', { replace: true }));
  expect(await screen.findByText('Group engineering was renamed to platform by another admin')).toBeInTheDocument();
});

test('group page: a member removal against a widened group is refused, named, and the member stays', async () => {
  const user = userEvent.setup();
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  const remove = await screen.findByRole('button', { name: 'Remove ci-uploader' });
  widen();
  await user.click(remove);
  expect(await screen.findByText(NAMED)).toBeInTheDocument();
  expect(store.group.member_ids).toEqual([3]);
  expect(groupPuts()).toHaveLength(1);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('user page: Add to Group sends one group PUT with the version the page shows (no POST /members); a widened group is refused and named', async () => {
  const user = userEvent.setup();
  store.users = [CI, DANA, EVE];
  screenOf(<UserDetail name="dana" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add to Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add dana to a Group' });
  await user.click(within(dialog).getByRole('radio', { name: /engineering/ }));
  widen();
  await user.click(within(dialog).getByRole('button', { name: 'Add to Group' }));
  expect(await within(dialog).findByText(NAMED)).toBeInTheDocument();
  expect(groupPuts().map((c) => [c.headers['if-match'], c.body])).toEqual([['"g1"', { add_member_ids: [4] }]]);
  expect(http.calls.filter((c) => c.path.includes('/members'))).toHaveLength(0);
});

test('user page: Remove From a widened group is refused and named; its Undo goes through the group PUT', async () => {
  const user = userEvent.setup();
  screenOf(<UserDetail name="ci-uploader" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Remove From engineering' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(groupPuts()).toHaveLength(2));
  expect(groupPuts().map((c) => [c.headers['if-match'], c.body])).toEqual([
    ['"g1"', { remove_member_ids: [3] }],
    ['"g1"', { add_member_ids: [3] }],
  ]);
  widen();
  await user.click(await screen.findByRole('button', { name: 'Remove From engineering' }));
  expect(await screen.findByText(NAMED)).toBeInTheDocument();
  expect(groupPuts()).toHaveLength(3);
  expect(http.calls.filter((c) => c.path.includes('/members'))).toHaveLength(0);
});

test('New User with a group: the add sends the version of the group the dialog showed', async () => {
  const user = userEvent.setup();
  http.on('POST', USERS, json({ id: 7, name: 'release-bot', access_key_id: 'AKRELEASEBOT7Q2X', secret_access_key: 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123', enabled: true, created_at: '', permissions: [] }, 201));
  screenOf(<UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating onCreatingChange={vi.fn()} />);
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'release-bot');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Group' }), 'engineering');
  await user.click(within(dialog).getByRole('button', { name: 'Create User' }));
  await screen.findByRole('dialog', { name: 'User Created' });
  expect(groupPuts().map((c) => [c.headers['if-match'], c.body])).toEqual([['"g1"', { add_member_ids: [7] }]]);
  expect(http.calls.filter((c) => c.path.includes('/members'))).toHaveLength(0);
});

const bar = () => screenOf(<UsersSelectionBar selected={new Set([3, 4, 5])} onSelectedChange={vi.fn()} onSessionExpired={vi.fn()} />);

test('selection: Add to Group sends the version of the group; a widened group is refused and named', async () => {
  const user = userEvent.setup();
  bar();
  await user.click(await screen.findByRole('button', { name: 'Add to Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add 3 Users to a Group' });
  await user.click(within(dialog).getByRole('radio', { name: /engineering/ }));
  widen();
  await user.click(within(dialog).getByRole('button', { name: 'Add to Group' }));
  expect(await within(dialog).findByText(NAMED)).toBeInTheDocument();
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"']);
});

test('selection: Disable sends each row with its version; Undo sends the versions the proxy answered', async () => {
  const user = userEvent.setup();
  http.on('PATCH', USERS, (req) => {
    const b = req.body as { users: Array<{ id: number }>; enabled: boolean };
    return json({ changed: b.users.map((r) => r.id).filter((id) => id !== 4), users: b.users.filter((r) => r.id !== 4).map((r) => ({ id: r.id, version: `n${r.id}` })) });
  });
  bar();
  await user.click(await screen.findByRole('button', { name: 'Disable' }));
  expect(await screen.findByText('2 users disabled')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(http.callsTo('PATCH', USERS)).toHaveLength(2));
  expect(http.callsTo('PATCH', USERS).map((c) => c.body)).toEqual([
    { users: [{ id: 3, version: 'u3' }, { id: 4, version: 'u4' }, { id: 5, version: 'u5' }], enabled: false },
    { users: [{ id: 3, version: 'n3' }, { id: 5, version: 'n5' }], enabled: true },
  ]);
});

test('selection: Disable after another admin changed eve is refused with a line that names eve; nothing else is sent until a new press', async () => {
  const user = userEvent.setup();
  http.on('PATCH', USERS, (req) => {
    const b = req.body as { users: Array<{ id: number; version: string }> };
    const stale = b.users.filter((r) => store.users.find((s) => s.id === r.id)?.version !== r.version);
    return stale.length > 0 ? json({ error: 'stale_version', message: 'eve changed' }, 409) : json({ changed: [3, 5], users: [] });
  });
  bar();
  const disable = await screen.findByRole('button', { name: 'Disable' });
  store.users = [CI, DANA, { ...EVE, permissions: WIDER, version: 'u5x' }];
  await user.click(disable);
  expect(await screen.findByText(/Another admin changed eve after this page showed it, so nothing was saved\. The page shows the stored users now: press again/)).toBeInTheDocument();
  expect(http.callsTo('PATCH', USERS)).toHaveLength(1);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Disable' }));
  await waitFor(() => expect(http.callsTo('PATCH', USERS)).toHaveLength(2));
  expect((http.callsTo('PATCH', USERS)[1].body as { users: unknown[] }).users).toContainEqual({ id: 5, version: 'u5x' });
});

test('a refusal whose read of the stored row fails says so and asks for a reload; it never claims the page shows the stored row', async () => {
  const user = userEvent.setup();
  screenOf(<UserDetail name="dana" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  const sw = await screen.findByRole('switch', { name: /Enabled/ });
  http.on('PUT', `${USERS}/4`, json({ error: 'stale_version', message: 'changed' }, 409));
  http.on('GET', USERS, json({ error: 'internal', message: 'internal server error' }, 500));
  await user.click(sw);
  expect(await screen.findByText(/Another admin changed the user dana after this page showed it, so nothing was saved\. The page could not read the stored user: reload the page/)).toBeInTheDocument();
  expect(screen.queryByText(/The page shows the stored user now/)).toBeNull();
});

test('selection: when the answer lacks the new version of a changed user, no Undo is offered and the page asks for a reload', async () => {
  const user = userEvent.setup();
  http.on('PATCH', USERS, json({ changed: [3, 5], users: [{ id: 3, version: 'n3' }] }));
  bar();
  await user.click(await screen.findByRole('button', { name: 'Disable' }));
  expect(await screen.findByText('2 users disabled. Undo is not available; reload the page')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Undo' })).toBeNull();
});
