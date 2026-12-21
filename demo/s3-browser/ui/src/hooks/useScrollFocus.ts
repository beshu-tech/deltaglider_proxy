import { useLayoutEffect, type RefObject } from 'react';

/**
 * A box that scrolls sideways can be reached by keyboard only when it is a tab stop (axe scrollable-region-focusable).
 * While its content overflows, it gets tabindex 0 and a name; when it fits, it is no extra stop.
 */
const HEADING = /^H[1-6]$/;

/** The text of the heading above the box (the nearest earlier heading among its ancestors' siblings), or ''. */
function headingAbove(el: HTMLElement): string {
  for (let node: HTMLElement | null = el; node; node = node.parentElement) {
    for (let sib = node.previousElementSibling; sib; sib = sib.previousElementSibling) {
      if (HEADING.test(sib.tagName)) return (sib.textContent ?? '').trim();
    }
  }
  return '';
}

/** A region name that is unique on the page: the label and its section, numbered from the second box of one section (axe landmark-unique). */
function scrollRegionName(el: HTMLElement, label: string): string {
  const heading = headingAbove(el);
  const base = heading ? `${label}: ${heading}` : label;
  el.dataset.scrollBase = base;
  const same = Array.from(document.querySelectorAll<HTMLElement>('[data-scroll-base]')).filter((o) => o.dataset.scrollBase === base);
  const index = same.indexOf(el);
  return index > 0 ? `${base} (${index + 1})` : base;
}

/** `watch`: a value whose change means the content was replaced (a diagram drawn after the first render). */
export function useScrollFocus(ref: RefObject<HTMLElement | null>, label: string, watch?: unknown): void {
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const sync = () => {
      if (el.scrollWidth > el.clientWidth + 1 || el.scrollHeight > el.clientHeight + 1) {
        el.tabIndex = 0;
        el.setAttribute('role', 'region');
        el.setAttribute('aria-label', scrollRegionName(el, label));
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
  }, [ref, label, watch]);
}
