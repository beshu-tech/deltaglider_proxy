import { useCallback, useEffect, useState } from 'react';
import { invalidateListBucketsCache, listBuckets } from '../s3client';
import { needsSignIn } from '../plainError';
import { useReloadWhileFlagged, useRecoveryEpoch } from '../backendRecovery';
import { failureText } from './errorText';
import type { BucketInfo } from '../types';

/** The buckets of the sidebar: null until the first listing, the error of a failed one, and whether only a new sign-in cures it. */
export function useBucketList(includeOrigins: boolean) {
  const [buckets, setBuckets] = useState<BucketInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [signIn, setSignIn] = useState(false);
  const [reloads, setReloads] = useState(0);
  // A backend that answers again: the flags of its buckets are read again.
  const epoch = useRecoveryEpoch();

  useEffect(() => {
    let cancelled = false;
    if (reloads > 0) invalidateListBucketsCache();
    listBuckets({ includeOrigins })
      .then((list) => {
        if (cancelled) return;
        setError(null);
        setSignIn(false);
        setBuckets(list);
      })
      .catch((e: unknown) => {
        // A failed listing keeps the last list: an empty one would hide an outage.
        if (cancelled) return;
        setError(failureText(e, 'The buckets cannot be listed.'));
        setSignIn(needsSignIn(e));
      });
    return () => {
      cancelled = true;
    };
  }, [includeOrigins, reloads, epoch]);

  const reload = useCallback(() => setReloads((n) => n + 1), []);
  useReloadWhileFlagged(buckets, reload);
  return { buckets, error, signIn, reload };
}
