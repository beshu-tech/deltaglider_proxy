// === Rows a sync merge kept aside ===
import { adminJson, adminRequest } from './core';

/** The `kind` values of a kept-aside row (`Kind::slug` in src/config_db/held.rs); `unreadable` = this release cannot read it. */
export const HELD_ROW_KINDS = ['mapping_rule', 'membership', 'group', 'user', 'provider', 'unreadable'] as const;

/** One kept-aside row, as `GET /api/admin/iam/held` names it. */
export interface HeldRow {
  key: string;
  kind: (typeof HELD_ROW_KINDS)[number];
  label: string;
  /** Why Restore cannot run now (a sentence), or null when it can. */
  blocked_by: string | null;
  held_at: string;
}

export async function getHeldRows(): Promise<HeldRow[]> {
  const body = await adminJson<{ rows: HeldRow[] }>('/api/admin/iam/held', { context: 'Load the kept-aside changes' });
  return body.rows;
}

export async function restoreHeldRow(key: string): Promise<void> {
  await adminRequest(`/api/admin/iam/held/${encodeURIComponent(key)}/restore`, { method: 'POST', context: 'Restore the change' });
}

export async function discardHeldRow(key: string): Promise<void> {
  await adminRequest(`/api/admin/iam/held/${encodeURIComponent(key)}`, { method: 'DELETE', context: 'Discard the change' });
}
