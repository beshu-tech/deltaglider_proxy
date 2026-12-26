import { useEffect, useRef, type RefObject } from 'react';

/**
 * R29-4: a new folder or bucket unmounts the row that had focus. When focus is on that list, or already lost,
 * it goes to the main region, as in the new interface (the next Tab starts in the page, not at "Skip to main content").
 */
export function useFocusMainOnPlaceChange(main: RefObject<HTMLElement | null>, place: string): void {
  const last = useRef(place);
  useEffect(() => {
    if (last.current === place) return;
    last.current = place;
    const active = document.activeElement;
    const lost = !active || active === document.body || !active.isConnected;
    if (lost || active.closest('[role="grid"]')) main.current?.focus({ preventScroll: true });
  }, [main, place]);
}
