import { useEffect, useState } from 'react';

/** A wait that lasts this long also gets a line of text: a spinner alone does not say that the proxy is slow. */
export const SLOW_WAIT_MS = 2000;
export const SLOW_WAIT_TEXT = 'Still waiting for the proxy…';

/** True once `ms` have passed since mount. */
export function useAfter(ms: number): boolean {
  const [due, setDue] = useState(ms <= 0);
  useEffect(() => {
    if (ms <= 0) return;
    const t = window.setTimeout(() => setDue(true), ms);
    return () => window.clearTimeout(t);
  }, [ms]);
  return due;
}
