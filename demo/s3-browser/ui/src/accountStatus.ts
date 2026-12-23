import { useSyncExternalStore } from 'react';
import { registerIdentityCache } from './identityCaches';

/** Whether the signed-in account is disabled, as the last `whoami` said. A wrong-key answer of S3 then means "disabled", not "wrong keys". */
let disabled = false;
const listeners = new Set<() => void>();

/** Record the account state of a `whoami` answer. */
export function noteAccount(info: { user: { enabled?: boolean } | null }): void {
  const next = info.user?.enabled === false;
  if (next === disabled) return;
  disabled = next;
  listeners.forEach((fn) => fn());
}

// Another identity must not inherit the flag of the previous one.
registerIdentityCache(() => {
  if (!disabled) return;
  disabled = false;
  listeners.forEach((fn) => fn());
});

export function isAccountDisabled(): boolean {
  return disabled;
}

/** Re-renders when the account state changes. */
export function useAccountDisabled(): boolean {
  return useSyncExternalStore(
    (fn) => {
      listeners.add(fn);
      return () => void listeners.delete(fn);
    },
    isAccountDisabled,
    isAccountDisabled,
  );
}
