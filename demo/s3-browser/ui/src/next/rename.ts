/**
 * Rename of one object: a one-item move job into its own folder, with
 * `no_overwrite` (the server never replaces an object unasked). The rules
 * and words are pure (renameNext.test.tsx drives them through the dialog).
 */
import { nameSegmentError } from '../nameSegment';
import type { BulkTransferOutcome } from '../bulkTransfer';
import { getFileName } from '../utils';

/** The folder of a key, with its trailing `/` ('' at the bucket root). */
export function folderOf(key: string): string {
  return key.slice(0, key.lastIndexOf('/') + 1);
}

/** S3 caps a key at 1,024 bytes of UTF-8. */
const MAX_KEY_BYTES = 1024;

/** Why `name` cannot be the new name of `key`, or null. Pure. */
export function renameNameError(name: string, key: string): string | null {
  if (name.trim() === '') return 'Type a new name';
  if (name === getFileName(key)) return 'This is the current name';
  if (name !== name.trim()) return 'A name cannot start or end with a space';
  if (name.includes('/')) return 'A name cannot hold “/”: use Move To… for another folder';
  if (name === '.' || name === '..') return 'A name cannot be “.” or “..”';
  if (name.includes('\0')) return 'A name cannot hold a NUL character';
  const segment = nameSegmentError(name, 'A name');
  if (segment) return segment;
  if (new TextEncoder().encode(folderOf(key) + name).length > MAX_KEY_BYTES) return 'The name is too long: a full path holds 1,024 bytes at most';
  return null;
}

/**
 * A rename that changes only the case of the name. On a case-insensitive
 * storage the new name is the object itself: a replace would delete it.
 */
export function caseOnlyRename(key: string, newKey: string): boolean {
  return key !== newKey && key.toLowerCase() === newKey.toLowerCase();
}

/** The end of the stem of a file name: where the extension starts (the whole name when it has none). */
export function stemEnd(name: string): number {
  const dot = name.lastIndexOf('.');
  return dot > 0 ? dot : name.length;
}

export type RenameResult = { kind: 'renamed' } | { kind: 'exists' } | { kind: 'failed'; message: string };

/** What a finished one-item move job means for the rename. Pure. */
export function renameResult(o: BulkTransferOutcome, oldName: string, newName: string): RenameResult {
  if (o.deleted === 1) return { kind: 'renamed' };
  if ((o.skipped ?? 0) > 0) return { kind: 'exists' };
  const first = o.failures[0];
  if (o.failed > 0 && first) return { kind: 'failed', message: `“${oldName}” was not renamed: ${first.error.replace(/[.\s]+$/, '')}` };
  if (o.succeeded === 1) return { kind: 'failed', message: `“${newName}” was made, but “${oldName}” could not be removed. Delete it to finish the rename` };
  if (o.cancelled) return { kind: 'failed', message: `“${oldName}” was not renamed: the job was stopped` };
  return { kind: 'failed', message: `“${oldName}” was not renamed. Try again; if it fails again, the proxy log tells why` };
}
