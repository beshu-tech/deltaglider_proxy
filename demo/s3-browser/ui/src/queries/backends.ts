/**
 * Storage-backend list read query.
 *
 * BackendsPanel keeps its create/delete/encryption mutations inline (they're
 * compound section PUTs with bespoke result messaging), but the READ path moves
 * here so the list is keyed by `qk.backends.list()` and shared with anything
 * else that reads backends. Mutations invalidate this key + `qk.config()` after
 * a write so the list and the cached config both refresh.
 */
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { getBackends, getBucketOrigins, getLegacyKeyUsage } from '../adminApi';
import { isGated } from '../backendFacts';
import type { DownBackend } from '../metricsFreshness';
import { qk } from './keys';
import { conversionPollMs } from '../conversionView';

/**
 * The server re-probes every backend every 30 s and marks one unhealthy as
 * soon as a request finds it unavailable, so the health badges refresh on
 * their own while the page is open.
 */
export const BACKENDS_REFRESH_MS = 15_000;

export function useBackends(opts?: { enabled?: boolean }) {
  return useQuery({
    queryKey: qk.backends.list(),
    queryFn: getBackends,
    enabled: opts?.enabled ?? true,
    refetchInterval: BACKENDS_REFRESH_MS,
  });
}

/** The backends the proxy cannot use now (unreachable, or credentials rejected), from its last health check of each. */
export function useDownBackends(): DownBackend[] {
  const backends = useBackends();
  return (backends.data?.backends ?? []).flatMap((b) => (isGated(b.health) ? [{ name: b.name, status: b.health?.status === 'unreachable' ? ('unreachable' as const) : ('auth-rejected' as const) }] : []));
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
