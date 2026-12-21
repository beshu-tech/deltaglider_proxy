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
      if (t instanceof HTMLElement && !t.closest(LAYER)) pageControl = remember(t);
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
      if (trigger) return remember(trigger);
    } else return remember(active);
  }
  // A control that left the page may come back as a new element: `standIn` finds it when the layer closes.
  return pageControl;
}

/** What identifies a control across a re-render: the bar or row that holds it may mount a new element for the same control. */
interface Anchor {
  tag: string;
  label: string;
  row: string | null;
}
const anchors = new WeakMap<HTMLElement, Anchor>();

function labelOf(el: HTMLElement): string {
  // A big region has no name of its own: its text would only make a slow, wrong match.
  const text = el.childElementCount <= 6 ? (el.textContent ?? '') : '';
  return (el.getAttribute('aria-label') ?? text).trim().replace(/\s+/g, ' ').slice(0, 80);
}

function anchorOf(el: HTMLElement): Anchor {
  return { tag: el.tagName, label: labelOf(el), row: el.closest('[data-row-key]')?.getAttribute('data-row-key') ?? null };
}

/** Remember how to find `el` again when its element is replaced (a toolbar that unmounts while a dialog asks). */
function remember(el: HTMLElement | null): HTMLElement | null {
  if (el) anchors.set(el, anchorOf(el));
  return el;
}

/** The control itself, else the element that now stands for it (same tag, same name, same row). */
function standIn(el: HTMLElement | null): HTMLElement | null {
  if (!el || el.isConnected) return el;
  const a = anchors.get(el);
  if (!a || a.label === '') return null;
  const same = [...document.querySelectorAll<HTMLElement>(a.tag)].filter((c) => labelOf(c) === a.label && (c.closest('[data-row-key]')?.getAttribute('data-row-key') ?? null) === a.row);
  return same.find((c) => !c.hasAttribute('disabled')) ?? same[0] ?? null;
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
export function restoreFocus(opener: HTMLElement | null, layer?: string, followOpener = true): void {
  const lostFocus = (): boolean => {
    const a = document.activeElement;
    return a === null || a === document.body || !a.isConnected || (layer !== undefined && a.closest(layer) !== null);
  };
  let placed: Element | null = null;
  const attempt = () => {
    for (const target of [standIn(opener), stableTarget()]) {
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
      // An opener that is disabled now, or that a re-render replaces (a bar that remounts), takes focus when it can.
      const home = followOpener ? standIn(opener) : null;
      if (lostFocus() || (home?.isConnected && placed !== home && document.activeElement === placed)) attempt();
      requestAnimationFrame(again);
    } else {
      window.removeEventListener('pointerdown', stop, true);
      window.removeEventListener('keydown', stop, true);
    }
  };
  requestAnimationFrame(again);
}

let layerWatcher: MutationObserver | null = null;

/** A modal that opens on its frame or its Close icon (not on a button it chose) starts on its first field. */
function focusFirstFieldOfModal(): void {
  const modal = [...document.querySelectorAll<HTMLElement>('.ant-modal-wrap')].filter((w) => w.style.display !== 'none').pop();
  if (!modal) return;
  const active = document.activeElement;
  const idle = !active || active === document.body || !modal.contains(active) || active.matches('.ant-modal-wrap, .ant-modal, .ant-modal-content, .ant-modal-close, .ant-modal-section');
  if (idle) firstField(modal.querySelector('.ant-modal-body'))?.focus();
}

/** An AntD modal or drawer that is showing now (a closed one may stay in the page, hidden). */
function antLayerOpen(): boolean {
  return [...document.querySelectorAll<HTMLElement>('.ant-modal-wrap')].some((w) => w.style.display !== 'none') || document.querySelector('.ant-drawer-open') !== null;
}

/**
 * THE rule for every AntD modal and drawer: when the last one closes, focus goes back to the control that
 * was in use when it opened (a menu item is gone by then: its menu button), and when that is gone to the
 * page. One watcher here, so no modal has to remember it. Call once at start-up.
 */
export function installLayerFocusReturn(): () => void {
  if (layerWatcher) return () => undefined;
  let opener: HTMLElement | null = null;
  let open = false;
  // Each change is seen as it happens (the opener is the control in use now); the focus moves on the next frame, after the layer's own.
  const watcher = new MutationObserver(() => {
    const now = antLayerOpen();
    if (now === open) return;
    open = now;
    if (now) {
      opener = pageControl?.isConnected ? pageControl : null;
      requestAnimationFrame(focusFirstFieldOfModal);
    } else {
      const home = opener;
      requestAnimationFrame(() => restoreFocus(home, LAYER, false));
    }
  });
  layerWatcher = watcher;
  watcher.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'style'] });
  return () => {
    watcher.disconnect();
    layerWatcher = null;
  };
}

/** The first control of a form, a dialog or a row that a person types in. */
export const FIELD = 'input:not([type="hidden"]):not([type="checkbox"]):not([type="radio"]):not(:disabled), textarea:not(:disabled), select:not(:disabled)';

export function firstField(root: ParentNode | null): HTMLElement | null {
  return root?.querySelector<HTMLElement>(FIELD) ?? null;
}

/**
 * THE frame loop of a focus that waits for its target: `step` runs once per frame, up to `maxFrames`, and says true when
 * it is done. A press or a key means the user chose a place: the frame that is already queued then moves nothing.
 */
function watchFrames(maxFrames: number, step: () => boolean): void {
  let frames = maxFrames;
  let tookOver = false;
  const stop = () => {
    frames = 0;
    tookOver = true;
  };
  window.addEventListener('pointerdown', stop, { once: true, capture: true });
  window.addEventListener('keydown', stop, { once: true, capture: true });
  const look = () => {
    if (!tookOver && step()) frames = 0;
    if (frames-- > 0) requestAnimationFrame(look);
    else {
      window.removeEventListener('pointerdown', stop, true);
      window.removeEventListener('keydown', stop, true);
    }
  };
  requestAnimationFrame(look);
}

/**
 * Something that opens or adds a field (a new row, an editor): focus goes to what `find` returns once it is in the
 * page, within about half a second, unless the user pressed a key or the mouse first.
 */
export function focusWhenPresent(find: () => HTMLElement | null, maxFrames = 30): void {
  watchFrames(maxFrames, () => {
    const el = find();
    if (!el?.isConnected) return false;
    el.focus();
    return document.activeElement === el;
  });
}

/** The controls that Tab reaches, for a layer with no field. */
const TAB_STOP = 'button:not(:disabled), a[href], [tabindex="0"]';

/**
 * A drawer has opened: focus goes to its first field, else to its first control, never to the frame.
 * `layer` is the drawer's root; the newest open AntD drawer by default.
 */
export function focusDrawerStart(layer?: ParentNode | null): void {
  focusWhenPresent(() => {
    const root = layer ?? [...document.querySelectorAll('.ant-drawer-open .ant-drawer-body')].pop() ?? null;
    // A field that already has focus is the person's choice (a slow open can end after they typed): keep it.
    const now = document.activeElement;
    if (root && now instanceof HTMLElement && now !== root && root.contains(now) && now.matches(FIELD)) return now;
    return firstField(root) ?? root?.querySelector<HTMLElement>(TAB_STOP) ?? null;
  });
}

/** A page that replaced the one in focus (a sign-in): focus goes to its title once it is in the page, so a reader hears where they are. */
export function focusPageTitle(): void {
  // The title of the page that is leaving (the sign-in) is still here when this runs: it is never the target.
  const leaving = new Set<Element>(document.querySelectorAll('h1'));
  focusWhenPresent(() => {
    const h1 = [...document.querySelectorAll<HTMLElement>('h1')].find((h) => !leaving.has(h)) ?? null;
    if (h1 && !h1.hasAttribute('tabindex')) h1.tabIndex = -1;
    return h1;
  }, 240);
}

/** The first invalid control under `root`: one marked `aria-invalid`, or the first control of a field that shows an error (a composite field marks none). */
function invalidControl(root: ParentNode): HTMLElement | null {
  // A composite field marks its wrapper (a div): the control to focus is the first one inside it.
  const inside = (el: HTMLElement | null) => (el && !el.matches(FOCUSABLE) ? (el.querySelector<HTMLElement>(FOCUSABLE) ?? el) : el);
  const marked = inside(root.querySelector<HTMLElement>('[aria-invalid="true"]:not(:disabled)'));
  const shown = [...root.querySelectorAll('[data-testid="field-error"]')].map((e) => e.closest('.dg-field')?.querySelector<HTMLElement>(FOCUSABLE) ?? null).find((c) => c !== null) ?? null;
  if (!marked || !shown) return marked ?? shown;
  return marked.compareDocumentPosition(shown) & Node.DOCUMENT_POSITION_PRECEDING ? shown : marked;
}

/** The first field marked invalid in the top layer (the open drawer or dialog), else the page. */
function firstInvalid(): HTMLElement | null {
  const layers = [...document.querySelectorAll('.ant-modal-wrap, .ant-drawer-open, [role=dialog]')].filter((l) => invalidControl(l) !== null);
  return invalidControl(layers.pop() ?? document);
}

/** A submit that found errors: once they show, focus goes to the first invalid field, so the reader hears what to fix. */
export function focusFirstInvalid(): void {
  // A press or a key before the frame means the user went to a field of their own: never pull them back.
  let tookOver = false;
  const stop = () => {
    tookOver = true;
  };
  window.addEventListener('pointerdown', stop, { once: true, capture: true });
  window.addEventListener('keydown', stop, { once: true, capture: true });
  requestAnimationFrame(() => {
    window.removeEventListener('pointerdown', stop, true);
    window.removeEventListener('keydown', stop, true);
    if (!tookOver) firstInvalid()?.focus();
  });
}

// The button under the pointer while its press runs (cleared when that task ends): the blur that the press causes reads it.
let pressedButton = false;
if (typeof window !== 'undefined') {
  window.addEventListener(
    'pointerdown',
    (e) => {
      pressedButton = e.target instanceof Element && e.target.closest('button:not(:disabled), [role="button"]:not([aria-disabled="true"]), a[href]') !== null;
      setTimeout(() => {
        pressedButton = false;
      });
    },
    true,
  );
}

/**
 * THE rule for "a field lost focus, show its error": not when a press on a button caused the blur. The error line
 * would push the button away from under the pointer and the press would be lost; the press itself (submit) shows it.
 * A disabled button never counts: a press on it is how the user learns why it is off.
 */
export function blurShowsError(): boolean {
  return !pressedButton;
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
  const home = standIn(opener);
  if (home?.isConnected) home.focus();
  else if (typeof fallback === 'function') fallback();
  else fallback?.focus();
}

/** A row of a list or a table: the unit that a delete removes. */
const ROW = 'tr, .kit-row';
const FOCUSABLE = 'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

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
    // The row now at its place, then the rows after it ("Add" under a list), then the rows before it; a row with no control (a "none yet" note) is passed over.
    const rows = rowsOf(place.parent);
    const order = [...rows.keys()].filter((i) => i >= place.pos).concat([...rows.keys()].filter((i) => i < place.pos).reverse());
    for (const i of order) {
      const found = pick(rows[i]);
      if (found) return found;
    }
  }
  // An emptied list: the control after it (the "Add" button below it), not the page's first link.
  if (place.after?.isConnected && root.contains(place.after)) return place.after;
  return root.querySelector<HTMLElement>(FOCUSABLE) ?? root.querySelector<HTMLElement>('h1[tabindex="-1"]');
}

let removed: { el: HTMLElement; at: number } | null = null;

/** The control that just left the page with focus on it (a deleted row's button): what an Undo gives focus back to. */
export function takeRemoved(): HTMLElement | null {
  const r = removed;
  removed = null;
  return r && Date.now() - r.at < 15_000 ? r.el : null;
}

/** An Undo brings `el` back a moment later (after its request): focus goes to the control that stands for it, unless the user moved on. */
export function focusWhenBack(el: HTMLElement): void {
  watchFrames(90, () => {
    const back = standIn(el);
    if (!back?.isConnected || back === el) return false;
    back.focus();
    return document.activeElement === back;
  });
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
      if (document.activeElement === target) {
        removed = { el: place.el, at: Date.now() };
        return true;
      }
      // An inert page (a modal still closing) refuses focus: keep the place for the next try.
      last.current = place;
      return false;
    };
    const onFocusIn = (e: FocusEvent) => {
      if (e.target instanceof HTMLElement && e.target !== node) last.current = placeOf(remember(e.target) as HTMLElement);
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
