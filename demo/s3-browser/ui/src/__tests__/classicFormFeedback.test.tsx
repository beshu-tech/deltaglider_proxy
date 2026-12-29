/**
 * R12 classic forms: a refused name moves focus to the Name field, an error banner scrolls into view,
 * and a saved or created group says so.
 */
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { message } from '../toast';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import GroupsPanel from '../components/GroupsPanel';
import PlainErrorAlert from '../components/PlainErrorAlert';
import UsersPanel from '../components/UsersPanel';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUP = { id: 7, name: 'dev', description: '', permissions: [], member_ids: [], version: 'g1' };
const BOB = { id: 2, name: 'bob', access_key_id: 'AKBOB', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u2' };
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  mockBucketList(http);
  http.on('GET', '/_/api/admin/groups', json([GROUP]));
  http.on('GET', '/_/api/admin/users', json([BOB]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

test('a user name that exists moves focus to the Name field', async () => {
  http.on('POST', '/_/api/admin/users', json({ error: 'conflict', message: 'A user with this name exists' }, 409));
  const user = userEvent.setup();
  renderWithQuery(<UsersPanel />);
  await user.click(await screen.findByTestId('md-new-users'));
  const name = await screen.findByRole('textbox', { name: 'Name' });
  await user.type(name, 'bob');
  await user.click(screen.getByRole('button', { name: 'Create user' }));
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  await waitFor(() => expect(name).toHaveFocus());
});

test('a group name that exists moves focus to the Name field', async () => {
  http.on('POST', '/_/api/admin/groups', json({ error: 'conflict', message: 'A group with this name exists' }, 409));
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel />);
  await user.click(await screen.findByTestId('md-new-groups'));
  const name = await screen.findByRole('textbox', { name: 'Name' });
  await user.type(name, 'dev');
  await user.click(screen.getByRole('button', { name: 'Create group' }));
  await waitFor(() => expect(name).toHaveAttribute('aria-invalid', 'true'));
  await waitFor(() => expect(name).toHaveFocus());
});

test('an error banner scrolls into view when it shows', () => {
  const scroll = vi.fn();
  Element.prototype.scrollIntoView = scroll;
  render(<PlainErrorAlert error={{ text: 'The proxy could not save the group.' }} />);
  expect(scroll).toHaveBeenCalledWith({ block: 'nearest' });
});

test('a group that is created says so', async () => {
  const success = vi.spyOn(message, 'success').mockImplementation(() => (() => {}) as never);
  http.on('POST', '/_/api/admin/groups', json({ ...GROUP, id: 8, name: 'ops' }));
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel />);
  await user.click(await screen.findByTestId('md-new-groups'));
  await user.type(await screen.findByRole('textbox', { name: 'Name' }), 'ops');
  await user.click(screen.getByRole('button', { name: 'Create group' }));
  await waitFor(() => expect(success).toHaveBeenCalledWith('Group "ops" created'));
});

test('a new group with members is one create request; a member the proxy left out is named', async () => {
  const warning = vi.spyOn(message, 'warning').mockImplementation(() => (() => {}) as never);
  vi.spyOn(message, 'success').mockImplementation(() => (() => {}) as never);
  http.on('POST', '/_/api/admin/groups', json({ ...GROUP, id: 8, name: 'ops', member_ids: [] }));
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel />);
  await user.click(await screen.findByTestId('md-new-groups'));
  await user.type(await screen.findByRole('textbox', { name: 'Name' }), 'ops');
  await user.click(screen.getByRole('checkbox', { name: 'bob' }));
  await user.click(screen.getByRole('button', { name: 'Create group' }));
  await waitFor(() => expect(warning).toHaveBeenCalledWith(expect.stringContaining('adding these members failed: bob')));
  expect(http.callsTo('POST', '/_/api/admin/groups')[0].body).toMatchObject({ name: 'ops', member_ids: [2] });
  expect(http.calls.filter((c) => c.path.includes('/members'))).toHaveLength(0);
});

test('a group edit with member changes says that it is saved', async () => {
  const success = vi.spyOn(message, 'success').mockImplementation(() => (() => {}) as never);
  http.on('PUT', '/_/api/admin/groups/7', json({ ...GROUP, member_ids: [2] }));
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await user.click(await screen.findByRole('checkbox', { name: 'bob' }));
  await user.click(screen.getByTestId('group-save'));
  await waitFor(() => expect(success).toHaveBeenCalledWith('Group "dev" saved'));
});

test('a user edit says that it is saved', async () => {
  const success = vi.spyOn(message, 'success').mockImplementation(() => (() => {}) as never);
  http.on('PUT', '/_/api/admin/users/2', json({ ...BOB, version: 'v2' }));
  const user = userEvent.setup();
  renderWithQuery(<UsersPanel search="?user=2" />);
  const name = await screen.findByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'bobby');
  await user.click(screen.getByRole('button', { name: 'Save user' }));
  await waitFor(() => expect(success).toHaveBeenCalledWith('User "bobby" saved'));
});
