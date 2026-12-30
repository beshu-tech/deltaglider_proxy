/**
 * R35-3, R35-4, R35-5: the classic Users list and Delete group say what the next interface says:
 * the preset name of a user's rules, the word "Disabled", and what the members of a deleted group lose.
 */
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import GroupsPanel from '../components/GroupsPanel';
import UsersPanel from '../components/UsersPanel';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const allow = (actions: string[]) => [{ id: 0, effect: 'Allow', actions, resources: ['*'] }];
const PRESETS = [
  { name: 'Read only', description: '', permissions: allow(['read', 'list']) },
  { name: 'Read/Write (no delete)', description: '', permissions: allow(['read', 'write', 'list']) },
];
const user = (id: number, name: string, extra: Record<string, unknown> = {}) => ({
  id, name, access_key_id: `AK${id}`, enabled: true, created_at: '', permissions: [], group_ids: [], version: `v${id}`, ...extra,
});
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json(PRESETS));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('a user with the rules of a preset is listed by the preset name', async () => {
  http.on('GET', '/_/api/admin/users', json([
    user(1, 'reader', { permissions: allow(['read', 'list']) }),
    user(2, 'custom', { permissions: allow(['read']) }),
  ]));
  renderWithQuery(<UsersPanel />);
  expect(await screen.findByText('Read only')).toBeInTheDocument();
  expect(screen.getByText('1 rule')).toBeInTheDocument();
});

test('a disabled user is listed with the word Disabled, and an enabled user is not', async () => {
  http.on('GET', '/_/api/admin/users', json([user(1, 'off', { enabled: false }), user(2, 'on')]));
  renderWithQuery(<UsersPanel />);
  const word = await screen.findByText('Disabled');
  expect(word.closest('.user-list-item')).toHaveTextContent('off');
  expect(screen.getAllByText('Disabled')).toHaveLength(1);
});

test('Delete group says that the members lose the rules of the group', async () => {
  http.on('GET', '/_/api/admin/groups', json([{ id: 7, name: 'dev', description: '', permissions: [], member_ids: [1] }]));
  http.on('GET', '/_/api/admin/users', json([user(1, 'dana', { group_ids: [7] })]));
  const ui = userEvent.setup();
  renderWithQuery(<GroupsPanel initialGroupId={7} />);
  await ui.click(await screen.findByRole('button', { name: 'Delete group' }));
  const dialog = await screen.findByRole('dialog');
  expect(dialog).toHaveTextContent('Its 1 member loses the rules of this group: dana. This cannot be undone');
});
