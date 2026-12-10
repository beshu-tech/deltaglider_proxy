// === Usage: the census of every bucket (`GET /usage`, `GET /usage/{bucket}`) ===
import { ApiError, isSessionExpired } from '../errorHandling';
import { adminJson } from './core';

/** The byte and count totals of one scan (`SavingsTotals` on the server). */
interface UsageTotals {
  original_bytes: number;
  stored_bytes: number;
  reference_bytes: number;
  delta_stored_bytes: number;
  passthrough_bytes: number;
  reference_count: number;
  delta_count: number;
  passthrough_count: number;
}

/** The newest scan of a bucket or folder (`prefix`, `""` = the bucket). */
export interface UsageScan {
  prefix: string;
  object_count: number;
  /** Original bytes. */
  logical_bytes: number;
  /** Bytes on the backend, `reference.bin` files included. */
  stored_bytes: number;
  reference_bytes: number;
  /** 0..=99.99, or null when the scope holds nothing to measure. */
  savings_percentage: number | null;
  /** A HEAD for a size failed: some objects count their stored size. */
  estimated: boolean;
  started_at: string; // ISO-8601
  scanned_at: string; // ISO-8601
  age_seconds: number;
  /** The scan run (`maintenance:<job_id>`). */
  job_id: number;
  totals: UsageTotals;
}

/** The counts of an active scan run. */
export interface ScanProgress {
  job_id: number;
  /** `queued`, `running` or `cancelling`. */
  status: string;
  objects: number;
  original_bytes: number;
  stored_bytes: number;
  pages_done: number;
  started_at: string;
}

/** The newest scan run of a bucket or folder. */
export interface ScanRun {
  job_id: number;
  status: string;
  note?: string;
}

/** The running counter of a bucket, kept on every write. */
interface UsageCounter {
  object_count: number;
  logical_bytes: number;
  stored_bytes: number;
  savings_percentage: number | null;
  /** When a scan last reconciled the counter (unix seconds); null = never. */
  last_scan_at: number | null;
  never_scanned: boolean;
}

/** One bucket of `GET /usage`. */
export interface BucketUsage extends UsageCounter {
  bucket: string;
  scan: UsageScan | null;
  running: ScanProgress | null;
}

/** `GET /usage/{bucket}?prefix=`: the counter fields only for the bucket root. */
export interface PrefixUsage extends Partial<UsageCounter> {
  bucket: string;
  prefix: string;
  scan: UsageScan | null;
  /** The snapshots of the folders directly below `prefix`. */
  children: UsageScan[];
  running: ScanProgress | null;
  last_run: ScanRun | null;
}

/** 401/403 (no admin session) is expected on a files-only session: null. */
async function nullWithoutAdminSession<T>(request: Promise<T>): Promise<T | null> {
  try {
    return await request;
  } catch (e) {
    if (e instanceof ApiError && (isSessionExpired(e) || e.status === 403)) return null;
    throw e;
  }
}

/** Every bucket's counter, newest scan and active scan. null without an
 *  admin session or without the jobs database. */
export async function getAllUsage(): Promise<BucketUsage[] | null> {
  const body = await nullWithoutAdminSession(
    adminJson<{ buckets?: BucketUsage[]; disabled?: boolean }>('/api/admin/usage', { context: 'Usage query' }),
  );
  return body?.buckets ?? null;
}

/** One bucket (`prefix` empty) or folder. null without an admin session or
 *  without the jobs database. */
export async function getUsage(bucket: string, prefix = '', signal?: AbortSignal): Promise<PrefixUsage | null> {
  const query = prefix ? `?${new URLSearchParams({ prefix })}` : '';
  const body = await nullWithoutAdminSession(
    adminJson<PrefixUsage & { disabled?: boolean }>(`/api/admin/usage/${encodeURIComponent(bucket)}${query}`, {
      context: 'Usage query',
      signal,
    }),
  );
  return body && !body.disabled ? body : null;
}

/** `GET /usage` by bucket: the newest scans, the counters and the active scans. */
export function indexUsage(list: BucketUsage[] | null | undefined): {
  scans: Record<string, UsageScan>;
  counters: Record<string, BucketUsage>;
  running: Record<string, ScanProgress>;
} {
  const scans: Record<string, UsageScan> = {};
  const counters: Record<string, BucketUsage> = {};
  const running: Record<string, ScanProgress> = {};
  for (const u of list ?? []) {
    counters[u.bucket] = u;
    if (u.scan) scans[u.bucket] = u.scan;
    if (u.running) running[u.bucket] = u.running;
  }
  return { scans, counters, running };
}
