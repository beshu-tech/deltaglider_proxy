// #212 on the Objects screen: folder and bucket savings, the backend-down banner, the details wording; admin sessions only.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import type { WhoamiResponse } from '../adminApi';
import type { DeltaSummary } from '../deltaSummary';
import { invalidateListBucketsCache } from '../s3client';
import { giveSessionKeys } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';
import { queryClient } from '../queries/client';

const ADMIN: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true, permissions: [] } };
const SNAPSHOT: DeltaSummary = {
  deltaCount: 3,
  referenceCount: 1,
  totalCount: 4,
  originalBytes: 10 * 1024 * 1024,
  storedBytes: 2 * 1024 * 1024,
  referenceBytes: 1024 * 1024,
  savingsPct: 80,
  scannedAt: '2026-12-13T09:00:00Z',
  estimated: false,
  loading: false,
};
const counter = (bucket: string, logical: number, stored: number) => ({
  bucket, object_count: 4, logical_bytes: logical, stored_bytes: stored, savings_percentage: null, last_scan_at: null, never_scanned: true, scan: null, running: null,
});
const backend = (health: object | undefined) => ({ backends: [{ name: 'local-disk', backend_type: 'filesystem', path: '/d', endpoint: null, region: null, force_path_style: null, has_credentials: false, encryption: { mode: 'none' }, health }], default_backend: 'local-disk' });

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  invalidateListBucketsCache();
  giveSessionKeys();
  queryClient.clear();
  http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: ['releases', 'downloads'].map((name) => ({ name, backend_name: 'local-disk' })) }));
  http.on('GET', /^\/(\?|$)/, () =>
    new Response('<ListAllMyBucketsResult><Buckets><Bucket><Name>releases</Name></Bucket><Bucket><Name>downloads</Name></Bucket></Buckets></ListAllMyBucketsResult>', { status: 200, headers: { 'content-type': 'application/xml' } }),
  );
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [counter('releases', 1000, 200), counter('downloads', 1000, 1000)] }));
  http.on('GET', '/_/api/admin/backends', json(backend({ status: 'healthy', probed_at: 1 })));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], buckets: {} }));
});

const adminScreen = (s3 = {}, props = {}) => showObjects(ADMIN, { s3, props: { adminSession: true, ...props } });
const requested = (path: string) => http.calls.filter((c) => c.path.split('?')[0] === path);

test('a folder with a snapshot shows its original size, size on disk and saving as estimates with the scan age; no scan starts', async () => {
  adminScreen({ deltaSummary: SNAPSHOT, prefix: 'app/', folders: ['app/old/'] });
  expect(await screen.findByText(/^With subfolders: ≈ 10\.0 MiB · ≈ 2\.0 MiB on disk · ≈ 80% saved · scanned .+ ago$/)).toBeInTheDocument();
  await screen.findByRole('link', { name: 'a.txt' });
  expect(http.calls.filter((c) => c.method !== 'GET' && c.method !== 'HEAD')).toEqual([]);
});

// R7-5: a folder with no subfolder has its sizes in the listing line; the scan line says no "With subfolders".
test('a folder with no subfolders shows only the saving of its scan', async () => {
  adminScreen({ deltaSummary: SNAPSHOT, prefix: 'app/' });
  expect(await screen.findByText(/^≈ 2\.0 MiB on disk · ≈ 80% saved · scanned .+ ago$/)).toBeInTheDocument();
  expect(screen.queryByText(/With subfolders/)).toBeNull();
});

test('the bucket root shows the saving from the running counter, not from a scan snapshot', async () => {
  adminScreen({ deltaSummary: SNAPSHOT });
  expect(await screen.findByText(/^Bucket total ≈ .+ · 4 objects · ≈ .+ on disk · ≈ 80% saved/)).toBeInTheDocument();
  expect(screen.queryByText(/With subfolders/)).toBeNull();
});

test('a folder with no snapshot shows no savings caption and sends no POST /jobs', async () => {
  adminScreen({ deltaSummary: null });
  await screen.findByRole('link', { name: 'a.txt' });
  await waitFor(() => expect(requested('/_/api/admin/usage')).toHaveLength(1));
  expect(screen.queryByText(/With subfolders/)).toBeNull();
  expect(http.calls.some((c) => c.method === 'POST')).toBe(false);
});

test('the sidebar shows the saving of each bucket from one GET /usage', async () => {
  adminScreen();
  const buckets = await screen.findByRole('navigation', { name: 'Buckets' });
  await waitFor(() => expect(within(buckets).getByRole('link', { name: /^releases/ })).toHaveTextContent('80% saved'));
  expect(within(buckets).getByRole('link', { name: /^downloads/ })).not.toHaveTextContent('saved');
  expect(requested('/_/api/admin/usage')).toHaveLength(1);
});

test('a non-admin session sends no /usage and no /backends request', async () => {
  showObjects(DELETER, { props: { adminSession: false, includeBucketOrigins: false } });
  await screen.findByRole('link', { name: 'a.txt' });
  await new Promise((r) => setTimeout(r, 300));
  const admin = http.calls.filter((c) => /^\/_\/api\/admin\/(usage|backends)\b/.test(c.path));
  expect(admin).toEqual([]);
  expect(screen.queryByText(/saved/)).toBeNull();
});

test('the backend of the open bucket gates: one banner with Open Backends, above a job banner', async () => {
  http.on('GET', '/_/api/admin/backends', json(backend({ status: 'unreachable', detail: 'connect refused', probed_at: 1 })));
  showObjects(ADMIN, { writesBlocked: true, props: { adminSession: true } });
  const banner = await screen.findByText('The backend of this bucket, “local-disk”, cannot be reached.');
  const strip = banner.closest('.kit-banner') as HTMLElement;
  expect(within(strip).getByRole('link', { name: 'Open Backends' })).toHaveAttribute('href', '/_/admin/storage/backends?ui=next');
  expect(document.querySelectorAll('.kit-banner')).toHaveLength(1);
  expect(screen.queryByText(/wait until its job ends/)).toBeNull();
});

test('an erroring backend, a failed /backends read or a recovered probe shows no backend banner', async () => {
  for (const reply of [json(backend({ status: 'erroring', detail: '503', probed_at: 1 })), json({ error: 'boom' }, 500), json(backend({ status: 'healthy', probed_at: 2 }))]) {
    queryClient.clear();
    http.on('GET', '/_/api/admin/backends', reply);
    const { unmount } = adminScreen();
    await screen.findByRole('link', { name: 'a.txt' });
    await waitFor(() => expect(requested('/_/api/admin/backends').length).toBeGreaterThan(0));
    await new Promise((r) => setTimeout(r, 100));
    expect(document.querySelector('.kit-banner')).toBeNull();
    unmount();
    http.calls.length = 0;
  }
});

test('the details pane says a delta is stored against the folder baseline, with no link to it', async () => {
  const obj = { key: 'v2.zip', size: 100, lastModified: '2026-12-01T10:00:00.000Z', storageType: 'delta', storedSize: 10 };
  http.on('HEAD', /^\/releases\/v2\.zip/, () => new Response(null, { status: 200, headers: { 'x-amz-storage-type': 'delta' } }));
  showObjects(DELETER, { s3: { objects: [obj], inspectorObject: obj } as never });
  const pane = await screen.findByRole('complementary', { name: 'v2.zip' });
  const caption = within(pane).getByText('Stored as a delta against this folder’s baseline');
  expect(caption.closest('section')?.querySelector('a')).toBeNull();
});

test('an admin can rescan the bucket from the folder menu: one scan job, then the list reads again', async () => {
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 9, id: 'maintenance:9' }));
  http.on('GET', /^\/_\/api\/admin\/usage\/releases/, json({ bucket: 'releases', prefix: '', scan: null, children: [], running: null, last_run: { job_id: 9, status: 'completed' } }));
  const mutate = vi.fn();
  const user = userEvent.setup();
  adminScreen({ mutate });
  await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
  await user.click(await screen.findByRole('menuitem', { name: 'Rescan Bucket' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')[0]?.body).toMatchObject({ kind: 'scan', params: { bucket: 'releases' } }));
  await waitFor(() => expect(mutate).toHaveBeenCalled());
});

// R7-9: the Dashboard's feedback: "Scanning X" with Stop Scan while it runs, a toast when it ends.
test('Rescan Bucket says that it scans, offers Stop Scan, and tells when the scan finished', async () => {
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 9, id: 'maintenance:9' }));
  let done = false;
  http.on('GET', /^\/_\/api\/admin\/usage\/releases/, () =>
    json(done ? { bucket: 'releases', prefix: '', scan: null, children: [], running: null, last_run: { job_id: 9, status: 'completed' } } : { bucket: 'releases', prefix: '', scan: null, children: [], running: { job_id: 9, status: 'running' }, last_run: null }),
  );
  const user = userEvent.setup();
  adminScreen();
  await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
  await user.click(await screen.findByRole('menuitem', { name: 'Rescan Bucket' }));
  expect(await screen.findByText('Scanning releases')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Stop Scan' })).toBeInTheDocument();
  done = true;
  expect(await screen.findByText('Scan of releases finished', { selector: '.kit-toast__title' })).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByText('Scanning releases')).toBeNull());
});

test('a session that is not an administrator has no rescan item', async () => {
  const user = userEvent.setup();
  showObjects(DELETER, { s3: {}, props: { adminSession: false } });
  await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
  await screen.findByRole('menuitem', { name: 'Refresh' });
  expect(screen.queryByRole('menuitem', { name: 'Rescan Bucket' })).toBeNull();
});
