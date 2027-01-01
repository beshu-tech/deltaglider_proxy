import { formatDateTime } from './dateTime';

/** The flat answer of `GET /config/sync`: what this instance saw last. The server test pins its shape (`tests/fixtures/admin_sync_status_contract.json`). */
export interface SyncStatus {
  last_pull_ok_at: number | null;
  last_push_ok_at: number | null;
  pull_error: string | null;
  push_error: string | null;
  last_error_at: number | null;
  pending_upload: boolean;
  base_present: boolean;
  /** Set when the last merged copy was written by an instance in the other IAM mode. */
  iam_mode_conflict: string | null;
  healthy: boolean;
  sync_generation: number | null;
  held_rows: number | null;
}

/** The sentence for a sync that does not work, or `null` when it is healthy (or not read yet). */
export function syncProblem(s: SyncStatus | null | undefined): string | null {
  if (!s || s.healthy) return null;
  const at = s.last_error_at ? ` (${formatDateTime(s.last_error_at * 1000)})` : '';
  const errors = [s.push_error, s.pull_error].filter((e): e is string => Boolean(e));
  if (errors.length > 0) return `${errors.join(' ')}${at}. IAM changes of this instance do not reach the other instances until it works`;
  if (s.iam_mode_conflict) return s.iam_mode_conflict;
  return 'A change waits for the next upload to the sync bucket';
}

/** The title over `syncProblem`: a mode alarm is no failure (the sync runs and merges), so it does not say that the sync does not work. */
export function syncProblemTitle(s: SyncStatus | null | undefined): string {
  const failed = Boolean(s?.push_error || s?.pull_error);
  return s?.iam_mode_conflict && !failed ? 'The instances use different IAM modes' : 'The sync does not work';
}
