/**
 * Storage-backend list read query.
 *
 * BackendsPanel keeps its create/delete/encryption mutations inline (they're
 * compound section PUTs with bespoke result messaging), but the READ path moves
 * here so the list is keyed by `qk.backends.list()` and shared with anything
 * else that reads backends. Mutations invalidate this key + `qk.config()` after
 * a write so the list and the cached config both refresh.
 */
import { useMemo } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { getBackends, getBucketOrigins, getLegacyKeyUsage, type BackendInfo } from '../adminApi';
import { downBackends, type DownBackend } from '../backendHealth';
import { inBackendTrouble } from '../backendTrouble';
import { useUnavailableBuckets } from './bucketScans';
import { qk } from './keys';
import { conversionPollMs } from '../conversionView';
import type { BucketInfo } from '../types';

/**
 * The server re-probes every backend every 30 s and marks one unhealthy as
 * soon as a request finds it unavailable, so the health badges refresh on
 * their own while the page is open.
 */
export const BACKENDS_REFRESH_MS = 15_000;
/** While a backend is closed, a bucket is flagged, or a request has just failed, the list is read this often: a page follows the end of an outage within one such step. */
export const BACKENDS_TROUBLE_REFRESH_MS = 4_000;

/** An unavailable bucket is probed again this often when the session has no backend health. */
export const BUCKET_REPROBE_MS = 10_000;
/** The same probe in a session whose health poll runs: the poll tells the end of the outage, so the probe is a slow fallback. */
export const BUCKET_SLOW_REPROBE_MS = 60_000;

/** A bucket list that flags a bucket is read again this often, at most `FLAGGED_FAST_RELOADS` times after the flag or a recovery, then every `FLAGGED_IDLE_RELOAD_MS` (a fallback: the health poll and the bucket probe tell the end of an outage). */
export const FLAGGED_RELOAD_MS = 2_000;
export const FLAGGED_FAST_RELOADS = 5;
export const FLAGGED_IDLE_RELOAD_MS = 120_000;

/** A reader of the backend list. It never polls: `useBackendsPoll` is the one poller, so N readers still cost one request per step. */
export function useBackends(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.backends.list(),
    queryFn: getBackends,
    enabled: opts?.enabled ?? true,
  });
}

/** Pure: how long until the list is read again. */
export function backendsRefreshMs(backends: readonly BackendInfo[], flagged: readonly BucketInfo[], inTrouble: boolean): number {
  return inTrouble || downBackends(backends, flagged).length > 0 ? BACKENDS_TROUBLE_REFRESH_MS : BACKENDS_REFRESH_MS;
}

/** THE poller of `GET /backends`, mounted once per admin session (`useBackendRecoveryWatch`). Every other page reads the same cache entry. */
export function useBackendsPoll(enabled: boolean) {
  const flagged = useUnavailableBuckets();
  return useQuery({
    queryKey: qk.backends.list(),
    queryFn: getBackends,
    enabled,
    refetchInterval: (query) => backendsRefreshMs(query.state.data?.backends ?? [], flagged, inBackendTrouble()),
  });
}

/**
 * THE answer to "which backends do not answer?" for every page of both interfaces: the server's health of each backend
 * (`GET /backends`) and the buckets that its list flags. A page never reads a health entry on its own.
 */
export function useDownBackends(opts?: { enabled?: boolean }): DownBackend[] {
  const backends = useBackends(opts);
  const flagged = useUnavailableBuckets();
  return useMemo(() => downBackends(backends.data?.backends ?? [], flagged), [backends.data, flagged]);
}

/**
 * Bucket→backend origin map (admin-only). Authoritative virtual→backend
 * mapping for BOTH filesystem and S3 backends — used to count buckets per
 * backend and to badge a bucket's origin. Cached so the count chip and the
 * header badge don't each re-fetch.
 */
export function useBucketOrigins(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.backends.origins(),
    queryFn: getBucketOrigins,
    enabled: opts?.enabled ?? true,
    // Follow a conversion that changes without a click: a running job
    // (3 s), or a deadline that passes (`conversionPollMs`). The interval
    // is per observer, but every query update re-arms all of them, so the
    // observers of this one query share one cadence
    // (useBucketOrigins.polling.test.tsx).
    refetchInterval: (query) => conversionPollMs(query.state.data?.buckets, Date.now()),
  });
}

/** Real bucket names (derived from the origins map) — selector options. */
export function useBucketNames(): string[] {
  const origins = useBucketOrigins();
  return (origins.data?.buckets ?? []).map((b) => b.name);
}

/**
 * Objects and delta references that still carry a backend's legacy key id.
 * Each fetch HEADs every object of the backend, so it never runs on its own
 * (not on mount, not on an interval): the shim banner's "Check usage" button
 * calls `refetch()`. A result stays in the cache until the next check. The
 * proxy keeps a check for 60 s; a check after the first ("Check again")
 * asks for a fresh one.
 */
export function useLegacyKeyUsage(name: string, bucket?: string) {
  const qc = useQueryClient();
  const key = qk.backends.legacyKeyUsage(name, bucket);
  return useQuery({
    queryKey: key,
    queryFn: () => getLegacyKeyUsage(name, qc.getQueryData(key) !== undefined, bucket),
    enabled: false,
    staleTime: Infinity,
  });
}
