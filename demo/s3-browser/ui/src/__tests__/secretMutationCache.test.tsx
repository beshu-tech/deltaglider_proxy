// A returned secret key must not stay in the MutationCache after the screen that showed it is gone.
import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { useCloneUser, useCreateUser, useUpdateUser } from '../queries/users';
import { json, mockFetch } from '../test/fetchMock';
import { renderHookWithQuery } from '../test/render';
import { QueryClient } from '@tanstack/react-query';
import { holdRow } from '../queries/rowWrites';

// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';

beforeEach(() => {
  const http = mockFetch();
  const withSecret = () => json({ id: 1, name: 'x', access_key_id: 'AK', secret_access_key: SECRET, permissions: [] });
  http.on('POST', '/_/api/admin/users', withSecret);
  http.on('PUT', '/_/api/admin/users/1', withSecret);
  http.on('POST', '/_/api/admin/users/1/clone', withSecret);
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test.each([
  ['create user', () => useCreateUser(), { name: 'x', permissions: [] }],
  ['update user (a rotation)', () => useUpdateUser(), { row: { id: 1, version: 'v1' }, patch: { secret_access_key: SECRET } }],
  ['clone user', () => useCloneUser(), { user: holdRow(new QueryClient(), 'user', { id: 1, name: 'dana', access_key_id: 'AK', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'v1' }), name: 'dana-copy' }],
] as const)('%s: the secret leaves the MutationCache when the screen unmounts', async (_name, useHook, vars) => {
  const { result, client, unmount } = renderHookWithQuery(useHook as () => { mutateAsync: (v: never) => Promise<unknown> });
  await act(async () => {
    await result.current.mutateAsync(vars as never);
  });
  unmount();
  await waitFor(() => expect(JSON.stringify(client.getMutationCache().getAll().map((m) => [m.state.data, m.state.variables]))).not.toContain(SECRET));
});
