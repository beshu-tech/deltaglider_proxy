// Native uploads on the Objects screen: picked files queue as rows, an existing key asks first, over-limit files never go out.
import { act, createEvent, fireEvent, renderHook, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import { useNextUploads } from '../next/useNextUploads';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, DOCS_WRITER, NO_LIST, READER, WRITE_ONLY, showObjects } from '../test/objectsPage';

type Upload = { key: string; options: { bucket?: string; signal?: AbortSignal; ifNoneMatch?: boolean }; resolve: () => void; reject: (e: unknown) => void };
const { uploads, uploadObject, firstKeyFrom, headObject, listCommonPrefixes } = vi.hoisted(() => {
  const uploads: Upload[] = [];
  return {
    uploads,
    uploadObject: vi.fn((key: string, _file: Blob, options: Upload['options']) =>
      new Promise<Record<string, string>>((resolve, reject) => {
        options.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')));
        uploads.push({ key, options, resolve: () => resolve({}), reject });
      })),
    firstKeyFrom: vi.fn(async (_bucket: string, _prefix: string): Promise<string | null> => null),
    listCommonPrefixes: vi.fn(async (): Promise<string[]> => []),
    headObject: vi.fn(async (key: string): Promise<{ headers: Record<string, string> }> => {
      throw new ApiError(`Not Found ${key}`, 404, 'NotFound');
    }),
  };
});
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), uploadObject, firstKeyFrom, headObject, listCommonPrefixes }));

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  uploads.length = 0;
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});

const file = (name: string, size = 10) => new File(['x'.repeat(size)], name, { type: 'text/plain' });
const picker = () => document.querySelector<HTMLInputElement>('input[type=file]')!;
const uploadsGroup = () => screen.getByRole('heading', { name: 'Uploads' }).closest('section')!;
const row = (path: string) => within(uploadsGroup()).getByText(path).closest('.kit-row') as HTMLElement;
/** The row once the queue shows it (the queue reaches React in batches). */
async function findRow(path: string) {
  await vi.waitFor(() => expect(screen.getByRole('heading', { name: 'Uploads' })).toBeInTheDocument());
  return vi.waitFor(() => row(path));
}

/** Upload… opens the dialog; the files picked in it are listed for review. */
async function stage(...files: File[]) {
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  await user.upload(picker(), files);
  return user;
}
const dialog = () => screen.getByRole('dialog', { name: 'Upload Files' });
const sendButton = () => within(dialog()).getByRole('button', { name: /^Upload \d/ });

/** Stage the files, then press the dialog's Upload button. */
async function pick(...files: File[]) {
  const user = await stage(...files);
  await user.click(await within(await screen.findByRole('dialog', { name: 'Upload Files' })).findByRole('button', { name: /^Upload \d/ }));
  return user;
}

test('a reader has no Upload…', async () => {
  showObjects(READER, { uploads: true });
  await screen.findByRole('link', { name: 'a.txt' });
  expect(screen.queryByRole('button', { name: /^Upload/ })).toBeNull();
});

test('three picked files show a row each with Cancel; they upload one by one with If-None-Match', async () => {
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/' } });
  const user = await pick(file('one.txt'), file('two.txt'), file('three.txt'));
  for (const name of ['one.txt', 'two.txt', 'three.txt']) expect(within(await findRow(name)).getByRole('button', { name: `Cancel ${name}` })).toBeInTheDocument();
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(uploads[0]).toMatchObject({ key: 'docs/one.txt', options: { bucket: 'releases', ifNoneMatch: true } });
  await user.click(within(row('two.txt')).getByRole('button', { name: 'Cancel two.txt' }));
  expect(await within(row('two.txt')).findByText('Cancelled')).toBeInTheDocument();
  expect(within(row('two.txt')).getByRole('button', { name: 'Retry two.txt' })).toBeInTheDocument();
  act(() => uploads[0].resolve());
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  expect(uploads[1].key).toBe('docs/three.txt');
  expect(await within(row('one.txt')).findByText('Uploaded')).toBeInTheDocument();
});

test('a folder that is empty while its first upload runs does not say that nothing is stored', async () => {
  showObjects(DELETER, { uploads: true, s3: { objects: [], folders: [], prefix: 'new/' } });
  expect(await screen.findByText('Nothing Is Stored Here')).toBeInTheDocument();
  await pick(file('big.bin'));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  await findRow('big.bin');
  expect(screen.queryByText('Nothing Is Stored Here')).toBeNull();
  expect(screen.getByText('Uploading 1 File Here')).toBeInTheDocument();
  // The upload ends and the listing is still empty (it has not refreshed): the page does not claim an upload that is gone.
  act(() => uploads[0].reject(new ApiError('Internal Error', 500, 'InternalError')));
  expect(await screen.findByText('Nothing Is Stored Here')).toBeInTheDocument();
});

test('a failed upload says why and Retry sends it again; the result toast opens the folder', async () => {
  const navigate = vi.fn();
  const mutate = vi.fn();
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/', mutate }, props: { navigate } });
  const user = await pick(file('one.txt'));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  act(() => uploads[0].reject(new ApiError('Internal Error', 500, 'InternalError')));
  const retry = await within(await findRow('one.txt')).findByRole('button', { name: 'Retry one.txt' });
  // The upload list's own status line; the result toast repeats it, so the text alone matches two nodes once it shows.
  expect(await screen.findByText('No files were uploaded, 1 failed', { selector: '[role=status]' })).toBeInTheDocument();
  await user.click(retry);
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  act(() => uploads[1].resolve());
  const toast = (await screen.findByText('“one.txt” uploaded')).closest('[role=status], [role=alert], .kit-toast') as HTMLElement;
  expect(mutate).toHaveBeenCalled();
  await user.click(within(toast).getByRole('button', { name: 'Open Folder' }));
  expect(navigate).toHaveBeenCalledWith(expect.stringMatching(/^\/_\/browse\/releases\/docs\/\?/));
});

test('an existing key asks first: Skip Existing leaves it, Replace Existing sends it without If-None-Match', async () => {
  firstKeyFrom.mockImplementation(async (_bucket: string, prefix: string) => (prefix === 'taken.txt' ? 'taken.txt' : null));
  showObjects(DELETER, { uploads: true });
  const user = await pick(file('taken.txt'), file('new.txt'));
  const ask = await screen.findByRole('alertdialog', { name: '“taken.txt” already exists here' });
  await user.click(within(ask).getByRole('button', { name: 'Skip Existing' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(uploads[0].key).toBe('new.txt');
  await findRow('new.txt');
  // The skipped file is listed as skipped, never as an upload row.
  expect(row('taken.txt')).toHaveTextContent('Not uploaded');
  expect(within(uploadsGroup()).queryByRole('button', { name: 'Cancel taken.txt' })).toBeNull();
  act(() => uploads[0].resolve());

  await pick(file('taken.txt'));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Replace Existing' }));
  await vi.waitFor(() => expect(uploads.map((u) => u.key)).toContain('taken.txt'));
  expect(uploads.find((u) => u.key === 'taken.txt')!.options.ifNoneMatch).toBe(false);
});

test('an account that may not list still gets the question for an existing name: its listing is empty, so the HEAD decides', async () => {
  // The server filters a listing for an account without list: the name looks missing there.
  firstKeyFrom.mockResolvedValue(null);
  headObject.mockImplementation(async (key: string) => {
    if (key === 'taken.txt') return { headers: {} };
    throw new ApiError('Not Found', 404, 'NotFound');
  });
  showObjects(NO_LIST, { uploads: true });
  const user = await pick(file('taken.txt'), file('new.txt'));
  const ask = await screen.findByRole('alertdialog', { name: '“taken.txt” already exists here' });
  expect(firstKeyFrom).not.toHaveBeenCalled();
  await user.click(within(ask).getByRole('button', { name: 'Replace Existing' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  const first = uploads[0];
  act(() => first.resolve());
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  const byKey = (k: string) => uploads.find((u) => u.key === k)!;
  expect(byKey('taken.txt').options.ifNoneMatch).toBe(false);
  expect(byKey('new.txt').options.ifNoneMatch).toBe(true);
});

test('a file over the limit is refused before any byte goes out, and says why', async () => {
  showObjects(DELETER, { uploads: true });
  await screen.findByRole('button', { name: 'Upload…' });
  await vi.waitFor(() => expect(http.calls.some((c) => c.path === '/_/api/admin/storage/status')).toBe(true));
  const user = await stage(file('huge.bin', 2000), file('small.txt'));
  // The review names the refused file and counts only the one that can go out.
  const refused = await within(dialog()).findByText(/This file is too large\. The limit is/);
  expect(refused.closest('.kit-row')).toHaveTextContent('huge.bin');
  expect(dialog()).toHaveTextContent(/1 can be uploaded/);
  await user.click(sendButton());
  expect(await within(await findRow('huge.bin')).findByText(/This file is too large\. The limit is/)).toBeInTheDocument();
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(uploads[0].key).toBe('small.txt');
  expect(firstKeyFrom).not.toHaveBeenCalledWith(expect.anything(), 'huge.bin');
});

test('the page asks before it closes while an upload runs, and not after', async () => {
  const { result } = renderHook(() => useNextUploads());
  const leave = () => {
    const e = new Event('beforeunload', { cancelable: true });
    window.dispatchEvent(e);
    return e.defaultPrevented;
  };
  expect(leave()).toBe(false);
  act(() => void result.current.addFiles([file('a.txt')], { bucket: 'releases', destination: '', ifNoneMatch: () => true }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  await vi.waitFor(() => expect(leave()).toBe(true));
  act(() => uploads[0].resolve());
  await vi.waitFor(() => expect(leave()).toBe(false));
});

/** A dropped folder as the browser's entry API shows it: dir/ holds a.txt and sub/b.txt. */
function folderDrop() {
  const fileEntry = (f: File) => ({ isFile: true, isDirectory: false, name: f.name, file: (ok: (f: File) => void) => ok(f) });
  const dirEntry = (name: string, children: unknown[]) => {
    let read = false;
    return { isFile: false, isDirectory: true, name, createReader: () => ({ readEntries: (ok: (e: unknown[]) => void) => {
      const batch = read ? [] : children;
      read = true;
      ok(batch);
    } }) };
  };
  const root = dirEntry('dir', [fileEntry(file('a.txt')), dirEntry('sub', [fileEntry(file('b.txt'))])]);
  return { types: ['Files'], files: [], items: [{ webkitGetAsEntry: () => root }], dropEffect: 'none' };
}

test('a dropped folder keeps its relative paths under the folder on screen', async () => {
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/' } });
  const main = await screen.findByRole('main');
  await screen.findByRole('button', { name: 'Upload…' });
  fireEvent.dragEnter(main, { dataTransfer: folderDrop() });
  expect(await screen.findByText('Drop Files to Upload Them to docs')).toBeInTheDocument();
  fireEvent.drop(main, { dataTransfer: folderDrop() });
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  act(() => uploads[0].resolve());
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  expect(uploads.map((u) => u.key)).toEqual(['docs/dir/a.txt', 'docs/dir/sub/b.txt']);
  expect(screen.queryByText('Drop Files to Upload Them to docs')).toBeNull();
});

test('a drop outside the folder list, or with no write access, uploads nothing and never opens the file', async () => {
  showObjects(READER, { uploads: true });
  await screen.findByRole('link', { name: 'a.txt' });
  const drop = (target: Element) => {
    const e = createEvent.drop(target, { dataTransfer: folderDrop() });
    fireEvent(target, e);
    return e.defaultPrevented;
  };
  expect(drop(screen.getByRole('main'))).toBe(true);
  expect(drop(screen.getByRole('banner'))).toBe(true);
  await new Promise((r) => setTimeout(r, 50));
  expect(uploads).toHaveLength(0);
  expect(screen.queryByRole('heading', { name: 'Uploads' })).toBeNull();
});

const rowOf = (path: string) => within(dialog()).getByText(path).closest('.kit-row') as HTMLElement;

test('Upload… opens a review: nothing goes out until Upload is pressed, and Remove drops a row', async () => {
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/' } });
  const user = await stage(file('one.txt'), file('two.txt', 500));
  expect(dialog()).toHaveTextContent('2 files ready to upload · 510 B');
  expect(within(rowOf('two.txt')).getByText('500 B')).toBeInTheDocument();
  await user.click(within(rowOf('one.txt')).getByRole('button', { name: 'Remove one.txt from the list' }));
  await user.click(sendButton());
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(uploads[0].key).toBe('docs/two.txt');
  expect(uploadObject).toHaveBeenCalledTimes(1);
});

test('Select Files… and Select Folder… open the two pickers; the folder one takes a whole directory', async () => {
  showObjects(DELETER, { uploads: true });
  const click = vi.spyOn(HTMLInputElement.prototype, 'click');
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  await user.click(within(dialog()).getByRole('button', { name: 'Select Files…' }));
  await user.click(within(dialog()).getByRole('button', { name: 'Select Folder…' }));
  const inputs = click.mock.contexts.map((i) => i as HTMLInputElement);
  expect(inputs).toHaveLength(2);
  expect(inputs.map((i) => i.hasAttribute('webkitdirectory'))).toEqual([false, true]);
  click.mockRestore();
});

test('a picked folder keeps its relative paths under the destination', async () => {
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/' } });
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  const inFolder = (rel: string) => Object.defineProperty(file(rel.split('/').pop()!), 'webkitRelativePath', { value: rel });
  await user.upload(document.querySelector<HTMLInputElement>('input[webkitdirectory]')!, [inFolder('proj/a.txt'), inFolder('proj/sub/b.txt')]);
  expect(within(dialog()).getByText('proj/sub/b.txt')).toBeInTheDocument();
  await user.click(sendButton());
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  act(() => uploads[0].resolve());
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  expect(uploads.map((u) => u.key)).toEqual(['docs/proj/a.txt', 'docs/proj/sub/b.txt']);
});

test('the destination folder is editable: the files, the name check and the toast use it', async () => {
  const navigate = vi.fn();
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/' }, props: { navigate } });
  const user = await stage(file('x.txt'));
  const folder = within(dialog()).getByRole('combobox', { name: 'Folder' });
  expect(folder).toHaveValue('docs/');
  await user.clear(folder);
  await user.type(folder, '/other//deep');
  expect(dialog()).toHaveTextContent('Files go in releases/other/deep/. A folder that does not exist is created.');
  await user.click(sendButton());
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(uploads[0].key).toBe('other/deep/x.txt');
  expect(firstKeyFrom).toHaveBeenCalledWith('releases', 'other/deep/x.txt');
  act(() => uploads[0].resolve());
  const toast = (await screen.findByText('“x.txt” uploaded')).closest('.kit-toast') as HTMLElement;
  await user.click(within(toast).getByRole('button', { name: 'Open Folder' }));
  expect(navigate).toHaveBeenCalledWith(expect.stringMatching(/^\/_\/browse\/releases\/other\/deep\/\?/));
});

test('the existing-name question names the destination folder, not the folder on screen', async () => {
  firstKeyFrom.mockImplementation(async (_bucket: string, key: string) => (key === 'other/x.txt' ? key : null));
  showObjects(DELETER, { uploads: true, s3: { prefix: 'docs/' } });
  const user = await stage(file('x.txt'));
  const folder = within(dialog()).getByRole('combobox', { name: 'Folder' });
  await user.clear(folder);
  await user.type(folder, 'other');
  await user.click(sendButton());
  const ask = await screen.findByRole('alertdialog', { name: '“x.txt” already exists here' });
  // The dialog names the folder once, in its target line.
  expect(ask).toHaveTextContent('releases/other/');
  expect(ask.textContent?.match(/releases\/other\//g)).toHaveLength(1);
});

test.each([
  ['a folder named ..', 'a/../b', /cannot be "\." or "\.\."/],
  ['a folder the account may not write', 'other', /This account cannot upload to releases\/other\//],
])('%s blocks Upload and says why', async (_name, typed, why) => {
  showObjects(DOCS_WRITER, { uploads: true, s3: { prefix: 'docs/' } });
  const user = await stage(file('x.txt'));
  const folder = within(dialog()).getByRole('combobox', { name: 'Folder' });
  await user.clear(folder);
  await user.type(folder, typed);
  expect(dialog()).toHaveTextContent(why);
  expect(sendButton()).toBeDisabled();
  expect(uploads).toHaveLength(0);
});

const forbidden = () => new ApiError('Forbidden', 403, 'AccessDenied');
const exists412 = () => new ApiError('Precondition Failed', 412, 'PreconditionFailed');

test('a write-only account uploads: a refused name check means "unknown", and the write carries If-None-Match', async () => {
  headObject.mockRejectedValue(forbidden());
  showObjects(WRITE_ONLY, { uploads: true, s3: { prefix: 'uploads/' } });
  await pick(file('new1.txt'));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(uploads[0]).toMatchObject({ key: 'uploads/new1.txt', options: { ifNoneMatch: true } });
  expect(screen.queryByText(/do not have permission/i)).toBeNull();
  expect(screen.queryByRole('dialog', { name: 'Upload Files' })).toBeNull();
  act(() => uploads[0].resolve());
  expect(await screen.findByText('“new1.txt” uploaded', { selector: '.kit-toast__title' })).toBeInTheDocument();
});

test('a write-only upload that the server answers with 412 asks the overwrite question; Replace sends it again without If-None-Match', async () => {
  headObject.mockRejectedValue(forbidden());
  showObjects(WRITE_ONLY, { uploads: true, s3: { prefix: 'uploads/' } });
  const user = await pick(file('taken.txt'));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  act(() => uploads[0].reject(exists412()));
  const ask = await screen.findByRole('alertdialog', { name: '“taken.txt” already exists here' });
  expect(uploads).toHaveLength(1);
  // R7-8: while the question is open the list shows a waiting file, not a failure; the name check sent no HEAD (a sure 403).
  const panel = document.querySelector('.next-uploads') as HTMLElement;
  expect(panel).toHaveTextContent('Waiting for your answer');
  expect(panel).toHaveTextContent('0 of 1 file uploaded');
  expect(panel).not.toHaveTextContent(/already exists, so this file|failed/);
  expect(headObject).not.toHaveBeenCalled();
  await user.click(within(ask).getByRole('button', { name: 'Replace Existing' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  expect(uploads[1]).toMatchObject({ key: 'uploads/taken.txt', options: { ifNoneMatch: false } });
  act(() => uploads[1].resolve());
  expect(await screen.findByText('“taken.txt” uploaded')).toBeInTheDocument();
});

test('a write-only upload that is skipped after the 412 stays unreplaced and the result says so', async () => {
  headObject.mockRejectedValue(forbidden());
  showObjects(WRITE_ONLY, { uploads: true, s3: { prefix: 'uploads/' } });
  const user = await pick(file('taken.txt'), file('new.txt'));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  act(() => uploads[0].reject(exists412()));
  await vi.waitFor(() => expect(uploads).toHaveLength(2));
  act(() => uploads[1].resolve());
  const ask = await screen.findByRole('alertdialog', { name: '“taken.txt” already exists here' });
  await user.click(within(ask).getByRole('button', { name: 'Skip Existing' }));
  expect(await screen.findByText('1 file uploaded, 1 skipped', { selector: '.kit-toast__title' })).toBeInTheDocument();
  expect(uploads).toHaveLength(2);
  expect(within(uploadsGroup()).getByText('taken.txt')).toBeInTheDocument();
});

test('Cancel in the overwrite question returns to the Upload dialog with the list intact', async () => {
  firstKeyFrom.mockImplementation(async (_bucket: string, key: string) => (key === 'taken.txt' ? key : null));
  showObjects(DELETER, { uploads: true });
  const user = await pick(file('taken.txt'), file('new.txt'));
  const ask = await screen.findByRole('alertdialog', { name: '“taken.txt” already exists here' });
  await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(dialog()).toHaveTextContent('2 files ready to upload');
  expect(within(dialog()).getByText('taken.txt')).toBeInTheDocument();
  expect(within(dialog()).getByText('new.txt')).toBeInTheDocument();
  expect(uploads).toHaveLength(0);
  await user.click(sendButton());
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Skip Existing' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  expect(screen.queryByRole('dialog', { name: 'Upload Files' })).toBeNull();
});

test('Skip Existing reports the skipped file next to the uploaded one, in the toast and in the Uploads list', async () => {
  firstKeyFrom.mockImplementation(async (_bucket: string, key: string) => (key === 'taken.txt' ? key : null));
  showObjects(DELETER, { uploads: true });
  const user = await pick(file('taken.txt'), file('new.txt'));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Skip Existing' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  act(() => uploads[0].resolve());
  expect(await screen.findByText('1 file uploaded, 1 skipped', { selector: '.kit-toast__title' })).toBeInTheDocument();
  expect(within(uploadsGroup()).getByText('taken.txt').closest('.kit-row')).toHaveTextContent('already exists');
  expect(within(uploadsGroup()).getByText('1 file uploaded, 1 skipped', { selector: '[role=status]' })).toBeInTheDocument();
});

test('Skip Existing for every file uploads nothing and says so', async () => {
  firstKeyFrom.mockImplementation(async (_bucket: string, key: string) => key);
  showObjects(DELETER, { uploads: true });
  const user = await pick(file('a.txt'), file('b.txt'));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Skip Existing' }));
  expect(await screen.findByText('No files were uploaded, 2 skipped', { selector: '.kit-toast__title' })).toBeInTheDocument();
  expect(uploads).toHaveLength(0);
});
