import { useState, useEffect } from 'react';
import { getUsage } from '../adminApi';
import { type DeltaSummary, summaryFromScan } from '../deltaSummary';

interface SummaryOptions {
  bucket: string;
  prefix: string;
  active: boolean;
  connected: boolean;
  /** The endpoint is admin-only: without an admin session, send nothing. */
  adminSession: boolean;
  /** Bumped after a user's change: the walk runs again. */
  trigger: number;
}

/**
 * Per-folder delta savings: the newest scan of the folder in the census
 * (`GET /usage/{bucket}?prefix=`), which holds the reference-aware math. No
 * scan of the folder → no chip; the read never starts a scan.
 */
export function useDeltaSummary({ bucket, prefix, active, connected, adminSession, trigger }: SummaryOptions) {
  // The summary with the folder it is about: a summary of another bucket or
  // folder is never shown, not even while the new one loads (UX harvest D16:
  // the previous bucket's "26% smaller" pill sat under the new bucket name).
  const scope = `${bucket}\u0000${prefix}`;
  const [state, setState] = useState<{ scope: string; summary: DeltaSummary | null }>({ scope, summary: null });
  const setDeltaSummary = (update: DeltaSummary | null | ((prev: DeltaSummary | null) => DeltaSummary | null)) =>
    setState((prev) => {
      const base = prev.scope === scope ? prev.summary : null;
      return { scope, summary: typeof update === 'function' ? update(base) : update };
    });
  useEffect(() => {
    if (!connected || !active) return;
    // Use the URL-derived `bucket` (not the module-level getBucket()) so the
    // fetched savings always match the bucket the URL is showing. Reading global
    // state here raced the setBucket() sync effect: switching bucket A→B without
    // changing prefix would fetch A's savings and commit them under B's view.
    if (!bucket) return;
    if (!adminSession) {
      setDeltaSummary(null);
      return;
    }
    // Leaving the folder aborts the request: a walk the user no longer
    // looks at must not keep running beside the next folder's walk.
    const request = new AbortController();
    setDeltaSummary((prev) => (prev ? { ...prev, loading: true } : null));
    getUsage(bucket, prefix, request.signal)
      .then((usage) => {
        if (request.signal.aborted) return;
        // No admin session or no scan of the folder: keep the chip hidden.
        setDeltaSummary(usage?.scan ? summaryFromScan(usage.scan) : null);
      })
      .catch(() => {
        if (request.signal.aborted) return;
        setDeltaSummary(null);
      });
    return () => request.abort();
    // `setDeltaSummary` closes over `scope`, which bucket and prefix make.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected, active, bucket, prefix, trigger, adminSession]);
  return state.scope === scope ? state.summary : null;
}
