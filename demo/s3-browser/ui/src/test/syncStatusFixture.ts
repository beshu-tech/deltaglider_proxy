import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import type { SyncStatus } from '../syncStatus';

/** The answers of `GET /config/sync` as the server test serialises them (`sync_status_shape_tests`). */
export const SYNC_STATUS_SERVER = JSON.parse(
  readFileSync(join(__dirname, '../../../../../tests/fixtures/admin_sync_status_contract.json'), 'utf8'),
) as { healthy: SyncStatus; failing: SyncStatus };

/** The upload error of the failing answer. */
export const FAILING_PUSH_ERROR: string = (() => {
  const text = SYNC_STATUS_SERVER.failing.push_error;
  if (!text) throw new Error('the failing fixture has no push_error');
  return text;
})();
