import { useEffect, useRef } from 'react';

/** Asks the page whether a route change may go on; it answers in its own UI. */
type LeaveGuard = () => Promise<boolean>;

const guards: LeaveGuard[] = [];

/** The question of the newest mounted guard, or null when none holds the page. */
export function pendingLeaveQuestion(): Promise<boolean> | null {
  const guard = guards[guards.length - 1];
  return guard ? guard() : null;
}

/**
 * While `ask` is set, every SPA route change (links, Back, Forward) waits for
 * its answer (useUrlRouter), and a tab close or reload gets the browser's prompt.
 */
export function useLeaveGuard(ask: LeaveGuard | null) {
  const current = useRef(ask);
  current.current = ask;
  const active = ask !== null;
  useEffect(() => {
    if (!active) return;
    const guard: LeaveGuard = () => current.current?.() ?? Promise.resolve(true);
    const beforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      // Chrome before 119 needs returnValue.
      e.returnValue = '';
    };
    guards.push(guard);
    window.addEventListener('beforeunload', beforeUnload);
    return () => {
      guards.splice(guards.indexOf(guard), 1);
      window.removeEventListener('beforeunload', beforeUnload);
    };
  }, [active]);
}
