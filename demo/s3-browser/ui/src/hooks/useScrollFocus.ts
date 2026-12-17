import { useLayoutEffect, type RefObject } from 'react';

/**
 * A box that scrolls sideways can be reached by keyboard only when it is a tab stop (axe scrollable-region-focusable).
 * While its content overflows, it gets tabindex 0 and a name; when it fits, it is no extra stop.
 */
export function useScrollFocus(ref: RefObject<HTMLElement | null>, label: string): void {
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const sync = () => {
      if (el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1) {
        el.tabIndex = 0;
        el.setAttribute('role', 'region');
        el.setAttribute('aria-label', label);
      } else {
        el.removeAttribute('tabindex');
        el.removeAttribute('role');
        el.removeAttribute('aria-label');
      }
    };
    sync();
    if (typeof ResizeObserver === 'undefined') return;
    const watcher = new ResizeObserver(sync);
    watcher.observe(el);
    // The content (a table's columns) can change size with no change of the box.
    for (const child of Array.from(el.children)) watcher.observe(child);
    return () => watcher.disconnect();
  }, [ref, label]);
}
