// The bucket lists of the one-off jobs that the Jobs page starts (Heal Metadata, Re-Encrypt): one rule for both interfaces.
import type { EffectiveEncryption } from './adminApi';
import { describeBucketEncryption } from './bucketEncryption';

/** The fields of a bucket origin that the lists read. */
export interface PickOrigin {
  name: string;
  backend_name?: string | null;
  effective_encryption?: EffectiveEncryption | null;
}

export interface PickRow {
  bucket: string;
  backend: string;
  /** Re-Encrypt only: the encryption of the bucket, with its legacy key. */
  encryption?: string;
}

/** Every bucket, with the backend that the server resolved for it (`backend_name`: routes, aliases, the default). */
export function healRows(origins: readonly PickOrigin[]): PickRow[] {
  return origins.map((o) => ({ bucket: o.name, backend: o.backend_name?.trim() || 'default' }));
}

/** The buckets a re-encrypt can change (the server's `effective_encryption.reencrypt`), and how many it skips. */
export function reencryptRows(origins: readonly PickOrigin[]): { rows: PickRow[]; skipped: number } {
  const rows: PickRow[] = [];
  let skipped = 0;
  for (const o of origins) {
    const eff = o.effective_encryption;
    if (!eff?.reencrypt) {
      skipped += 1;
      continue;
    }
    const enc = describeBucketEncryption(eff).label;
    rows.push({ bucket: o.name, backend: eff.backend, encryption: eff.legacy_key_id ? `${enc}, legacy key ${eff.legacy_key_id}` : enc });
  }
  return { rows, skipped };
}

/** The rows whose bucket or backend holds the search text, in any case. */
export function searchRows(rows: readonly PickRow[], search: string): PickRow[] {
  const needle = search.trim().toLowerCase();
  if (!needle) return [...rows];
  return rows.filter((r) => r.bucket.toLowerCase().includes(needle) || r.backend.toLowerCase().includes(needle));
}

/** After a start, only the buckets that failed stay selected: a second start must not send the started ones again. */
export function keepFailed(selected: readonly string[], errors: ReadonlyArray<{ bucket: string }>): string[] {
  const failed = new Set(errors.map((e) => e.bucket));
  return selected.filter((b) => failed.has(b));
}
