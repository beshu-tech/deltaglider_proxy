/**
 * Pure rules of the Objects screen: row order, the words of the counts and
 * of the destructive dialogs. React-free (objectsView.test.ts).
 */
import { buildRows, sortRows, type BrowserRow, type SortState } from '../browserNav';
import { count } from '../bulkBatches';
import type { DeletePlanSummary } from '../bulkDelete';
import { formatBytes, noun } from '../utils';
import { failureText } from './errorText';
import { parseRowKey, type RowKey } from '../rowKey';
import type { S3Object } from '../types';
import { bulkTransferOutcomeMessage, type BulkTransferOutcome } from '../bulkTransfer';
import type { ToastMessage } from '../kit/logic';
import type { DeltaSummary } from '../deltaSummary';
import { summarizeScopeSavings } from '../savings';
import { about, type Counter } from '../usageCounter';
import { relativeTime } from '../utils';
import { MAX_LIST_PAGES } from '../s3client';

/**
 * Bytes the proxy keeps for an object: a whole object (passthrough, reference) its size; a delta its
 * stored size, and a baseline also the reference. Null when not known.
 */
export function bytesOnDisk(storageType: string | undefined, size: number, stored: number | null | undefined, baseline: boolean): number | null {
  if (storageType === 'passthrough' || storageType === 'reference') return size;
  if (storageType !== 'delta' || stored == null) return null;
  return baseline ? stored + size : stored;
}

/** The table rows: folders first, then objects, each in the sort order. */
export function orderedRows(folders: string[], objects: S3Object[], prefix: string, sort: SortState): BrowserRow[] {
  const rows = buildRows(folders, objects, prefix);
  const noSize = () => 0;
  return [
    ...sortRows(rows.filter((r) => r._isFolder), sort, noSize),
    ...sortRows(rows.filter((r) => !r._isFolder), sort, noSize),
  ];
}

/**
 * "2 folders · 5 objects · 15.0 MiB" for the shown rows. With `of` (a filter hides some rows) it says so:
 * "Filtered · 1 of 2 folders · 3 of 5 objects · 1.1 MiB", `of` being the counts before the filter.
 */
export function listingCaption(folders: number, objects: S3Object[], truncated: boolean, of?: { folders: number; objects: number }): string {
  const parts: string[] = [];
  const more = truncated ? '+' : '';
  if (of) parts.push('Filtered');
  if (of ? of.folders > 0 : folders > 0) parts.push(`${of ? `${count(folders)} of ${count(of.folders)}` : count(folders)} ${noun(of ? of.folders : folders, 'folder')}`);
  parts.push(`${of ? `${count(objects.length)} of ${count(of.objects)}${more}` : `${count(objects.length)}${more}`} ${noun(of ? of.objects : objects.length, 'object')}`);
  if (objects.length > 0) parts.push(formatBytes(objects.reduce((sum, o) => sum + (o.size || 0), 0)));
  return parts.join(' · ');
}

/**
 * The line of a bucket's whole size: "Bucket total 5.6 KiB · 301 objects · 1.1 KiB on disk · 80% saved · 0% of 1.0 GiB quota". The quota
 * compares with the bytes stored; a quota of 0 freezes the bucket. No counter: null. Pure.
 */
export function bucketTotalCaption(counter: Counter | null, quotaBytes: number | null | undefined): string | null {
  if (!counter) return null;
  const parts = [`Bucket total ${about(counter)}${formatBytes(counter.logical_bytes)}`, `${count(counter.object_count)} ${noun(counter.object_count, 'object')}`];
  const saved = bucketSavingsText(counter);
  if (saved) parts.push(`${about(counter)}${formatBytes(counter.stored_bytes)} on disk`, saved);
  if (quotaBytes === 0) parts.push('Frozen (quota 0)');
  else if (quotaBytes != null) parts.push(`${about(counter)}${Math.min(999, Math.round((counter.stored_bytes / quotaBytes) * 100))}% of ${formatBytes(quotaBytes)} quota`);
  return parts.join(' · ');
}

/** The top-bar title of selection mode (header capitalization). */
export function selectedTitle(n: number): string {
  return `${count(n)} Selected`;
}

/** "2 Objects" with a header-style noun, for button labels. */
function objectsLabel(n: number): string {
  return `${count(n)} ${n === 1 ? 'Object' : 'Objects'}`;
}

/** The confirmation of a bulk delete: there is no undo (the server deletes for good). */
export function bulkDeleteDialog(plan: DeletePlanSummary): { title: string; body: string; actionLabel: string } {
  const what = objectsLabel(plan.objects);
  const inside =
    plan.folders > 0
      ? `The ${noun(plan.folders, 'folder')} and everything inside ${plan.folders === 1 ? 'it' : 'them'}, ${count(plan.objects)} ${noun(plan.objects, 'object')} in all, are deleted from the server. `
      : '';
  return {
    title: `Delete ${what}?`,
    body: inside ? `${inside}This cannot be undone.` : 'This cannot be undone',
    actionLabel: `Delete ${what}`,
  };
}

/** What a selection holds: folders and objects (a folder is never called an object). */
export interface SelectionCount {
  folders: number;
  objects: number;
}

/** The affirmative verb of a copy or move dialog: "Copy 2 Objects", "Move 1 Folder and 3 Objects". */
export function transferActionLabel(action: 'copy' | 'move', s: SelectionCount): string {
  const verb = action === 'copy' ? 'Copy' : 'Move';
  const folders = s.folders > 0 ? `${count(s.folders)} ${s.folders === 1 ? 'Folder' : 'Folders'}` : '';
  const objects = s.objects > 0 || s.folders === 0 ? objectsLabel(s.objects) : '';
  return `${verb} ${[folders, objects].filter(Boolean).join(' and ')}`;
}

/** The folders and objects of a selection of rows. Pure. */
export function selectionCount(keys: Iterable<RowKey>): SelectionCount {
  const out = { folders: 0, objects: 0 };
  for (const k of keys) out[parseRowKey(k).kind === 'folder' ? 'folders' : 'objects'] += 1;
  return out;
}

/** The access key ID of an open-access session (server: `S3SessionCredentials::ANONYMOUS_KEY`). */
const OPEN_ACCESS_KEY_ID = 'anonymous';

/** Why the Objects screen asks to sign in: an open-access session met a proxy that now asks for keys, or a key was refused. Pure. */
export function signInText(error: unknown, signedWith: string): string {
  if (signedWith === OPEN_ACCESS_KEY_ID) return 'This proxy now asks for an access key. Sign in with one to see the objects';
  return failureText(error, 'The access key or the secret key is wrong.');
}

/** The toast after a copy or move: it opens the destination when something arrived, unless it is on screen (`openDestination` null). */
export function transferToast(outcome: BulkTransferOutcome, openDestination: (() => void) | null): ToastMessage {
  const title = bulkTransferOutcomeMessage(outcome).text;
  return outcome.succeeded > 0 && openDestination ? { title, action: { label: 'Open Folder', onAction: openDestination } } : { title };
}

/** The objects of a folder listing without the folder's own marker (key = the prefix): it is not a row. Pure. */
export function withoutMarker(objects: S3Object[], prefix: string): S3Object[] {
  return prefix && objects.some((o) => o.key === prefix) ? objects.filter((o) => o.key !== prefix) : objects;
}

/** S3 caps a key at 1,024 bytes of UTF-8. */
const MAX_KEY_BYTES = 1024;

/** Why `name` cannot be a new folder in `prefix`, or null. `folders`: the folder prefixes listed there. Pure. */
export function folderNameError(name: string, prefix: string, folders: string[]): string | null {
  if (name.trim() === '') return 'Type a name for the folder';
  if (name !== name.trim()) return 'A folder name cannot start or end with a space';
  if (name.includes('/')) return 'A folder name cannot hold “/”';
  if (name === '.' || name === '..') return 'A folder name cannot be “.” or “..”';
  if (name.includes('\0')) return 'A folder name cannot hold a NUL character';
  if (new TextEncoder().encode(`${prefix}${name}/`).length > MAX_KEY_BYTES) return 'The name is too long: a full path holds 1,024 bytes at most';
  if (folders.includes(`${prefix}${name}/`)) return `A folder named “${name}” already exists here`;
  return null;
}

/**
 * The savings of a folder from its newest scan (`GET /usage/{bucket}?prefix`): original size, size on
 * disk, saving. A scan is a past count and a write after it is not in it, so every figure says ≈ and
 * the age of the scan. The bucket root has no line: its sizes come from the running counter
 * (`bucketTotalCaption`), the one reader. No snapshot or an empty one: null. A folder with no subfolders
 * has the sizes of the listing line already: its line keeps only the saving, and only when it saves. Pure.
 */
export function savingsCaption(summary: DeltaSummary | null, prefix: string, subfolders: boolean, now = Date.now()): string | null {
  if (!summary || !prefix) return null;
  const view = summarizeScopeSavings(summary.originalBytes, summary.storedBytes);
  if (view.empty) return null;
  if (!subfolders) return view.pct > 0 ? `≈ ${formatBytes(summary.storedBytes)} on disk · ≈ ${view.pct}% saved · scanned ${relativeTime(summary.scannedAt, { now })}` : null;
  return `With subfolders: ≈ ${formatBytes(summary.originalBytes)} · ≈ ${formatBytes(summary.storedBytes)} on disk · ≈ ${view.pct}% saved · scanned ${relativeTime(summary.scannedAt, { now })}`;
}

/** The saving of a bucket from its running counter (`GET /usage`), or null when it saves nothing. Pure. */
export function bucketSavingsText(counter: Counter | null | undefined): string | null {
  if (!counter) return null;
  const view = summarizeScopeSavings(counter.logical_bytes, counter.stored_bytes);
  return view.empty || view.pct <= 0 ? null : `${about(counter)}${view.pct}% saved`;
}

/** What the one banner of the Objects screen can say. */
export interface BannerInputs {
  /** The open bucket's backend gates requests (admin sessions only). */
  backendDown: { backend: string; status: 'unreachable' | 'auth-rejected' } | null;
  /** The disk-capacity line (#204, admin sessions only); `paused` when uploads are refused. */
  storage: { text: string; paused: boolean } | null;
  writesBlocked: boolean;
  runningJobs: number;
}

export interface ObjectsBanner {
  kind: 'backend-down' | 'storage' | 'writes-blocked' | 'bulk-job';
  text: string;
  /** Where its button goes. */
  action?: 'backends' | 'storage';
  /** Work is stopped: the banner is an alert, not a status. */
  urgent: boolean;
  /** The disk warning can be dismissed for the session, like the one on the Settings pages (same text, same state). */
  dismissible?: boolean;
}

/** The one banner: backend down, uploads paused, writes wait for a job, disk filling up, a bulk job. Pure. */
export function objectsBanner(s: BannerInputs): ObjectsBanner | null {
  const storage = s.storage && { kind: 'storage' as const, text: s.storage.text, action: 'storage' as const, urgent: s.storage.paused, dismissible: !s.storage.paused };
  if (s.backendDown) {
    const what = s.backendDown.status === 'unreachable' ? 'cannot be reached' : 'refuses the proxy’s credentials';
    return { kind: 'backend-down', text: `The backend of this bucket, “${s.backendDown.backend}”, ${what}.`, action: 'backends', urgent: true };
  }
  if (storage && s.storage?.paused) return storage;
  if (s.writesBlocked) return { kind: 'writes-blocked', text: 'Uploads and deletes in this bucket wait until its job ends.', urgent: false };
  if (storage) return storage;
  if (s.runningJobs > 0) return { kind: 'bulk-job', text: 'A bulk job is changing this bucket.', urgent: false };
  return null;
}

/** Entries a folder listing reads at most: S3 pages of 1,000. */
export const LISTED_ENTRIES = MAX_LIST_PAGES * 1000;

/** The folders and objects whose name (not their full key) holds `q`, case ignored. Pure. */
export function filterByName(folders: string[], objects: S3Object[], prefix: string, q: string): { folders: string[]; objects: S3Object[] } {
  const query = q.toLowerCase();
  if (!query) return { folders, objects };
  const name = (path: string) => (path.startsWith(prefix) ? path.slice(prefix.length) : path).replace(/\/$/, '').toLowerCase();
  return { folders: folders.filter((f) => name(f).includes(query)), objects: objects.filter((o) => name(o.key).includes(query)) };
}

/** What the screen says about a filter and a cut listing (`truncated`): never "no results" when it saw only part. Pure. */
export function filterNote({ q, truncated, shown }: { q: string; truncated: boolean; shown: number }):
  | { kind: 'none-partial'; title: string; text: string }
  | { kind: 'none' | 'partial' | 'cut'; text: string }
  | null {
  const first = `the first ${count(LISTED_ENTRIES)} entries of this folder`;
  if (q && truncated && shown === 0)
    return { kind: 'none-partial', title: 'No Match in the Listed Entries', text: `No name in ${first} holds “${q}”. The folder has more entries, and the filter does not see them` };
  if (q && truncated) return { kind: 'partial', text: `Partial result: the filter sees only ${first}` };
  if (q && shown === 0) return { kind: 'none', text: `No name in this folder holds “${q}”` };
  if (!q && truncated) return { kind: 'cut', text: `The listing shows ${first}` };
  return null;
}

/** Rows drawn at once: a folder of thousands of entries stays quick to draw, scroll and read. */
export const ROWS_PER_PAGE = 200;

/** How many rows to draw: the pages asked for, and always the row of the keyboard cursor. */
export function drawnRows(total: number, pages: number, cursorIndex: number): number {
  return Math.min(total, Math.max(pages * ROWS_PER_PAGE, cursorIndex + 1));
}

/** The line under a table that draws only part of its rows; null when it draws all. */
export function pagingNote(drawn: number, total: number): string | null {
  return drawn < total ? `Showing ${count(drawn)} of ${count(total)} entries` : null;
}

/**
 * The line under the selection bar that names why actions are off: one clause for each reason, with the
 * actions that share it ("Copy To, Move To: …"). A touch screen has no tooltip, so the words are always on screen. Null: all are on.
 */
export function barReasons(actions: readonly (readonly [label: string, reason: string | null])[]): string | null {
  const byReason = new Map<string, string[]>();
  for (const [label, reason] of actions) if (reason !== null) byReason.set(reason, [...(byReason.get(reason) ?? []), label]);
  if (byReason.size === 0) return null;
  return [...byReason].map(([reason, labels]) => `${labels.join(', ')}: ${reason}`).join(' · ');
}
