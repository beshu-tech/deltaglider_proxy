/**
 * The words of native uploads on the Objects screen: the question for keys
 * that exist, each row's state, the live summary and the result toast. Pure.
 */
import { keyPathError, normalizeDestPrefix } from '../components/destPrefix';
import { ApiError } from '../errorHandling';
import type { ToastMessage } from '../kit/logic';
import { canRetry, queueOutcome } from '../uploadOutcome';
import type { UploadQueueItem } from '../useUploadQueue';
import { formatBytes, getFileName } from '../utils';
import { failureText } from './errorText';

type Row = Pick<UploadQueueItem, 'key' | 'status' | 'percent' | 'transferredBytes' | 'totalBytes' | 'error' | 'retry'>;

const files = (n: number) => `${n.toLocaleString()} ${n === 1 ? 'file' : 'files'}`;

/** The question before an upload replaces `existing` keys of a batch of `total` files. */
export function uploadQuestion(existing: string[], bucket: string, prefix: string, total: number): { title: string; body: string[] } {
  const n = existing.length;
  const names = existing.map(getFileName);
  const shown = names.slice(0, 3).join(', ');
  const more = n > 3 ? ` and ${(n - 3).toLocaleString()} more` : '';
  const rest = total - n;
  return {
    title: n === 1 ? `“${names[0]}” already exists here` : `${n.toLocaleString()} objects already exist here`,
    body: [
      n === 1 ? `In ${bucket}/${prefix}.` : `In ${bucket}/${prefix}: ${shown}${more}.`,
      `Skip existing: ${n === 1 ? `“${names[0]}” is` : `these ${files(n)} are`} not uploaded${rest > 0 ? `; the other ${files(rest)} ${rest === 1 ? 'is' : 'are'}` : ''}.`,
      `Replace existing: the ${n === 1 ? 'object is' : `${n.toLocaleString()} objects are`} replaced and cannot be restored.`,
    ],
  };
}

/** The words of the toast when every file of a batch was skipped (each exists already). */
export function allSkippedTitle(n: number): string {
  return `No files were uploaded, ${n.toLocaleString()} skipped`;
}

/** The Uploads list row of a skipped file. */
export const SKIPPED_REASON = 'Not uploaded: an object with this name already exists';

/** The folder that the upload dialog's text names ('' or ends with '/'), or why it cannot take files. */
export function uploadFolder(input: string, bucket: string, canWriteAt: (folder: string) => boolean): { folder: string; error: string | null } {
  const path = normalizeDestPrefix(input);
  const folder = path ? `${path}/` : '';
  const error = keyPathError(path) ?? (canWriteAt(folder) ? null : `This account cannot upload to ${bucket}/${folder}`);
  return { folder, error };
}

/** What the dialog says under its folder field. */
export function uploadFolderCaption(bucket: string, folder: string): string {
  return folder ? `Files go in ${bucket}/${folder}. A folder that does not exist is created.` : `Files go in the root of ${bucket}.`;
}

/** The dialog's end button: the count of files that can go out. */
export function uploadActionLabel(ready: number): string {
  return ready === 0 ? 'Upload' : `Upload ${files(ready).replace(/file/, 'File')}`;
}

/** A write refused by `If-None-Match: *`: another object took the key during the upload. */
export function lostRace(e: unknown): boolean {
  return e instanceof ApiError && e.status === 412;
}

/** What one row says about its upload. */
export function uploadRowStatus(item: Row): string {
  switch (item.status) {
    case 'queued':
      return 'Waiting';
    case 'uploading':
      return `${Math.round(item.percent)}% · ${formatBytes(item.transferredBytes)} of ${formatBytes(item.totalBytes)}`;
    case 'completing':
      return 'Finishing…';
    case 'success':
      return 'Uploaded';
    case 'cancelled':
      return 'Cancelled';
    default:
      return lostRace(item.error) ? 'An object with this name appeared during the upload, so this file was not uploaded' : failureText(item.error, 'The upload failed');
  }
}

/** Whether Retry can help this row (a lost race cannot: the name is taken now). */
export function uploadCanRetry(item: Row): boolean {
  return canRetry(item) && !lostRace(item.error);
}

function counts(items: Row[], skipped = 0): string {
  const o = queueOutcome(items);
  const tail = [o.failed > 0 ? `${o.failed.toLocaleString()} failed` : '', skipped > 0 ? `${skipped.toLocaleString()} skipped` : ''].filter(Boolean).join(', ');
  if (o.total > 0 && o.done === o.total) return `${files(o.total)} uploaded${tail ? `, ${tail}` : ''}`;
  if (o.done === 0 && o.tone !== 'running') return `No files were uploaded${tail ? `, ${tail}` : ''}`;
  return `${o.done.toLocaleString()} of ${files(o.total)} uploaded${tail ? `, ${tail}` : ''}`;
}

/** The live line under the Uploads list. */
export function uploadsSummary(items: Row[], refused: number, skipped = 0): string {
  const parts = items.length > 0 ? [counts(items, skipped)] : skipped > 0 ? [`No files were uploaded, ${skipped.toLocaleString()} skipped`] : [];
  if (refused > 0) parts.push(items.length > 0 || skipped > 0 ? `${refused.toLocaleString()} refused` : `${files(refused)} refused`);
  return parts.join(', ');
}

/** The toast when a batch settles; null when the user cancelled it all. `openFolder` is null while the folder is on screen. */
export function uploadBatchToast(items: Row[], openFolder: (() => void) | null, skipped = 0): ToastMessage | null {
  const o = queueOutcome(items);
  if (o.tone === 'cancelled' || o.total === 0) return null;
  const title = o.total === 1 && o.done === 1 && skipped === 0 ? `“${getFileName(items[0].key)}” uploaded` : counts(items, skipped);
  return o.done > 0 && openFolder ? { title, action: { label: 'Open Folder', onAction: openFolder } } : { title };
}
