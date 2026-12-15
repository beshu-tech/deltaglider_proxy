/**
 * What one signed-in user read must not reach the next user of the tab: Sign Out does not reload
 * the page. `dropClient` (s3client.ts) empties the whole query cache on a sign-out and on a change
 * from one identity to another, and `disconnect` forgets the last bucket.
 */
import { QueryClientProvider, useQuery } from '@tanstack/react-query';
import { act, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { queryClient } from '../queries/client';
import { json, mockFetch } from '../test/fetchMock';
import { disconnect, getBucket, initFromSession, setBucket, setCredentials } from '../s3client';

let signedInAs = 'ak-dana';
const CONFIG = ['config', 'section', 'storage'] as const;

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', () =>
    json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: signedInAs, secret_access_key: 'sk', bucket: '' }),
  );
  http.on('POST', '/_/api/admin/session/s3-credentials', json({ ok: true }));
  http.on('PUT', '/_/api/admin/session/s3-credentials', json({ ok: true }));
  disconnect();
  queryClient.clear();
});
afterEach(() => {
  disconnect();
  vi.unstubAllGlobals();
});

const seed = () => queryClient.setQueryData(CONFIG, { backends: [{ name: 'dana-private' }] });

test('Sign Out empties the whole query cache, also for a session with no S3 keys', async () => {
  signedInAs = 'ak-dana';
  await initFromSession();
  seed();
  disconnect();
  expect(queryClient.getQueryData(CONFIG)).toBeUndefined();
  // An admin-password session holds no S3 identity: the sign-out still empties the cache.
  seed();
  disconnect();
  expect(queryClient.getQueryData(CONFIG)).toBeUndefined();
});

test('another identity gets no query of the first, and a restore of the same one keeps them', async () => {
  signedInAs = 'ak-dana';
  await initFromSession();
  seed();
  await initFromSession();
  expect(queryClient.getQueryData(CONFIG), 'the same identity again').toBeDefined();
  await setCredentials('ak-bob', 'sk-bob');
  expect(queryClient.getQueryData(CONFIG), 'a change to another identity').toBeUndefined();
});

test('a sign-in from none keeps what was read before: nothing was', async () => {
  seed();
  await setCredentials('ak-bob', 'sk-bob');
  expect(queryClient.getQueryData(CONFIG)).toBeDefined();
});

test('the last bucket of one user is no start for the next one', async () => {
  signedInAs = 'ak-dana';
  await initFromSession();
  setBucket('dana-private');
  expect(window.localStorage.getItem('dg-bucket')).toBe('dana-private');
  disconnect();
  expect(getBucket()).toBe('');
  expect(window.localStorage.getItem('dg-bucket')).toBeNull();
});

test('a page that is mounted when the cache empties reads once more and does not loop', async () => {
  const reads = vi.fn(async () => ({ at: reads.mock.calls.length }));
  function Page() {
    const q = useQuery({ queryKey: [...CONFIG], queryFn: reads });
    return <p>{q.data ? `read ${q.data.at}` : 'loading'}</p>;
  }
  // The app's own client: the one that sign-out empties.
  const tree = () => (
    <QueryClientProvider client={queryClient}>
      <Page />
    </QueryClientProvider>
  );
  const { rerender, unmount } = render(tree());
  await screen.findByText('read 1');
  disconnect();
  expect(queryClient.getQueryData(CONFIG)).toBeUndefined();
  // A render after the clear (any state change of the page) builds the query again: one read.
  rerender(tree());
  await screen.findByText('read 2');
  await act(async () => {
    await new Promise((r) => setTimeout(r, 50));
  });
  await waitFor(() => expect(reads).toHaveBeenCalledTimes(2));
  unmount();
});
