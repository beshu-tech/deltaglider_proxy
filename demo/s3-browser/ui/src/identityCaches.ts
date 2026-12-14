/**
 * Module-level caches that hold what one signed-in identity saw. Sign Out
 * does not reload the page, so `dropClient` (s3client.ts) empties them on
 * every change of credentials. A new module-level cache registers here
 * (guard: identityCaches.test.tsx).
 */
const clears: (() => void)[] = [];

export function registerIdentityCache(clear: () => void): void {
  clears.push(clear);
}

export function forgetIdentityCaches(): void {
  for (const clear of clears) clear();
}
