// A user row's tags wrap below the name instead of squeezing it: the 12-hex tag of an SSO name stays readable.
import { screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const ALICE = { id: 3, name: 'alice-11338b98fd6d', access_key_id: 'AK3', enabled: true, created_at: '', permissions: [], group_ids: [], auth_source: 'external', version: 'u3' };

beforeEach(() => {
  const http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', json([ALICE]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('the "No sign-in link" tag wraps to its own line; the name keeps its width', async () => {
  renderWithQuery(<UsersPanel />);
  const tag = await screen.findByText('No sign-in link');
  const row = tag.parentElement!;
  expect(row.style.flexWrap).toBe('wrap');
  const name = screen.getByText('alice-11338b98fd6d').closest('[data-user-name]') as HTMLElement | null;
  expect(name).not.toBeNull();
  expect(name!.style.flex).toBe('1 1 auto');
});
