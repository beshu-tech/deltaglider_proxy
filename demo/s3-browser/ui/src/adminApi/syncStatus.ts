import { ApiError } from '../errorHandling';
import type { SyncStatus } from '../syncStatus';
import { adminJson } from './core';

/** The sync health of this instance; `null` when no sync bucket runs (the server answers 404). */
export async function getSyncStatus(): Promise<SyncStatus | null> {
  try {
    return (await adminJson<{ status: SyncStatus }>('/api/admin/config/sync', { context: 'Config database sync' })).status;
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return null;
    throw e;
  }
}
