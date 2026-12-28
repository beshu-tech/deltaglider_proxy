// The words of native uploads on the Objects screen: the question for existing keys, the rows and the result toast.
import { expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import { runningInto, uploadActionLabel, uploadBatchToast, uploadFolder, uploadFolderCaption, uploadRowStatus, uploadsSummary } from '../next/uploadsView';
import { uploadQuestion } from '../overwriteWords';

const NONE: ReadonlySet<string> = new Set();
const item = (status: string, over: Record<string, unknown> = {}) => ({ id: status, key: `docs/${status}.txt`, status, percent: 0, transferredBytes: 0, totalBytes: 2048, ...over }) as never;

test('the question names the existing keys and what each answer does', () => {
  // The dialog names the folder and its buttons: the text says neither the place nor another name for an answer (R7-6, R7-7).
  expect(uploadQuestion(['docs/a.txt'], 3)).toEqual({
    title: '“a.txt” already exists here',
    body: ['Skip Existing: the existing object stays as it is; the other 2 files are uploaded.', 'Replace Existing: the existing object is replaced and cannot be restored.'],
  });
  const many = uploadQuestion(['a', 'b', 'c', 'd', 'e'], 5);
  expect(many.title).toBe('5 objects already exist here');
  expect(many.body[0]).toBe('Already there: a, b, c and 2 more.');
  expect(many.body[1]).toBe('Skip Existing: the 5 existing objects stay as they are; nothing is uploaded.');
});

test('a row says where its upload is, and why it failed in plain words', () => {
  expect(uploadRowStatus(item('queued'), NONE)).toBe('Waiting');
  expect(uploadRowStatus(item('uploading', { percent: 50, transferredBytes: 1024 }), NONE)).toBe('50% · 1.0 KiB of 2.0 KiB');
  expect(uploadRowStatus(item('completing'), NONE)).toBe('Finishing…');
  expect(uploadRowStatus(item('success'), NONE)).toBe('Uploaded');
  expect(uploadRowStatus(item('cancelled'), NONE)).toBe('Cancelled');
  expect(uploadRowStatus(item('cancelled', { partsKept: true }), NONE)).toBe('Cancelled. The parts that were sent stay on the server until the server removes unfinished uploads');
  expect(uploadRowStatus(item('error', { error: new ApiError('Precondition Failed', 412, 'PreconditionFailed') }), NONE)).toBe('An object with this name already exists, so this file was not uploaded');
  expect(uploadRowStatus(item('error', { error: new Error('boom') }), NONE)).toMatch(/\S/);
});

test('the summary counts the batch for the live region', () => {
  expect(uploadsSummary([item('success'), item('uploading'), item('queued')], 0, 0, NONE)).toBe('1 of 3 files uploaded');
  expect(uploadsSummary([item('success'), item('success')], 0, 0, NONE)).toBe('2 files uploaded');
  expect(uploadsSummary([item('success'), item('error')], 1, 0, NONE)).toBe('1 of 2 files uploaded, 1 failed, 1 refused');
  expect(uploadsSummary([], 1, 0, NONE)).toBe('1 file refused');
  expect(uploadsSummary([item('success')], 0, 1, NONE)).toBe('1 file uploaded, 1 skipped');
  expect(uploadsSummary([], 0, 2, NONE)).toBe('No files were uploaded, 2 skipped');
  expect(uploadsSummary([item('success')], 1, 1, NONE)).toBe('1 file uploaded, 1 skipped, 1 refused');
});

test('R41-2: an empty folder is named apart from the refused files', () => {
  expect(uploadsSummary([item('success')], 0, 0, NONE, 1)).toBe('1 file uploaded, 1 empty folder not uploaded');
  expect(uploadsSummary([item('success'), item('success')], 0, 0, NONE, 2)).toBe('2 files uploaded, 2 empty folders not uploaded');
  expect(uploadsSummary([], 0, 0, NONE, 1)).toBe('1 empty folder not uploaded');
  expect(uploadsSummary([item('success')], 1, 0, NONE, 1)).toBe('1 file uploaded, 1 refused, 1 empty folder not uploaded');
});

test('the toast after a batch opens the folder when something arrived', () => {
  const open = vi.fn();
  const one = uploadBatchToast([item('success', { key: 'docs/a.txt' })], open)!;
  expect(one.title).toBe('“a.txt” uploaded');
  one.action!.onAction();
  expect(open).toHaveBeenCalled();
  expect(uploadBatchToast([item('success'), item('success'), item('success')], open)!.title).toBe('3 files uploaded');
  const partial = uploadBatchToast([item('success'), item('error')], open)!;
  expect(partial.title).toBe('1 of 2 files uploaded, 1 failed');
  expect(partial.action?.label).toBe('Open Folder');
  expect(uploadBatchToast([item('error'), item('error')], open)).toEqual({ title: 'No files were uploaded, 2 failed' });
  expect(uploadBatchToast([item('cancelled')], open)).toBeNull();
  // A skipped file is named in the result; a lone upload then drops the quoted name for the counts.
  expect(uploadBatchToast([item('success')], null, 1)).toEqual({ title: '1 file uploaded, 1 skipped' });
  expect(uploadBatchToast([item('success'), item('error')], null, 2)!.title).toBe('1 of 2 files uploaded, 1 failed, 2 skipped');
  // The folder is on screen already: no Open Folder.
  expect(uploadBatchToast([item('success')], null)).toEqual({ title: '“success.txt” uploaded' });
});

test('a paused upload row says it in words: no status code, no error code (#204)', () => {
  const paused = new ApiError('Upload object x failed (503) [SlowDown]: Reduce your request rate', 503, 'SlowDown', undefined, 'uploads-paused');
  const text = uploadRowStatus(item('error', { error: paused }), NONE);
  expect(text).toBe("Uploads are paused. The server's disk is full. Try again later.");
  expect(text).not.toMatch(/503|SlowDown|uploads-paused/);
});

test('the destination text becomes a folder: slashes cleaned, the root is empty', () => {
  const any = () => true;
  expect(uploadFolder('/a//b/', 'releases', any)).toEqual({ folder: 'a/b/', error: null });
  expect(uploadFolder('', 'releases', any)).toEqual({ folder: '', error: null });
  expect(uploadFolder('///', 'releases', any)).toEqual({ folder: '', error: null });
});

test('a destination with a dot folder or without write access has a reason', () => {
  expect(uploadFolder('a/../b', 'releases', () => true).error).toMatch(/cannot be "\." or "\.\."/);
  const onlyDocs = (f: string) => f.startsWith('docs/');
  expect(uploadFolder('docs/x', 'releases', onlyDocs).error).toBeNull();
  expect(uploadFolder('other', 'releases', onlyDocs).error).toBe('This account cannot upload to releases/other/');
  expect(uploadFolder('', 'releases', onlyDocs).error).toBe('This account cannot upload to releases/');
});

test('the dialog words: the folder caption and the Upload button', () => {
  expect(uploadFolderCaption('releases', 'docs/')).toBe('Files go in releases/docs/. A folder that does not exist is created.');
  expect(uploadFolderCaption('releases', '')).toBe('Files go in the root of releases.');
  expect([0, 1, 3, 1200].map(uploadActionLabel)).toEqual(['Upload', 'Upload 1 File', 'Upload 3 Files', 'Upload 1,200 Files']);
});

// R7-8: a write-only account's file that found the name taken waits for the answer: no failure while the question is open.
test('a file that waits for the answer to the overwrite question is neither failed nor done', () => {
  const lost = item('error', { id: 'x', error: new ApiError('Precondition Failed', 412, 'PreconditionFailed') });
  const waiting: ReadonlySet<string> = new Set(['x']);
  expect(uploadRowStatus(lost, waiting)).toBe('Waiting for your answer');
  expect(uploadsSummary([lost], 0, 0, waiting)).toBe('0 of 1 file uploaded');
  // After the answer the same row says what happened.
  expect(uploadsSummary([lost], 0, 0, NONE)).toBe('No files were uploaded, 1 failed');
  // Another failure of a file in that batch still shows.
  expect(uploadRowStatus(item('error', { id: 'x', error: new Error('boom') }), waiting)).not.toBe('Waiting for your answer');
});

test('only the files still going out into the folder or below it count', () => {
  const rows = [
    { bucket: 'releases', key: 'new/a.bin', status: 'uploading' },
    { bucket: 'releases', key: 'new/deep/b.bin', status: 'queued' },
    { bucket: 'releases', key: 'new/c.bin', status: 'success' },
    { bucket: 'releases', key: 'other/d.bin', status: 'uploading' },
    { bucket: 'archive', key: 'new/e.bin', status: 'uploading' },
  ] as const;
  expect(runningInto(rows, 'releases', 'new/')).toBe(2);
  expect(runningInto(rows, 'releases', '')).toBe(3);
  expect(runningInto(rows, 'archive', 'other/')).toBe(0);
});
