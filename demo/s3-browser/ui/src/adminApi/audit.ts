// ─────────────────────────────────────────────────────────────
// Audit log (Wave 11 — Diagnostics → Audit panel)
// ─────────────────────────────────────────────────────────────
import { adminJson } from './core';

/**
 * One entry from the in-memory audit ring. Server-side type lives
 * in `src/audit.rs::AuditEntry` — keep this in sync if either side
 * adds fields.
 */
export interface AuditEntry {
  timestamp: string; // ISO-8601 UTC
  /** `record`: an action of an admin or of the proxy; `traffic`: every S3 event and every action without an admin session (each class has its own ring). */
  class: 'record' | 'traffic';
  action: string;
  user: string;
  target: string;
  ip: string;
  ua: string;
  bucket: string;
  path: string;
  /** Further fields of an event (`matched_block`, `method`); absent when empty. */
  extra?: Record<string, string>;
}

interface AuditResponse {
  entries: AuditEntry[];
  limit: number;
}

/**
 * Fetch the most-recent `limit` audit entries (newest first). The server
 * caps `limit` at twice the ring size (`DGP_AUDIT_RING_SIZE`, one ring per class).
 */
export async function fetchAudit(limit = 100): Promise<AuditResponse> {
  return adminJson(`/api/admin/audit?limit=${encodeURIComponent(limit)}`, {
    context: 'Audit fetch',
  });
}
