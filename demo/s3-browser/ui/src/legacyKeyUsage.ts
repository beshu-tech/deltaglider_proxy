// The words of the legacy-key scan: what it found, in one sentence. Shared by both interfaces.
import type { LegacyKeyUsage } from './adminApi';

const plural = (n: number, one: string, many: string) => `${n.toLocaleString('en-US')} ${n === 1 ? one : many}`;

/** One sentence on what the legacy-key scan found. */
export function usageSummary(u: LegacyKeyUsage): string {
  const kid = u.legacy_key_id ?? '(unknown)';
  const where = plural(u.buckets.length, 'bucket', 'buckets');
  if (!u.complete) {
    return `The check stopped at its limit of ${u.limit.toLocaleString('en-US')} objects, so it cannot prove that no object uses the legacy key id ${kid}. Run a re-encrypt job on every bucket of this backend. Then check again through the admin API with a higher limit (GET /_/api/admin/backends/<name>/legacy-key-usage?limit=1000000).`;
  }
  const objects = u.objects_under_legacy_key;
  const refs = u.references_under_legacy_key;
  if (objects > 0 || refs > 0) {
    return `${plural(objects, 'object', 'objects')} and ${plural(refs, 'delta reference', 'delta references')} still use the legacy key id ${kid} (checked ${where}). Run a re-encrypt job on these buckets first.`;
  }
  if (u.errors.length > 0) {
    return `The check could not read everything, so it cannot prove that no object uses the legacy key id ${kid}.`;
  }
  return `No object uses the legacy key id ${kid}. The check read ${plural(u.objects_scanned, 'object', 'objects')} and ${plural(u.references_scanned, 'delta reference', 'delta references')} in ${where}.`;
}

