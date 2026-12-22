import { useCallback, useEffect, useRef, useState } from 'react';
import { noteBackendTrouble } from '../backendTrouble';
import { noteBackendRecovered, useRecoveryEpoch } from '../backendRecovery';
import { BUCKET_REPROBE_MS, BUCKET_SLOW_REPROBE_MS } from '../queries/backends';
import { queryClient } from '../queries/client';
import { qk } from '../queries/keys';
import { probeBucket } from '../s3client';
import { classifyBucketProbe, type BucketAvailability } from '../bucketAvailability';

/**
 * THE answer to "is this unlisted bucket gone, or is its backend down?" for both interfaces.
 * `enabled` is true only while the bucket is absent from the list or flagged; it then asks the server, and again every 10 s (30 s when the session polls backend health) while the answer is "unavailable".
 * The first answer after an outage notes the recovery (`noteBackendRecovered`), so the bucket list and a failed listing follow.
 * `flagged`: the list already says its backend is unavailable, so the page shows that at once while the probe still waits.
 * `noAccess`: the account's rules reach no part of the bucket (`knowsNoAccess`): it is missing for this account, and no request is sent.
 */
export function useBucketAvailability(bucket: string, enabled: boolean, flagged = false, noAccess = false): { state: BucketAvailability; recheck: () => void; busy: boolean; checkedAt: number | null } {
  const [answer, setAnswer] = useState<{ bucket: string; state: BucketAvailability; at: number | null }>({ bucket: '', state: 'checking', at: null });
  const [round, setRound] = useState(0);
  const epoch = useRecoveryEpoch();
  // The last answer and whether the next probe is a silent repeat (no "Checking…" between two "unavailable" answers).
  const last = useRef<{ bucket: string; state: BucketAvailability }>({ bucket: '', state: 'checking' });
  const repeat = useRef(false);
  useEffect(() => {
    if (!enabled || !bucket || noAccess) return;
    const abort = new AbortController();
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const silent = repeat.current && last.current.bucket === bucket && last.current.state === 'unavailable';
    repeat.current = false;
    if (!silent) setAnswer((cur) => ({ bucket, state: 'checking', at: cur.bucket === bucket ? cur.at : null }));
    const settle = (state: Exclude<BucketAvailability, 'checking'>) => {
      if (cancelled) return;
      const wasDown = last.current.bucket === bucket && last.current.state === 'unavailable';
      last.current = { bucket, state };
      setAnswer({ bucket, state, at: Date.now() });
      if (state === 'unavailable') {
        timer = setTimeout(() => {
          repeat.current = true;
          setRound((n) => n + 1);
        }, queryClient.getQueryState(qk.backends.list())?.dataUpdatedAt ? BUCKET_SLOW_REPROBE_MS : BUCKET_REPROBE_MS);
      } else if (wasDown && state === 'reachable') noteBackendRecovered();
    };
    probeBucket(bucket, abort.signal).then(
      () => settle('reachable'),
      (e: unknown) => settle(classifyBucketProbe(e)),
    );
    return () => {
      cancelled = true;
      clearTimeout(timer);
      abort.abort();
    };
  }, [bucket, enabled, noAccess, round, epoch]);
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
