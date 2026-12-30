import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { BucketDetail, BucketsList } from '../next/BucketsPage';
import { bucketKeyEff, eff } from '../test/encryption';
import { giveSessionKeys } from '../test/buckets';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/storage';
const RELEASES = { public_prefixes: ['builds/'], quota_bytes: 10 * 1024 ** 3 };
const GiB = 1024 ** 3;

let http: ReturnType<typeof mockFetch>;
let stored: Record<string, unknown>;
let version: number;
const navigate = vi.fn();

const xml = (body: string, status = 200) => new Response(body, { status, headers: { 'content-type': 'application/xml' } });
const config = () => json({ env_overrides: [], max_delta_ratio: 0.75, default_backend: 'hetzner', backends: [], bucket_policies: stored });
const section = () => new Response(JSON.stringify({ buckets: stored }), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${version}"` } });

beforeEach(() => {
  http = mockFetch();
  giveSessionKeys();
  navigate.mockReset();
  version = 1;
  stored = { releases: { ...RELEASES }, 'old-logs': { compression: false } };
  http.on('GET', '/_/api/admin/config', () => config());
  http.on('GET', SECTION, () => section());
  http.on('PUT', SECTION, (req) => {
    if (req.headers['if-match'] !== `"v${version}"`) return json({ error: 'changed' }, 409);
    for (const [name, p] of Object.entries((req.body as { buckets: Record<string, unknown> }).buckets)) {
      if (p === null) delete stored[name];
      else stored[name] = Object.fromEntries(Object.entries({ ...(stored[name] as object), ...(p as object) }).filter(([, v]) => v !== null));
    }
    version++;
    return json({ ok: true, warnings: [] });
  });
  http.on('GET', '/_/api/admin/buckets', json({
    buckets: [
      { name: 'releases', backend_name: 'hetzner', effective_encryption: eff({ backend: 'hetzner' }) },
      { name: 'scratch', backend_name: 'local', effective_encryption: eff({ backend: 'local' }) },
    ],
  }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [{ name: 'hetzner', type: 's3' }, { name: 'local', type: 'filesystem' }], default_backend: 'hetzner' }));
  http.on('GET', '/_/api/admin/encryption-witness', json(null));
  // The bucket page shows the bucket's jobs (Migrate Bucket).
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('GET', /^\/_\/api\/admin\/buckets\/[^/]+\/encryption-preview/, json({ mode: 'none', encrypts: false }));
  http.on('GET', '/_/api/admin/usage', json({
    buckets: [{ bucket: 'releases', logical_bytes: 4 * GiB, stored_bytes: GiB, object_count: 12, savings_percentage: 75, last_scan_at: null, never_scanned: true, scan: null, running: null }],
  }));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const list = (search = '', creating = false, onCreatingChange = vi.fn()) => (
  <BucketsList search={search} navigate={navigate} onSessionExpired={vi.fn()} creating={creating} onCreatingChange={onCreatingChange} />
);
const detail = (name = 'releases') => <BucketDetail name={name} navigate={navigate} onSessionExpired={vi.fn()} />;
const puts = () => http.callsTo('PUT', SECTION);

test('R32-4: a bucket with a running migrate shows Busy and its progress in the list', async () => {
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [{
    id: 'maintenance:4', job_id: 'maintenance:4', kind: 'migrate', name: 'releases', trigger: 'oneoff', status: 'running', phase: 'copy', percent: 3,
    scope: { bucket: 'releases' }, progress: { processed: 20, bytes: 0, failed: 0, skipped: 0, total: 750 }, detail: {},
  }] }));
  screenOf(list());
  const row = (await screen.findByRole('link', { name: 'releases' })).closest('tr') as HTMLElement;
  await waitFor(() => expect(row).toHaveTextContent('Busy 3%'));
  const other = (await screen.findByRole('link', { name: 'scratch' })).closest('tr') as HTMLElement;
  expect(other).not.toHaveTextContent('Busy');
});

const NEVER_SCANNED_ZEROS = { bucket: 'releases', logical_bytes: 0, stored_bytes: 0, object_count: 0, savings_percentage: null, last_scan_at: null, never_scanned: true, scan: null, running: null };

test('a counter that no scan reconciled and reads zero says Not scanned, never "0 B", and Scan Bucket starts the scan', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/usage', json({ buckets: [NEVER_SCANNED_ZEROS] }));
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 9, id: 'maintenance:9' }));
  const { unmount } = screenOf(list());
  const row = (await screen.findByRole('link', { name: 'releases' })).closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('Not scanned');
  expect(row).not.toHaveTextContent('0 B');
  unmount();
  screenOf(detail());
  const size = (await screen.findByText('Size')).closest('.kit-row') as HTMLElement;
  expect(size).toHaveTextContent('Not scanned');
  expect(size).not.toHaveTextContent(/0 B stored|0 objects/);
  await user.click(screen.getByRole('button', { name: 'Scan Bucket' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs')[0].body).toMatchObject({ kind: 'scan', params: { bucket: 'releases' } }));
});

test('an unreconciled counter with figures shows them as an estimate (≈) with the way to scan', async () => {
  screenOf(detail());
  const size = (await screen.findByText('Size')).closest('.kit-row') as HTMLElement;
  expect(size).toHaveTextContent('≈ 4.0 GiB');
  expect(size).toHaveTextContent('12 objects');
  expect(screen.getByRole('button', { name: 'Scan Bucket' })).toBeInTheDocument();
});

test('the list: a row per bucket and per stored settings of a missing bucket, with size, savings and marks', async () => {
  screenOf(list());
  const link = await screen.findByRole('link', { name: 'releases' });
  expect(link).toHaveAttribute('href', '/_/admin/storage/buckets/releases?ui=next');
  const row = link.closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('hetzner');
  expect(row).toHaveTextContent('4.0 GiB');
  expect(row).toHaveTextContent('75% saved');
  expect(row).toHaveTextContent('1 public prefix');
  expect(row).toHaveTextContent('Quota 10.0 GiB');
  const orphan = screen.getByRole('link', { name: 'old-logs' }).closest('tr') as HTMLElement;
  expect(orphan).toHaveTextContent('No bucket');
  expect(within(orphan).queryByRole('button', { name: 'old-logs Menu' })).toBeNull();
  // R38-12: the row of settings with no bucket is no bucket; the footer names it as the classic page does.
  expect(screen.getByText('2 buckets · 1 name has settings and no bucket')).toBeInTheDocument();
});

test('the filter and the backend are the URL’s; an old ?bucket= link opens the page of the bucket', async () => {
  const { unmount } = screenOf(list('?q=scr'));
  await screen.findByRole('link', { name: 'scratch' });
  expect(screen.queryByRole('link', { name: 'releases' })).toBeNull();
  expect(screen.getByText('1 of 2 buckets')).toBeInTheDocument();
  await userEvent.setup().clear(screen.getByRole('searchbox', { name: 'Filter buckets' }));
  expect(navigate).toHaveBeenLastCalledWith('/_/admin/storage/buckets?ui=next', { replace: true });
  unmount();
  screenOf(list('?bucket=releases'));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/storage/buckets/releases?ui=next', { replace: true }));
});

test('R41-5: a backend that holds no bucket, with no text filter, says "No Buckets Yet" and offers New Bucket, not a filter to clear', async () => {
  const onCreatingChange = vi.fn();
  screenOf(list('?backend=spare', false, onCreatingChange));
  expect(await screen.findByText('No Buckets Yet')).toBeInTheDocument();
  expect(screen.getByText('No bucket is stored on spare')).toBeInTheDocument();
  expect(screen.queryByText('No Buckets Match')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Clear Filter' })).toBeNull();
  expect(screen.getByRole('link', { name: 'Show All Backends' })).toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole('button', { name: 'New Bucket…' }));
  expect(onCreatingChange).toHaveBeenCalledWith(true);
});

test('a text filter that matches no bucket on a backend still says "No Buckets Match" with Clear Filter', async () => {
  screenOf(list('?backend=local&q=zzz'));
  expect(await screen.findByText('No Buckets Match')).toBeInTheDocument();
  expect(screen.getByText('No bucket name contains “zzz”')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Clear Filter' })).toBeInTheDocument();
});

test('New Bucket: Create Bucket waits for a valid, free name; the bucket is created on the chosen backend and its page opens', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/buckets', json({ name: 'media' }, 201));
  const close = vi.fn();
  screenOf(list('', true, close));
  const dialog = await screen.findByRole('dialog', { name: 'New Bucket' });
  const create = within(dialog).getByRole('button', { name: 'Create Bucket' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveFocus();
  expect(create).toBeDisabled();
  await user.type(name, 'scratch');
  expect(name).toHaveAccessibleDescription(/exists/);
  await user.clear(name);
  await user.type(name, 'media');
  await waitFor(() => expect(create).toBeEnabled());
  await user.keyboard('{Enter}');
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/storage/buckets/media?ui=next'));
  expect(http.callsTo('POST', '/_/api/admin/buckets')[0].body).toMatchObject({ name: 'media', backend_name: 'hetzner' });
  expect(close).toHaveBeenCalledWith(false);
  expect(await screen.findByText('Bucket media created')).toBeInTheDocument();
});

test('R55-1 New Bucket on a backend that another admin removed closes the dialog, names it, and reads the lists again', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/buckets', gone('backend'));
  const close = vi.fn();
  screenOf(list('', true, close));
  const dialog = await screen.findByRole('dialog', { name: 'New Bucket' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'media');
  const create = within(dialog).getByRole('button', { name: 'Create Bucket' });
  await waitFor(() => expect(create).toBeEnabled());
  const reads = () => http.callsTo('GET', '/_/api/admin/backends').length;
  const before = reads();
  await user.click(create);
  expect(await screen.findByText('This backend no longer exists.')).toBeInTheDocument();
  expect(close).toHaveBeenCalledWith(false);
  await waitFor(() => expect(reads()).toBeGreaterThan(before));
  expect(http.callsTo('POST', '/_/api/admin/buckets')).toHaveLength(1);
});

test('Delete Bucket counts the objects first; a bucket with objects cannot be deleted and the dialog says why', async () => {
  const user = userEvent.setup();
  http.on('GET', /^\/scratch\/?\?/, () => xml('<ListBucketResult><KeyCount>3</KeyCount><IsTruncated>false</IsTruncated></ListBucketResult>'));
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'scratch Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Bucket…' }));
  const ask = screen.getByRole('alertdialog', { name: /Delete Bucket scratch/ });
  await waitFor(() => expect(ask).toHaveTextContent('3 objects'));
  expect(within(ask).getByRole('button', { name: 'Delete Bucket' })).toBeDisabled();
  expect(http.calls.filter((c) => c.method === 'DELETE')).toHaveLength(0);
});

test('Delete Bucket on an empty bucket deletes it; a refusal stays in the dialog with the reason', async () => {
  const user = userEvent.setup();
  http.on('GET', /^\/scratch\/?\?/, () => xml('<ListBucketResult><KeyCount>0</KeyCount><IsTruncated>false</IsTruncated></ListBucketResult>'));
  let refuse = true;
  http.on('DELETE', /^\/scratch/, () =>
    refuse ? xml('<Error><Code>BucketNotEmpty</Code><Message>not empty</Message></Error>', 409) : new Response(null, { status: 204 }),
  );
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'scratch Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Bucket…' }));
  const ask = screen.getByRole('alertdialog', { name: /Delete Bucket scratch/ });
  const go = within(ask).getByRole('button', { name: 'Delete Bucket' });
  await waitFor(() => expect(go).toBeEnabled());
  await user.click(go);
  await waitFor(() => expect(ask).toHaveTextContent(/not empty|objects/i));
  expect(screen.getByRole('alertdialog')).toBeInTheDocument();
  refuse = false;
  await user.click(go);
  expect(await screen.findByText('Bucket scratch deleted')).toBeInTheDocument();
  expect(http.calls.filter((c) => c.method === 'DELETE')).toHaveLength(2);
});

test('Delete Bucket of a bucket that another client deleted: the sentence, no backend text, the dialog closes and the row goes (R19-2)', async () => {
  const user = userEvent.setup();
  let rows = [
    { name: 'releases', backend_name: 'hetzner', effective_encryption: eff({ backend: 'hetzner' }) },
    { name: 'scratch', backend_name: 'local', effective_encryption: eff({ backend: 'local' }) },
  ];
  http.on('GET', '/_/api/admin/buckets', () => json({ buckets: rows }));
  http.on('GET', /^\/scratch\/?\?/, () => xml('<ListBucketResult><KeyCount>0</KeyCount><IsTruncated>false</IsTruncated></ListBucketResult>'));
  http.on('DELETE', /^\/scratch/, () => {
    rows = rows.filter((r) => r.name !== 'scratch');
    return xml('<Error><Code>NoSuchBucket</Code><Message>The specified bucket does not exist.</Message><RequestId>REQ-9</RequestId></Error>', 404);
  });
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'scratch Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Bucket…' }));
  const ask = screen.getByRole('alertdialog', { name: /Delete Bucket scratch/ });
  const go = within(ask).getByRole('button', { name: 'Delete Bucket' });
  await waitFor(() => expect(go).toBeEnabled());
  await user.click(go);
  expect(await screen.findByText('This bucket no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  await waitFor(() => expect(screen.queryByRole('link', { name: 'scratch' })).toBeNull());
  expect(document.body).not.toHaveTextContent(/REQ-9|does not exist/);
});

test('the detail: compression applies at once with the stored version; a failed request shows the stored value and Retry', async () => {
  const user = userEvent.setup();
  let refuse = true;
  http.on('PUT', SECTION, () => (refuse ? json({ error: 'unavailable' }, 503) : json({ ok: true })));
  screenOf(detail());
  const select = await screen.findByRole('combobox', { name: 'Compression' });
  await user.selectOptions(select, 'off');
  await screen.findByRole('button', { name: 'Retry' });
  expect(puts()).toHaveLength(1);
  expect(puts()[0].headers['if-match']).toBe('"v1"');
  expect(puts()[0].body).toEqual({ buckets: { releases: expect.objectContaining({ compression: false, public_prefixes: ['builds/'], quota_bytes: 10 * GiB }) } });
  expect(select).toHaveValue('inherit');
  refuse = false;
  await user.click(screen.getByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
});

test('the quota applies on Enter; a text that is no size stays with its reason and sends nothing; Esc puts the stored value back', async () => {
  const user = userEvent.setup();
  screenOf(detail());
  const field = await screen.findByRole('textbox', { name: 'Quota in GiB' });
  expect(field).toHaveValue('10');
  await user.clear(field);
  await user.type(field, 'lots{Enter}');
  expect(field).toHaveAttribute('aria-invalid', 'true');
  expect(puts()).toHaveLength(0);
  await user.keyboard('{Escape}');
  expect(field).toHaveValue('10');
  await user.clear(field);
  await user.type(field, '2.5{Enter}');
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect((puts()[0].body as { buckets: Record<string, { quota_bytes: number }> }).buckets.releases.quota_bytes).toBe(2.5 * GiB);
  await waitFor(() => expect(stored.releases).toMatchObject({ quota_bytes: 2.5 * GiB }));
});

test('public prefixes: Add Prefix refuses a prefix with no trailing slash; Remove offers Undo, which puts it back', async () => {
  const user = userEvent.setup();
  screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Add Prefix…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Public Prefix to releases' });
  const field = within(dialog).getByRole('textbox', { name: 'Prefix' });
  await user.type(field, 'docs');
  expect(within(dialog).getByRole('button', { name: 'Add Prefix' })).toBeDisabled();
  await user.type(field, '/{Enter}');
  expect(await screen.findByText('docs/ is public')).toBeInTheDocument();
  expect(stored.releases).toMatchObject({ public_prefixes: ['builds/', 'docs/'] });
  await user.click(await screen.findByRole('button', { name: 'Remove builds/' }));
  await screen.findByText('builds/ removed');
  expect(stored.releases).toMatchObject({ public_prefixes: ['docs/'] });
  await user.click(screen.getByRole('button', { name: 'Undo' }));
  await screen.findByText('builds/ is public again');
  expect(stored.releases).toMatchObject({ public_prefixes: ['docs/', 'builds/'] });
});

test('public prefixes: a change by another admin after the page loaded is not overwritten', async () => {
  const user = userEvent.setup();
  screenOf(detail());
  await screen.findByRole('button', { name: 'Remove builds/' });
  stored.releases = { ...RELEASES, public_prefixes: ['other/'] };
  version = 7;
  await user.click(screen.getByRole('button', { name: 'Remove builds/' }));
  expect(await screen.findByText(/changed in another tab or by another admin/)).toBeInTheDocument();
  expect(puts()).toHaveLength(0);
  expect(stored.releases).toMatchObject({ public_prefixes: ['other/'] });
});

test('a name with stored settings and no bucket: the page says so and offers no Delete Bucket', async () => {
  screenOf(detail('old-logs'));
  expect(await screen.findByText('No bucket named old-logs exists. These settings apply when it is created')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Delete Bucket…' })).toBeNull();
});

test('R36-2: a name with settings and no bucket makes no encryption claim', async () => {
  screenOf(detail('old-logs'));
  await screen.findByText('No bucket named old-logs exists. These settings apply when it is created');
  expect(screen.queryByText('Encryption')).toBeNull();
  expect(screen.queryByText(/Encryption unknown|backend that is not defined/)).toBeNull();
});

test('R36-1: Delete Bucket names the settings that stay, and a public bucket is public again at once', async () => {
  const user = userEvent.setup();
  http.on('GET', /^\/releases\/?\?/, () => xml('<ListBucketResult><KeyCount>0</KeyCount><IsTruncated>false</IsTruncated></ListBucketResult>'));
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'releases Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Bucket…' }));
  const ask = screen.getByRole('alertdialog', { name: /Delete Bucket releases/ });
  await waitFor(() => expect(ask).toHaveTextContent('The bucket is empty.'));
  expect(ask).toHaveTextContent('Its settings stay (a quota of 10.0 GiB).');
  expect(ask).toHaveTextContent('A new bucket with this name gets them and is public under builds/ at once');
});

test('an unknown name: the page says it does not exist', async () => {
  screenOf(detail('nope'));
  expect(await screen.findByRole('heading', { name: 'No Bucket Named “nope”' })).toBeInTheDocument();
});

const mismatch = (reason?: 'differs' | 'unauthenticated' | 'rolled_back') => ({
  status: 'mismatch',
  mismatches: [{ backend: 'default', bucket: 'releases', local: { mode: 'none' }, set_by: '', ...(reason ? { reason } : {}) }],
});
const withBucketEff = (over: Parameters<typeof eff>[0]) =>
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', backend_name: 'hetzner', effective_encryption: bucketKeyEff({ backend: 'hetzner', ...over }) }] }));

test('the Storage group shows the old buckets that the key also opens and the opaque ETag form', async () => {
  withBucketEff({ previous_locations: ['old-releases', 'archive-2024'], opaque_etag: true });
  screenOf(detail());
  expect(await screen.findByText('Also opens objects sealed for')).toBeInTheDocument();
  expect(screen.getByText('old-releases, archive-2024')).toBeInTheDocument();
  expect(screen.getByText('ETags')).toBeInTheDocument();
  expect(screen.getByText('The stored ETag, not the MD5 of the content')).toBeInTheDocument();
});

test('the Storage group shows neither row for a plain bucket', async () => {
  screenOf(detail());
  await screen.findByText('Encryption');
  expect(screen.queryByText('Also opens objects sealed for')).toBeNull();
  expect(screen.queryByText('ETags')).toBeNull();
});

test.each([
  ['differs', /encrypts new writes differently/],
  ['unauthenticated', /does not verify with this instance/],
  ['rolled_back', /older than one that this instance saw/],
] as const)('the witness banner gives the server’s reason: %s', async (reason, text) => {
  http.on('GET', '/_/api/admin/encryption-witness', json(mismatch(reason)));
  screenOf(detail());
  const banner = await screen.findByText(/Writes are refused on this instance\./);
  expect(banner).toHaveTextContent(text);
  if (reason !== 'differs') expect(banner).not.toHaveTextContent(/differs/);
});

test('an answer with no reason reads as differs', async () => {
  http.on('GET', '/_/api/admin/encryption-witness', json(mismatch()));
  screenOf(detail());
  expect(await screen.findByText(/encrypts new writes differently/)).toBeInTheDocument();
});

test('a change on a bucket with its own encryption sends no encryption field, so the server keeps previous_locations and opaque_etag', async () => {
  const user = userEvent.setup();
  stored.releases = { ...RELEASES, encryption: { mode: 'aes256-gcm-proxy', key_id: 'k1', previous_locations: ['old'], opaque_etag: true } };
  withBucketEff({ previous_locations: ['old'], opaque_etag: true });
  screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Add Prefix…' }));
  await user.type(within(screen.getByRole('dialog', { name: 'Add Public Prefix to releases' })).getByRole('textbox', { name: 'Prefix' }), 'docs/{Enter}');
  await screen.findByText('docs/ is public');
  expect(JSON.stringify(puts()[0].body)).not.toContain('encryption');
  expect(stored.releases).toMatchObject({ encryption: { previous_locations: ['old'], opaque_etag: true } });
});

test('Entire bucket asks first, names the bucket and sends nothing until confirmed (R1-02)', async () => {
  const user = userEvent.setup();
  screenOf(detail('scratch'));
  await user.click(await screen.findByRole('radio', { name: /Entire bucket/ }));
  const ask = await screen.findByRole('alertdialog', { name: /Make scratch Public/ });
  expect(ask).toHaveTextContent('Bucket scratch');
  expect(puts()).toHaveLength(0);
  expect(within(ask).getByRole('button', { name: 'Cancel' })).toHaveFocus();
  await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
  expect(puts()).toHaveLength(0);
  await user.click(screen.getByRole('radio', { name: /Entire bucket/ }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Make Bucket Public' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
});
