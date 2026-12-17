import { useEffect, useRef, type RefObject } from 'react';
import { focusAfterRemoval, focusOpener, restoreFocus } from '../kit/focus';

/**
 * While `active`, remember what had focus before; when it ends (or the
 * component unmounts), put focus back there, else on the main region.
 * Without it, an overlay closed by Escape or a URL change left focus on
 * <body> and the next Tab started from the top of the page.
 */
export function useRestoreFocus(active: boolean): void {
  // Read during render, on the render that opens: by the time an effect runs,
  // the overlay's autoFocus already moved focus inside it.
  const opener = useRef<HTMLElement | null>(null);
  const wasActive = useRef(false);
  if (active && !wasActive.current) opener.current = typeof document !== 'undefined' ? focusOpener() : null;
  wasActive.current = active;

  useEffect(() => {
    if (!active) return;
    return () => {
      const target = opener.current;
      // After the overlay's own teardown (AntD moves focus as it closes).
      setTimeout(() => restoreFocus(target, '.ant-drawer, .ant-modal-root, .ant-modal-wrap'), 0);
    };
  }, [active]);
}

/**
 * A control that opens an inline editor (and goes away or is disabled while it is open): focus moves to the
 * first control of the editor when it opens, and back to the opener (else the page) when it closes.
 */
export function useFocusRegion(open: boolean): RefObject<HTMLDivElement | null> {
  const region = useRef<HTMLDivElement>(null);
  const opener = useRef<HTMLElement | null>(null);
  const wasOpen = useRef(false);
  if (open && !wasOpen.current) opener.current = typeof document !== 'undefined' ? focusOpener() : null;
  wasOpen.current = open;
  useEffect(() => {
    if (!open) return;
    const first = region.current?.querySelector<HTMLElement>('input:not([type="hidden"]):not(:disabled), select:not(:disabled), textarea:not(:disabled), button:not(:disabled)');
    first?.focus({ preventScroll: true });
    return () => focusAfterRemoval(opener.current);
  }, [open]);
  return region;
}
