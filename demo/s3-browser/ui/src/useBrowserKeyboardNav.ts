/**
 * Arrow-key navigation for the object browser.
 *
 * Maintains a keyboard "cursor" over the visible rows — in ObjectTable's
 * displayed (sorted) order, which the table reports via `setRowOrder` — and translates key presses
 * into the browser's existing navigation primitives (`navigate(prefix)`,
 * `openInspector(key)`). No new product behaviour: every action is something a
 * click already does; the keyboard just reaches it.
 *
 *   ↑ / ↓            move the cursor up / down
 *   Home / End       jump to first / last row
 *   Enter / →        open the cursor row (folder → enter it, object → inspector)
 *   ← / Backspace    go up one folder (to the parent prefix)
 *   Esc              go up one folder
 *   Space            check or uncheck the cursor row (with `selection`, from the row or its name)
 *   Shift + ↑ / ↓    extend the checked rows with the cursor (with `selection`)
 *
 * Returns the cursor key and a setter so ObjectTable can highlight + scroll the
 * active row and keep the cursor in sync with mouse selection, plus
 * `setRowOrder` for ObjectTable to report its sorted row keys.
 *
 * Gated: does nothing while typing in a field, or while ANY overlay (modal /
 * drawer / open Select) owns the keyboard. The inspector drawer, FilePreview,
 * etc. are overlays, so AntD owns their Esc-to-close; this hook's Esc → "up a
 * folder" only fires when nothing is open. That single `anyOverlayOpen()` gate
 * (applied before every key, Esc included) is what keeps "close the preview"
 * from also navigating the folder underneath it.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useDocumentEvent } from './useDocumentEvent';
import { isTypingTarget, anyOverlayOpen, isActivatableTarget } from './keyboard';
import { parentPrefix } from './utils';
import { rowKeysFor, nextCursor, orderedRowKeys, sameKeyOrder, extendRange } from './browserNav';
import { type RowKey, parseRowKey } from './rowKey';
import type { S3Object } from './types';

interface BrowserNavArgs {
  /** Folder prefixes at the current level (rendered first). */
  folders: string[];
  /** Objects at the current level (rendered after folders). */
  objects: S3Object[];
  /** Current prefix, for the parent-prefix ("up") computation. */
  prefix: string;
  navigate: (prefix: string) => void;
  openInspector: (key: string) => void;
  /** Master gate — only the browser view enables this. */
  enabled: boolean;
  /**
   * The checked rows, when the keyboard may check them (the new screen). While any row is checked the keys
   * that act on the rows stay on: ↑ ↓ (not inside a toolbar), Space and Shift+↑ ↓; the rest stands down.
   */
  selection?: { checked: ReadonlySet<RowKey>; toggle: (key: RowKey) => void };
}

interface BrowserNav {
  /** rowKey of the cursor row, or null when nothing is highlighted. */
  cursorKey: RowKey | null;
  /** Sync the cursor (e.g. from a mouse click in ObjectTable). */
  setCursorKey: (key: RowKey | null) => void;
  /** ObjectTable reports its displayed (sorted) row keys here. */
  setRowOrder: (keys: RowKey[]) => void;
}

export function useBrowserKeyboardNav({
  folders,
  objects,
  prefix,
  navigate,
  openInspector,
  enabled,
  selection,
}: BrowserNavArgs): BrowserNav {
  const [cursorKey, setCursorKey] = useState<RowKey | null>(null);
  const [rowOrder, setRowOrderState] = useState<RowKey[] | null>(null);
  // Keep the stored array when the report is unchanged (see sameKeyOrder).
  const setRowOrder = useCallback((next: RowKey[]) => {
    setRowOrderState((prev) => (sameKeyOrder(prev, next) ? prev : next));
  }, []);

  // The order ↑/↓ walk: the table's sorted order while it matches the current
  // rows, else folders-then-objects.
  const keys = useMemo(
    () => orderedRowKeys(rowKeysFor(folders, objects), rowOrder),
    [folders, objects, rowOrder],
  );

  // Drop a stale cursor when the row set changes (folder navigation, search
  // filtering) so we never act on a key that no longer exists.
  useEffect(() => {
    if (cursorKey !== null && !keys.includes(cursorKey)) {
      setCursorKey(null);
    }
  }, [keys, cursorKey]);

  const move = useCallback(
    (delta: number | 'first' | 'last') => {
      setCursorKey((current) => nextCursor(keys, current, delta));
    },
    [keys],
  );

  const openCursor = useCallback(() => {
    if (cursorKey === null) return;
    const id = parseRowKey(cursorKey);
    if (id.kind === 'folder') navigate(id.prefix);
    else openInspector(id.key);
  }, [cursorKey, navigate, openInspector]);

  // The rows where the last Shift+Arrow range started and ended.
  const range = useRef<{ anchor: RowKey; extent: RowKey } | null>(null);
  const extend = useCallback(
    (delta: 1 | -1) => {
      if (!selection) return;
      const to = nextCursor(keys, cursorKey, delta);
      if (to === null) return;
      const live = range.current !== null && range.current.extent === cursorKey ? range.current : null;
      const anchor = live?.anchor ?? cursorKey ?? to;
      const { add, remove } = extendRange(keys, anchor, live?.extent ?? anchor, to, live === null);
      for (const k of add) if (!selection.checked.has(k)) selection.toggle(k);
      for (const k of remove) if (selection.checked.has(k)) selection.toggle(k);
      range.current = { anchor, extent: to };
      setCursorKey(to);
    },
    [keys, cursorKey, selection],
  );

  const goUp = useCallback(() => {
    navigate(parentPrefix(prefix));
  }, [navigate, prefix]);

  useDocumentEvent(
    'keydown',
    (e) => {
      // Single gate for EVERY key (Esc included): never hijack typing, and
      // stand down while any overlay owns the keyboard. AntD owns Esc-to-close
      // for the inspector drawer / FilePreview / palette; gating Esc here too
      // is what stops "close the preview" from also navigating the folder
      // underneath it.
      if (isTypingTarget(e.target)) return;
      if (anyOverlayOpen()) return;
      // A checked row: the arrows still walk the rows, but a toolbar keeps its own keys.
      const inToolbar = e.target instanceof HTMLElement && e.target.closest('[role="toolbar"]') !== null;
      const isSpace = e.code === 'Space';
      if (selection && selection.checked.size > 0 && (inToolbar || !(isSpace || ['ArrowUp', 'ArrowDown'].includes(e.key)))) return;

      if (isSpace) {
        // The cursor row itself or its name: a box or a menu button in it answers Space on its own.
        const el = e.target instanceof HTMLElement ? e.target : null;
        const own = el !== null && el.closest('button, input, select, textarea, [role="checkbox"], [role="menuitem"], [role="switch"]') === null;
        const rowKey = el?.closest('[data-row-key]')?.getAttribute('data-row-key');
        if (selection && own && cursorKey !== null && rowKey === cursorKey && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey) {
          e.preventDefault();
          range.current = null;
          selection.toggle(cursorKey);
        }
        return;
      }

      switch (e.key) {
        case 'ArrowDown':
        case 'ArrowUp': {
          e.preventDefault();
          const delta = e.key === 'ArrowDown' ? 1 : -1;
          if (e.shiftKey && selection) extend(delta);
          else {
            range.current = null;
            move(delta);
          }
          break;
        }
        case 'Home':
          e.preventDefault();
          move('first');
          break;
        case 'End':
          e.preventDefault();
          move('last');
          break;
        case 'Enter':
        case 'ArrowRight':
          // Enter on a focused button or link presses it, never opens the row.
          if (cursorKey !== null && !(e.key === 'Enter' && isActivatableTarget(e.target))) {
            e.preventDefault();
            openCursor();
          }
          break;
        case 'ArrowLeft':
        case 'Backspace':
        case 'Escape':
          if (prefix) {
            e.preventDefault();
            goUp();
          }
          break;
        default:
          break;
      }
    },
    enabled,
  );

  return { cursorKey, setCursorKey, setRowOrder };
}
