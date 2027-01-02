import { useCallback, useEffect, useRef, useState } from 'react';
import { bulkFailureSentence } from '../failureReason';
import { cancelBulkJob, getBucketMaintenance, getBulkJob, startDeleteJob } from '../adminApi';
import { ApiError, isNotFoundError } from '../errorHandling';
import type { ToastMessage } from '../kit/logic';
import type { MaintenanceJobView } from '../maintenanceStatus';
import { metaKeyLabel } from '../platform';
import type { S3Object } from '../types';
import {
  UNDO_DELAY_SECS, deletedNothing, deletedTitle, newRequestId, notSentTitle, pendingDeletes, pendingTitle, resultTitle, sendFailure, settled, startedJob,
  reportPlan, undoFailedTitle, undoOutcome, undoTitle, type UndoResult,
} from './delayedDelete';
import { formatClock } from '../dateTime';
import { mayRetry } from './retryOffer';

/** One object to delete, with the version the listing showed. */
export interface DeleteTarget {
  key: string;
  etag?: string;
  /** The listing's LastModified, ISO. */
  lastModified?: string;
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

/** One press of Delete: its request id and the time of the press. */
type Press = { id: string; at: number };

/** A hidden row: `wait` while its job waits or runs (with the version sent), `done` until the next listing. */
type Hidden = { state: 'wait'; etag?: string; modified?: number } | { state: 'done' };

const idOf = (bucket: string, key: string) => `${bucket}\u0000${key}`;
const time = (ms: number) => formatClock(ms);
const pause = (ms: number) => new Promise((r) => window.setTimeout(r, ms));
const modifiedMs = (iso?: string) => {
  const ms = iso ? Date.parse(iso) : NaN;
  return Number.isFinite(ms) ? ms : undefined;
};
const bare = (etag?: string) => (etag ?? '').replace(/^W\//, '').replace(/"/g, '');
const undoHint = () => `${metaKeyLabel()}+Z`;

/**
 * A delete with Undo: a server delete job that waits UNDO_DELAY_SECS. The rows
 * leave the list at once (`isHidden`) and come back on Undo; the toast's Undo
 * cancels the job. Nothing is sent when the page closes: the server job runs anyway.
 */
export function useDelayedDelete({ toast, refresh, onSignIn }: Options) {
  const [hidden, setHidden] = useState<ReadonlyMap<string, Hidden>>(new Map());
  const alive = useRef(true);
  // Jobs this page started or saw end: a pending-delete notice never repeats them.
  const known = useRef(new Set<number>());
  // Jobs seen to end or undone here: their Undo toast never comes back.
  const ended = useRef(new Set<number>());
  /** Jobs whose Undo result the user already read. */
  const told = useRef(new Set<number>());
  // Waiting jobs this page follows: `seen` once the bucket poll listed one, `looking` while it is read.
  const waiting = useRef(new Map<number, { bucket: string; ids: string[]; seen: boolean; looking: boolean; deadline: number }>());
  // Results that wait for another delete's Undo window to close.
  const held = useRef<string[]>([]);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const mark = useCallback((ids: string[], to: Hidden | null | ((id: string) => Hidden)) => {
    setHidden((prev) => {
      const next = new Map(prev);
      for (const id of ids) {
        const value = typeof to === 'function' ? to(id) : to;
        if (value) next.set(id, value);
        else next.delete(id);
      }
      return next;
    });
  }, []);

  /** A job's own toast: never over the Undo toast of another delete that still waits. */
  const say = useCallback(
    (jobId: number, title: string, repeats = false, force = false) => {
      const now = Date.now();
      const liveElsewhere = [...waiting.current].some(([id, w]) => id !== jobId && !ended.current.has(id) && now < w.deadline);
      const plan = reportPlan(held.current, title, { liveElsewhere, repeats, force });
      held.current = plan.held;
      if (plan.show !== null) toast({ title: plan.show });
    },
    [toast],
  );

  /**
   * A new listing shows the server's truth: rows of ended jobs need no hiding, and a waiting
   * row whose object the listing shows as another version (written again) comes back.
   */
  const listingChanged = useCallback((bucket: string, objects: readonly S3Object[]) => {
    setHidden((prev) => {
      let changed = false;
      const next = new Map(prev);
      for (const [id, h] of prev) {
        if (h.state === 'done') {
          next.delete(id);
          changed = true;
        }
      }
      for (const o of objects) {
        const h = next.get(idOf(bucket, o.key));
        if (h?.state !== 'wait') continue;
        const other = (h.etag !== undefined && bare(o.etag) !== bare(h.etag)) || (h.modified !== undefined && modifiedMs(o.lastModified) !== h.modified);
        if (other) {
          next.delete(idOf(bucket, o.key));
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, []);

  /** Follow a job to its end; the listing is read again then. Null when no end was seen. */
  const follow = useCallback(
    async (jobId: number, ids: string[], from: number, quiet = false): Promise<(MaintenanceJobView & { reason?: string | null }) | null> => {
      await pause(Math.max(0, from - Date.now()) + LOOK_MS);
      for (let look = 0; look < MAX_LOOKS && alive.current; look++) {
        try {
          const { job, failures } = await getBulkJob(jobId);
          if (settled(job.status)) {
            known.current.add(jobId);
            ended.current.add(jobId);
            if (alive.current) {
              // A job cancelled before it deleted anything brings its rows back; else the listing decides.
              mark(ids, deletedNothing(job) ? null : { state: 'done' });
              refresh();
            }
            return { ...job, reason: job.objects_failed > 0 ? bulkFailureSentence(failures) : null };
          }
        } catch (e) {
          // A 404: this session may no longer read the job, so no later look sees its end.
          if (isNotFoundError(e)) break;
          // A failed look: the next one tries again; the last one says the outcome is unknown.
        }
        await pause(LOOK_MS);
      }
      if (alive.current) {
        mark(ids, { state: 'done' });
        refresh();
        if (!quiet) say(jobId, 'The outcome of the delete is unknown; the list shows what the server holds');
      }
      return null;
    },
    [mark, refresh, say],
  );

  const undo = useCallback(
    async (jobId: number, ids: string[], notBeforeMs: number) => {
      // A second press (the Undo of a toast that left, Ctrl+Z) after the job ended or was undone does nothing.
      if (ended.current.has(jobId)) return;
      let result: UndoResult;
      try {
        const { status } = await cancelBulkJob(jobId);
        ended.current.add(jobId);
        if (status === 'cancelled') result = { kind: 'undone' };
        else {
          // `cancelling`: the job runs; its end says how many objects went.
          const job = await follow(jobId, ids, Date.now(), true);
          result = job ? { kind: 'late', deleted: job.objects_done } : { kind: 'unknown' };
        }
      } catch (e) {
        const kind = sendFailure(e, navigator.onLine);
        const conflict = e instanceof ApiError && e.status === 409;
        // A 409 (ended, or cancelled elsewhere) or no answer: the job says what really happened.
        let seen = conflict || kind === 'unknown' ? await getBulkJob(jobId).then((r) => undoOutcome(r.job), () => null) : 'waiting';
        // No answer and no read before the deadline: the job may still wait, so Retry stays. After it, nobody knows.
        if (seen === null && !conflict && Date.now() < notBeforeMs) seen = 'waiting';
        if (seen === 'running') {
          const job = await follow(jobId, ids, Date.now(), true);
          seen = job ? undoOutcome(job) : null;
        }
        if (seen === null || seen === 'running' || (conflict && seen === 'waiting')) result = { kind: 'unknown' };
        else if (seen !== 'waiting') {
          ended.current.add(jobId);
          result = seen;
        } else {
          const before = Date.now() < notBeforeMs;
          toast({
            title: undoFailedTitle(kind, e, notBeforeMs, Date.now(), time(notBeforeMs)),
            action:
              kind === 'expired'
                ? { label: 'Sign In…', onAction: onSignIn }
                : before && mayRetry(e)
                  ? { label: 'Retry', onAction: () => void undo(jobId, ids, notBeforeMs), undo: true, hint: undoHint() }
                  : undefined,
            until: before && kind !== 'expired' ? notBeforeMs : undefined,
          });
          return;
        }
      }
      if (result.kind === 'undone' || (result.kind === 'late' && result.deleted === 0)) mark(ids, null);
      else {
        mark(ids, { state: 'done' });
        refresh();
      }
      told.current.add(jobId);
      say(jobId, undoTitle(result), false, true);
    },
    [follow, mark, refresh, say, toast, onSignIn],
  );

  /**
   * The Undo toast of a waiting job. When another toast took its place, the server's list of
   * this session's waiting deletes decides, after that toast left, whether the notice comes back.
   */
  const undoToast = useCallback(
    (bucket: string, jobId: number, ids: string[], n: number, deadline: number, title: string): ToastMessage => {
      const comeBack = async () => {
        if (ended.current.has(jobId)) return;
        const bulk = await getBucketMaintenance(bucket)
          .then((s) => s.bulk ?? [])
          .catch(() => []);
        const job = pendingDeletes(bulk, Math.floor(Date.now() / 1000)).find((j) => j.id === jobId);
        if (!job || !alive.current || ended.current.has(jobId)) return;
        const until = job.not_before! * 1000;
        const count = job.objects_total ?? n;
        const again = count > 0 ? pendingTitle(count, time(until)) : `A delete you started runs at ${time(until)}`;
        toast(undoToast(bucket, jobId, ids, count, until, again));
      };
      return {
        title,
        action: { label: 'Undo', onAction: () => void undo(jobId, ids, deadline), undo: true, hint: undoHint() },
        until: deadline,
        holdUntil: deadline,
        resume: () => void comeBack(),
      };
    },
    [toast, undo],
  );

  /** The Undo toast of a waiting job, then its result when it ends. */
  const track = useCallback(
    (bucket: string, jobId: number, ids: string[], n: number, deadline: number, title: string, said: boolean) => {
      known.current.add(jobId);
      waiting.current.set(jobId, { bucket, ids, seen: false, looking: false, deadline });
      // A start that answered after the delay has nothing left to undo: only the result shows.
      const shown = Date.now() < deadline;
      if (shown) toast(undoToast(bucket, jobId, ids, n, deadline, title));
      void follow(jobId, ids, deadline).then((job) => {
        waiting.current.delete(jobId);
        // Always a result: it also replaces an Undo toast that focus kept past the deadline.
        if (!job || !alive.current) return;
        // A cancel whose answer was lost did land: say so, unless the Undo already did.
        if (job.status === 'cancelled') {
          if (!told.current.has(jobId)) say(jobId, undoTitle({ kind: 'late', deleted: job.objects_done }));
          return;
        }
        const total = n || (job.objects_total ?? job.objects_done);
        const problem = resultTitle(job, total);
        // The first toast said "deleted": a plain result only closes it.
        say(jobId, problem ?? deletedTitle(total), problem === null && said && shown);
      });
    },
    [toast, undoToast, follow, say],
  );

  /**
   * Delete `targets` of `bucket` with Undo. Resolves once the job started, or did not. A Retry of a start that may
   * have reached the server sends the same `press`: the server answers its first job, whose deadline is the first press's.
   */
  const start = useCallback(
    async (bucket: string, targets: DeleteTarget[], press: Press = { id: newRequestId(), at: Date.now() }): Promise<boolean> => {
      const ids = targets.map((t) => idOf(bucket, t.key));
      const etags: Record<string, string> = {};
      const modified: Record<string, number> = {};
      for (const t of targets) {
        if (t.etag) etags[t.key] = t.etag;
        const ms = modifiedMs(t.lastModified);
        if (ms !== undefined) modified[t.key] = ms;
      }
      const byId = new Map(targets.map((t) => [idOf(bucket, t.key), t]));
      mark(ids, (id) => ({ state: 'wait', etag: byId.get(id)?.etag, modified: modifiedMs(byId.get(id)?.lastModified) }));
      // The server runs a job UNDO_DELAY_SECS after it got its start, so this clock's deadline is never late:
      // a new job counts from this request, a repeat from the first press.
      const sent = Date.now();
      let deadline = press.at + UNDO_DELAY_SECS * 1000;
      try {
        const started = await startDeleteJob({
          bucket,
          prefixes: [],
          keys: targets.map((t) => t.key),
          expected: targets.length,
          delay_secs: UNDO_DELAY_SECS,
          etags,
          modified,
          request_id: press.id,
        });
        if (!started.repeat) deadline = sent + UNDO_DELAY_SECS * 1000;
        if (started.not_before === undefined) {
          // The job no longer waits (or the server ignores the delay): its end says what happened.
          known.current.add(started.job_id);
          const n = targets.length;
          void follow(started.job_id, ids, Date.now()).then((job) => {
            if (!job || !alive.current) return;
            say(started.job_id, job.status === 'cancelled' ? undoTitle({ kind: 'late', deleted: job.objects_done }) : (resultTitle(job, n) ?? deletedTitle(n)));
          });
        } else track(bucket, started.job_id, ids, targets.length, deadline, deletedTitle(targets.length), true);
        return true;
      } catch (e) {
        const kind = sendFailure(e, navigator.onLine);
        if (kind === 'unknown') {
          // No verdict: the server may hold the job. Only this press's request id finds it.
          const found = await getBucketMaintenance(bucket)
            .then(({ bulk }) => startedJob(bulk ?? [], press.id))
            .catch(() => null);
          if (found) {
            track(bucket, found.id, ids, targets.length, deadline, deletedTitle(targets.length), true);
            return true;
          }
          mark(ids, { state: 'done' });
          refresh();
        } else mark(ids, null);
        toast({
          title: notSentTitle(kind, e),
          action: kind === 'expired' ? { label: 'Sign In…', onAction: onSignIn } : mayRetry(e) ? { label: 'Retry', onAction: () => void start(bucket, targets, kind === 'refused' ? undefined : press) } : undefined,
        });
        return false;
      }
    },
    [mark, follow, track, say, refresh, toast, onSignIn],
  );

  /**
   * A followed job that left the bucket poll before its end: one read; rows of a job cancelled elsewhere come back now.
   * Any other status leaves the rows to `follow`.
   */
  const lookAtGone = useCallback(
    (bucket: string, jobs: readonly MaintenanceJobView[]) => {
      const listed = new Set(jobs.map((j) => j.id));
      for (const [id, w] of waiting.current) {
        if (w.bucket !== bucket || ended.current.has(id)) continue;
        if (listed.has(id)) w.seen = true;
        if (listed.has(id) || !w.seen || w.looking) continue;
        w.looking = true;
        void getBulkJob(id)
          .then(({ job }) => {
            if (job.status !== 'cancelled' || ended.current.has(id) || !alive.current) return;
            ended.current.add(id);
            if (deletedNothing(job)) mark(w.ids, null);
            else {
              mark(w.ids, { state: 'done' });
              refresh();
            }
          }, () => {})
          .finally(() => {
            w.looking = false;
            w.seen = false;
          });
      }
    },
    [mark, refresh],
  );

  /**
   * The bucket's jobs that this session may see (the bucket status poll): its own delete that still waits and that
   * this page does not follow (a reload, another tab) gets a notice with Undo, because its rows show.
   */
  const announcePending = useCallback(
    (bucket: string, jobs: readonly MaintenanceJobView[]) => {
      lookAtGone(bucket, jobs);
      const pending = pendingDeletes(jobs, Math.floor(Date.now() / 1000)).filter((j) => !known.current.has(j.id));
      if (pending.length === 0) return;
      const job = pending[0];
      const deadline = job.not_before! * 1000;
      const n = job.objects_total ?? 0;
      track(job.bucket, job.id, [], n, deadline, n > 0 ? pendingTitle(n, time(deadline)) : `A delete you started runs at ${time(deadline)}`, false);
    },
    [track, lookAtGone],
  );

  const isHidden = useCallback((bucket: string, key: string) => hidden.has(idOf(bucket, key)), [hidden]);
  return { start, isHidden, listingChanged, announcePending };
}
