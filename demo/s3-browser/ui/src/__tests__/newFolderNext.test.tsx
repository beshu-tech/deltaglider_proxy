// New Folder on the Objects screen: a real marker object (`name/`), and the empty folder has no nameless row.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { invalidateListBucketsCache, setBucket } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { mockFetch } from '../test/fetchMock';
import { DELETER, READER, showObjects } from '../test/objectsPage';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  invalidateListBucketsCache();
  setBucket('releases');
  http = mockFetch();
  mockBucketList(http, ['releases']);
});
afterEach(() => vi.unstubAllGlobals());

async function openNewFolder() {
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'New Folder…' }));
  return { user, dialog: await screen.findByRole('dialog', { name: 'New Folder' }) };
}

test('a sign-in that cannot write here sees New Folder… disabled', async () => {
  showObjects(READER);
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
  expect(screen.getByRole('menuitem', { name: 'New Folder…' })).toHaveAttribute('aria-disabled', 'true');
});

test('Create Folder stores an empty marker named name/ and opens the new folder', async () => {
  http.on('PUT', '/releases/logs/new%20one/', () => new Response(null, { status: 200 }));
  const navigate = vi.fn();
  showObjects(DELETER, { s3: { prefix: 'logs/', objects: [], folders: [] }, props: { navigate } });
  const { user, dialog } = await openNewFolder();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveFocus();
  expect(within(dialog).getByRole('button', { name: 'Create Folder' })).toBeDisabled();
  await user.type(name, 'new one{Enter}');
  await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.stringMatching(/\/_\/browse\/releases\/logs\/new(%20| )one\/\?ui=next$/)));
  const put = http.calls.find((c) => c.method === 'PUT')!;
  expect(put.headers['if-none-match']).toBe('*');
  expect(put.headers['content-length'] ?? '0').toBe('0');
  expect(screen.queryByRole('dialog', { name: 'New Folder' })).toBeNull();
  expect(await screen.findByText('Folder “new one” created')).toBeInTheDocument();
});

test.each([
  ['a name that is taken', 'app', 'A folder named “app” already exists here'],
  ['a slash', 'a/b', 'A folder name cannot hold “/”'],
  ['a dot folder', '..', 'A folder name cannot be “.” or “..”'],
])('%s is refused before any request', async (_case, typed, error) => {
  showObjects(DELETER, { s3: { objects: [], folders: ['app/'] } });
  const { user, dialog } = await openNewFolder();
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), typed);
  expect(within(dialog).getByText(error)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Create Folder' })).toBeDisabled();
  expect(http.calls.filter((c) => c.method === 'PUT')).toEqual([]);
});

test('a refused write keeps the dialog, the name and the reason', async () => {
  http.on('PUT', '/releases/x/', () => new Response('<Error><Code>AccessDenied</Code><Message>no</Message></Error>', { status: 403, headers: { 'content-type': 'application/xml' } }));
  showObjects(DELETER, { s3: { objects: [], folders: [] } });
  const { user, dialog } = await openNewFolder();
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'x{Enter}');
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/permission/i);
  expect(within(dialog).getByRole('textbox', { name: 'Name' })).toHaveValue('x');
});

test('the marker of an empty folder is not a nameless row: the folder shows as empty', async () => {
  showObjects(DELETER, { s3: { prefix: 'new/', objects: [{ key: 'new/', size: 0, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} }], folders: [] } });
  expect(await screen.findByText('Empty Folder')).toBeInTheDocument();
  expect(screen.queryByRole('table')).toBeNull();
  expect(screen.queryByText(/1 object/)).toBeNull();
});
