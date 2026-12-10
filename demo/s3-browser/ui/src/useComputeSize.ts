import { useState, useCallback, useRef, useEffect } from 'react';
import { getUsage, startBucketScan, type UsageScan } from './adminApi';
import { getBucket } from './s3client';
import { normalizeUiError } from './errorHandling';
import { folderSizeBound, type FolderSizeBound } from './folderSize';
import { USAGE_POLL_INTERVAL_MS, usagePollStep } from './usagePoll';

export interface FolderSizeState {
  /** `bound`: how exact `totalSize` is (see folderSize.ts). */
  progress: {
    totalSize: number;
    totalFiles: number;
    done: boolean;
    bound?: FolderSizeBound;
    /** ISO time of the scan that measured it. */
    scannedAt?: string;
  } | null;
  loading: boolean;
  error: string | null;
}

/** The size state of a folder that scan `scan` measured. */
function measured(scan: UsageScan): FolderSizeState {
  return {
    progress: {
      totalSize: scan.logical_bytes,
      totalFiles: scan.object_count,
      done: true,
      bound: folderSizeBound(scan),
      scannedAt: scan.scanned_at,
    },
    loading: false,
    error: null,
  };
}

/**
 * "Compute Size" of folders: a click starts (or joins) a `scan` job of the
 * folder and follows it; `autoPopulate` shows the sizes that earlier scans
 * kept for the folders of a listing.
 */
export default function useComputeSize() {
  const [sizes, setSizes] = useState<Record<string, FolderSizeState>>({});
  const abortControllers = useRef<Record<string, AbortController>>({});
  const pollTimers = useRef<Record<string, ReturnType<typeof setTimeout>>>({});

  // Cleanup on unmount: stop every poll (abort also detaches any
  // waiting-for-visible listener).
  useEffect(() => {
    const controllers = abortControllers.current;
    const timers = pollTimers.current;
    return () => {
      for (const c of Object.values(controllers)) c.abort();
      for (const timer of Object.values(timers)) clearTimeout(timer);
    };
  }, []);

  const compute = useCallback((prefix: string) => {
    // Cancel any existing computation for this prefix
    if (abortControllers.current[prefix]) {
      abortControllers.current[prefix].abort();
    }
    if (pollTimers.current[prefix]) {
      clearTimeout(pollTimers.current[prefix]);
    }

    const controller = new AbortController();
    abortControllers.current[prefix] = controller;

    setSizes((prev) => ({
      ...prev,
      [prefix]: { progress: null, loading: true, error: null },
    }));

    const bucket = getBucket();
    const settle = (state: FolderSizeState) => {
      delete pollTimers.current[prefix];
      if (abortControllers.current[prefix] === controller) delete abortControllers.current[prefix];
      setSizes((prev) => ({ ...prev, [prefix]: state }));
    };

    // Follow the run as a setTimeout chain: the next poll is scheduled
    // only after the previous one settles (no overlapping requests), the
    // attempt budget is bounded, non-retryable errors stop it (usagePollStep),
    // and a hidden tab pauses it until the tab is visible again.
    const schedule = (attempt: number, jobId: number) => {
      const run = async () => {
        if (controller.signal.aborted) return;
        if (document.hidden) {
          const onVisible = () => {
            if (document.hidden) return;
            document.removeEventListener('visibilitychange', onVisible);
            void run();
          };
          document.addEventListener('visibilitychange', onVisible);
          controller.signal.addEventListener(
            'abort',
            () => document.removeEventListener('visibilitychange', onVisible),
            { once: true },
          );
          return;
        }
        let outcome: { result: Awaited<ReturnType<typeof getUsage>> } | { error: unknown };
        try {
          outcome = { result: await getUsage(bucket, prefix, controller.signal) };
        } catch (error) {
          outcome = { error };
        }
        if (controller.signal.aborted) return;
        // The bucket changed under us: never show A's size under B.
        if (getBucket() !== bucket) return;
        const step = usagePollStep(attempt, jobId, outcome);
        const usage = 'result' in outcome ? outcome.result : null;
        if (step.kind === 'retry') {
          const live = usage?.running?.job_id === jobId ? usage.running : null;
          if (live) {
            const counted = { totalSize: live.original_bytes, totalFiles: live.objects, done: false };
            setSizes((prev) => ({ ...prev, [prefix]: { progress: counted, loading: true, error: null } }));
          }
          schedule(attempt + 1, jobId);
        } else if (step.kind === 'fail') {
          settle({ progress: null, loading: false, error: step.error });
        } else if (usage?.scan) {
          settle(measured(usage.scan));
        } else {
          settle({ progress: null, loading: false, error: 'The size scan kept no result. Try again.' });
        }
      };
      pollTimers.current[prefix] = setTimeout(() => void run(), USAGE_POLL_INTERVAL_MS);
    };

    startBucketScan(bucket, prefix)
      .then(({ job_id }) => {
        if (controller.signal.aborted) return;
        schedule(1, job_id);
      })
      .catch((err) => {
        if (controller.signal.aborted) return;
        settle({
          progress: null,
          loading: false,
          error: normalizeUiError(err, "Compute size failed"),
        });
      });
  }, []);

  /** Show the sizes that earlier scans kept for the folders of a listing. */
  const autoPopulate = useCallback(async (currentPrefix: string, folderPrefixes: string[]) => {
    const bucket = getBucket();
    try {
      const usage = await getUsage(bucket, currentPrefix);
      // Drop a result for a bucket the user already left (sizes are keyed by
      // folder prefix only, so it would land under the new bucket's folders).
      if (!usage || getBucket() !== bucket) return;
      const byPrefix = new Map(usage.children.map((c) => [c.prefix, c]));
      const updates: Record<string, FolderSizeState> = {};
      for (const fp of folderPrefixes) {
        const child = byPrefix.get(fp);
        if (child) updates[fp] = measured(child);
      }
      if (Object.keys(updates).length > 0) {
        setSizes((prev) => ({ ...prev, ...updates }));
      }
    } catch {
      // Silently ignore — auto-populate is best-effort
    }
  }, []);

  const cancel = useCallback((prefix: string) => {
    if (abortControllers.current[prefix]) {
      abortControllers.current[prefix].abort();
      delete abortControllers.current[prefix];
    }
    if (pollTimers.current[prefix]) {
      clearTimeout(pollTimers.current[prefix]);
      delete pollTimers.current[prefix];
    }
    setSizes((prev) => {
      const next = { ...prev };
      delete next[prefix];
      return next;
    });
  }, []);

  const cancelAll = useCallback(() => {
    for (const key of Object.keys(abortControllers.current)) {
      abortControllers.current[key].abort();
    }
    abortControllers.current = {};
    for (const timer of Object.values(pollTimers.current)) {
      clearTimeout(timer);
    }
    pollTimers.current = {};
    setSizes({});
  }, []);

  return { sizes, compute, cancel, cancelAll, autoPopulate };
}
