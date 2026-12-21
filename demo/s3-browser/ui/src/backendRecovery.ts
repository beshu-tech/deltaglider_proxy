import { useEffect, useRef, useSyncExternalStore } from 'react';
import { queryClient } from './queries/client';
import { qk } from './queries/keys';
import { BACKENDS_TROUBLE_REFRESH_MS, useDownBackends } from './queries/backends';
import { invalidateListBucketsCache } from './s3client';
import type { BucketInfo } from './types';

/**
 * THE signal "a backend answers again", for both interfaces. Every reader of availability state
 * (bucket list, probe of a bucket, failed listing) follows `useRecoveryEpoch`, so none keeps an outage that has ended.
 */
let epoch = 0;
const listeners = new Set<() => void>();

/** A backend that did not answer answers now: drop what the outage left in the caches and tell every reader to ask again. */
export function noteBackendRecovered(): void {
  invalidateListBucketsCache();
  void queryClient.invalidateQueries({ queryKey: qk.backends.list() });
  void queryClient.invalidateQueries({ queryKey: qk.bucketScans.buckets() });
  void queryClient.invalidateQueries({ queryKey: qk.bucketScans.usage() });
  epoch += 1;
  for (const l of listeners) l();
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

/** Changes each time `noteBackendRecovered` runs: a reader lists it in its effect dependencies. */
export function useRecoveryEpoch(): number {
  return useSyncExternalStore(subscribe, () => epoch);
}

/** Mounted once per app: an admin session reads the health of the backends and notes the end of each outage. */
export function useBackendRecoveryWatch(adminSession: boolean): void {
  const down = useDownBackends({ enabled: adminSession });
  const wasDown = useRef(false);
  useEffect(() => {
    if (down.length > 0) wasDown.current = true;
    else if (wasDown.current) {
      wasDown.current = false;
      noteBackendRecovered();
    }
  }, [down.length]);
}

/** A bucket list with a flagged bucket is never final: the server clears a flag a moment after its backend answers, so each new list that still has one is read again. */
export function useReloadWhileFlagged(list: readonly BucketInfo[] | null, reload: () => void): void {
  useEffect(() => {
    if (!list?.some((b) => b.unavailable)) return;
    const timer = setTimeout(reload, BACKENDS_TROUBLE_REFRESH_MS);
    return () => clearTimeout(timer);
  }, [list, reload]);
}
