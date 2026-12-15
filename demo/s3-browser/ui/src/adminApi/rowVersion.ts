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

/** A write that overwrites no edit of another admin: one switch, or the members to add and to remove. */
export const unchecked = (id: number): RowRef => ({ id, version: null });

export const ifMatch = (row: RowRef): Record<string, string> => (row.version ? { 'If-Match': `"${row.version}"` } : {});

/** The proxy refused the write because the row changed after the user saw it. */
export const isStaleVersion = (e: unknown): boolean => e instanceof ApiError && e.code === 'stale_version';
