import { useEffect, useRef } from 'react';

/** Asks the page whether a route change may go on; it answers in its own UI. */
type LeaveGuard = () => Promise<boolean>;

const guards: LeaveGuard[] = [];
// Guards that only a session end reads: a dialog whose own request is pending still holds typed input.
const dropGuards: LeaveGuard[] = [];

/** True while a page or a dialog holds typed input that a session end would drop. */
export function holdsUnsavedInput(): boolean {
  return guards.length > 0 || dropGuards.length > 0;
}

/** The question of the newest mounted guard, or null when none holds the page. */
export function pendingLeaveQuestion(): Promise<boolean> | null {
  const guard = guards[guards.length - 1];
  return guard ? guard() : null;
}

/** The question of the newest dialog that holds input, even while its own request runs; null when none does. */
export function pendingDropQuestion(): Promise<boolean> | null {
  const guard = dropGuards[dropGuards.length - 1];
  return guard ? guard() : null;
}

/** While `ask` is set, a session end (sign out, expiry) asks it too, also when `useLeaveGuard` is off for a pending request. */
export function useDropGuard(ask: LeaveGuard | null) {
  const current = useRef(ask);
  current.current = ask;
  const active = ask !== null;
  useEffect(() => {
    if (!active) return;
    const guard: LeaveGuard = () => current.current?.() ?? Promise.resolve(true);
    dropGuards.push(guard);
    return () => {
      dropGuards.splice(dropGuards.indexOf(guard), 1);
    };
  }, [active]);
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
