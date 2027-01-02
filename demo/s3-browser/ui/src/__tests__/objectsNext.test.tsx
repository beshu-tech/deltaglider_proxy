// The Objects screen offers only what the sign-in may do: row Delete and the Settings views.
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { IamPermission, WhoamiResponse } from '../adminApi';
import { deriveBrowserCapabilities } from '../browserCapabilities';
import { folderRowKey, objectRowKey } from '../rowKey';
import { invalidateListBucketsCache } from '../s3client';
import { deriveSessionCapabilities } from '../sessionCapabilities';
import { mockBucketList, mockBucketProbe } from '../test/buckets';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { Framed, WithUploads } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';
import type { S3Browser } from '../useS3Browser';


const iam = (rules: Omit<IamPermission, 'id'>[]): WhoamiResponse => ({
  mode: 'iam',
  user: { name: 'dana', access_key_id: 'AK', is_admin: false, permissions: rules.map((r, id) => ({ id, ...r })) },
});
const READER = iam([{ effect: 'Allow', actions: ['read', 'list'], resources: ['releases/*'] }]);
const DELETER = iam([{ effect: 'Allow', actions: ['read', 'list', 'write', 'delete'], resources: ['releases/*'] }]);
const BOOTSTRAP: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true } };

vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), listCommonPrefixes: async () => [] }));

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => vi.unstubAllGlobals());

/** The fields of the browser hook the screen reads, for one object at the bucket root. */
function fakeS3(over: Partial<S3Browser> = {}): S3Browser {
  const browser = {
    objects: [
      { key: 'a.txt', size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e-a"' },
      { key: 'b.txt', size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e-b"' },
    ],
    folders: [],
    allFolders: [],
    prefix: '',
    loading: false,
    isTruncated: false,
    error: null,
    selectedKeys: new Set(),
    bulkRunning: false,
    bulkProgress: null,
    inspectorObject: null,
    searchQuery: '',
    showHidden: false,
    toggleKey: vi.fn(),
    toggleAll: vi.fn(),
    clearSelection: vi.fn(),
    openInspector: vi.fn(),
    closeInspector: vi.fn(),
    navigate: vi.fn(),
    mutate: vi.fn(),
    removeObject: vi.fn(),
    setSearchQuery: vi.fn(),
    setShowHidden: vi.fn(),
    ...over,
  } as unknown as S3Browser;
  // The hook's rows before the filter: the listed rows, unless a test says otherwise.
  return { ...browser, unfiltered: over.unfiltered ?? { objects: browser.objects, folders: browser.folders } };
}

function show(identity: WhoamiResponse, writesBlocked = false, s3: Partial<S3Browser> = {}, onSignIn = vi.fn(), canUpload = false) {
  const Screen = canUpload ? WithUploads : Framed;
  const caps = deriveBrowserCapabilities({
    identity,
    session: deriveSessionCapabilities({ valid: true, admin_gui: identity.user?.is_admin === true }),
    bucket: 'releases',
    prefix: '',
    bucketBusy: writesBlocked,
    writablePrefixes: [],
    selectedKeys: [...(s3.selectedKeys ?? [])],
    inspectedKey: null,
  });
  return renderWithQuery(
    <Screen
      s3={fakeS3(s3)}
      caps={caps}
      identity={identity}
      bucket="releases"
      search="?ui=next"
      includeBucketOrigins
      adminSession={false}
      writesBlocked={writesBlocked}
      runningJobs={0}
      navigate={vi.fn()}
      onLogout={vi.fn()}
      onShowShortcuts={vi.fn()}
      onSessionExpired={vi.fn()}
      onSignIn={onSignIn}
    />,
  );
}

async function deleteItem() {
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'a.txt Menu' }));
  return screen.findByRole('menuitem', { name: 'Delete' });
}

test.each([
  ['a reader', READER, false, true],
  ['a deleter', DELETER, false, false],
  ['a deleter while a job holds the bucket', DELETER, true, true],
])('row menu Delete for %s', async (_name, identity, blocked, disabled) => {
  show(identity, blocked);
  const item = await deleteItem();
  if (disabled) expect(item).toHaveAttribute('aria-disabled', 'true');
  else expect(item).not.toHaveAttribute('aria-disabled');
});

test('the view switcher shows Settings and Dashboard to an admin only', async () => {
  show(BOOTSTRAP);
  const views = await screen.findByRole('navigation', { name: 'Views' });
  expect(within(views).getAllByRole('link').map((l) => l.textContent)).toEqual(['Objects', 'Dashboard', 'Settings']);
});

test('a sign-in that is not an admin sees no Settings or Dashboard view', async () => {
  show(READER);
  await screen.findByRole('button', { name: 'a.txt Menu' });
  expect(screen.queryByRole('link', { name: 'Settings' })).toBeNull();
  expect(screen.queryByRole('link', { name: 'Dashboard' })).toBeNull();
});

test('keys that stopped working lead to Sign In, with no count of a failed listing', async () => {
  const onSignIn = vi.fn();
  const refused = Object.assign(new Error('x'), { name: 'InvalidAccessKeyId', $metadata: { httpStatusCode: 403 } });
  show(BOOTSTRAP, false, { objects: [], error: refused }, onSignIn);
  const signIn = await screen.findByRole('button', { name: 'Sign In…' });
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  expect(screen.queryByText(/\d+ objects?$/)).toBeNull();
  await userEvent.setup().click(signIn);
  expect(onSignIn).toHaveBeenCalledOnce();
});

test('a refused bucket list shows its message once and hides the actions that need keys', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
  http.on('GET', /^\/(\?|$)/, () => new Response('<Error><Code>InvalidAccessKeyId</Code><Message>x</Message></Error>', { status: 403, headers: { 'content-type': 'application/xml' } }));
  show(BOOTSTRAP, false, { objects: [] }, vi.fn(), true);
  await screen.findByRole('button', { name: 'Sign In…' });
  expect(screen.getAllByText(/secret key is wrong/)).toHaveLength(1);
  expect(screen.queryByRole('button', { name: /Upload/ })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Filter Objects' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Folder Menu' })).toBeNull();
});

test('Upload… and Upload Files… upload here: no leave mark, both open the upload dialog', async () => {
  show(DELETER, false, { objects: [] }, vi.fn(), true);
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  const first = await screen.findByRole('dialog', { name: 'Upload Files' });
  expect(within(first).getByRole('button', { name: 'Select Files…' })).toBeInTheDocument();
  expect(within(first).getByRole('button', { name: 'Select Folder…' })).toBeInTheDocument();
  await user.click(within(first).getByRole('button', { name: 'Cancel' }));
  await user.click(await screen.findByRole('button', { name: 'Upload Files…' }));
  expect(await screen.findByRole('dialog', { name: 'Upload Files' })).toBeInTheDocument();
});

test('R2-01: an unlisted bucket whose backend answers 503 is not called missing, and Try Again asks again', async () => {
  mockBucketList(http, ['other']);
  mockBucketProbe(http, 'releases', 503, 'SlowDown');
  show(DELETER, false, { objects: [] });
  await screen.findByText('Backend Does Not Answer');
  expect(screen.queryByText(/No Bucket Named/)).toBeNull();
  const probes = () => http.callsTo('HEAD', '/releases/').length;
  const before = probes();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Try Again' }));
  await vi.waitFor(() => expect(probes()).toBeGreaterThan(before));
});

test('R2-01: a listed bucket that the server flags unavailable shows the backend screen, not an error list', async () => {
  mockBucketList(http, ['other'], ['releases']);
  mockBucketProbe(http, 'releases', 503, 'SlowDown');
  show(DELETER, false, { objects: [] });
  await screen.findByText('Backend Does Not Answer');
  expect(screen.queryByText(/No Bucket Named/)).toBeNull();
});

test('R2-01: a flagged bucket whose backend answers again opens as usual', async () => {
  mockBucketList(http, ['other'], ['releases']);
  mockBucketProbe(http, 'releases', 200, '');
  show(DELETER, false, { objects: [] });
  await vi.waitFor(() => expect(http.callsTo('HEAD', '/releases/').length).toBeGreaterThan(0));
  await vi.waitFor(() => expect(screen.queryByText('Backend Does Not Answer')).toBeNull());
  expect(screen.queryByText(/No Bucket Named/)).toBeNull();
});

test('a bucket that does not exist offers no folder action, also not by the / key', async () => {
  mockBucketList(http, ['other']);
  mockBucketProbe(http, 'releases', 404, 'NoSuchBucket');
  show(DELETER, false, { objects: [] }, vi.fn(), true);
  await screen.findByText('No Bucket Named “releases”');
  expect(screen.queryByRole('button', { name: /^Upload/ })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Filter Objects' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Folder Menu' })).toBeNull();
  await userEvent.setup().keyboard('/');
  expect(screen.queryByRole('searchbox')).toBeNull();
});

test('R19-14: an account with no buckets sees No Buckets with no filter, no folder menu and no side column', async () => {
  mockBucketList(http, []);
  mockBucketProbe(http, 'releases', 200, '');
  show(READER, false, { objects: [] }, vi.fn(), false);
  await screen.findByText('No Buckets');
  // The probe of the unlisted bucket ends first, so the buttons are absent for the right reason.
  await waitFor(() => expect(http.callsTo('HEAD', '/releases/')).toHaveLength(1));
  await act(async () => {});
  expect(screen.queryByRole('button', { name: 'Filter Objects' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Folder Menu' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Main Menu' })).toBeInTheDocument();
  expect(document.querySelector('.next-side')).toBeNull();
  await userEvent.setup().keyboard('/');
  expect(screen.queryByRole('searchbox')).toBeNull();
});

test('the row open in the details pane and a checked row have two looks', async () => {
  const obj = (key: string) => ({ key, size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} });
  show(DELETER, false, {
    objects: [obj('a.txt'), obj('b.txt')],
    inspectorObject: obj('a.txt'),
    selectedKeys: new Set([objectRowKey('b.txt')]),
  });
  const open = (await screen.findByRole('checkbox', { name: 'Select a.txt' })).closest('tr')!;
  const checked = screen.getByRole('checkbox', { name: 'Select b.txt' }).closest('tr')!;
  expect(open).toHaveAttribute('data-current');
  expect(open).not.toHaveAttribute('data-selected');
  expect(checked).toHaveAttribute('data-selected');
  expect(checked).not.toHaveAttribute('data-current');
});

test.each([
  ['a reader', READER, true],
  ['a deleter', DELETER, false],
])('the row menu of an object offers Copy To… and Move To… to %s', async (_name, identity, disabled) => {
  show(identity);
  await deleteItem();
  for (const name of ['Copy To…', 'Move To…']) {
    const item = screen.getByRole('menuitem', { name });
    if (disabled) expect(item).toHaveAttribute('aria-disabled', 'true');
    else expect(item).not.toHaveAttribute('aria-disabled');
  }
});

test('Copy To… of a row opens the dialog for that one object', async () => {
  const toggleKey = vi.fn();
  const clearSelection = vi.fn();
  show(DELETER, false, { toggleKey, clearSelection });
  await userEvent.setup().click(await deleteItem().then(() => screen.getByRole('menuitem', { name: 'Copy To…' })));
  const dialog = await screen.findByRole('dialog', { name: 'Copy To' });
  expect(within(dialog).getByRole('button', { name: 'Copy 1 Object' })).toBeInTheDocument();
  await userEvent.setup().click(within(dialog).getByRole('button', { name: 'Cancel' }));
  expect(toggleKey).not.toHaveBeenCalled();
});

test('Esc on a checked row box leaves selection mode (a box is not a text field)', async () => {
  const clearSelection = vi.fn();
  show(DELETER, false, { selectedKeys: new Set([objectRowKey('a.txt')]), clearSelection });
  const box = await screen.findByRole('checkbox', { name: 'Select a.txt' });
  box.focus();
  await userEvent.setup().keyboard('{Escape}');
  expect(clearSelection).toHaveBeenCalled();
});

// R65-3: the action bar is the last tab stop, so a key moves focus to it.
test('the A key moves focus from a row to the actions of the selection', async () => {
  show(DELETER, false, { objects: THREE, selectedKeys: new Set([objectRowKey('b.txt')]) });
  await screen.findByRole('checkbox', { name: 'Select b.txt' });
  const user = userEvent.setup();
  act(() => nameOf('b.txt').focus());
  await user.keyboard('a');
  const bar = screen.getByRole('toolbar', { name: 'Actions for Selection' });
  await vi.waitFor(() => expect(bar.contains(document.activeElement)).toBe(true));
  expect(document.activeElement).toBe(within(bar).getByRole('button', { name: 'Download' }));
});

test('the A key does nothing when no row is selected', async () => {
  show(DELETER, false, { objects: THREE });
  await screen.findByRole('button', { name: 'b.txt Menu' });
  act(() => nameOf('b.txt').focus());
  await userEvent.setup().keyboard('a');
  expect(document.activeElement).toBe(nameOf('b.txt'));
});

const started = (body: Partial<{ not_before: number }> = { not_before: 2_000_000_000 }) => json({ job_id: 7, id: 'maintenance:7', ...body }, 202);
const deleteStarts = () => http.calls.filter((c: RecordedRequest) => c.method === 'POST' && c.path === '/_/api/admin/jobs');
const cancels = () => http.calls.filter((c: RecordedRequest) => c.path === '/_/api/admin/objects/jobs/7/cancel');
const row = (name: string) => screen.queryByRole('button', { name: `${name} Menu` });

test('a row delete starts a delayed job with the ETag; the row goes at once and Undo by keyboard brings it back', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ status: 'cancelled' }));
  show(DELETER);
  const user = userEvent.setup();
  await user.click(await deleteItem());
  expect(screen.queryByRole('alertdialog')).toBeNull();
  await vi.waitFor(() => expect(deleteStarts()).toHaveLength(1));
  expect(deleteStarts()[0].body).toEqual({
    kind: 'delete',
    via: 'file-browser',
    params: {
      bucket: 'releases', prefixes: [], keys: ['a.txt'], expected: 1, delay_secs: 30,
      etags: { 'a.txt': '"e-a"' }, modified: { 'a.txt': Date.parse('2026-12-01T10:00:00.000Z') },
      request_id: expect.stringMatching(/^[0-9a-f]{32}$/),
    },
  });
  expect(row('a.txt')).toBeNull();
  const status = screen.getByRole('status');
  await vi.waitFor(() => expect(status).toHaveTextContent('1 object deleted'));
  expect(within(status).getByRole('button', { name: 'Undo' })).toBeInTheDocument();

  await user.keyboard('{Control>}z{/Control}');
  await vi.waitFor(() => expect(cancels()).toHaveLength(1));
  expect(await screen.findByRole('button', { name: 'a.txt Menu' })).toBeInTheDocument();
  await vi.waitFor(() => expect(status).toHaveTextContent('Delete undone'));
});

const pane = (key = 'a.txt') => ({ key, size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e-a"', headers: {} });

test('Delete in the details pane takes the row menu path: the ETag job with Undo, and the pane closes', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  http.on('HEAD', '/releases/a.txt', () => new Response(null, { status: 200 }));
  const closeInspector = vi.fn();
  show(DELETER, false, { inspectorObject: pane(), closeInspector });
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Delete' }));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  await vi.waitFor(() => expect(deleteStarts()).toHaveLength(1));
  expect(deleteStarts()[0].body).toMatchObject({ kind: 'delete', via: 'file-browser', params: { bucket: 'releases', keys: ['a.txt'], etags: { 'a.txt': '"e-a"' } } });
  expect(closeInspector).toHaveBeenCalled();
  expect(await within(screen.getByRole('status')).findByRole('button', { name: 'Undo' })).toBeInTheDocument();
});

test.each([
  ['a reader', READER, false],
  ['a deleter while a job holds the bucket', DELETER, true],
])('Delete in the details pane is disabled for %s, as in the row menu', async (_name, identity, blocked) => {
  show(identity, blocked, { inspectorObject: pane() });
  expect(await screen.findByRole('button', { name: 'Delete' })).toBeDisabled();
});

test('Undo after the session expired says that the delete was not undone and when it runs', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ error: 'unauthorized', message: 'session expired' }, 401));
  show(DELETER);
  const user = userEvent.setup();
  await user.click(await deleteItem());
  const status = screen.getByRole('status');
  await user.click(await within(status).findByRole('button', { name: 'Undo' }));
  await vi.waitFor(() => expect(status).toHaveTextContent(/^Undo failed because your session expired; the objects will be deleted at /));
  expect(within(status).getByRole('button', { name: 'Sign In…' })).toBeInTheDocument();
  expect(row('a.txt')).toBeNull();
});

test('Undo after the job ran reads the job and says how many objects went', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ error: 'conflict', message: 'the job is not active' }, 409));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waitingJob({ status: 'completed', objects_done: 1, objects_total: 1 }), failures: [] }));
  show(DELETER);
  const user = userEvent.setup();
  await user.click(await deleteItem());
  const status = screen.getByRole('status');
  await user.click(await within(status).findByRole('button', { name: 'Undo' }));
  await vi.waitFor(() => expect(status).toHaveTextContent('Undo came too late: 1 object was deleted'));
});

test.each([
  ['a refused start', () => json({ error: 'conflict', message: 'a maintenance job holds the bucket' }, 409), true, /^Nothing was deleted\. /, null],
  ['an expired session', () => json({ error: 'unauthorized' }, 401), true, 'Nothing was deleted because your session expired; sign in, then delete again', 'Sign In…'],
  ['no network', () => {
    throw new TypeError('Failed to fetch');
  }, false, 'Nothing was deleted because you are offline', 'Retry'],
])('a delete that did not start (%s) says so, brings the row back and offers the next step (a refusal offers none)', async (_name, reply, online, words, button) => {
  vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(online);
  http.on('POST', '/_/api/admin/jobs', reply);
  show(DELETER);
  await userEvent.setup().click(await deleteItem());
  const status = screen.getByRole('status');
  await vi.waitFor(() => expect(status).toHaveTextContent(words));
  if (button) expect(within(status).getByRole('button', { name: button })).toBeInTheDocument();
  else expect(within(status).queryByRole('button', { name: 'Retry' })).toBeNull();
  expect(await screen.findByRole('button', { name: 'a.txt Menu' })).toBeInTheDocument();
});

test('a selection of objects goes with Undo and no question; one with a folder asks first', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  const clearSelection = vi.fn();
  const view = show(DELETER, false, { selectedKeys: new Set([objectRowKey('a.txt'), objectRowKey('b.txt')]), clearSelection });
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Delete' }));
  await vi.waitFor(() => expect(deleteStarts()).toHaveLength(1));
  expect((deleteStarts()[0].body as { params: { keys: string[] } }).params.keys).toEqual(['a.txt', 'b.txt']);
  expect(clearSelection).toHaveBeenCalled();
  expect(screen.queryByRole('alertdialog')).toBeNull();
  await vi.waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('2 objects deleted'));
  view.unmount();

  const bulkDelete = vi.fn(async (confirm: (p: { objects: number; folders: number; files: number }) => Promise<boolean>) => {
    await confirm({ objects: 3, folders: 1, files: 1 });
    return { total: 0, cancelled: true, failed: 0 };
  });
  show(DELETER, false, { selectedKeys: new Set([folderRowKey('logs/'), objectRowKey('a.txt')]), bulkDelete } as Partial<S3Browser>);
  await user.click(await screen.findByRole('button', { name: 'Delete…' }));
  const dialog = await screen.findByRole('alertdialog');
  // R1-04: the question names the selected rows, not the folder around them.
  expect(dialog).toHaveTextContent('Selection releases/logs/ and releases/a.txt');
  await act(async () => user.click(within(dialog).getByRole('button', { name: 'Cancel' })));
  expect(bulkDelete).toHaveBeenCalledOnce();
});

const BUCKET_STATUS = '/_/api/admin/jobs/bucket/releases';
const waitingJob = (over: Record<string, unknown> = {}) => ({
  id: 7, kind: 'delete', bucket: 'releases', status: 'queued', phase: 'deleting', objects_total: null, objects_done: 0, objects_skipped: 0,
  objects_failed: 0, bytes_done: 0, percent: null, triggered_by: 'dana', may_cancel: true, own: true,
  not_before: Math.floor(Date.now() / 1000) + 10, created_at: Math.floor(Date.now() / 1000), started_at: null, finished_at: null, ...over,
});

test.each([502, 504])('a start answered %i is not a refusal: this session\'s job of the same request id settles it, and Undo works', async (status) => {
  http.on('POST', '/_/api/admin/jobs', json({ error: 'bad gateway' }, status));
  const requestId = () => (deleteStarts()[0].body as { params: { request_id: string } }).params.request_id;
  http.on('GET', BUCKET_STATUS, () => json({ active: null, writes_blocked: false, bulk: [waitingJob({ request_id: requestId() })] }));
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ status: 'cancelled' }));
  show(DELETER);
  const user = userEvent.setup();
  await user.click(await deleteItem());
  const toastRegion = screen.getByRole('status');
  await vi.waitFor(() => expect(toastRegion).toHaveTextContent('1 object deleted'));
  expect(toastRegion).not.toHaveTextContent('Nothing was deleted');
  await user.click(within(toastRegion).getByRole('button', { name: 'Undo' }));
  await vi.waitFor(() => expect(cancels()).toHaveLength(1));
  expect(await screen.findByRole('button', { name: 'a.txt Menu' })).toBeInTheDocument();
});

test('a start with no answer and no waiting job says the state is unknown and reads the folder again', async () => {
  http.on('POST', '/_/api/admin/jobs', json({ error: 'gateway timeout' }, 504));
  http.on('GET', BUCKET_STATUS, json({ active: null, writes_blocked: false, bulk: [] }));
  const mutate = vi.fn();
  show(DELETER, false, { mutate });
  await userEvent.setup().click(await deleteItem());
  const toastRegion = screen.getByRole('status');
  await vi.waitFor(() => expect(toastRegion).toHaveTextContent('The server did not answer, so the delete may or may not run'));
  expect(mutate).toHaveBeenCalled();
});

test('Undo while the job runs: the job\'s end says how many objects went', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ status: 'cancelling' }));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: waitingJob({ status: 'cancelled', objects_done: 1, objects_total: 1 }), failures: [] }));
  show(DELETER);
  const user = userEvent.setup();
  await user.click(await deleteItem());
  const toastRegion = screen.getByRole('status');
  await user.click(await within(toastRegion).findByRole('button', { name: 'Undo' }));
  expect(await within(toastRegion).findByText('Undo came too late: 1 object was deleted')).toBeInTheDocument();
});

test('a waiting delete of this session that the page does not follow gets a notice with Undo', async () => {
  http.on('POST', '/_/api/admin/objects/jobs/7/cancel', json({ status: 'cancelled' }));
  const Screen = Framed;
  const caps = deriveBrowserCapabilities({
    identity: DELETER, session: deriveSessionCapabilities({ valid: true, admin_gui: false }), bucket: 'releases', prefix: '',
    bucketBusy: false, writablePrefixes: [], selectedKeys: [], inspectedKey: null,
  });
  renderWithQuery(
    <Screen
      s3={fakeS3()} caps={caps} identity={DELETER} bucket="releases" search="?ui=next" includeBucketOrigins adminSession={false}
      writesBlocked={false} runningJobs={0} bulkJobs={[waitingJob({ objects_total: 2 }) as never]} navigate={vi.fn()} onLogout={vi.fn()}
      onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} onSignIn={vi.fn()}
    />,
  );
  const toastRegion = screen.getByRole('status');
  await vi.waitFor(() => expect(toastRegion).toHaveTextContent(/^2 objects will be deleted at /));
  await userEvent.setup().click(within(toastRegion).getByRole('button', { name: 'Undo' }));
  await vi.waitFor(() => expect(cancels()).toHaveLength(1));
});

test('a waiting row whose object the listing shows written again comes back', async () => {
  http.on('POST', '/_/api/admin/jobs', started());
  const view = show(DELETER);
  await userEvent.setup().click(await deleteItem());
  await vi.waitFor(() => expect(row('a.txt')).toBeNull());
  const caps = deriveBrowserCapabilities({
    identity: DELETER, session: deriveSessionCapabilities({ valid: true, admin_gui: false }), bucket: 'releases', prefix: '',
    bucketBusy: false, writablePrefixes: [], selectedKeys: [], inspectedKey: null,
  });
  const rewritten = fakeS3({ objects: [{ key: 'a.txt', size: 3, lastModified: '2026-12-01T10:00:05.000Z', etag: '"e-a"', headers: {} }] });
  view.rerender(
    <Framed
      s3={rewritten} caps={caps} identity={DELETER} bucket="releases" search="?ui=next" includeBucketOrigins adminSession={false}
      writesBlocked={false} runningJobs={0} navigate={vi.fn()} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} onSignIn={vi.fn()}
    />,
  );
  expect(await screen.findByRole('button', { name: 'a.txt Menu' })).toBeInTheDocument();
});

test('an empty listing of a bucket the account may not list says so, never "Nothing is stored" (R1-12)', async () => {
  const blind = iam([{ effect: 'Allow', actions: ['write'], resources: ['releases/*'] }]);
  show(blind, false, { objects: [], prefix: 'many-folders/' });
  expect(await screen.findByText('You Cannot List This Folder')).toBeInTheDocument();
  expect(screen.queryByText(/Nothing is stored/)).toBeNull();
  // No count beside it: the screen cannot know one (R2-34).
  expect(screen.queryByText(/\b0 objects\b/)).toBeNull();
});

// R41-1: a row that takes focus by Tab is the keyboard cursor, so ArrowDown and Space act on it.
const THREE = ['a.txt', 'b.txt', 'c.txt'].map((key) => ({ key, size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: `"e-${key}"`, headers: {} }));
const nameOf = (key: string) => document.querySelector(`[data-row-key="${CSS.escape(objectRowKey(key))}"] .next-name`) as HTMLElement;

test('ArrowDown after a Tab to a row moves to the next row, and Space checks the row that has focus', async () => {
  const toggleKey = vi.fn();
  show(DELETER, false, { objects: THREE, toggleKey });
  await screen.findByRole('button', { name: 'b.txt Menu' });
  const user = userEvent.setup();
  act(() => nameOf('b.txt').focus());
  await user.keyboard('{ArrowDown}');
  await vi.waitFor(() => expect(document.activeElement).toBe(nameOf('c.txt')));
  await user.keyboard(' ');
  expect(toggleKey).toHaveBeenCalledWith(objectRowKey('c.txt'));
});

test('Space on a row that took focus by Tab checks that row', async () => {
  const toggleKey = vi.fn();
  show(DELETER, false, { objects: THREE, toggleKey });
  await screen.findByRole('button', { name: 'b.txt Menu' });
  act(() => nameOf('b.txt').focus());
  await userEvent.setup().keyboard(' ');
  expect(toggleKey).toHaveBeenCalledWith(objectRowKey('b.txt'));
});

test('a Tab to the menu button of a row keeps the focus there', async () => {
  show(DELETER, false, { objects: THREE });
  const menu = await screen.findByRole('button', { name: 'b.txt Menu' });
  act(() => menu.focus());
  await act(async () => {});
  expect(document.activeElement).toBe(menu);
});
