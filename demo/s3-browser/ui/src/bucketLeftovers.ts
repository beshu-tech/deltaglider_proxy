import type { AdminConfig } from './adminApi';
import { hasOwnEncryption, policyToRow } from './components/bucketPolicyPayload';
import { formatBytes, quantity } from './utils';

type Policy = NonNullable<AdminConfig['bucket_policies']>[string];

/** The stored settings of a bucket name that stay after the bucket is deleted: the ones that change what a new bucket does. */
function leftoverList(p: Policy): string[] {
  const out: string[] = [];
  if (p.quota_bytes != null) out.push(`a quota of ${formatBytes(p.quota_bytes)}`);
  if (p.backend) out.push(`the route to backend ${p.backend}`);
  if (p.alias) out.push(`the name ${p.alias} on the backend`);
  if (p.replication_target_only) out.push('replication target only');
  if (p.compression != null) out.push(`compression ${p.compression ? 'on' : 'off'}`);
  if (hasOwnEncryption(policyToRow('', p))) out.push('its own encryption key');
  return out;
}

/** What anonymous clients can read in a new bucket with these settings, in words ('' when nothing). */
function publicWords(p: Policy): string {
  const prefixes = p.public_prefixes ?? [];
  if (p.public || prefixes.includes('')) return 'is public at once: anyone can read it without credentials';
  if (prefixes.length > 0) return `is public under ${prefixes.join(', ')} at once: anyone can read those objects without credentials`;
  return '';
}

/** The Delete Bucket sentence on settings that stay ('' when the bucket has none). The deleted bucket's config stays by design. */
export function leftoverSentence(p: Policy | undefined): string {
  if (!p) return '';
  const list = leftoverList(p);
  const head = list.length > 0 ? `Its settings stay (${list.join(', ')}).` : 'Its settings stay.';
  const open = publicWords(p);
  return open ? `${head} A new bucket with this name gets them and ${open}.` : `${head} A new bucket with this name gets them.`;
}

/** The part of the classic Buckets summary on names that have settings and no bucket ('' when none). */
export function leftoverCountText(n: number): string {
  return n === 0 ? '' : ` · ${quantity(n, 'name')} ${n === 1 ? 'has' : 'have'} settings and no bucket`;
}
