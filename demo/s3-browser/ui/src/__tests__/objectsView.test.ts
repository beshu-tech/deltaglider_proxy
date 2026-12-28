import { describe, expect, test } from 'vitest';
import { barReasons, bucketTotalCaption, bulkDeleteDialog, bytesOnDisk, listingCaption, orderedRows, selectedTitle, selectionCount, signInText, transferActionLabel, transferToast } from '../next/objectsView';
import { folderRowKey, objectRowKey } from '../rowKey';
import type { S3Object } from '../types';

const obj = (key: string, size: number, lastModified = '2026-01-01T00:00:00Z'): S3Object => ({ key, size, lastModified }) as S3Object;

describe('objectsView', () => {
  test('folders come first in every sort; objects follow the sort', () => {
    const rows = orderedRows(['p/z/', 'p/a/'], [obj('p/big', 300), obj('p/small', 1)], 'p/', { column: 'size', order: 'descend' });
    expect(rows.slice(0, 2).every((r) => r._isFolder)).toBe(true);
    expect(rows.slice(2).map((r) => r.name)).toEqual(['big', 'small']);
  });

  test('caption counts folders, objects and bytes; a truncated listing says so', () => {
    expect(listingCaption(2, [obj('a', 1024), obj('b', 1024)], false)).toBe('2 folders · 2 objects · 2.0 KiB');
    expect(listingCaption(0, [], false)).toBe('0 objects');
    expect(listingCaption(1, [obj('a', 1)], true)).toMatch(/^1 folder · 1\+ object · /);
  });

  test('a filtered caption says it is filtered and counts the shown rows of the rows before the filter', () => {
    expect(listingCaption(0, [obj('a', 1024)], false, { folders: 0, objects: 3 })).toBe('Filtered · 1 of 3 objects · 1.0 KiB');
    expect(listingCaption(1, [obj('a', 1)], false, { folders: 2, objects: 5 })).toMatch(/^Filtered · 1 of 2 folders · 1 of 5 objects · /);
    // A cut listing: the rows before the filter are only the first ones.
    expect(listingCaption(0, [obj('a', 1)], true, { folders: 0, objects: 1000 })).toMatch(/^Filtered · 1 of 1,000\+ objects/);
  });

  test('the bucket total names the whole bucket and the share of its quota; a quota of 0 is frozen', () => {
    const counter = { object_count: 301, logical_bytes: 5734, stored_bytes: 1024 ** 2, approximate: false };
    expect(bucketTotalCaption(counter, null)).toBe('Bucket total 5.6 KiB · 301 objects');
    expect(bucketTotalCaption(counter, 4 * 1024 ** 2)).toBe('Bucket total 5.6 KiB · 301 objects · 25% of 4.0 MiB quota');
    expect(bucketTotalCaption(counter, 0)).toBe('Bucket total 5.6 KiB · 301 objects · Frozen (quota 0)');
    expect(bucketTotalCaption({ ...counter, approximate: true }, 4 * 1024 ** 2)).toBe('Bucket total ≈ 5.6 KiB · 301 objects · ≈ 25% of 4.0 MiB quota');
    expect(bucketTotalCaption(null, 1024)).toBeNull();
    // A bucket that saves says what sits on disk and the saving, from the same counter.
    const saving = { object_count: 12, logical_bytes: 6.6 * 1024 ** 2, stored_bytes: 1.1 * 1024 ** 2, approximate: false };
    expect(bucketTotalCaption(saving, null)).toBe('Bucket total 6.6 MiB · 12 objects · 1.1 MiB on disk · 83% saved');
    expect(bucketTotalCaption({ ...saving, approximate: true }, null)).toBe('Bucket total ≈ 6.6 MiB · 12 objects · ≈ 1.1 MiB on disk · ≈ 83% saved');
  });

  test('selection title and the transfer verb', () => {
    expect(selectedTitle(2)).toBe('2 Selected');
    // One word for an object everywhere ("Items" was a second one); a folder is named as a folder.
    expect(transferActionLabel('copy', { folders: 0, objects: 1 })).toBe('Copy 1 Object');
    expect(transferActionLabel('move', { folders: 0, objects: 3 })).toBe('Move 3 Objects');
    expect(transferActionLabel('move', { folders: 1, objects: 2 })).toBe('Move 1 Folder and 2 Objects');
    expect(transferActionLabel('copy', { folders: 2, objects: 0 })).toBe('Copy 2 Folders');
  });

  test('delete dialogs name the count, the verb, and that there is no undo', () => {
    expect(bulkDeleteDialog({ objects: 2, folders: 0, files: 2 })).toEqual({
      title: 'Delete 2 Objects?',
      body: 'This cannot be undone',
      actionLabel: 'Delete 2 Objects',
    });
    const withFolder = bulkDeleteDialog({ objects: 5, folders: 1, files: 0 });
    expect(withFolder.body).toBe('The folder and everything inside it, 5 objects in all, are deleted from the server. This cannot be undone.');
  });

  test('a selection counts its folders and objects apart', () => {
    expect(selectionCount([folderRowKey('a/'), objectRowKey('a'), objectRowKey('b/c')])).toEqual({ folders: 1, objects: 2 });
  });

  test('sign-in: an open-access session hears that the proxy now asks for keys; a refused key hears that it is wrong', () => {
    const refused = { name: 'InvalidAccessKeyId', $metadata: { httpStatusCode: 403 }, message: 'x' };
    expect(signInText(refused, 'anonymous', 'iam')).toBe('This proxy now asks for an access key. Sign in with one to see the objects');
    // R43-3: with the bootstrap keys the sign-in screen has the admin password and no access key field.
    expect(signInText(refused, 'anonymous', 'bootstrap')).toBe('This proxy now asks you to sign in. Sign in with the admin password to see the objects');
    expect(signInText(refused, 'anonymous')).toMatch(/admin password/);
    expect(signInText(refused, 'AKCIUPLOADER01')).toMatch(/^The access key or the secret key is wrong/);
  });

  test('the toast after a copy or move opens the destination only when objects arrived', () => {
    const base = { action: 'copy' as const, total: 2, succeeded: 2, failed: 0, deleted: 0, failures: [], cancelled: false };
    const open = () => {};
    expect(transferToast(base, open)).toEqual({ title: '2 objects copied', action: { label: 'Open Folder', onAction: open } });
    expect(transferToast({ ...base, succeeded: 0, failed: 2 }, open).action).toBeUndefined();
    expect(transferToast(base, null)).toEqual({ title: '2 objects copied' });
  });

  test('bytes on disk: a whole object is its size; a delta needs its stored size; unknown is null', () => {
    expect(bytesOnDisk('passthrough', 40_000, undefined, false)).toBe(40_000);
    expect(bytesOnDisk('reference', 40_000, undefined, false)).toBe(40_000);
    expect(bytesOnDisk('delta', 40_000, 43, false)).toBe(43);
    expect(bytesOnDisk('delta', 40_000, 43, true)).toBe(40_043);
    expect(bytesOnDisk('delta', 40_000, undefined, false)).toBeNull();
    expect(bytesOnDisk(undefined, 40_000, undefined, false)).toBeNull();
  });
});

describe('barReasons', () => {
  test('actions that share a reason share a clause; an enabled action is left out', () => {
    expect(barReasons([['Download', null], ['Copy To', 'No write'], ['Move To', 'No write'], ['Delete', 'No delete']])).toBe('Copy To, Move To: No write · Delete: No delete');
  });
  test('nothing is off: no line', () => {
    expect(barReasons([['Download', null], ['Delete', null]])).toBeNull();
  });
});
