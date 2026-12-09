// ─── Bucket scan (job kind `scan`) ─────────────────────────────────────
//
// Backs the dashboard headline numbers. A scan walks every object of a
// bucket and keeps an honest `total_objects`/`total_original_bytes`/
// `total_stored_bytes`. It is a job: it starts at `POST /jobs`, runs on the
// server, and stops like any job. The kept result has no TTL.
import { adminJson } from './core';
import { JOBS_START_PATH, startJobRequest } from './bulkObjects';
import type { JobStarted } from './bulkObjects';
import { runJobAction } from './jobs';

/** The kept result of a bucket's newest completed scan. */
export interface BucketScanResult {
  bucket: string;
  total_objects: number;
  total_original_bytes: number;
  total_stored_bytes: number;
  /** Bytes of the `reference.bin` files; a part of `total_stored_bytes`. */
  total_reference_bytes: number;
  savings_percentage: number;
  started_at: string; // ISO-8601
  completed_at: string; // ISO-8601
  duration_ms: number;
  /** Some objects counted their stored size: their original size was not
   *  known and a HEAD did not answer, so the totals are an estimate. */
  estimated: boolean;
  /** The scan run that made it (`maintenance:<job_id>`). */
  job_id: number;
}

/** The counts of an active scan. */
export interface BucketScanProgress {
  bucket: string;
  job_id: number;
  /** `queued`, `running` or `cancelling`. */
  status: string;
  objects: number;
  original_bytes: number;
  stored_bytes: number;
  pages_done: number;
  started_at: string;
}

/** The newest scan run of a bucket. */
export interface BucketScanRun {
  job_id: number;
  status: string;
  note?: string;
}

/** One bucket: its active scan, else its kept result, else nothing. */
export type BucketScanStatus = (
  | { state: 'idle'; bucket: string }
  | ({ state: 'running' } & BucketScanProgress)
  | ({ state: 'done' } & BucketScanResult)
) & { last_run?: BucketScanRun };

/**
 * Every bucket's kept result, plus the scans that run now (`running`). The
 * dashboard reads `running` on mount to follow a scan that went on while
 * the operator was on another page.
 */
export async function getAllBucketScans(): Promise<{
  buckets: Record<string, BucketScanResult>;
  running?: Record<string, BucketScanProgress>;
}> {
  return adminJson('/api/admin/diagnostics/scan/status', { context: 'Bucket scan status (all)' });
}

/** One bucket's scan status. */
export async function getBucketScan(bucket: string): Promise<BucketScanStatus> {
  return adminJson(`/api/admin/diagnostics/scan/status?bucket=${encodeURIComponent(bucket)}`, {
    context: 'Bucket scan status',
  });
}

/** Start a scan of the bucket, or join its active one: the run's id. */
export async function startBucketScan(bucket: string): Promise<JobStarted> {
  return adminJson(JOBS_START_PATH, {
    method: 'POST',
    body: startJobRequest('scan', { bucket }),
    context: 'Bucket scan start',
  });
}

/** Cancel a scan run, like any one-off run. */
export async function stopBucketScan(jobId: number): Promise<unknown> {
  return runJobAction(`maintenance:${jobId}`, 'cancel');
}
