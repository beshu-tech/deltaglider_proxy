/**
 * The "scan these buckets one after another" queue of the dashboard card
 * and the analytics page (review A10, C5). Pure: `useBucketScanQueue` runs
 * the side effects (start the scan job, poll its status, cancel it).
 *
 * Rules:
 *  - the end of a scan of a bucket that is not the head (a late answer
 *    for a stopped scan) changes nothing;
 *  - the end of the head's scan moves to the next bucket, and an error
 *    becomes the notice;
 *  - a status that cannot be read stops the queue: the scan may still
 *    run, and a second scan must not start beside it;
 *  - a start that fails moves to the next bucket, with a notice.
 */
import type { BucketScanRun } from './adminApi/bucketScan';
import { isActiveJobStatus } from './jobsView';
import { noun } from './utils';

export interface ScanQueueState {
  /** The buckets still to scan; the head is the one that runs. */
  queue: string[];
  /** Why the last scan did not complete, for the operator. */
  notice: string | null;
}

export type ScanQueueEvent =
  | { type: 'replace'; buckets: string[] }
  | { type: 'append'; bucket: string }
  | { type: 'seed'; buckets: string[] }
  | { type: 'ended'; bucket: string; error: string | null }
  | { type: 'statusLost'; bucket: string }
  | { type: 'startFailed'; bucket: string; error: string }
  | { type: 'stop' }
  | { type: 'stopOne'; bucket: string };

export const initialScanQueue: ScanQueueState = { queue: [], notice: null };

export function scanQueueReducer(state: ScanQueueState, event: ScanQueueEvent): ScanQueueState {
  const head = state.queue[0];
  switch (event.type) {
    case 'replace':
      return { queue: [...event.buckets], notice: null };
    case 'append':
      return state.queue.includes(event.bucket)
        ? state
        : { ...state, queue: [...state.queue, event.bucket] };
    case 'seed':
      return state.queue.length > 0 ? state : { ...state, queue: [...event.buckets] };
    case 'ended':
      if (event.bucket !== head) return state;
      return {
        queue: state.queue.slice(1),
        notice: event.error ? `The scan of ${event.bucket} did not complete: ${event.error}` : state.notice,
      };
    case 'statusLost':
      if (event.bucket !== head) return state;
      return {
        queue: [],
        notice: `The status of the scan of ${event.bucket} could not be read. The scan can still run; its result shows when it ends.`,
      };
    case 'startFailed':
      if (event.bucket !== head) return state;
      return {
        queue: state.queue.slice(1),
        notice: `The scan of ${event.bucket} did not start: ${event.error}`,
      };
    case 'stop':
      return { queue: [], notice: null };
    case 'stopOne':
      return { ...state, queue: state.queue.filter((b) => b !== event.bucket) };
  }
}

/**
 * THE call to action that scans the buckets with no scan yet: "Scan all
 * buckets" when none has one, else "Scan N more buckets". "Re-scan all" is a
 * separate action, offered only once a scan exists.
 */
export function scanCallToAction(unscanned: number, total: number): string {
  if (unscanned >= total) return total === 1 ? 'Scan the bucket' : 'Scan all buckets';
  return `Scan ${unscanned} more ${noun(unscanned, 'bucket')}`;
}

/**
 * How the scan run `run` ended: `undefined` while it is active, `null` when
 * it completed, else why it did not.
 */
export function scanRunEnd(run: BucketScanRun): string | null | undefined {
  if (isActiveJobStatus(run.status)) return undefined;
  if (run.status === 'completed') return null;
  if (run.status === 'cancelled') return 'the scan was cancelled';
  return run.note ?? `the scan ended as ${run.status}`;
}
