import { useEffect, useRef, useSyncExternalStore } from 'react';
import { queryClient } from './queries/client';
import { qk } from './queries/keys';
import { FLAGGED_FAST_RELOADS, FLAGGED_IDLE_RELOAD_MS, FLAGGED_RELOAD_MS, useBackendsPoll } from './queries/backends';
import { useUnavailableBuckets } from './queries/bucketScans';
import { downFromHealth } from './backendHealth';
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

/**
 * Mounted once per app: an admin session polls the health of the backends (the one poller) and notes the end of each outage:
 * the health turns healthy, or it says healthy while a list still flags a bucket (the flag came first and the server has not cleared it).
 */
export function useBackendRecoveryWatch(adminSession: boolean): void {
  const backends = useBackendsPoll(adminSession).data?.backends;
  const flagged = useUnavailableBuckets();
  const healthDown = backends ? downFromHealth(backends).length > 0 : null;
  // 'idle' until an outage shows; 'down' while the health says so; 'settling' from the note until no list flags a bucket.
  const phase = useRef<'idle' | 'down' | 'settling'>('idle');
  useEffect(() => {
    if (healthDown === null) return;
    if (healthDown) phase.current = 'down';
    else if (phase.current === 'down' || (phase.current === 'idle' && flagged.length > 0)) {
      phase.current = 'settling';
      noteBackendRecovered();
    } else if (phase.current === 'settling' && flagged.length === 0) phase.current = 'idle';
  }, [healthDown, flagged.length]);
}

/**
 * A bucket list with a flagged bucket is never final: the server clears a flag a moment after its backend answers.
 * After the list shows a flag, and after each recovery, it is read again every 2 s, at most `FLAGGED_FAST_RELOADS` times;
 * then every 2 minutes: the health poll and the bucket probe tell the end of the outage, and each one reads the list again.
 */
export function useReloadWhileFlagged(list: readonly BucketInfo[] | null, reload: () => void): void {
  const epoch = useRecoveryEpoch();
  const used = useRef({ epoch, reloads: 0 });
  const flagged = list?.some((b) => b.unavailable) ?? false;
  useEffect(() => {
    if (!flagged) {
      used.current = { epoch, reloads: 0 };
      return;
    }
    if (used.current.epoch !== epoch) used.current = { epoch, reloads: 0 };
    const fast = used.current.reloads < FLAGGED_FAST_RELOADS;
    const timer = setTimeout(() => {
      used.current.reloads += 1;
      reload();
    }, fast ? FLAGGED_RELOAD_MS : FLAGGED_IDLE_RELOAD_MS);
    return () => clearTimeout(timer);
  }, [list, flagged, epoch, reload]);
}
