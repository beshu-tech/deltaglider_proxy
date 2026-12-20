// THE reading of a bucket's running counter: no surface shows its figures without it.
import type { BucketUsage } from './adminApi';

/** What a counter says: the figures, and whether a scan has not reconciled them. */
export interface Counter {
  object_count: number;
  logical_bytes: number;
  stored_bytes: number;
  /** No quiet scan reconciled it: it holds the writes since the proxy began counting, so it can be short. */
  approximate: boolean;
}

type CounterSource = Pick<BucketUsage, 'object_count' | 'logical_bytes' | 'stored_bytes' | 'never_scanned' | 'scan'>;

export const NOT_SCANNED = 'Not scanned';

/** Why a figure is not exact (a tooltip or a caption). */
export const ESTIMATE_NOTE = 'Counted from the writes since the proxy began counting, so objects stored before are missing. A scan gives the exact figures';

/**
 * The counter of a bucket, or null when it knows nothing. A row that no scan
 * reconciled and that reads zero is unknown, not empty: a delete of an object
 * older than the counter is clamped at zero while the object's neighbours stay.
 */
export function counterOf(u: CounterSource | null | undefined): Counter | null {
  if (!u) return null;
  const empty = u.object_count === 0 && u.logical_bytes === 0 && u.stored_bytes === 0;
  if (u.never_scanned && empty && !u.scan) return null;
  return { object_count: u.object_count, logical_bytes: u.logical_bytes, stored_bytes: u.stored_bytes, approximate: u.never_scanned };
}

/** "≈ " before the figure of an estimate. */
export const about = (c: Pick<Counter, 'approximate'>) => (c.approximate ? '≈ ' : '');
