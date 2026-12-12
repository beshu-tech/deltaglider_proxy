import { useCallback, useEffect, useState } from 'react';
import { invalidateListBucketsCache, listBuckets } from '../s3client';
import { plainError } from '../plainError';
import type { BucketInfo } from '../types';

/** The buckets of the sidebar: null until the first listing, the error of a failed one. */
export function useBucketList(includeOrigins: boolean) {
  const [buckets, setBuckets] = useState<BucketInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloads, setReloads] = useState(0);

  useEffect(() => {
    let cancelled = false;
    if (reloads > 0) invalidateListBucketsCache();
    listBuckets({ includeOrigins })
      .then((list) => {
        if (cancelled) return;
        setError(null);
        setBuckets(list);
      })
      .catch((e: unknown) => {
        // A failed listing keeps the last list: an empty one would hide an outage.
        if (!cancelled) setError(plainError(e, 'The buckets cannot be listed.').text);
      });
    return () => {
      cancelled = true;
    };
  }, [includeOrigins, reloads]);

  const reload = useCallback(() => setReloads((n) => n + 1), []);
  return { buckets, error, reload };
}
