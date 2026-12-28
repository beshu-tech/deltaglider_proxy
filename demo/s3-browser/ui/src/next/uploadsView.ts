/**
 * The words of native uploads on the Objects screen: the question for keys
 * that exist, each row's state, the live summary and the result toast. Pure.
 */
import { keyPathError, normalizeDestPrefix } from '../components/destPrefix';
import type { ToastMessage } from '../kit/logic';
import { BACKEND_BUSY_TEXT, canRetry, LOST_RACE_TEXT, lostRace, PARTS_KEPT_TEXT, queueOutcome } from '../uploadOutcome';
import type { UploadQueueItem } from '../useUploadQueue';
import { formatBytes, getFileName, quantity } from '../utils';
import { failureText } from './errorText';

type Row = Pick<UploadQueueItem, 'id' | 'key' | 'status' | 'percent' | 'transferredBytes' | 'totalBytes' | 'error' | 'retry' | 'partsKept' | 'busy'>;

const files = (n: number) => quantity(n, 'file');

/** The words of the toast when every file of a batch was skipped (each exists already). */
export function allSkippedTitle(n: number): string {
  return `No files were uploaded, ${n.toLocaleString()} skipped`;
}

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

/** A file whose write found the name taken, while the question about it is open: it is neither failed nor done. */
export function awaitsAnswer(item: Row, awaiting: ReadonlySet<string>): boolean {
  return awaiting.has(item.id) && item.status === 'error' && lostRace(item.error);
}

/** What one row says about its upload. */
export function uploadRowStatus(item: Row, awaiting: ReadonlySet<string>): string {
  if (awaitsAnswer(item, awaiting)) return 'Waiting for your answer';
  if (item.busy && (item.status === 'queued' || item.status === 'uploading')) return BACKEND_BUSY_TEXT;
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
      return item.partsKept ? `Cancelled. ${PARTS_KEPT_TEXT}` : 'Cancelled';
    default:
      return lostRace(item.error) ? LOST_RACE_TEXT : failureText(item.error, 'The upload failed');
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

/** The states of a file that is still going out. */
export const RUNNING_STATUSES: ReadonlySet<string> = new Set(['queued', 'uploading', 'completing']);

/** The files still going out into `bucket`/`prefix` or a folder below it: the folder is not empty while they run. */
export function runningInto(rows: readonly Pick<UploadQueueItem, 'bucket' | 'key' | 'status'>[], bucket: string, prefix: string): number {
  return rows.filter((i) => i.bucket === bucket && i.key.startsWith(prefix) && RUNNING_STATUSES.has(i.status)).length;
}

/** The live line under the Uploads list. */
export function uploadsSummary(rows: Row[], refused: number, skipped: number, awaiting: ReadonlySet<string>, emptyFolders = 0): string {
  // A file that waits for the answer counts as still running.
  const items = rows.map((i) => (awaitsAnswer(i, awaiting) ? { ...i, status: 'queued' as const } : i));
  const parts = items.length > 0 ? [counts(items, skipped)] : skipped > 0 ? [`No files were uploaded, ${skipped.toLocaleString()} skipped`] : [];
  if (refused > 0) parts.push(items.length > 0 || skipped > 0 ? `${refused.toLocaleString()} refused` : `${files(refused)} refused`);
  // An empty folder was not refused: it holds nothing to upload.
  if (emptyFolders > 0) parts.push(`${quantity(emptyFolders, 'empty folder')} not uploaded`);
  return parts.join(', ');
}

/** The toast when a batch settles; null when the user cancelled it all. `openFolder` is null while the folder is on screen. */
export function uploadBatchToast(items: Row[], openFolder: (() => void) | null, skipped = 0): ToastMessage | null {
  const o = queueOutcome(items);
  if (o.tone === 'cancelled' || o.total === 0) return null;
  const title = o.total === 1 && o.done === 1 && skipped === 0 ? `“${getFileName(items[0].key)}” uploaded` : counts(items, skipped);
  return o.done > 0 && openFolder ? { title, action: { label: 'Open Folder', onAction: openFolder } } : { title };
}
