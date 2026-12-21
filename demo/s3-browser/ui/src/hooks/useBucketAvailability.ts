import { useCallback, useEffect, useState } from 'react';
import { noteBackendTrouble } from '../backendTrouble';
import { probeBucket } from '../s3client';
import { classifyBucketProbe, type BucketAvailability } from '../bucketAvailability';

/**
 * THE answer to "is this unlisted bucket gone, or is its backend down?" for both interfaces.
 * `enabled` is true only while the bucket is absent from the list or flagged; it then asks the server once.
 * `flagged`: the list already says its backend is unavailable, so the page shows that at once while the probe still waits.
 * `noAccess`: the account's rules reach no part of the bucket (`knowsNoAccess`): it is missing for this account, and no request is sent.
 */
export function useBucketAvailability(bucket: string, enabled: boolean, flagged = false, noAccess = false): { state: BucketAvailability; recheck: () => void; busy: boolean; checkedAt: number | null } {
  const [answer, setAnswer] = useState<{ bucket: string; state: BucketAvailability; at: number | null }>({ bucket: '', state: 'checking', at: null });
  const [round, setRound] = useState(0);
  useEffect(() => {
    if (!enabled || !bucket || noAccess) return;
    const abort = new AbortController();
    let cancelled = false;
    setAnswer((cur) => ({ bucket, state: 'checking', at: cur.bucket === bucket ? cur.at : null }));
    probeBucket(bucket, abort.signal).then(
      () => !cancelled && setAnswer({ bucket, state: 'reachable', at: Date.now() }),
      (e: unknown) => !cancelled && setAnswer({ bucket, state: classifyBucketProbe(e), at: Date.now() }),
    );
    return () => {
      cancelled = true;
      abort.abort();
    };
  }, [bucket, enabled, noAccess, round]);
  const recheck = useCallback(() => {
    // The question "is it back?" is also asked of the health check of the backends.
    noteBackendTrouble();
    setRound((n) => n + 1);
  }, []);
  // An answer of another bucket is no answer.
  const own = answer.bucket === bucket;
  const state = noAccess ? 'missing' : own ? answer.state : 'checking';
  // `busy`: a probe runs now; `checkedAt`: when the last one answered.
  return { state: state === 'checking' && flagged ? 'unavailable' : state, recheck, busy: enabled && state === 'checking', checkedAt: own ? answer.at : null };
}
