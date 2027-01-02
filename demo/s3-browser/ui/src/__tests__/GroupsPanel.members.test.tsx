// R63-1: the classic group list counts the members a mapping rule gives, as the next list does.
import { screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import GroupsPanel from '../components/GroupsPanel';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

test('R63-1 a group whose members come from a mapping rule does not say 0 members', async () => {
  const http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/groups', json([{ id: 9, name: 'sso-ro', description: '', permissions: [], member_ids: [], version: 'v1' }]));
  http.on('GET', '/_/api/admin/users', json([1, 2].map((id) => ({ id, name: `u${id}`, access_key_id: `AK${id}`, enabled: true, created_at: '', permissions: [], group_ids: [], mapped_group_ids: [9] }))));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  renderWithQuery(<GroupsPanel />);
  expect(await screen.findByText(/2 members/)).toBeTruthy();
  expect(screen.queryByText(/0 members/)).toBeNull();
});
