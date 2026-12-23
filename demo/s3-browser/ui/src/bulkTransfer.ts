/**
 * Bulk copy and move as one server job, and the words the browser shows
 * after one.
 *
 * React-free and fetch-free (the job API is injected) so the node unit
 * project tests it — see src/__tests__/bulkTransfer.test.ts. The hook
 * (useBulkActions) owns the run; BulkActionBar shows it.
 */
import { UNIT, count, keepFailures } from './bulkBatches';
import type { BulkAction } from './bulkBatches';
import type { ExpandedItem } from './bulkSelection';
import type { BulkJob, JobStarted, TransferJobRequest } from './adminApi/bulkObjects';
import { objectFailureSentence } from './failureReason';
import { noun } from './utils';

type TransferAction = Extract<BulkAction, 'copy' | 'move'>;

interface TransferFailure {
  source_key: string;
  dest_key: string;
  error: string;
}

export interface BulkTransferOutcome {
  action: TransferAction;
  /** Objects the run set out to copy or move. */
  total: number;
  /** Copies made. */
  succeeded: number;
  failed: number;
  /** Move: sources removed (an object moved). Copy: 0. */
  deleted: number;
  /** Move: items that already were at their destination (absent = 0). */
  inPlace?: number;
  failures: TransferFailure[];
  /** The user stopped the job; the items it did not reach were not copied. */
  cancelled: boolean;
  /** Items the server left out because an object already existed at the destination (part of `total`; absent = 0). */
  skipped?: number;
}

interface TransferProgress {
  /** Items the job finished so far. */
  done: number;
  /** Objects copied (copy) or moved (move) so far. */
  went: number;
}

/** The job API that `runTransferJob` drives (`adminApi/bulkObjects`). */
export interface TransferJobApi {
  start: (action: TransferAction, req: TransferJobRequest) => Promise<JobStarted>;
  get: (id: number) => Promise<BulkJob>;
  cancel: (id: number) => Promise<unknown>;
  /** Pause between two reads of the job. */
  wait: (ms: number) => Promise<void>;
}

const SETTLED = new Set(['completed', 'failed', 'cancelled']);

/** The outcome that a job view reports. */
function transferOutcomeOf(action: TransferAction, total: number, { job, failures }: BulkJob): BulkTransferOutcome {
  const outcome: BulkTransferOutcome = {
    action,
    total,
    succeeded: job.objects_done,
    failed: job.objects_failed,
    deleted: action === 'move' ? (job.objects_deleted ?? 0) : 0,
    failures: [],
    cancelled: job.status === 'cancelled',
  };
  if (action === 'move' && job.objects_in_place) outcome.inPlace = job.objects_in_place;
  if (job.objects_skipped) outcome.skipped = job.objects_skipped;
  keepFailures(
    outcome.failures,
    failures.map((f) => ({ source_key: f.key, dest_key: f.detail ?? '', error: f.error })),
  );
  return outcome;
}

/**
 * Copy or move `items` as ONE server job and follow it to its end. Every
 * item goes with `no_overwrite`; an item in `replace` may replace the object
 * at its destination. An abort asks the server to cancel the job, which
 * stops after the page in flight. A move deletes the sources of a page only
 * when every copy of that page landed. A job that failed with no failed
 * item (its user lost the rights, for example) rejects.
 */
export async function runTransferJob(
  action: TransferAction,
  items: ExpandedItem[],
  target: { sourceBucket: string; destBucket: string; destPrefix: string },
  replace: Set<string>,
  api: TransferJobApi,
  { signal, onProgress, pollMs = 1000 }: { signal?: AbortSignal; onProgress?: (p: TransferProgress) => void; pollMs?: number } = {},
): Promise<BulkTransferOutcome> {
  const { job_id } = await api.start(action, {
    source_bucket: target.sourceBucket,
    dest_bucket: target.destBucket,
    dest_prefix: target.destPrefix,
    items: items.map(({ source, relative }) =>
      replace.has(source) ? { source_key: source, relative, replace: true } : { source_key: source, relative },
    ),
    no_overwrite: true,
  });
  let cancelAsked = false;
  for (;;) {
    if (signal?.aborted && !cancelAsked) {
      cancelAsked = true;
      await api.cancel(job_id);
    }
    const view = await api.get(job_id);
    const outcome = transferOutcomeOf(action, items.length, view);
    const { job } = view;
    const done = Math.min(items.length, job.objects_done + job.objects_failed + job.objects_skipped);
    onProgress?.({ done, went: transferred(outcome) });
    if (SETTLED.has(job.status)) {
      if (job.status === 'failed' && outcome.failed === 0) {
        throw new Error(
          `The ${action} job stopped after ${count(transferred(outcome))} of ${count(items.length)} objects. An administrator sees why on the Jobs page.`,
        );
      }
      return outcome;
    }
    await api.wait(pollMs);
  }
}

/** Objects that got where they were sent: copies, or for a move the removed
 *  sources and the items that already were at their destination. */
function transferred(o: Pick<BulkTransferOutcome, 'action' | 'succeeded' | 'deleted' | 'inPlace'>): number {
  return o.action === 'copy' ? o.succeeded : o.deleted + (o.inPlace ?? 0);
}

/**
 * Why the whole plan cannot run, or null. The server checks the same two
 * rules before it starts the job:
 * - two items to one destination key (the second overwrites the first);
 * - in the same bucket, a destination that is another selected object
 *   (it is overwritten before it is copied, and a move then deletes it).
 * Two bucket names that alias one storage still reach only the server's
 * per-request check.
 */
export function transferPlanError(
  items: ExpandedItem[],
  sourceBucket: string,
  destBucket: string,
  destPrefix: string,
): string | null {
  const seen = new Set<string>();
  const doubled = new Set<string>();
  for (const it of items) {
    const dest = destPrefix + it.relative;
    if (seen.has(dest)) doubled.add(dest);
    seen.add(dest);
  }
  if (doubled.size > 0) {
    const [first] = doubled;
    return `${count(doubled.size)} destination ${noun(doubled.size, 'key')} would receive two objects, for example ${first}; narrow the selection.`;
  }
  if (sourceBucket !== destBucket) return null;
  const sources = new Set(items.map((i) => i.source));
  for (const it of items) {
    const dest = destPrefix + it.relative;
    if (dest !== it.source && sources.has(dest)) {
      return `The destination ${dest} is also a selected source, so it would be overwritten before it is copied. Is the destination inside the selection?`;
    }
  }
  return null;
}

/** The message after a copy or move that did not throw. */
export function bulkTransferOutcomeMessage(o: BulkTransferOutcome): { type: 'success' | 'info' | 'warning'; text: string } {
  const shown = transferOutcomeMessage(o);
  const skipped = o.skipped ?? 0;
  if (skipped === 0) return shown;
  // The sources of the skipped items stay, and so do the existing destination objects.
  const text = `${shown.text.replace(/\.$/, '')}. ${count(skipped)} existing ${noun(skipped, UNIT[o.action])} at the destination ${skipped === 1 ? 'was' : 'were'} skipped.`;
  return { ...shown, text };
}

function transferOutcomeMessage(o: BulkTransferOutcome): { type: 'success' | 'info' | 'warning'; text: string } {
  // The items the server skipped were never tried: the report counts the others.
  const attempted = o.total - (o.skipped ?? 0);
  const past = o.action === 'copy' ? 'copied' : 'moved';
  const Verb = o.action === 'copy' ? 'Copy' : 'Move';
  const went = transferred(o);
  const unit = UNIT[o.action];
  const items = `${count(attempted)} ${noun(attempted, unit)}`;
  // A move whose copy succeeded but whose source stayed: a page with a
  // failed copy keeps all its sources.
  // An item already at its destination is not "kept in the source": the
  // move had nothing to do for it.
  const inPlace = o.action === 'move' ? (o.inPlace ?? 0) : 0;
  const kept = o.action === 'move' ? Math.max(0, o.succeeded - o.deleted - inPlace) : 0;
  const inPlaceText =
    inPlace > 0
      ? ` ${count(inPlace)} ${noun(inPlace, unit)} already ${inPlace === 1 ? 'was' : 'were'} at the destination.`
      : '';
  const keptText =
    (kept > 0 ? ` ${count(kept)} copied ${noun(kept, unit)} also ${kept === 1 ? 'stays' : 'stay'} in the source folder.` : '') +
    inPlaceText;
  if (o.cancelled) {
    if (o.succeeded === 0 && o.failed === 0) return { type: 'info', text: `${Verb} cancelled. Nothing was ${past}.` };
    return { type: 'info', text: `${Verb} stopped. ${count(went)} of ${items} ${past}.${keptText}` };
  }
  if (o.failed > 0) {
    const first = o.failures[0];
    const example = first ? `, for example ${first.source_key}: ${objectFailureSentence(first.error).replace(/[.\s]+$/, '')}` : '';
    const why = kept > 0 ? ' A page of objects with a failed copy keeps all its sources.' : '';
    return {
      type: 'warning',
      text: `${count(went)} of ${items} ${past}. ${count(o.failed)} failed${example}.${keptText}${why}`,
    };
  }
  if (attempted === 0) return { type: 'info', text: (o.skipped ?? 0) > 0 ? `Nothing was ${past}.` : `Nothing to ${o.action}.` };
  if (kept > 0) return { type: 'warning', text: `${count(went)} of ${items} ${past}.${keptText}` };
  if (inPlace > 0) return { type: 'info', text: `${count(went)} ${noun(went, unit)} ${past}.${inPlaceText}` };
  return { type: 'success', text: `${count(went)} ${noun(went, unit)} ${past}` };
}
