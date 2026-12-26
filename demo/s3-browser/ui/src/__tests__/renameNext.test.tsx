// Rename of one object: a one-item move job with no_overwrite; a taken name asks first; a failure keeps the source.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, NO_LIST_DELETER, READER, showObjects } from '../test/objectsPage';

const { firstKeyFrom, headObject } = vi.hoisted(() => ({ firstKeyFrom: vi.fn<(bucket: string, prefix: string) => Promise<string | null>>(), headObject: vi.fn() }));
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), firstKeyFrom, headObject }));
// No pause between two reads of the job.
vi.mock('../browser/transferJobs', async (orig) => {
  const real = await orig<typeof import('../browser/transferJobs')>();
  return { ...real, transferJobs: { ...real.transferJobs, wait: async () => {} } };
});

const OBJ = { key: 'docs/readme.md', size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };

/** The job of one move: it ends with `job` (objects_done, objects_deleted…) and `failures`. */
function jobRoutes(http: ReturnType<typeof mockFetch>, job: Record<string, unknown>, failures: unknown[] = []) {
  http.on('POST', '/_/api/admin/jobs', json({ job_id: 7 }, 202));
  http.on('GET', '/_/api/admin/objects/jobs/7', json({ job: { id: 7, status: 'completed', objects_done: 0, objects_failed: 0, objects_skipped: 0, objects_deleted: 0, ...job }, failures }));
}

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases']);
  firstKeyFrom.mockResolvedValue(null);
});
afterEach(() => vi.unstubAllGlobals());

async function openRename(name = 'readme.md') {
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: `${name} Menu` }));
  await user.click(screen.getByRole('menuitem', { name: 'Rename…' }));
  return { user, dialog: await screen.findByRole('dialog', { name: 'Rename' }) };
}

test('a sign-in that cannot move the object sees Rename… disabled', async () => {
  showObjects(READER, { s3: { prefix: 'docs/', objects: [OBJ] } });
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'readme.md Menu' }));
  expect(screen.getByRole('menuitem', { name: 'Rename…' })).toHaveAttribute('aria-disabled', 'true');
});

test('Rename sends one move item with no_overwrite into the same folder, then says so', async () => {
  jobRoutes(http, { objects_done: 1, objects_deleted: 1 });
  const mutate = vi.fn();
  showObjects(DELETER, { s3: { prefix: 'docs/', objects: [OBJ], mutate } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveFocus();
  expect(name).toHaveValue('readme.md');
  // The stem is selected, so typing keeps the extension.
  expect([(name as HTMLInputElement).selectionStart, (name as HTMLInputElement).selectionEnd]).toEqual([0, 6]);
  await user.keyboard('README{Enter}');
  expect(await screen.findByText('Renamed to “README.md”')).toBeInTheDocument();
  const start = http.calls.find((c) => c.method === 'POST' && c.path === '/_/api/admin/jobs')!;
  expect(start.body).toEqual({
    kind: 'move',
    via: 'file-browser',
    params: { source_bucket: 'releases', dest_bucket: 'releases', dest_prefix: 'docs/', items: [{ source_key: 'docs/readme.md', relative: 'README.md' }], no_overwrite: true },
  });
  expect(firstKeyFrom).toHaveBeenCalledWith('releases', 'docs/README.md');
  expect(mutate).toHaveBeenCalled();
  expect(screen.queryByRole('dialog', { name: 'Rename' })).toBeNull();
});

test('a name that exists asks first; Replace sends the item with replace', async () => {
  firstKeyFrom.mockResolvedValueOnce('docs/other.md');
  jobRoutes(http, { objects_done: 1, objects_deleted: 1 });
  showObjects(DELETER, { s3: { prefix: 'docs/', objects: [OBJ] } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'other.md{Enter}');
  expect(await within(dialog).findByText('An object named “other.md” already exists here. Rename replaces it.')).toBeInTheDocument();
  expect(http.calls.some((c) => c.method === 'POST')).toBe(false);
  await user.click(within(dialog).getByRole('button', { name: 'Replace Object' }));
  expect(await screen.findByText('Renamed to “other.md”')).toBeInTheDocument();
  const start = http.calls.find((c) => c.method === 'POST')!;
  expect((start.body as { params: { items: unknown[] } }).params.items).toEqual([{ source_key: 'docs/readme.md', relative: 'other.md', replace: true }]);
});

test('an account that may not list still hears that the name is taken: its listing is empty, so the HEAD decides', async () => {
  firstKeyFrom.mockResolvedValue(null);
  headObject.mockResolvedValueOnce({ headers: {} });
  showObjects(NO_LIST_DELETER, { s3: { prefix: 'docs/', objects: [OBJ] } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'other.md{Enter}');
  expect(await within(dialog).findByText('An object named “other.md” already exists here. Rename replaces it.')).toBeInTheDocument();
  expect(firstKeyFrom).not.toHaveBeenCalled();
  expect(headObject).toHaveBeenCalledWith('docs/other.md', 'releases');
  expect(http.calls.some((c) => c.method === 'POST')).toBe(false);
});

test('a refused name check is "unknown": the no_overwrite move decides, and a taken name then asks', async () => {
  headObject.mockRejectedValue(new ApiError('Forbidden', 403, 'AccessDenied'));
  jobRoutes(http, { objects_skipped: 1 }, [{ key: 'docs/readme.md', detail: 'docs/other.md', error: 'exists' }]);
  showObjects(NO_LIST_DELETER, { s3: { prefix: 'docs/', objects: [OBJ] } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'other.md{Enter}');
  expect(await within(dialog).findByText('An object named “other.md” already exists here. Rename replaces it.')).toBeInTheDocument();
  expect(http.calls.filter((c) => c.method === 'POST')).toHaveLength(1);
  expect(within(dialog).queryByRole('alert')).toBeNull();
});

test('a case-only rename onto a name the storage already finds never replaces', async () => {
  firstKeyFrom.mockResolvedValueOnce('docs/README.MD');
  showObjects(DELETER, { s3: { prefix: 'docs/', objects: [OBJ] } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'README.MD{Enter}');
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('“README.MD” already exists, or this storage does not tell names apart by case. Rename the object to another name first');
  expect(within(dialog).queryByRole('button', { name: 'Replace Object' })).toBeNull();
  expect(http.calls.some((c) => c.method === 'POST')).toBe(false);
});

test('a failed move keeps the dialog, the name and the cause, and the source stays', async () => {
  jobRoutes(http, { objects_failed: 1, status: 'completed' }, [{ key: 'docs/readme.md', detail: 'docs/b.md', error: 'access denied by policy' }]);
  const removeObject = vi.fn();
  showObjects(DELETER, { s3: { prefix: 'docs/', objects: [OBJ], removeObject } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'b.md{Enter}');
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('“readme.md” was not renamed: access denied by policy');
  expect(name).toHaveValue('b.md');
  expect(removeObject).not.toHaveBeenCalled();
});

test.each([
  ['an empty name', '', 'Type a new name'],
  ['the same name', 'readme.md', 'This is the current name'],
  ['a trailing space', 'b.md ', 'A name cannot start or end with a space'],
  ['a leading space', ' b.md', 'A name cannot start or end with a space'],
  ['a slash', 'a/b.md', 'A name cannot hold “/”: use Move To… for another folder'],
])('%s is refused before any request', async (_case, typed, error) => {
  showObjects(DELETER, { s3: { prefix: 'docs/', objects: [OBJ] } });
  const { user, dialog } = await openRename();
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  if (typed) await user.type(name, typed);
  expect(within(dialog).getByText(error)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Rename' })).toBeDisabled();
});
