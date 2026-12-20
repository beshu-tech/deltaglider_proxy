/**
 * The census of every bucket (`GET /usage`): counters, newest scans and
 * active scans in one query, shared by the dashboard cards (one cache entry,
 * one 30 s poll). The tab that runs a scan polls its bucket
 * (useBucketScanQueue) and invalidates this query when a scan ends. Every
 * read is best-effort: a failure keeps what is on screen, so no retry.
 */
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { getAllUsage } from '../adminApi';
import { listBuckets } from '../s3client';
import { qk } from './keys';

export function useAllUsage(enabled = true) {
  return useQuery({
    queryKey: qk.bucketScans.usage(),
    queryFn: getAllUsage,
    enabled,
    // A scan runs: read it every 2 s until it ends.
    refetchInterval: (q) => (q.state.data?.some((b) => b.running) ? 2_000 : 30_000),
    // Each mount reads the active scans fresh: the dashboard re-attaches to
    // scans that kept running while it was unmounted.
    refetchOnMount: 'always',
    retry: false,
  });
}

export function useInvalidateUsage() {
  const qc = useQueryClient();
  return () => void qc.invalidateQueries({ queryKey: qk.bucketScans.usage() });
}

/** Names of the buckets a scan can run on (an unavailable backend's are left out). */
export function useScannableBuckets() {
  return useQuery({
    queryKey: qk.bucketScans.buckets(),
    queryFn: async () => (await listBuckets()).filter((b) => !b.unavailable).map((b) => b.name),
    retry: false,
  });
}
