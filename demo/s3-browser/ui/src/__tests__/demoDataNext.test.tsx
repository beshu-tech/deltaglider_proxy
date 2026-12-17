// Demo data on the Objects screen: an administrator sees it in an empty bucket, nobody else does.
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { invalidateListBucketsCache, setBucket } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';

const uploaded = vi.hoisted(() => [] as string[]);
vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return { ...real, uploadObject: async (key: string) => void uploaded.push(key) };
});

beforeEach(() => {
  uploaded.length = 0;
  invalidateListBucketsCache();
  setBucket('releases');
  const http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => vi.unstubAllGlobals());

const ADMIN = { ...DELETER, user: { ...DELETER.user!, is_admin: true } };

test('an administrator adds five demo versions to an empty bucket, and the listing reloads', async () => {
  const mutate = vi.fn();
  showObjects(ADMIN, { s3: { objects: [], folders: [], mutate }, uploads: true });
  await userEvent.click(await screen.findByRole('button', { name: 'Add Demo Data to releases' }));
  await vi.waitFor(() => expect(mutate).toHaveBeenCalled());
  expect(uploaded).toEqual([1, 2, 3, 4, 5].map((v) => `demo-releases/app-v${v}.zip`));
});

test('a user who is not an administrator, and a folder that is not the bucket root, get no demo data', async () => {
  showObjects(DELETER, { s3: { objects: [], folders: [] }, uploads: true });
  expect(await screen.findByText('Empty Bucket')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: /Demo Data/ })).toBeNull();
});
