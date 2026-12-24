// R22-2: a session with no S3 keys (an admin-password session) says so in both interfaces, and never claims an empty bucket.
import { screen, within } from '@testing-library/react';
import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { WhoamiResponse } from '../adminApi';
import { useObjectListing } from '../browser/useObjectListing';
import { isNoS3Keys, noS3KeysError, normalizeS3Error, NO_S3_KEYS_TEXT } from '../errorHandling';
import { plainError } from '../plainError';
import ListingPlaceholder from '../screens/ListingPlaceholder';
import { disconnect, listBuckets } from '../s3client';
import { failureText } from '../next/errorText';
import { useBucketList } from '../next/useBucketList';
import { giveSessionKeys, mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { showObjects } from '../test/objectsPage';
import Sidebar from '../components/Sidebar';
import { renderHookWithQuery, renderWithQuery } from '../test/render';

const BOOTSTRAP: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true } };

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases' }] }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => {
  vi.unstubAllGlobals();
  disconnect();
});

test('one mapping: the plain text of the error, in every helper of both interfaces', () => {
  const err = noS3KeysError();
  expect(isNoS3Keys(err)).toBe(true);
  expect(plainError(err, 'fallback').text).toBe(NO_S3_KEYS_TEXT);
  expect(failureText(err, 'The listing failed.')).toBe(NO_S3_KEYS_TEXT);
  expect(normalizeS3Error(err, 'List buckets')).toBe(err);
  // The error that an older read made of it (code lost, text wrapped) is not the state.
  expect(isNoS3Keys(new Error('List buckets failed [AccessDenied]: x'))).toBe(false);
});

test('the bucket list of a session with no keys fails with that text, not a permission sentence', async () => {
  disconnect();
  await expect(listBuckets()).rejects.toMatchObject({ code: 'NoS3Keys', message: NO_S3_KEYS_TEXT });
  const { result } = renderHookWithQuery(() => useBucketList(false));
  await waitFor(() => expect(result.current.error).toBe(NO_S3_KEYS_TEXT));
  expect(result.current.signIn).toBe(false);
});

test('the listing hook of a session with no keys holds the error, so no screen reads "empty"', async () => {
  disconnect();
  const options = { bucket: 'releases', prefix: '', active: true, writablePrefixes: [] as string[], reconcile: vi.fn(), clearSelection: vi.fn() };
  const { result } = renderHookWithQuery(() => useObjectListing(options));
  // Before the session settles, no keys only means that they are not restored yet.
  await new Promise((r) => setTimeout(r, 50));
  expect(result.current.error).toBeNull();
  act(() => result.current.reconnect());
  await waitFor(() => expect(isNoS3Keys(result.current.error)).toBe(true));
  expect(result.current.objects).toEqual([]);
  expect(result.current.loading).toBe(false);
});

test('next Objects: the text of the state, no empty-bucket claim, no permission sentence, no Retry', async () => {
  mockBucketList(http, ['releases']);
  disconnect();
  showObjects(BOOTSTRAP, { s3: { error: noS3KeysError(), objects: [], folders: [], allFolders: [] } as never });
  expect((await screen.findAllByText(NO_S3_KEYS_TEXT)).length).toBeGreaterThan(0);
  expect(screen.queryByText(/Empty Bucket|Nothing Is Stored|permission/i)).toBeNull();
  const state = (await screen.findByRole('heading', { name: 'Objects Cannot Be Listed' })).closest('.kit-state') as HTMLElement;
  expect(state).toHaveTextContent(NO_S3_KEYS_TEXT);
  expect(within(state).queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('classic listing: the same text, no "No objects yet"', () => {
  renderWithQuery(
    <ListingPlaceholder
      bucket="releases" prefix="" searchQuery="" loading={false} error={noS3KeysError()} onlyHiddenEntries={false} bucketCount={1}
      canUpload canList canCreateBucket={false} canAdmin onReload={vi.fn()} onNavigate={vi.fn()} onUpload={vi.fn()} onCreateBucket={vi.fn()}
    />,
  );
  expect(screen.getByText(NO_S3_KEYS_TEXT)).toBeInTheDocument();
  expect(screen.queryByText(/No objects yet|permission/i)).toBeNull();
  // R23-1b: a Retry cannot give the session keys.
  expect(screen.queryByRole('button', { name: /Retry/ })).toBeNull();
});

test('classic listing: a failure of another cause keeps its Retry', () => {
  renderWithQuery(
    <ListingPlaceholder
      bucket="releases" prefix="" searchQuery="" loading={false} error={new Error('boom')} onlyHiddenEntries={false} bucketCount={1}
      canUpload canList canCreateBucket={false} canAdmin onReload={vi.fn()} onNavigate={vi.fn()} onUpload={vi.fn()} onCreateBucket={vi.fn()}
    />,
  );
  expect(screen.getByRole('button', { name: /Retry/ })).toBeInTheDocument();
});

// R23-1: the sidebar of a session with no keys says the one sentence: no code, no backend guess, no Retry.
test('classic sidebar: the sentence, no code, no storage-backend guess, no Retry', async () => {
  disconnect();
  renderWithQuery(
    <Sidebar onUploadClick={() => {}} onBucketChange={() => {}} canCreateBucket={false} canDeleteBucket={() => false} canUpload={false} canAdmin open onClose={() => {}} isMobile={false} />,
  );
  expect(await screen.findByText(NO_S3_KEYS_TEXT)).toBeInTheDocument();
  expect(screen.queryByText(/NoS3Keys/)).toBeNull();
  expect(screen.queryByText(/storage backend may be unavailable/i)).toBeNull();
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('classic sidebar: a failed listing of another cause keeps its Retry', async () => {
  giveSessionKeys();
  http.on('GET', /^\/(\?|$)/, () => new Response('<Error><Code>InternalError</Code></Error>', { status: 500 }));
  renderWithQuery(
    <Sidebar onUploadClick={() => {}} onBucketChange={() => {}} canCreateBucket={false} canDeleteBucket={() => false} canUpload={false} canAdmin open onClose={() => {}} isMobile={false} />,
  );
  expect(await screen.findByRole('button', { name: 'Retry' })).toBeInTheDocument();
});

test('next sidebar: the sentence and no Retry for no keys', async () => {
  disconnect();
  showObjects(BOOTSTRAP, { s3: { objects: [], folders: [], allFolders: [] } as never });
  const note = (await screen.findAllByText(NO_S3_KEYS_TEXT)).map((el) => el.closest('.next-side-error')).find(Boolean) as HTMLElement;
  expect(note).toBeTruthy();
  expect(within(note).queryByRole('button', { name: 'Retry' })).toBeNull();
});
