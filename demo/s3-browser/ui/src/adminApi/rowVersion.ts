// The optimistic concurrency of the IAM rows: users, groups, providers, mapping rules.
import { ApiError } from '../errorHandling';

/**
 * The stored row that a write changes. Pass the row AS THE USER SAW IT: its
 * version goes out in `If-Match`, and the proxy refuses the write (409
 * `stale_version`) when the row changed after that.
 */
export interface RowRef {
  id: number;
  version: string;
}

/** The rows that a group delete takes with it, as the page shows them: the proxy refuses the delete (409) when the stored ones differ. */
export interface GroupDependants {
  mapping_rules: RowRef[];
}

/** The rows that a provider delete takes with it, as the page shows them. */
export interface ProviderDependants {
  mapping_rules: RowRef[];
  identities: number[];
}

/** The rows that a user delete takes with it, as the page shows them. */
export interface UserDependants {
  groups: number[];
  identities: number[];
}

/** The proxy refuses a row write with no `If-Match` (428). The UI never sends `*`: a row with no version fails closed. */
export function ifMatch(row: RowRef): Record<string, string> {
  if (!row.version) throw new Error(`The proxy sent row ${row.id} with no version, so nothing was saved. Reload the page and try again`);
  return { 'If-Match': `"${row.version}"` };
}

/** The proxy refused the write because the row changed after the user saw it. */
export const isStaleVersion = (e: unknown): boolean => e instanceof ApiError && e.code === 'stale_version';
