// R63-5: a user whose access key is a stand-in (a config sync gave the key to another user) says that the key signs nothing.
import { screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { NavigationContext } from '../NavigationContext';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const DUP = { id: 1, name: 'dup-a', access_key_id: 'DISABLED-DUPLICATE-1a5e0123456789ab', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u1' };
const OK = { id: 2, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '', permissions: [], group_ids: [], version: 'u1' };

beforeEach(() => {
  const http = mockFetch();
  mockSignInLists(http);
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', json([DUP, OK]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
});
afterEach(() => vi.unstubAllGlobals());

test('R63-5 classic: the list tags the stand-in key and the editor says why and how to fix it', async () => {
  renderWithQuery(
    <NavigationContext.Provider value={{ subPath: 'access/users', navigate: () => {} }}>
      <UsersPanel search="?user=1" />
    </NavigationContext.Provider>,
  );
  expect(await screen.findByText('Key signs nothing')).toBeInTheDocument();
  expect(screen.getAllByText('Key signs nothing')).toHaveLength(1);
  expect(await screen.findByText(/This access key signs nothing: a config sync gave the same key to another user\. Give the user a new secret key/)).toBeInTheDocument();
});
