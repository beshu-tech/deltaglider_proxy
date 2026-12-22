/**
 * THE rule for "a backend does not answer", for both interfaces. The one reader is `useDownBackends`
 * (queries/backends.ts); a page asks it and never looks at a health entry itself (source test backendHealthSource.test.ts).
 * Pure: the whole table is unit-tested.
 */
import type { BackendInfo } from './adminApi';
import { isGated } from './backendFacts';
import type { BucketInfo } from './types';

/** A backend that the proxy cannot use: it does not answer, or it refuses the proxy's credentials. */
export interface DownBackend {
  name: string;
  status: 'unreachable' | 'auth-rejected';
}

/** Pure: what a down backend does, in the one wording of every page. */
export function downBackendVerb(status: DownBackend['status']): string {
  return status === 'unreachable' ? 'does not answer' : 'refuses the proxy’s credentials';
}

/** Pure: one sentence per down backend. */
export function downBackendsSentences(down: DownBackend[]): string {
  return down.map((b) => `The backend “${b.name}” ${downBackendVerb(b.status)}.`).join(' ');
}

/** Pure: the backends that the server's last health check of each closed (`GET /backends`), without the bucket flags. */
export function downFromHealth(backends: readonly BackendInfo[]): DownBackend[] {
  return backends.flatMap((b) => (isGated(b.health) ? [{ name: b.name, status: b.health?.status === 'unreachable' ? ('unreachable' as const) : ('auth-rejected' as const) }] : []));
}

/** Pure: the backends of the buckets that the server's bucket list flags (`HealthVerdict::cause` text), which is as soon as a failed request shows it. */
function downFromFlaggedBuckets(buckets: readonly BucketInfo[]): DownBackend[] {
  return buckets.flatMap((b) =>
    b.unavailable && b.backend?.backendName ? [{ name: b.backend.backendName, status: b.unavailable.startsWith('credentials rejected') ? ('auth-rejected' as const) : ('unreachable' as const) }] : [],
  );
}

/** Pure: every backend that one of the two answers of the server calls down, once each, in the order of the backend list. */
export function downBackends(backends: readonly BackendInfo[], flagged: readonly BucketInfo[]): DownBackend[] {
  const out = new Map<string, DownBackend>();
  for (const d of [...downFromHealth(backends), ...downFromFlaggedBuckets(flagged)]) if (!out.has(d.name)) out.set(d.name, d);
  const order = new Map(backends.map((b, i) => [b.name, i] as const));
  return [...out.values()].sort((a, b) => (order.get(a.name) ?? Infinity) - (order.get(b.name) ?? Infinity));
}
