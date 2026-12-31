import { formatDateTime } from './dateTime';

/** The `status` of `GET /config/sync`: what this instance saw last. */
export interface SyncStatus {
  last_pull_ok_at: number | null;
  last_push_ok_at: number | null;
  pull_error: string | null;
  push_error: string | null;
  last_error_at: number | null;
  pending_upload: boolean;
  healthy: boolean;
}

/** The sentence for a sync that does not work, or `null` when it is healthy (or not read yet). */
export function syncProblem(s: SyncStatus | null | undefined): string | null {
  if (!s || s.healthy) return null;
  const at = s.last_error_at ? ` (${formatDateTime(s.last_error_at * 1000)})` : '';
  const errors = [s.push_error, s.pull_error].filter((e): e is string => Boolean(e));
  if (errors.length > 0) return `${errors.join(' ')}${at}. IAM changes of this instance do not reach the other instances until it works`;
  return 'A change waits for the next upload to the sync bucket';
}
