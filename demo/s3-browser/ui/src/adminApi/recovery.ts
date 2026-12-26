// === Config DB Recovery ===
import { adminFetch, refusalBody, safeJson } from './core';

interface RecoverDbResponse {
  success: boolean;
  error?: string;
}

/** A wrong key answers 401 (404/400 for other refusals) with
 *  `{success: false, error}`: the caller shows that sentence as it is. */
export async function recoverDb(configDbKey: string): Promise<RecoverDbResponse> {
  const res = await adminFetch('/api/admin/recover-db', 'POST', { config_db_key: configDbKey });
  const refused = await refusalBody<RecoverDbResponse>(res, (b) => b.success === false);
  if (refused) return refused;
  return safeJson<RecoverDbResponse>(res);
}
