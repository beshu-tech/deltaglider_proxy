import { useEffect, useRef } from 'react';

/** The close of each open overlay, oldest first. The router asks the newest one on browser Back. */
type Close = () => void;
const open: Close[] = [];

/** True while a dialog, drawer or palette is open. */
export function hasOpenOverlay(): boolean {
  return open.length > 0;
}

/** Closes the newest open overlay, the way its Esc does (a dialog with typed input asks first). */
export function closeTopOverlay(): void {
  open[open.length - 1]?.();
}

/** THE rule for Back: while `active`, browser Back closes this overlay and does not leave the page (useUrlRouter). */
export function useBackClosesOverlay(close: () => void, active = true): void {
  const current = useRef(close);
  current.current = close;
  useEffect(() => {
    if (!active) return;
    const entry = () => current.current();
    open.push(entry);
    return () => {
      open.splice(open.indexOf(entry), 1);
    };
  }, [active]);
}
