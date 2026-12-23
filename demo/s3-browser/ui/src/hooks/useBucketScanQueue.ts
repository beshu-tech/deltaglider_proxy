/**
 * Runs the bucket scan queue (`scanQueue.ts`): it starts (or joins) the
 * head bucket's scan job, polls the bucket's usage, and calls
 * `onSettled` when that run ends (and `onFinished` when it completed). One poll per head, closed by identity, so
 * a late answer for a previous bucket never touches the next one.
 */
import { useCallback, useEffect, useReducer, useRef, useState } from 'react';
import { startBucketScan, stopBucketScan } from '../adminApi/bucketScan';
import { getUsage, type ScanProgress } from '../adminApi/scanner';
import { initialScanQueue, scanQueueReducer, scanRunEnd, stopNotice } from '../scanQueue';
import { plainError } from '../plainError';

/** The progress of the head's scan, with its bucket. */
export type QueueProgress = ScanProgress & { bucket: string };

/** How often the head's usage is read while its scan runs. */
const SCAN_POLL_MS = 1000;

/** `onNotice`: shows why the last scan did not complete (the classic page: a message; the new one: a toast). */
export function useBucketScanQueue(onSettled: () => void, onNotice: (text: string) => void, onFinished?: (bucket: string) => void) {
  const [state, dispatch] = useReducer(scanQueueReducer, initialScanQueue);
  const [progress, setProgress] = useState<QueueProgress | null>(null);
  const onSettledRef = useRef(onSettled);
  const onFinishedRef = useRef(onFinished);
  useEffect(() => {
    onSettledRef.current = onSettled;
    onFinishedRef.current = onFinished;
  }, [onSettled, onFinished]);
  // The run of the head, for Stop.
  const jobRef = useRef<{ bucket: string; jobId: number } | null>(null);
  const head = state.queue[0];

  useEffect(() => {
    if (!head) return;
    let open = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const close = () => {
      open = false;
      setProgress(null);
    };
    const poll = async (jobId: number) => {
      let status;
      try {
        status = await getUsage(head);
      } catch {
        status = null;
      }
      if (!open) return;
      if (!status) {
        close();
        dispatch({ type: 'statusLost', bucket: head });
        return;
      }
      const run = status.last_run;
      const end = run && run.job_id === jobId ? scanRunEnd(run) : undefined;
      if (end !== undefined) {
        close();
        onSettledRef.current();
        if (end === null) onFinishedRef.current?.(head);
        dispatch({ type: 'ended', bucket: head, error: end });
        return;
      }
      if (status.running?.job_id === jobId) setProgress({ ...status.running, bucket: head });
      timer = setTimeout(() => void poll(jobId), SCAN_POLL_MS);
    };
    startBucketScan(head).then(
      ({ job_id }) => {
        if (!open) return;
        jobRef.current = { bucket: head, jobId: job_id };
        void poll(job_id);
      },
      (e: unknown) => {
        if (!open) return;
        open = false;
        dispatch({
          type: 'startFailed',
          bucket: head,
          error: plainError(e, 'The scan cannot start.').text,
        });
      },
    );
    return () => {
      open = false;
      clearTimeout(timer);
    };
  }, [head]);

  const onNoticeRef = useRef(onNotice);
  useEffect(() => {
    onNoticeRef.current = onNotice;
  }, [onNotice]);
  useEffect(() => {
    if (state.notice) onNoticeRef.current(state.notice);
  }, [state.notice]);

  const cancelHead = useCallback((bucket: string) => {
    const job = jobRef.current;
    if (job && job.bucket === bucket) {
      stopBucketScan(job.jobId).then(
        () => dispatch({ type: 'notice', text: stopNotice(null) }),
        (e: unknown) => dispatch({ type: 'notice', text: stopNotice(e) }),
      );
    }
    jobRef.current = null;
    setProgress(null);
  }, []);
  const replace = useCallback((buckets: string[]) => dispatch({ type: 'replace', buckets }), []);
  const append = useCallback((bucket: string) => dispatch({ type: 'append', bucket }), []);
  const seed = useCallback((buckets: string[]) => dispatch({ type: 'seed', buckets }), []);
  const stop = useCallback(() => {
    if (head) cancelHead(head);
    dispatch({ type: 'stop' });
  }, [head, cancelHead]);
  const stopOne = useCallback(
    (bucket: string) => {
      if (bucket === head) cancelHead(bucket);
      dispatch({ type: 'stopOne', bucket });
    },
    [head, cancelHead],
  );

  // Progress of the head only: the counts of a bucket that left the queue
  // are never shown.
  const live = progress && progress.bucket === head ? progress : null;
  return { queue: state.queue, live, notice: state.notice, replace, append, seed, stop, stopOne };
}
