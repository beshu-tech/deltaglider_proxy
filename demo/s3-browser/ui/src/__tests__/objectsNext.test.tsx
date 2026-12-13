// The Objects screen offers only what the sign-in may do: row Delete and the Settings views.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { IamPermission, WhoamiResponse } from '../adminApi';
import { deriveBrowserCapabilities } from '../browserCapabilities';
import ObjectsPage from '../next/ObjectsPage';
import { objectRowKey } from '../rowKey';
import { invalidateListBucketsCache } from '../s3client';
import { deriveSessionCapabilities } from '../sessionCapabilities';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { WithUploads } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';
import type { S3Browser } from '../useS3Browser';

const { deleteObject } = vi.hoisted(() => ({ deleteObject: vi.fn() }));
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), deleteObject }));

const iam = (rules: Omit<IamPermission, 'id'>[]): WhoamiResponse => ({
  mode: 'iam',
  user: { name: 'dana', access_key_id: 'AK', is_admin: false, permissions: rules.map((r, id) => ({ id, ...r })) },
});
const READER = iam([{ effect: 'Allow', actions: ['read', 'list'], resources: ['releases/*'] }]);
const DELETER = iam([{ effect: 'Allow', actions: ['read', 'list', 'write', 'delete'], resources: ['releases/*'] }]);
const BOOTSTRAP: WhoamiResponse = { mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true } };

beforeEach(() => {
  invalidateListBucketsCache();
  const http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => vi.unstubAllGlobals());

/** The fields of the browser hook the screen reads, for one object at the bucket root. */
function fakeS3(over: Partial<S3Browser> = {}): S3Browser {
  return {
    objects: [{ key: 'a.txt', size: 3, lastModified: '2026-12-01T10:00:00.000Z' }],
    folders: [],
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
}

function show(identity: WhoamiResponse, writesBlocked = false, s3: Partial<S3Browser> = {}, onSignIn = vi.fn(), canUpload = false) {
  const Screen = canUpload ? WithUploads : ObjectsPage;
  const caps = deriveBrowserCapabilities({
    identity,
    session: deriveSessionCapabilities({ valid: true, admin_gui: identity.user?.is_admin === true }),
    bucket: 'releases',
    prefix: '',
    bucketBusy: writesBlocked,
    writablePrefixes: [],
    selectedKeys: [],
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
  return screen.findByRole('menuitem', { name: 'Delete…' });
}

test.each([
  ['a reader', READER, false, true],
  ['a deleter', DELETER, false, false],
  ['a deleter while a job holds the bucket', DELETER, true, true],
])('row menu Delete… for %s', async (_name, identity, blocked, disabled) => {
  show(identity, blocked);
  const item = await deleteItem();
  if (disabled) expect(item).toHaveAttribute('aria-disabled', 'true');
  else expect(item).not.toHaveAttribute('aria-disabled');
});

test('the view switcher shows Settings and Dashboard to an admin only', async () => {
  show(BOOTSTRAP);
  const views = await screen.findByRole('navigation', { name: 'Views' });
  expect(within(views).getAllByRole('link').map((l) => l.textContent)).toEqual(['Objects', 'Dashboard (opens the classic interface)', 'Settings']);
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
  http.on('GET', /^\/(\?|$)/, () => new Response('<Error><Code>InvalidAccessKeyId</Code><Message>x</Message></Error>', { status: 403, headers: { 'content-type': 'application/xml' } }));
  show(BOOTSTRAP, false, { objects: [] }, vi.fn(), true);
  await screen.findByRole('button', { name: 'Sign In…' });
  expect(screen.getAllByText(/secret key is wrong/)).toHaveLength(1);
  expect(screen.queryByRole('button', { name: /Upload/ })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Filter Objects' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Folder Menu' })).toBeNull();
});

test('Upload… and Upload Files… upload here: no leave mark, they open the file picker', async () => {
  show(DELETER, false, { objects: [] }, vi.fn(), true);
  const click = vi.spyOn(HTMLInputElement.prototype, 'click');
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  await user.click(await screen.findByRole('button', { name: 'Upload Files…' }));
  expect(click).toHaveBeenCalledTimes(2);
  expect(click.mock.contexts.every((input) => (input as HTMLInputElement).type === 'file')).toBe(true);
});

test('a bucket that does not exist offers no folder action, also not by the / key', async () => {
  mockBucketList(mockFetch(), ['other']);
  show(DELETER, false, { objects: [] }, vi.fn(), true);
  await screen.findByText('No Bucket Named “releases”');
  expect(screen.queryByRole('button', { name: /^Upload/ })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Filter Objects' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Folder Menu' })).toBeNull();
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

test.each([
  ['a delete that works removes the row once the dialog closes', null, false, 1],
  ['a refused delete keeps the dialog and the row', 'AccessDenied', true, 0],
  ['a delete that needs a sign-in closes the dialog and keeps the row', 'InvalidAccessKeyId', false, 0],
])('%s', async (_name, code, stays, removed) => {
  deleteObject.mockImplementationOnce(async () => {
    if (code) throw Object.assign(new Error('no'), { name: code, $metadata: { httpStatusCode: 403 } });
  });
  const removeObject = vi.fn();
  show(DELETER, false, { removeObject });
  await userEvent.setup().click(await deleteItem());
  const dialog = await screen.findByRole('alertdialog');
  await userEvent.setup().click(within(dialog).getByRole('button', { name: 'Delete Object' }));
  if (stays) expect(await within(dialog).findByRole('alert')).toHaveTextContent(/permission/i);
  else await vi.waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(removeObject).toHaveBeenCalledTimes(removed);
});
