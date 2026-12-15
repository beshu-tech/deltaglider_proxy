// =============================================================================
// Server-side bulk object operations of the file browser.
//
// Delete, copy and move run on the server as jobs: `POST /_/api/admin/jobs`
// with `{ kind, params }` starts one (202 `{ job_id, id }`), and
// `GET|POST /_/api/admin/objects/jobs/{id}[/cancel]` reads or stops a job of
// this session's principal (404 for anyone else's). A job survives closing
// the tab; the bucket status (`getBucketMaintenance`) lists the running ones.
// A file-browser session may start them: the server checks every key with
// the permissions of the user who started the job, on every page.
//
// - listAllUnderPrefix: server-side folder expansion.
// - bulkZipDownloadUrl: a same-origin URL for `<a href download>`; the
//   server streams the archive.
// - searchObjects: one budgeted request of a key search.
// =============================================================================
import { BASE, adminJson, adminRequestUnlessBusy, type Busy } from './core';
import type { MaintenanceJobView } from '../maintenanceStatus';

/** The kinds that `POST /api/admin/jobs` starts (a rule runs with run-now). */
export type StartJobKind =
  | 'delete'
  | 'copy'
  | 'move'
  | 'reencrypt'
  | 'backfill-metadata'
  | 'migrate'
  | 'verify'
  | 'scan';

/** The answer of `POST /api/admin/jobs`. */
export interface JobStarted {
  job_id: number;
  /** The id of the job in the jobs API (`maintenance:<job_id>`). */
  id: string;
  /** A delayed job (delete with `delay_secs`) does not run before this time, unix seconds. */
  not_before?: number;
  /** The answer names the job that an earlier start with this `request_id` made (200). */
  repeat?: boolean;
}

/** THE start request of every job kind. `via` names the file browser as the origin of its own jobs. */
export function startJobRequest(kind: StartJobKind, params: unknown): { kind: StartJobKind; params: unknown; via?: 'file-browser' } {
  return kind === 'delete' || kind === 'copy' || kind === 'move' ? { kind, params, via: 'file-browser' } : { kind, params };
}

export const JOBS_START_PATH = '/api/admin/jobs';

interface TransferItemRequest {
  source_key: string;
  /** Suffix appended to dest_prefix to form the destination key. */
  relative: string;
  /** This item may replace an object at its destination, also with `no_overwrite`. */
  replace?: boolean;
}

export interface TransferJobRequest {
  source_bucket: string;
  dest_bucket: string;
  dest_prefix: string;
  items: TransferItemRequest[];
  /**
   * Write no destination key that holds an object, except for the items
   * with `replace`. The server judges each item under the destination's
   * write lock; a move keeps the source of an item it left out.
   */
  no_overwrite?: boolean;
}

/** Start a copy or move job of `req.items` (at most 10,000). */
export async function startTransferJob(action: 'copy' | 'move', req: TransferJobRequest): Promise<JobStarted> {
  return adminJson(JOBS_START_PATH, {
    method: 'POST',
    body: startJobRequest(action, req),
    context: action === 'copy' ? 'Start copy' : 'Start move',
  });
}

/** One failed item of a bulk job: `key` = the source, `detail` = the destination (copy, move). */
interface BulkJobFailure {
  key: string;
  detail: string | null;
  error: string;
}

/** A bulk job of this session and its first failures (at most 100). */
export interface BulkJob {
  job: MaintenanceJobView;
  failures: BulkJobFailure[];
}

export async function getBulkJob(id: number): Promise<BulkJob> {
  return adminJson(`/api/admin/objects/jobs/${id}`, { context: 'Job progress' });
}

interface DeleteJobRequest {
  bucket: string;
  /** Folders (each ends with `/`): everything under each is deleted. */
  prefixes: string[];
  /** Objects selected directly. */
  keys: string[];
  /** The browser's count of the objects to delete: the job's total until it has done more. */
  expected: number;
  /** Wait this long (at most 60 s) before the job runs, so that a cancel can undo it. */
  delay_secs?: number;
  /** The ETag seen for some of `keys`: such a key goes only while its object still has it. */
  etags?: Record<string, string>;
  /** The LastModified seen (unix ms) for some of `keys`: with the ETag it names the version that may go. */
  modified?: Record<string, number>;
  /** A random id of this press: a repeated start with it gets the job of the first start. */
  request_id?: string;
}

/**
 * Start a delete job: the server deletes the folders and objects with the
 * session's permissions, page by page. Closing the tab does not stop it;
 * the bucket's status (`getBucketMaintenance`) shows its progress.
 */
export async function startDeleteJob(req: DeleteJobRequest): Promise<JobStarted> {
  return adminJson(JOBS_START_PATH, { method: 'POST', body: startJobRequest('delete', req), context: 'Start delete' });
}

/** Cancel a delete, copy or move job: the work done before it stops stays done. */
export async function cancelBulkJob(id: number): Promise<{ status: string }> {
  return adminJson(`/api/admin/objects/jobs/${id}/cancel`, { method: 'POST', context: 'Cancel job' });
}

interface ListAllResponse {
  keys: string[];
  truncated: boolean;
  /** With `truncated`: the key the next page starts after. */
  next_start_after?: string;
}

/**
 * One page (at most 10,000 keys) of the absolute keys under `prefix`, after
 * `startAfter`. Server-side equivalent of the previous browser-side
 * `listAllKeys`. Callers go through `expandSelection` (bulkSelection.ts),
 * which reads every page of a folder.
 * For a user without admin rights the server lists only the visible keys,
 * and a folder of too many hidden keys answers 400 (an ApiError).
 */
export async function listAllUnderPrefix(
  bucket: string,
  prefix: string,
  startAfter?: string,
): Promise<ListAllResponse> {
  if (!prefix) throw new Error('listAllUnderPrefix: prefix must be non-empty');
  const qs = new URLSearchParams({ bucket, prefix });
  if (startAfter !== undefined) qs.set('start_after', startAfter);
  return adminJson(`/api/admin/objects/list?${qs.toString()}`, { context: 'List under prefix' });
}

/** One key that `searchObjects` found, as the listing gives it. */
export interface SearchMatch {
  key: string;
  /** The stored size (an object stored as a delta lists the size of its delta). */
  size: number;
  last_modified: string;
}

/** One response of `GET /api/admin/objects/search`. */
export interface SearchResponse {
  matches: SearchMatch[];
  /** Keys this sign-in may see that the request read. */
  scanned: number;
  /** Where the next request goes on; null when `complete`. */
  cursor: string | null;
  complete: boolean;
}

/**
 * One request of a key search: keys under `prefix` (subfolders included)
 * whose name after the prefix holds `q`, case ignored. The server reads at
 * most 20,000 keys or about 2 s per request; follow `cursor` until
 * `complete`. A response with no match is not the end of the search.
 */
export async function searchObjects(
  bucket: string,
  prefix: string,
  q: string,
  cursor: string | null,
  signal?: AbortSignal,
): Promise<SearchResponse | Busy> {
  const qs = new URLSearchParams({ bucket, prefix, q });
  if (cursor) qs.set('cursor', cursor);
  // A 429 means this session runs two searches already.
  const res = await adminRequestUnlessBusy(`/api/admin/objects/search?${qs.toString()}`, { context: 'Search keys', signal });
  return 'busy' in res ? res : ((await res.json()) as SearchResponse);
}

/** The deepest folder (`a/b/`) that every key is under, or `''`. */
function sharedFolder(keys: string[]): string {
  let folder = keys.length ? keys[0].slice(0, keys[0].lastIndexOf('/') + 1) : '';
  for (const key of keys) {
    while (folder && !key.startsWith(folder)) {
      folder = folder.slice(0, folder.slice(0, -1).lastIndexOf('/') + 1);
    }
  }
  return folder;
}

/**
 * Build the same-origin URL for a server-streamed zip download of `keys`
 * in `bucket`. Used by the browser as an `<a href download>` target — no
 * JS-side body assembly. The bucket and the shared folder go once, and
 * the keys below that folder as a JSON array (a key may contain a comma).
 * That fits more keys in one URL than a list of full `bucket/key` names
 * (review A12). A session of the file browser is required when the URL is
 * fetched.
 */
export function bulkZipDownloadUrl(bucket: string, keys: string[]): string {
  const prefix = sharedFolder(keys);
  const qs = new URLSearchParams({
    bucket,
    prefix,
    keys: JSON.stringify(keys.map((k) => k.slice(prefix.length))),
  });
  return `${BASE}/api/admin/objects/zip?${qs.toString()}`;
}
