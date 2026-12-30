// Pure helpers of the kit: no JSX, so the component files stay Fast Refresh boundaries.

/** A chosen value of more characters than this does not fit beside its label on a phone (half the row). */
const LONG_CHOICE_CHARS = 14;

/** True when the chosen label needs the whole row of a select on a phone. Pure. */
export function isLongChoice(label: string): boolean {
  return label.length > LONG_CHOICE_CHARS;
}

type SortOrder = 'ascend' | 'descend';

export interface TableSort<C extends string> {
  column: C;
  order: SortOrder;
}

/**
 * The sort after a click on `column`'s header: an unsorted column sorts in
 * its natural order (A–Z, smallest, earliest); a second click reverses. Pure.
 */
export function nextSort<C extends string>(current: TableSort<C>, column: C): TableSort<C> {
  if (current.column !== column) return { column, order: 'ascend' };
  return { column, order: current.order === 'ascend' ? 'descend' : 'ascend' };
}

export interface MenuEntry {
  id: string;
  /** Header capitalization; an ellipsis when the command asks for more input. */
  label: string;
  /** A link item: opens in place, or in a new tab with the browser's own keys. */
  href?: string;
  onAction?: () => void;
  /** Why the item is off, shown under its label. The item is disabled exactly when this is set, so it never is off without a reason. */
  disabledReason?: string;
  /** A checkbox item (a setting); `onAction` toggles it. */
  checked?: boolean;
  /** Not an item: the header of its section (`label` is its title). Who is signed in. */
  header?: { detail?: string };
}

/**
 * Where Tab goes inside a layer that holds focus: the stop to focus, or null when the browser's own move stays inside.
 * Focus outside the layer goes to its first stop (last for Shift+Tab); the end of the layer wraps to its start. Pure.
 */
export function trapTarget<T>(stops: readonly T[], active: T | null, back: boolean): T | null {
  if (stops.length === 0) return null;
  const at = active === null ? -1 : stops.indexOf(active);
  if (at < 0) return back ? stops[stops.length - 1] : stops[0];
  if (back && at === 0) return stops[stops.length - 1];
  if (!back && at === stops.length - 1) return stops[0];
  return null;
}

/** The keys of a section's checked items. Pure. */
export function checkedKeys(entries: MenuEntry[]): Set<string> {
  return new Set(entries.filter((e) => e.checked).map((e) => e.id));
}

/**
 * Which crumbs show and which go in the "…" menu: the first and the last
 * `keepEnd` stay, the middle collapses when there are more than `max`. Pure.
 */
export function collapseCrumbs<T>(crumbs: T[], max: number, keepEnd = 2): { head: T[]; hidden: T[]; tail: T[] } {
  if (crumbs.length <= max || crumbs.length <= keepEnd + 1) return { head: crumbs, hidden: [], tail: [] };
  return { head: crumbs.slice(0, 1), hidden: crumbs.slice(1, crumbs.length - keepEnd), tail: crumbs.slice(crumbs.length - keepEnd) };
}

/** beside: next to the main view; overlay: over its end side; sheet: a bottom sheet on a phone. */
export type PaneMode = 'beside' | 'overlay' | 'sheet';

/** The pane's mode for the viewport: beside from `wide`, a bottom sheet below `phone`. Pure. */
export function paneMode(viewportWidth: number, wide: number, phone: number): PaneMode {
  if (viewportWidth >= wide) return 'beside';
  return viewportWidth < phone ? 'sheet' : 'overlay';
}

interface ToastAction {
  label: string;
  onAction: () => void;
  /** An Undo: Ctrl/Cmd+Z runs it too, while no text field and no dialog has focus. */
  undo?: boolean;
  /** The keyboard shortcut of the action, shown next to it (for example "Ctrl+Z"). */
  hint?: string;
}

export interface ToastMessage {
  /** An informal heading: a sentence in sentence capitalization, no final period. */
  title: string;
  /** A directly relevant button (Undo, Retry). */
  action?: ToastAction;
  /** A failure that asks the reader to act: it stays until closed, never by a timer, and no later toast replaces it. */
  stay?: boolean;
  /** Epoch ms when the toast goes (an Undo that ends): hover does not hold it, focus inside does. */
  until?: number;
  /** Epoch ms of the last moment the Undo works: with it, hover or focus inside keeps the toast past `until`. */
  holdUntil?: number;
  /** Another toast took this one's place: called when that one leaves, if `until` has not passed. */
  resume?: () => void;
}

/** How long a toast stays: long enough to read, longer with a button; a toast with a deadline (`until`) stays to it; null = until closed. Pure. */
export function toastTimeout(t: ToastMessage, now = Date.now()): number | null {
  if (t.stay) return null;
  if (t.until !== undefined) return Math.max(0, t.until - now);
  return t.action ? 10_000 : 5_000;
}

/** The height a toast rises by to clear the bars that sit at the bottom of the viewport (a view switcher, an action bar). Pure. */
export function toastLift(bars: ReadonlyArray<{ top: number; bottom: number }>, viewportHeight: number): number {
  let lift = 0;
  for (const b of bars) {
    const atBottom = b.bottom > b.top && b.bottom > viewportHeight / 2 && b.top < viewportHeight;
    if (atBottom) lift = Math.max(lift, viewportHeight - b.top);
  }
  return Math.round(lift);
}

/** Whole seconds until `until`, rounded up; 0 once it passed. Pure. */
export function secondsLeft(until: number, now = Date.now()): number {
  return Math.max(0, Math.ceil((until - now) / 1000));
}

/** True for Ctrl+Z (Cmd+Z on a Mac) with no other modifier, typed outside a text field. Pure. */
export function isUndoKey(e: { key: string; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; altKey: boolean }, inTextField: boolean): boolean {
  return !inTextField && (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'z';
}

/** The one mark for "no value" in a table cell or a property row. */
export const NO_VALUE = '—';

/** A label that fits the stub width of a narrow bar whole: it needs no floor, and a floor would pad it with a gap before the chevron. */
export const isShortCrumb = (label: string): boolean => [...label].length <= 12;
