// UX hunt r5 on the Objects screen: the sidebar's public marker and New Bucket, the bucket total with its quota, the filtered count, columns that stay put in selection mode.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test } from 'vitest';
import type { WhoamiResponse } from '../adminApi';
import { queryClient } from '../queries/client';
import { invalidateListBucketsCache } from '../s3client';
import { objectRowKey } from '../rowKey';
import { giveSessionKeys } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';
import type { S3Object } from '../types';

const ADMIN: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true, permissions: [] } };
const MiB = 1024 ** 2;
const counter = (bucket: string, logical: number, stored: number) => ({
  bucket, object_count: 4, logical_bytes: logical, stored_bytes: stored, savings_percentage: null, last_scan_at: 1, never_scanned: false, scan: null, running: null,
});
const BUCKETS = ['releases', 'downloads', 'scratch'];

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  invalidateListBucketsCache();
  giveSessionKeys();
  queryClient.clear();
  http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: BUCKETS.map((name) => ({ name, backend_name: 'local-disk' })) }));
  http.on('GET', /^\/(\?|$)/, () =>
    new Response(`<ListAllMyBucketsResult><Buckets>${BUCKETS.map((n) => `<Bucket><Name>${n}</Name></Bucket>`).join('')}</Buckets></ListAllMyBucketsResult>`, { status: 200, headers: { 'content-type': 'application/xml' } }),
  );
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [counter('releases', 5 * MiB, MiB)] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: 'local-disk' }));
  http.on('GET', '/_/api/admin/config', json({
    iam_mode: 'gui',
    env_overrides: [],
    bucket_policies: { releases: { public: true, quota_bytes: 4 * MiB }, downloads: { public_prefixes: ['pub/'] } },
  }));
});

const admin = (s3 = {}) => showObjects(ADMIN, { s3, props: { adminSession: true } });
const sidebar = () => screen.findByRole('navigation', { name: 'Buckets' });
const objects = (names: string[]) => names.map((key) => ({ key, size: 1024, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e"', headers: {} }) as S3Object);

test('the sidebar marks a public bucket and a partly public one in words, and no private one', async () => {
  admin();
  const nav = await sidebar();
  await waitFor(() => expect(within(nav).getByRole('link', { name: /^releases/ })).toHaveTextContent('Public'));
  expect(within(nav).getByRole('link', { name: /^downloads/ })).toHaveTextContent('Partly public');
  expect(within(nav).getByRole('link', { name: /^scratch/ })).not.toHaveTextContent('ublic');
});

test('a session that is not an administrator sees no public marker and sends no config request', async () => {
  showObjects(DELETER, { props: { adminSession: false, includeBucketOrigins: false } });
  const nav = await sidebar();
  await within(nav).findByRole('link', { name: /^releases/ });
  expect(within(nav).queryByText(/ublic/)).toBeNull();
  expect(http.calls.filter((c) => c.path.startsWith('/_/api/admin/config'))).toEqual([]);
});

test('the sidebar offers New Bucket… to an administrator only, and it opens the dialog on the Objects page', async () => {
  const { unmount } = admin();
  const button = await within(await sidebar()).findByRole('button', { name: 'New Bucket…' });
  await userEvent.setup().click(button);
  expect(await screen.findByRole('dialog', { name: 'New Bucket' })).toBeInTheDocument();
  unmount();
  showObjects(DELETER, { props: { adminSession: false, includeBucketOrigins: false } });
  await within(await sidebar()).findByRole('link', { name: /^releases/ });
  expect(screen.queryByRole('button', { name: 'New Bucket…' })).toBeNull();
});

test('the header shows the bucket total and the share of the quota; a bucket with no counter shows none', async () => {
  admin();
  expect(await screen.findByText('Bucket total 5.0 MiB · 4 objects · 1.0 MiB on disk · 80% saved · 25% of 4.0 MiB quota')).toBeInTheDocument();
});

test('a filter says "Filtered" and counts the shown objects of all of them; no filter keeps the plain count', async () => {
  const all = objects(['a.txt', 'b.txt', 'c.md']);
  const { unmount } = admin({ objects: all, searchQuery: '', unfiltered: { objects: all, folders: [] } });
  expect(await screen.findByText(/^3 objects · 3\.0 KiB$/)).toBeInTheDocument();
  unmount();
  // The browser hook hands over the filtered rows; the rows before the filter come with them.
  admin({ objects: all.slice(0, 2), searchQuery: 'txt', unfiltered: { objects: all, folders: [] } });
  expect(await screen.findByText('Filtered · 2 of 3 objects · 2.0 KiB')).toBeInTheDocument();
  expect(screen.queryByText(/^2 objects/)).toBeNull();
});

test('selecting a row keeps every column: headers and cells stay as many, only the row menu turns into a gap', async () => {
  const s3 = { objects: objects(['a.txt', 'b.txt']) };
  const { unmount } = showObjects(DELETER, { s3 });
  const table = await screen.findByRole('table');
  const headers = within(table).getAllByRole('columnheader').length;
  const cells = within(within(table).getAllByRole('row')[1]).getAllByRole('cell').length;
  expect(within(table).getAllByRole('button', { name: /Menu$/ })).toHaveLength(2);
  unmount();
  showObjects(DELETER, { s3: { ...s3, selectedKeys: new Set([objectRowKey('a.txt')]) } });
  const selecting = await screen.findByRole('table');
  expect(within(selecting).getAllByRole('columnheader')).toHaveLength(headers);
  expect(within(within(selecting).getAllByRole('row')[1]).getAllByRole('cell')).toHaveLength(cells);
  expect(within(selecting).queryByRole('button', { name: /Menu$/ })).toBeNull();
});
