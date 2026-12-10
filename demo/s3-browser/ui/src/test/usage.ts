import type { BucketUsage, PrefixUsage, UsageScan } from '../adminApi';

/** A census scan of `prefix` (defaults: 3 objects, 300 B → 130 B, 1 reference). */
export function usageScan(over: Partial<UsageScan> = {}): UsageScan {
  const logical = over.logical_bytes ?? 300;
  const stored = over.stored_bytes ?? 130;
  const reference = over.reference_bytes ?? 30;
  return {
    prefix: '',
    object_count: 3,
    logical_bytes: logical,
    stored_bytes: stored,
    reference_bytes: reference,
    savings_percentage: logical > 0 ? Math.round(((logical - stored) / logical) * 10000) / 100 : null,
    estimated: false,
    started_at: '2026-12-01T00:00:00Z',
    scanned_at: '2026-12-01T00:01:00Z',
    age_seconds: 60,
    job_id: 1,
    totals: {
      original_bytes: logical,
      stored_bytes: stored,
      reference_bytes: reference,
      delta_stored_bytes: stored - reference,
      passthrough_bytes: 0,
      reference_count: 1,
      delta_count: over.object_count ?? 3,
      passthrough_count: 0,
    },
    ...over,
  };
}

/** One bucket of `GET /usage`: a counter, no scan, no active scan. */
export function bucketUsage(bucket: string, over: Partial<BucketUsage> = {}): BucketUsage {
  return {
    bucket,
    object_count: 0,
    logical_bytes: 0,
    stored_bytes: 0,
    savings_percentage: null,
    last_scan_at: null,
    never_scanned: true,
    scan: null,
    running: null,
    ...over,
  };
}

/** `GET /usage/{bucket}?prefix=`: no scan, no children, no run. */
export function prefixUsage(bucket: string, prefix = '', over: Partial<PrefixUsage> = {}): PrefixUsage {
  return { bucket, prefix, scan: null, children: [], running: null, last_run: null, ...over };
}
