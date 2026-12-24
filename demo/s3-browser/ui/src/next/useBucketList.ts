import { useCallback, useEffect, useState } from 'react';
import { invalidateListBucketsCache, listBuckets } from '../s3client';
import { needsSignIn } from '../plainError';
import { useReloadWhileFlagged, useRecoveryEpoch } from '../backendRecovery';
import { isNoS3Keys } from '../errorHandling';
import { failureText } from './errorText';
import type { BucketInfo } from '../types';

/** The buckets of the sidebar: null until the first listing, the error of a failed one, whether only a new sign-in cures it, and whether the session holds no S3 keys (no retry helps). */
export function useBucketList(includeOrigins: boolean) {
  const [buckets, setBuckets] = useState<BucketInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [signIn, setSignIn] = useState(false);
  const [noKeys, setNoKeys] = useState(false);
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
        setNoKeys(false);
        setBuckets(list);
      })
      .catch((e: unknown) => {
        // A failed listing keeps the last list: an empty one would hide an outage.
        if (cancelled) return;
        setError(failureText(e, 'The buckets cannot be listed.'));
        setSignIn(needsSignIn(e));
        setNoKeys(isNoS3Keys(e));
      });
    return () => {
      cancelled = true;
    };
  }, [includeOrigins, reloads, epoch]);

  const reload = useCallback(() => setReloads((n) => n + 1), []);
  useReloadWhileFlagged(buckets, reload);
  return { buckets, error, signIn, noKeys, reload };
}
