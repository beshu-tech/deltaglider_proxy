import { useSyncExternalStore } from 'react';
import { registerIdentityCache } from './identityCaches';
import type { S3Object } from './types';

/**
 * A listing of an S3-backed bucket carries no hashes, so it cannot tell the folder's baseline from another delta;
 * a HEAD can. A surface that reads the HEAD records the answer here, and the listing shows the same word.
 */
const learned = new Set<string>();
const listeners = new Set<() => void>();
let version = 0;

const idOf = (bucket: string, key: string) => `${bucket}\u0000${key}`;

/** The HEAD of `key` says it is the folder's baseline. */
export function learnBaseline(bucket: string, key: string): void {
  const id = idOf(bucket, key);
  if (learned.has(id)) return;
  learned.add(id);
  version += 1;
  listeners.forEach((l) => l());
}

/** Forget what the HEADs said (a test, or a sign-out). */
export function forgetBaselines(): void {
  if (learned.size === 0) return;
  learned.clear();
  version += 1;
  listeners.forEach((l) => l());
}

const subscribe = (l: () => void) => {
  listeners.add(l);
  return () => void listeners.delete(l);
};

/** Re-renders when a HEAD teaches a baseline. */
export function useBaselineVersion(): number {
  return useSyncExternalStore(subscribe, () => version);
}

/** THE rows of a listing with the baselines that a HEAD showed: the same array when none applies. Pure. */
export function withLearnedBaselines(bucket: string, objects: S3Object[]): S3Object[] {
  if (learned.size === 0) return objects;
  return objects.some((o) => !o.isBaseline && learned.has(idOf(bucket, o.key)))
    ? objects.map((o) => (!o.isBaseline && learned.has(idOf(bucket, o.key)) ? { ...o, isBaseline: true } : o))
    : objects;
}

registerIdentityCache(() => {
  learned.clear();
  version += 1;
  listeners.forEach((l) => l());
});
