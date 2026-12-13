import { useCallback, useEffect, useRef, useState } from 'react';
import { cancelBulkJob, getBulkJob, startDeleteJob } from '../adminApi';
import { ApiError } from '../errorHandling';
import type { ToastMessage } from '../kit/logic';
import {
  UNDO_DELAY_SECS, deletedTitle, notSentTitle, resultTitle, sendFailure, settled, undoFailedTitle, undoTitle, type UndoResult,
} from './delayedDelete';

/** One object to delete, with the ETag the listing showed. */
export interface DeleteTarget {
  key: string;
  etag?: string;
}

interface Options {
  toast: (t: ToastMessage) => void;
  /** Read the folder again (the listing shows what the server holds). */
  refresh: () => void;
  onSignIn: () => void;
}

/** How long after `not_before` the first look at the job waits, and between looks. */
const LOOK_MS = 1_000;
/** Looks at a job before its outcome counts as unknown. */
const MAX_LOOKS = 120;

const idOf = (bucket: string, key: string) => `${bucket}\u0000${key}`;
const time = (ms: number) => new Date(ms).toLocaleTimeString();
const pause = (ms: number) => new Promise((r) => window.setTimeout(r, ms));

/**
 * A delete with Undo: a server delete job that waits UNDO_DELAY_SECS. The rows
 * leave the list at once (`isHidden`) and come back on Undo; the toast's Undo
 * cancels the job. Nothing is sent when the page closes: the server job runs anyway.
 */
export function useDelayedDelete({ toast, refresh, onSignIn }: Options) {
  // Rows out of the list: `wait` while the job waits or runs, `done` until the next listing.
  const [hidden, setHidden] = useState<ReadonlyMap<string, 'wait' | 'done'>>(new Map());
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const mark = useCallback((ids: string[], state: 'wait' | 'done' | null) => {
    setHidden((prev) => {
      const next = new Map(prev);
      for (const id of ids) {
        if (state) next.set(id, state);
        else next.delete(id);
      }
      return next;
    });
  }, []);

  /** A new listing shows the server's truth: the rows of ended jobs need no hiding. */
  const listingChanged = useCallback(() => {
    setHidden((prev) => ([...prev.values()].includes('done') ? new Map([...prev].filter(([, s]) => s === 'wait')) : prev));
  }, []);

  /** Follow a job to its end; the listing is read again then. */
  const follow = useCallback(
    async (jobId: number, ids: string[], from: number) => {
      await pause(Math.max(0, from - Date.now()) + LOOK_MS);
      for (let look = 0; look < MAX_LOOKS && alive.current; look++) {
        try {
          const { job } = await getBulkJob(jobId);
          if (settled(job.status)) {
            // A cancelled job: the Undo that cancelled it brings the rows back.
            if (alive.current && job.status !== 'cancelled') {
              mark(ids, 'done');
              refresh();
            }
            return job;
          }
        } catch {
          // A failed look: the next one tries again; the last one says the outcome is unknown.
        }
        await pause(LOOK_MS);
      }
      if (alive.current) {
        mark(ids, 'done');
        refresh();
        toast({ title: 'The outcome of the delete is unknown; the list shows what the server holds' });
      }
      return null;
    },
    [mark, refresh, toast],
  );

  const undo = useCallback(
    async (jobId: number, ids: string[], notBeforeMs: number) => {
      let result: UndoResult;
      try {
        const { status } = await cancelBulkJob(jobId);
        if (status === 'cancelled') result = { kind: 'undone' };
        else {
          const job = await follow(jobId, ids, Date.now());
          result = { kind: 'late', deleted: job?.objects_done ?? 0 };
        }
      } catch (e) {
        if (e instanceof ApiError && e.status === 409) result = { kind: 'ran' };
        else {
          const kind = sendFailure(e, navigator.onLine);
          const before = Date.now() < notBeforeMs;
          toast({
            title: undoFailedTitle(kind, e, notBeforeMs, Date.now(), time(notBeforeMs)),
            action:
              kind === 'expired'
                ? { label: 'Sign In…', onAction: onSignIn }
                : before
                  ? { label: 'Retry', onAction: () => void undo(jobId, ids, notBeforeMs), undo: true }
                  : undefined,
            until: before && kind !== 'expired' ? notBeforeMs : undefined,
          });
          return;
        }
      }
      if (result.kind === 'undone') mark(ids, null);
      else {
        mark(ids, 'done');
        refresh();
      }
      toast({ title: undoTitle(result) });
    },
    [follow, mark, refresh, toast, onSignIn],
  );

  /** Delete `targets` of `bucket` with Undo. Resolves once the job started, or did not. */
  const start = useCallback(
    async (bucket: string, targets: DeleteTarget[]): Promise<boolean> => {
      const ids = targets.map((t) => idOf(bucket, t.key));
      mark(ids, 'wait');
      const etags: Record<string, string> = {};
      for (const t of targets) if (t.etag) etags[t.key] = t.etag;
      // The server runs the job UNDO_DELAY_SECS after it got the start, so this clock's deadline is never late.
      const deadline = Date.now() + UNDO_DELAY_SECS * 1000;
      try {
        const started = await startDeleteJob({
          bucket,
          prefixes: [],
          keys: targets.map((t) => t.key),
          expected: targets.length,
          delay_secs: UNDO_DELAY_SECS,
          etags,
        });
        // An older server ignores the delay: then there is nothing to undo.
        const delayed = started.not_before !== undefined;
        toast({
          title: deletedTitle(targets.length),
          action: delayed ? { label: 'Undo', onAction: () => void undo(started.job_id, ids, deadline), undo: true } : undefined,
          until: delayed ? deadline : undefined,
        });
        void follow(started.job_id, ids, deadline).then((job) => {
          const words = job && job.status !== 'cancelled' ? resultTitle(job, targets.length) : null;
          if (words && alive.current) toast({ title: words });
        });
        return true;
      } catch (e) {
        const kind = sendFailure(e, navigator.onLine);
        if (kind === 'unknown') {
          mark(ids, 'done');
          refresh();
        } else mark(ids, null);
        toast({
          title: notSentTitle(kind, e),
          action: kind === 'expired' ? { label: 'Sign In…', onAction: onSignIn } : { label: 'Retry', onAction: () => void start(bucket, targets) },
        });
        return false;
      }
    },
    [mark, follow, undo, refresh, toast, onSignIn],
  );

  const isHidden = useCallback((bucket: string, key: string) => hidden.has(idOf(bucket, key)), [hidden]);
  return { start, isHidden, listingChanged };
}
