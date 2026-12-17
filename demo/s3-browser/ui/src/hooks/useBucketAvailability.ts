import { useCallback, useEffect, useState } from 'react';
import { probeBucket } from '../s3client';
import { classifyBucketProbe, type BucketAvailability } from '../bucketAvailability';

/**
 * THE answer to "is this unlisted bucket gone, or is its backend down?" for both interfaces.
 * `enabled` is true only while the bucket is absent from the list; it then asks the server once.
 */
export function useBucketAvailability(bucket: string, enabled: boolean): { state: BucketAvailability; recheck: () => void } {
  const [answer, setAnswer] = useState<{ bucket: string; state: BucketAvailability }>({ bucket: '', state: 'checking' });
  const [round, setRound] = useState(0);
  useEffect(() => {
    if (!enabled || !bucket) return;
    const abort = new AbortController();
    let cancelled = false;
    setAnswer({ bucket, state: 'checking' });
    probeBucket(bucket, abort.signal).then(
      () => !cancelled && setAnswer({ bucket, state: 'reachable' }),
      (e: unknown) => !cancelled && setAnswer({ bucket, state: classifyBucketProbe(e) }),
    );
    return () => {
      cancelled = true;
      abort.abort();
    };
  }, [bucket, enabled, round]);
  const recheck = useCallback(() => setRound((n) => n + 1), []);
  // An answer of another bucket is no answer.
  return { state: answer.bucket === bucket ? answer.state : 'checking', recheck };
}
