import { useEffect, useRef, useState, type RefObject } from 'react';

/**
 * Where focus goes back to when a layer that opens now (a mode, a pane)
 * closes: the focused element, or for a menu item the button of its menu.
 */
export function focusOpener(): HTMLElement | null {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || active === document.body) return null;
  if (active.closest('.kit-popover')) return document.querySelector<HTMLElement>('button[aria-expanded="true"]');
  return active;
}

/**
 * Mount inside a dialog: when it closes and focus is left on <body>, focus goes
 * back to its opener. React may lift the page's `inert` after react-aria tries.
 */
export function ReturnFocus() {
  const [opener] = useState(focusOpener);
  useEffect(
    () => () => {
      queueMicrotask(() => {
        const active = document.activeElement;
        if ((active === null || active === document.body) && opener?.isConnected) opener.focus();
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
/** A menu or dialog that a row control opens: focus there keeps the row's place. */
const LAYER = '[role=menu], [role=dialog], [role=alertdialog], .kit-popover';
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
}

function placeOf(el: HTMLElement): FocusPlace {
  const row = el.closest(ROW);
  const parent = row?.parentElement ?? null;
  return { el, row, parent, pos: parent && row ? rowsOf(parent).indexOf(row) : -1, index: row ? controlsOf(row).indexOf(el) : -1 };
}

function lost(): boolean {
  const a = document.activeElement;
  return a === null || a === document.body || !a.isConnected;
}

/** The control that takes focus after `place.el` left: the same control of its row, of the row now at its place, of the row before, else the first left in `root`. */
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
