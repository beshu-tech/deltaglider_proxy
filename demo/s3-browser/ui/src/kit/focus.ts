import { useEffect, useRef, useState, type RefObject } from 'react';

/** A layer that opens over the page: a menu, a dialog, a pane, the toast, an AntD modal, drawer or dropdown. */
const LAYER =
  '[role=menu], [role=dialog], [role=alertdialog], .kit-popover, .kit-scrim, .kit-pane, .kit-toast-region, .ant-modal-root, .ant-drawer, .ant-dropdown';

// The last control outside every layer that had focus: where a layer opened from a menu item came from.
let pageControl: HTMLElement | null = null;
if (typeof document !== 'undefined') {
  document.addEventListener(
    'focusin',
    (e) => {
      const t = e.target;
      if (t instanceof HTMLElement && !t.closest(LAYER)) pageControl = t;
    },
    true,
  );
}

/**
 * Where focus goes back to when a layer that opens now (a dialog, a pane, a menu)
 * closes: the focused element, for a menu item the button of its menu, and when
 * the menu already closed (focus is on <body>) the last control of the page.
 */
export function focusOpener(): HTMLElement | null {
  const active = document.activeElement;
  if (active instanceof HTMLElement && active !== document.body) {
    if (active.closest('.kit-popover, .ant-dropdown')) {
      const trigger = document.querySelector<HTMLElement>('button[aria-expanded="true"]');
      if (trigger) return trigger;
    } else return active;
  }
  return pageControl?.isConnected ? pageControl : null;
}

/** The stable place of a page: its heading, else its main region. */
function stableTarget(): HTMLElement | null {
  const q = (css: string) => document.querySelector<HTMLElement>(css);
  return q('main h1[tabindex="-1"]') ?? q('main[tabindex="-1"], [role=main][tabindex="-1"], #main-content');
}

/**
 * THE rule for a layer that closed: when focus is lost (on <body>, gone, or still in `layer`),
 * it goes to the opener, and when the opener is gone to the stable target of the page.
 * Focus that the page moved on purpose is left alone. It keeps watching for half a second: an inert page can refuse
 * focus at first, and a page that loads has no target yet or drops its loading heading.
 */
export function restoreFocus(opener: HTMLElement | null, layer?: string): void {
  const lostFocus = (): boolean => {
    const a = document.activeElement;
    return a === null || a === document.body || !a.isConnected || (layer !== undefined && a.closest(layer) !== null);
  };
  let placed: Element | null = null;
  const attempt = () => {
    for (const target of [opener, stableTarget()]) {
      if (!target?.isConnected) continue;
      target.focus();
      if (document.activeElement === target) {
        placed = target;
        return;
      }
    }
  };
  if (!lostFocus()) return;
  attempt();
  // A page that is still loading has no target yet, or its loading heading leaves: watch for about half a second.
  // A press or a key means the user took over.
  let frames = 30;
  const stop = () => {
    frames = 0;
  };
  window.addEventListener('pointerdown', stop, { once: true, capture: true });
  window.addEventListener('keydown', stop, { once: true, capture: true });
  const again = () => {
    if (frames-- > 0) {
      // An opener that is disabled now (a bar button that waits for its request) takes focus when it can.
      if (lostFocus() || (opener?.isConnected && placed !== opener && document.activeElement === placed)) attempt();
      requestAnimationFrame(again);
    } else {
      window.removeEventListener('pointerdown', stop, true);
      window.removeEventListener('keydown', stop, true);
    }
  };
  requestAnimationFrame(again);
}

/** The focused control is about to leave the page (a dismissed tip): once it left, focus goes to the opener or the stable target. */
export function focusAfterRemoval(opener: HTMLElement | null = null): void {
  requestAnimationFrame(() => restoreFocus(opener));
}

/**
 * Mount inside a dialog: when it closes, focus goes back to its opener (the page's stable
 * target when that is gone). `landed` says the dialog ended in a navigation: then focus goes to the new page. `skip` says another layer that closes with it places focus.
 */
export function ReturnFocus({ landed, skip }: { landed?: () => boolean; skip?: () => boolean }) {
  const [opener] = useState(focusOpener);
  const landedRef = useRef(landed);
  landedRef.current = landed;
  const skipRef = useRef(skip);
  skipRef.current = skip;
  useEffect(
    () => () => {
      queueMicrotask(() => {
        if (!skipRef.current?.()) restoreFocus(landedRef.current?.() ? null : opener);
      });
    },
    [opener],
  );
  return null;
}

/** Give focus back to `opener` when it is still in the page, else to `fallback`. */
export function returnFocus(opener: HTMLElement | null, fallback: HTMLElement | null | (() => boolean)) {
  if (opener?.isConnected) opener.focus();
  else if (typeof fallback === 'function') fallback();
  else fallback?.focus();
}

/** A row of a list or a table: the unit that a delete removes. */
const ROW = 'tr, .kit-row';
const FOCUSABLE = 'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), [tabindex]:not([tabindex="-1"])';

function controlsOf(row: Element): HTMLElement[] {
  if (row.matches(FOCUSABLE)) return [row as HTMLElement];
  return [...row.querySelectorAll<HTMLElement>(FOCUSABLE)];
}

function rowsOf(parent: Element): Element[] {
  return [...parent.children].filter((c) => c.matches(ROW));
}

/** Where the focused control was: its row, the row's place in its list, and the control's place in the row. */
interface FocusPlace {
  el: HTMLElement;
  row: Element | null;
  parent: Element | null;
  pos: number;
  index: number;
  /** The first control after the whole list (the "Add" button below it): where an emptied list sends focus. */
  after: HTMLElement | null;
}

function placeOf(el: HTMLElement): FocusPlace {
  const row = el.closest(ROW);
  const parent = row?.parentElement ?? null;
  const after = parent ? ([...document.querySelectorAll<HTMLElement>(FOCUSABLE)].find((c) => !parent.contains(c) && parent.compareDocumentPosition(c) & Node.DOCUMENT_POSITION_FOLLOWING) ?? null) : null;
  return { el, row, parent, pos: parent && row ? rowsOf(parent).indexOf(row) : -1, index: row ? controlsOf(row).indexOf(el) : -1, after };
}

function lost(): boolean {
  const a = document.activeElement;
  return a === null || a === document.body || !a.isConnected;
}

/** The control that takes focus after `place.el` left: the same control of its row, of the row now at its place, of the row before, else the first one at or after the list. */
function neighbourOf(place: FocusPlace, root: HTMLElement): HTMLElement | null {
  const pick = (row: Element | undefined | null) => {
    if (!row?.isConnected) return null;
    const controls = controlsOf(row);
    return controls[Math.min(Math.max(place.index, 0), controls.length - 1)] ?? null;
  };
  if (place.row?.isConnected) return pick(place.row);
  if (place.parent?.isConnected && place.pos >= 0) {
    const rows = rowsOf(place.parent);
    const found = pick(rows[place.pos]) ?? pick(rows[place.pos - 1]);
    if (found) return found;
  }
  // An emptied list: the control after it (the "Add" button below it), not the page's first link.
  if (place.after?.isConnected && root.contains(place.after)) return place.after;
  return root.querySelector<HTMLElement>(FOCUSABLE) ?? root.querySelector<HTMLElement>('h1[tabindex="-1"]');
}

/** A control removed from `root` hands focus to a near neighbour, never to <body>.
 *  `rescue()` does it on demand (selection mode ends after a delete) and says if it did. */
export function useFocusKeeper(root: RefObject<HTMLElement | null>): { rescue: () => boolean } {
  const last = useRef<FocusPlace | null>(null);
  const rescue = useRef<() => boolean>(() => false);
  useEffect(() => {
    const node = root.current;
    if (!node) return;
    rescue.current = () => {
      const place = last.current;
      if (!place || place.el.isConnected) return false;
      const target = neighbourOf(place, node);
      if (!target) return false;
      last.current = null;
      target.focus();
      if (document.activeElement === target) return true;
      // An inert page (a modal still closing) refuses focus: keep the place for the next try.
      last.current = place;
      return false;
    };
    const onFocusIn = (e: FocusEvent) => {
      if (e.target instanceof HTMLElement && e.target !== node) last.current = placeOf(e.target);
    };
    // Focus that moves to a control outside `node` (not a menu or dialog it opened) ends the place.
    const onPageFocusIn = (e: FocusEvent) => {
      const t = e.target;
      if (t instanceof Element && !node.contains(t) && !t.closest(LAYER)) last.current = null;
    };
    // A blur to nowhere (a press on empty space) forgets the place: only a removal moves focus.
    const onFocusOut = (e: FocusEvent) => {
      const el = e.target;
      queueMicrotask(() => {
        if (el instanceof HTMLElement && el.isConnected && lost() && last.current?.el === el) last.current = null;
      });
    };
    const watcher = new MutationObserver(() => {
      if (lost()) rescue.current();
    });
    node.addEventListener('focusin', onFocusIn);
    document.addEventListener('focusin', onPageFocusIn);
    node.addEventListener('focusout', onFocusOut);
    // The whole page, and inert going off: a modal that closes with the row drops focus outside `node`.
    watcher.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['inert'] });
    return () => {
      node.removeEventListener('focusin', onFocusIn);
      document.removeEventListener('focusin', onPageFocusIn);
      node.removeEventListener('focusout', onFocusOut);
      watcher.disconnect();
    };
  }, [root]);
  const api = useRef({ rescue: () => rescue.current() });
  return api.current;
}

/** A control where keys type text: a page key (Esc, /) leaves it alone. A check box or a radio is not one. */
export function isTextEntry(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target instanceof HTMLInputElement) return !['checkbox', 'radio', 'button', 'submit', 'reset', 'range', 'color', 'file'].includes(target.type);
  return target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement || target.isContentEditable;
}

/**
 * A native box or switch is a 1 px input at the start of its row, so the browser counts it as
 * visible while the row lies under a bar. Scroll the whole row (or label) into view on focus.
 */
export function useRevealFocus(): void {
  useEffect(() => {
    const onFocus = (e: FocusEvent) => {
      if (!(e.target instanceof HTMLElement)) return;
      (e.target.closest('label, .kit-row') ?? e.target).scrollIntoView?.({ block: 'nearest' });
    };
    document.addEventListener('focusin', onFocus);
    return () => document.removeEventListener('focusin', onFocus);
  }, []);
}
