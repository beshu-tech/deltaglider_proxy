// One group row, one write at a time: the page never refuses its own write as "another admin".
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState, type ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import GroupsPanel from '../components/GroupsPanel';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail } from '../next/GroupsPage';
import { UsersList } from '../next/UsersPage';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUPS = '/_/api/admin/groups';
const USERS = '/_/api/admin/users';
const STALE = () => json({ error: 'stale_version', message: 'the group changed after you loaded it, so nothing was saved' }, 409);
const ENG = { id: 1, name: 'engineering', description: '', permissions: [], member_ids: [3], created_at: '', version: 'g1' };
const u = (id: number, name: string, groups: number[]) => ({ id, name, access_key_id: `AK${id}`, enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: groups, version: `u${id}` });
const CI = u(3, 'ci-uploader', [1]);
const DANA = u(4, 'dana', []);

let http: ReturnType<typeof mockFetch>;
const store = { group: { ...ENG } as Record<string, unknown>, users: [CI, DANA] as Array<Record<string, unknown>> };
let serial = 0;

/** The group PUT as the proxy answers it: If-Match must be the stored version, and every change moves it. */
const applyPut = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"${String(store.group.version)}"`) return STALE();
  const b = req.body as { add_member_ids?: number[]; remove_member_ids?: number[]; description?: string };
  const members = new Set([...(store.group.member_ids as number[]), ...(b.add_member_ids ?? [])]);
  (b.remove_member_ids ?? []).forEach((id) => members.delete(id));
  store.group = { ...store.group, ...(b.description !== undefined ? { description: b.description } : {}), member_ids: [...members].sort((x, y) => x - y), version: `gm${++serial}` };
  return json(store.group);
};

/** A route that holds its first answer until `release` runs. */
function holdFirst(method: string, path: string, answer: (req: RecordedRequest) => Response) {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  let first = true;
  http.on(method, path, (req) => () => {
    const wait = first ? gate : Promise.resolve();
    first = false;
    return wait.then(() => answer(req));
  });
  return release;
}

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  serial = 0;
  store.group = { ...ENG };
  store.users = [CI, DANA];
  http.on('GET', GROUPS, () => json([store.group]));
  http.on('GET', USERS, () => json(store.users));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const groupPuts = () => http.callsTo('PUT', `${GROUPS}/1`);

test('group page: a member removal pressed while the description save is in flight waits and sends the version that save answered', async () => {
  const user = userEvent.setup();
  const release = holdFirst('PUT', `${GROUPS}/1`, applyPut);
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.type(await screen.findByRole('textbox', { name: 'Description' }), 'Build team{Enter}');
  await waitFor(() => expect(groupPuts()).toHaveLength(1));
  await user.click(screen.getByRole('button', { name: 'Remove ci-uploader' }));
  // The second write does not start before the first one has answered.
  expect(groupPuts()).toHaveLength(1);
  release();
  await waitFor(() => expect(groupPuts()).toHaveLength(2));
  await waitFor(() => expect(store.group.member_ids).toEqual([]));
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"', '"gm1"']);
  expect(store.group.description).toBe('Build team');
  expect(screen.queryByText(/Another admin changed/)).toBeNull();
});

test('group page: a description typed after a member removal started is sent on the version that removal answered', async () => {
  const user = userEvent.setup();
  const release = holdFirst('PUT', `${GROUPS}/1`, applyPut);
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.type(field, 'Build team');
  await user.click(screen.getByRole('button', { name: 'Remove ci-uploader' }));
  await user.click(field);
  await user.keyboard('{Enter}');
  release();
  await waitFor(() => expect(store.group.description).toBe('Build team'));
  expect(store.group.member_ids).toEqual([]);
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"', '"gm1"']);
  expect(screen.queryByText(/Another admin changed/)).toBeNull();
});

test('user list: Delete User ends only after the groups list is read again', async () => {
  const user = userEvent.setup();
  http.on('DELETE', `${USERS}/3`, () => {
    store.users = [DANA];
    store.group = { ...store.group, member_ids: [], version: 'gd1' };
    return new Response(null, { status: 204 });
  });
  screenOf(<UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(await screen.findByRole('menuitem', { name: 'Delete User…' }));
  // The refetch of the groups is held: the dialog stays until it has finished.
  let readGroups!: () => void;
  const gate = new Promise<void>((r) => (readGroups = r));
  let held = false;
  http.on('GET', GROUPS, (_req) => () => {
    if (!held && store.group.version === 'gd1') {
      held = true;
      return gate.then(() => json([store.group]));
    }
    return Promise.resolve(json([store.group]));
  });
  const dialog = await screen.findByRole('alertdialog', { name: 'Delete User ci-uploader?' });
  await user.click(within(dialog).getByRole('button', { name: 'Delete User' }));
  await waitFor(() => expect(held).toBe(true));
  expect(screen.queryByText('User ci-uploader deleted')).toBeNull();
  readGroups();
  expect(await screen.findByText('User ci-uploader deleted')).toBeInTheDocument();
});

test('user list: Duplicate User shows its result only after the groups list is read again', async () => {
  const user = userEvent.setup();
  http.on('POST', `${USERS}/3/clone`, () => {
    store.group = { ...store.group, member_ids: [3, 9], version: 'gd1' };
    return json({ ...CI, id: 9, name: 'ci-uploader-copy', access_key_id: 'AKNEWCOPY0000001', secret_access_key: 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123', version: 'u9' }, 201);
  });
  screenOf(<UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Duplicate User With Fresh Credentials…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Duplicate User ci-uploader' });
  let readGroups!: () => void;
  const gate = new Promise<void>((r) => (readGroups = r));
  let held = false;
  http.on('GET', GROUPS, (_req) => () => {
    if (!held && store.group.version === 'gd1') {
      held = true;
      return gate.then(() => json([store.group]));
    }
    return Promise.resolve(json([store.group]));
  });
  await user.click(within(dialog).getByRole('button', { name: 'Duplicate User' }));
  await waitFor(() => expect(held).toBe(true));
  expect(screen.queryByRole('dialog', { name: 'User Duplicated' })).toBeNull();
  readGroups();
  expect(await screen.findByRole('dialog', { name: 'User Duplicated' })).toBeInTheDocument();
});

test('group page: a refusal of a queued write that ends after the page was left shows its line in the global toast (pins the route of the line; no fix)', async () => {
  const user = userEvent.setup();
  const WIDER = [{ id: 9, effect: 'Allow', actions: ['*'], resources: ['*'] }];
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  let first = true;
  http.on('PUT', `${GROUPS}/1`, (req) => () => {
    if (!first) return Promise.resolve(applyPut(req));
    first = false;
    // The description is stored; then another admin widens the group before the page's next write starts.
    return gate.then(() => {
      const answer = applyPut(req);
      store.group = { ...store.group, permissions: WIDER, version: 'gx1' };
      return answer;
    });
  });
  const Page = () => {
    const [shown, setShown] = useState(true);
    return (
      <>
        <button onClick={() => setShown(false)}>Leave the page</button>
        {shown && <GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />}
      </>
    );
  };
  screenOf(<Page />);
  await user.type(await screen.findByRole('textbox', { name: 'Description' }), 'Build team{Enter}');
  await waitFor(() => expect(groupPuts()).toHaveLength(1));
  await user.click(screen.getByRole('button', { name: 'Remove ci-uploader' }));
  await user.click(screen.getByRole('button', { name: 'Leave the page' }));
  expect(screen.queryByRole('textbox', { name: 'Description' })).toBeNull();
  release();
  expect(await screen.findByText(/Another admin changed the group engineering \(permissions\) after this page showed it, so nothing was saved/)).toBeInTheDocument();
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"', '"gm1"']);
  expect(store.group.member_ids).toEqual([3]);
});

test('classic group form: Delete is off while the save is in flight', async () => {
  const user = userEvent.setup();
  const release = holdFirst('PUT', `${GROUPS}/1`, applyPut);
  renderWithQuery(<GroupsPanel initialGroupId={1} />);
  await user.type(await screen.findByLabelText('Description'), ' team');
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(groupPuts()).toHaveLength(1));
  expect(screen.getByRole('button', { name: /Delete/ })).toBeDisabled();
  release();
  await waitFor(() => expect(store.group.version).toBe('gm1'));
});
