// The optimistic concurrency of the IAM rows: users, groups, providers, mapping rules.
import { ApiError } from '../errorHandling';

/**
 * The stored row that a write changes. Pass the row AS THE USER SAW IT: its
 * version goes out in `If-Match`, and the proxy refuses the write (409
 * `stale_version`) when the row changed after that.
 */
export interface RowRef {
  id: number;
  version: string | null;
}

/** A write that overwrites no edit of another admin: the members to add and to remove. A switch goes through `switchRow`. */
export const unchecked = (id: number): RowRef => ({ id, version: null });

/** The proxy refuses a row write with no `If-Match` (428); `*` writes over any version. */
export const ifMatch = (row: RowRef): Record<string, string> => ({ 'If-Match': row.version ? `"${row.version}"` : '*' });

/** The proxy refused the write because the row changed after the user saw it. */
export const isStaleVersion = (e: unknown): boolean => e instanceof ApiError && e.code === 'stale_version';
