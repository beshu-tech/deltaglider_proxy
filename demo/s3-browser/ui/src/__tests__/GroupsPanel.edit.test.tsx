/**
 * F23 (epic #146), groups: saving a group edit is ONE request. The rename and
 * the member changes used to go as a `PUT` and then one request per member; a
 * failure in the middle left a half-applied edit. Now the member changes ride
 * on the one `PUT`, as add/remove deltas against the list the form started
 * from: a whole list would undo what other writers changed since the form
 * opened.
 */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import GroupsPanel from '../components/GroupsPanel';
import { mockBucketList } from '../test/buckets';
import { gone, json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUP = { id: 7, name: 'dev', description: '', permissions: [], member_ids: [1], version: 'v1' };
const USERS = [
  { id: 1, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [7] },
  { id: 2, name: 'bob', access_key_id: 'AKBOB', enabled: true, created_at: '', permissions: [], group_ids: [] },
];
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/groups', json([GROUP]));
  http.on('GET', '/_/api/admin/users', json(USERS));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('PUT', '/_/api/admin/groups/7', json({ ...GROUP, name: 'dev2', member_ids: [2] }));
  for (const method of ['POST', 'DELETE']) {
    http.on(method, /\/_\/api\/admin\/groups\/7\/members/, () => {
      throw new Error('a group edit must not send one request per member');
    });
  }
});
afterEach(() => vi.unstubAllGlobals());

test('a rename with member changes is one PUT with the members added and removed', async () => {
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  const name = await screen.findByTestId('group-name');
  await user.clear(name);
  await user.type(name, 'dev2');
  await user.click(screen.getByRole('checkbox', { name: 'bob' }));
  await user.click(screen.getByRole('checkbox', { name: 'dana' }));
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/groups/7')).toHaveLength(1));
  expect(http.callsTo('PUT', '/_/api/admin/groups/7')[0].body).toMatchObject({
    name: 'dev2',
    add_member_ids: [2],
    remove_member_ids: [1],
  });
  expect(http.callsTo('PUT', '/_/api/admin/groups/7')[0].body).not.toHaveProperty('member_ids');
  expect(http.calls.filter((c) => c.path.includes('/members'))).toHaveLength(0);
});

test('a save that did not touch the members sends no member field', async () => {
  // Another admin (or an OIDC login) may have changed the members since the
  // form opened; a description-only save must leave that alone.
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  const description = await screen.findByPlaceholderText('Example: Development team access');
  await user.type(description, 'the dev team');
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/groups/7')).toHaveLength(1));
  const body = http.callsTo('PUT', '/_/api/admin/groups/7')[0].body as Record<string, unknown>;
  expect(body).toMatchObject({ description: 'the dev team' });
  for (const field of ['member_ids', 'add_member_ids', 'remove_member_ids']) {
    expect(body).not.toHaveProperty(field);
  }
});

/** A server that holds the group and its version. */
function storedGroup() {
  let stored = { ...GROUP, version: 'v1' };
  http.on('GET', '/_/api/admin/groups', () => json([stored]));
  http.on('PUT', '/_/api/admin/groups/7', (req) => () => {
    if (req.headers['if-match'] !== `"${stored.version}"`) return json({ error: 'stale_version', message: 'the group changed' }, 409);
    const b = req.body as { description?: string; add_member_ids?: number[]; remove_member_ids?: number[] };
    const members = new Set([...stored.member_ids, ...(b.add_member_ids ?? [])]);
    (b.remove_member_ids ?? []).forEach((id) => members.delete(id));
    stored = { ...stored, description: b.description ?? stored.description, member_ids: [...members], version: `v${Number(stored.version.slice(1)) + 1}` };
    return json(stored);
  });
  return { set: (patch: Partial<typeof stored>) => (stored = { ...stored, ...patch }), get: () => stored };
}

test('a member added in one save can be removed in the next one', async () => {
  const server = storedGroup();
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await screen.findByTestId('group-name');
  await user.click(screen.getByRole('checkbox', { name: 'bob' }));
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(server.get().member_ids).toEqual([1, 2]));
  await user.click(screen.getByRole('checkbox', { name: 'bob' }));
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(server.get().member_ids).toEqual([1]));
  expect(http.callsTo('PUT', '/_/api/admin/groups/7')[1].body).toMatchObject({ remove_member_ids: [2] });
});

test('a stale save is refused, and "Load current values" starts the form again from the stored group', async () => {
  const server = storedGroup();
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await user.type(await screen.findByPlaceholderText('Example: Development team access'), 'mine');
  server.set({ description: 'theirs', version: 'v5' });
  await user.click(screen.getByTestId('group-save'));
  await user.click(await screen.findByRole('button', { name: 'Load current values' }));
  await waitFor(() => expect(screen.getByPlaceholderText('Example: Development team access')).toHaveValue('theirs'));
  await user.type(screen.getByPlaceholderText('Example: Development team access'), '!');
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(server.get().description).toBe('theirs!'));
});

test('R18-4 classic: Save on a group deleted elsewhere names it, closes the form and the row leaves the list', async () => {
  let groups: unknown[] = [GROUP];
  http.on('GET', '/_/api/admin/groups', () => json(groups));
  http.on('PUT', '/_/api/admin/groups/7', () => {
    groups = [];
    return gone('group');
  });
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await user.type(await screen.findByTestId('group-name'), 'x');
  await user.click(await screen.findByTestId('group-save'));
  expect(await screen.findByText('This group no longer exists.')).toBeInTheDocument();
  expect(await screen.findByText('Create the first group')).toBeInTheDocument();
});

test('R53-1 classic: a save after another admin added bob is refused, and the banner names bob', async () => {
  const server = storedGroup();
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await user.type(await screen.findByPlaceholderText('Example: Development team access'), 'mine');
  server.set({ member_ids: [1, 2], version: 'v5' });
  await user.click(screen.getByTestId('group-save'));
  expect(await screen.findByText('Another admin changed the group dev (members: bob joined) after you opened it, so nothing was saved')).toBeInTheDocument();
  expect(server.get().description).toBe('');
});

test('R53-1 classic: a delete after another admin removed dana is refused, and the banner names dana', async () => {
  const server = storedGroup();
  http.on('DELETE', '/_/api/admin/groups/7', (req) => () => (req.headers['if-match'] === `"${server.get().version}"` ? new Response(null, { status: 204 }) : json({ error: 'stale_version', message: 'the group changed' }, 409)));
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await screen.findByTestId('group-name');
  server.set({ member_ids: [], version: 'v5' });
  await user.click(screen.getByRole('button', { name: /Delete/ }));
  await user.click(await screen.findByRole('button', { name: 'Delete' }));
  expect(await screen.findByText('Another admin changed the group dev (members: dana left) after you opened it, so nothing was saved')).toBeInTheDocument();
});
