// The notes around a folder listing on the Objects screen: the same words as the classic browser.
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { FILES_ONLY_TIP, MISSING_ON_BACKEND_HINT, onlyHiddenHint, nothingStoredHint } from '../listingNotes';
import { invalidateListBucketsCache, setBucket } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';

beforeEach(() => {
  localStorage.clear();
  invalidateListBucketsCache();
  setBucket('releases');
  const http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => vi.unstubAllGlobals());

const gz = (name: string) => ({ key: name, size: 10, lastModified: '2026-12-01T10:00:00.000Z', storageType: 'passthrough', etag: '"e"', headers: {} });

test('a folder with only hidden system files says so, and where to show them', async () => {
  showObjects(DELETER, { s3: { objects: [], folders: [], allFolders: ['.dg/'] } });
  expect(await screen.findByText('Only System Files')).toBeInTheDocument();
  expect(screen.getByText(onlyHiddenHint('folder'))).toBeInTheDocument();
});

test('an empty folder below the root explains that a folder exists only while it holds files', async () => {
  showObjects(DELETER, { s3: { objects: [], folders: [], prefix: 'old/' }, uploads: true });
  expect(await screen.findByText('Nothing Is Stored Here')).toBeInTheDocument();
  expect(screen.getByText(nothingStoredHint('releases', 'old/', true))).toBeInTheDocument();
});

test('a listing that fails because the bucket is not on its backend says where to look', async () => {
  showObjects(DELETER, { s3: { objects: [], folders: [], error: new Error('NoSuchBucket: the bucket does not exist') } });
  expect(await screen.findByText('Objects Cannot Be Listed')).toBeInTheDocument();
  expect(screen.getByText(new RegExp(MISSING_ON_BACKEND_HINT.slice(0, 40)))).toBeInTheDocument();
});

test('three compressed files stored whole get a note that closes for the folder', async () => {
  const user = userEvent.setup();
  showObjects(DELETER, { s3: { objects: [gz('a.tar.gz'), gz('b.tar.gz'), gz('c.zst')] } });
  const note = await screen.findByText(/3 compressed files here are stored whole/);
  expect(note).toHaveTextContent('gzip --rsyncable');
  expect(screen.getByRole('link', { name: 'Which formats work well' }).getAttribute('href')).toMatch(/^\/_\/docs\/.*ui=next/);
  await user.click(screen.getByRole('button', { name: 'Dismiss the compressed files note' }));
  expect(screen.queryByText(/compressed files here are stored whole/)).toBeNull();
});

test('two compressed files give no note', async () => {
  showObjects(DELETER, { s3: { objects: [gz('a.tar.gz'), gz('b.tar.gz')] } });
  expect(await screen.findByText('a.tar.gz')).toBeInTheDocument();
  expect(screen.queryByText(/compressed files here/)).toBeNull();
});

test('a files-only session sees the tip with a link to Settings; closing it is remembered for the user', async () => {
  const user = userEvent.setup();
  const { unmount } = showObjects(DELETER, { props: { filesOnlyKey: 'AK' } });
  expect(await screen.findByText(new RegExp(`^${FILES_ONLY_TIP.title}\\.`))).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Open Settings' }).getAttribute('href')).toMatch(/^\/_\/admin\/.*ui=next/);
  await user.click(screen.getByRole('button', { name: 'Dismiss the tip' }));
  expect(screen.queryByText(new RegExp(FILES_ONLY_TIP.title))).toBeNull();
  unmount();
  showObjects(DELETER, { props: { filesOnlyKey: 'AK' } });
  expect(await screen.findByText('a.txt')).toBeInTheDocument();
  expect(screen.queryByText(new RegExp(FILES_ONLY_TIP.title))).toBeNull();
});

test('an administrator session gets no tip', async () => {
  showObjects(DELETER, {});
  expect(await screen.findByText('a.txt')).toBeInTheDocument();
  expect(screen.queryByText(new RegExp(FILES_ONLY_TIP.title))).toBeNull();
});

test('a folder made with New Folder… holds its marker, so it is an Empty Folder and not a typo', async () => {
  const marker = { key: 'old/', size: 0, lastModified: '2026-12-01T10:00:00.000Z', etag: '""', headers: {} };
  showObjects(DELETER, { s3: { objects: [marker], folders: [], prefix: 'old/' }, uploads: true });
  expect(await screen.findByText('Empty Folder')).toBeInTheDocument();
  expect(screen.queryByText('Nothing Is Stored Here')).toBeNull();
});
