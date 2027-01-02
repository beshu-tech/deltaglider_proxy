/**
 * The words of a bulk delete: its confirmation and its start message.
 *
 * React-free so the node unit project tests it — see
 * src/__tests__/bulkDelete.test.ts. The browser counts the selection,
 * asks, then starts a server job (useS3Browser.bulkDelete); the bucket's
 * status shows the job (BulkJobsBanner).
 */
import { count } from './bulkBatches';
import type { BulkJob } from './adminApi/bulkObjects';
import { isFinalJobRead } from './errorHandling';
import { bulkFailureSentence } from './failureReason';
import { DELETE_OUTCOME_UNKNOWN, deletedTitle, resultTitle, settled } from './next/delayedDelete';
import type { RowId } from './rowKey';
import { noun } from './utils';

/** What a delete is about to remove, counted before the confirmation. */
export interface DeletePlanSummary {
  /** Objects to delete: the selected objects plus everything inside the selected folders. */
  objects: number;
  /** Selected folders. */
  folders: number;
  /** Selected objects outside the folders. */
  files: number;
}

/** What a delete question names: the one row, or the first rows and a count of the rest. */
export function deleteTarget(ids: readonly RowId[], bucket?: string): { kind: string; name: string } {
  const path = (id: RowId) => {
    const p = id.kind === 'folder' ? id.prefix : id.key;
    return bucket ? `${bucket}/${p}` : p;
  };
  if (ids.length === 1) return { kind: ids[0].kind === 'folder' ? 'Folder' : 'Object', name: path(ids[0]) };
  const shown = ids.slice(0, 3).map(path);
  const rest = ids.length - shown.length;
  const name = rest > 0 ? `${shown.join(', ')} and ${rest} more` : `${shown.slice(0, -1).join(', ')} and ${shown[shown.length - 1]}`;
  return { kind: 'Selection', name };
}

/** From this many objects the confirmation explains how a long delete runs. */
const LARGE_DELETE_OBJECTS = 10_000;

/**
 * The words of the delete confirmation, shown after the selection is
 * counted: the exact number of objects, what the selection holds, and for a
 * large delete how it runs and how it stops.
 */
export function bulkDeleteConfirm(s: DeletePlanSummary, target?: { kind: string; name: string }): { title: string; target?: string; body: string[]; okText: string } {
  const objects = `${count(s.objects)} ${noun(s.objects, 'object')}`;
  const parts = [
    s.folders > 0 ? `${count(s.folders)} ${noun(s.folders, 'folder')}` : '',
    s.files > 0 ? `${count(s.files)} ${noun(s.files, 'object')}` : '',
  ].filter(Boolean);
  const body =
    s.folders > 0
      ? [`You selected ${parts.join(' and ')}. With everything inside the ${noun(s.folders, 'folder')}, that is ${objects}. This cannot be undone.`]
      : [`This cannot be undone.`];
  if (s.objects >= LARGE_DELETE_OBJECTS) {
    body.push(
      `A delete this large can take several minutes. It runs on the server, so you can close this tab. The bucket shows how far it got.`,
      `Cancel stops it after the page in flight. Objects deleted before that stay deleted.`,
    );
  }
  return {
    title: `Delete ${objects} permanently?`,
    ...(target ? { target: `${target.kind} ${target.name}` } : {}),
    body,
    okText: s.objects >= LARGE_DELETE_OBJECTS ? `Delete ${objects}` : 'Delete',
  };
}

/** How a delete started from the browser ended on the browser's side. */
export interface DeleteJobOutcome {
  /** Objects counted for the delete. */
  total: number;
  /** The user stopped it before it started (at the count or the confirmation). */
  cancelled: boolean;
  /** Always 0: the job reports its failures in the bucket status. */
  failed: number;
  /** The server job that deletes, when one started. */
  jobId?: number;
}

/** The message after a delete was started, or not; null after the user
 *  cancelled the confirmation: the closed dialog says it (UX harvest D19). */
export function deleteJobMessage(o: DeleteJobOutcome): { type: 'info'; text: string } | null {
  if (o.cancelled) return null;
  if (o.total === 0 || o.jobId === undefined) return { type: 'info', text: 'Nothing to delete.' };
  // A started job is progress, not a result: never the success green.
  return {
    type: 'info',
    text: `Deleting ${count(o.total)} ${noun(o.total, 'object')} on the server. You can close this tab: the bucket shows the progress.`,
  };
}

/** The job API that `followDeleteJob` reads (a test passes its own). */
export interface DeleteJobApi {
  get: (id: number) => Promise<BulkJob>;
  wait: (ms: number) => Promise<void>;
}

/** Reads of a started delete job before the browser stops following it (about 10 minutes). */
const FOLLOW_LOOKS = 600;
/** How long reads may keep failing (a gateway error, no answer) before the outcome counts as unknown. */
const FOLLOW_FAILURE_WINDOW_MS = 60_000;
/** The longest pause between two reads while they fail. */
const FOLLOW_MAX_BACKOFF_MS = 10_000;

/**
 * Follow a started delete job to its end and say how it ended, with the same
 * sentence as the next UI (`resultTitle`): the count that failed, then why.
 * A 401, 403 or 404 on a read ends the follow with the "outcome is unknown" warning at once;
 * other failed reads wait longer each time, and the warning comes after about a minute of them. Null when the looks ran out: the list shows what the server holds.
 */
export async function followDeleteJob(
  jobId: number,
  total: number,
  api: DeleteJobApi,
  { pollMs = 1000, looks = FOLLOW_LOOKS }: { pollMs?: number; looks?: number } = {},
): Promise<{ type: 'success' | 'warning'; text: string } | null> {
  let failedReads = 0;
  let failingMs = 0;
  for (let look = 0; look < looks; look++) {
    const pause = failedReads === 0 ? pollMs : Math.min(pollMs * 2 ** failedReads, FOLLOW_MAX_BACKOFF_MS);
    await api.wait(pause);
    if (failedReads > 0) failingMs += pause;
    let view: BulkJob;
    try {
      view = await api.get(jobId);
      failedReads = 0;
      failingMs = 0;
    } catch (e) {
      failedReads++;
      if (isFinalJobRead(e) || failingMs >= FOLLOW_FAILURE_WINDOW_MS) return { type: 'warning', text: DELETE_OUTCOME_UNKNOWN };
      continue;
    }
    if (!settled(view.job.status)) continue;
    const { job, failures } = view;
    if (job.status === 'cancelled') return { type: 'warning', text: `Delete stopped. ${count(job.objects_done)} of ${count(total)} ${noun(total, 'object')} deleted.` };
    const reason = job.objects_failed > 0 ? bulkFailureSentence(failures) : null;
    const text = resultTitle({ ...job, reason }, total);
    return text === null ? { type: 'success', text: deletedTitle(total) } : { type: 'warning', text };
  }
  return null;
}
