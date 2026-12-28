import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import './RecordList.css';
import { activateOnKey } from '../../keyboard';

/** One column of a RecordList. `track` is the wide-mode grid track size
 *  (e.g. 'max-content' | 'minmax(0,1fr)'); on narrow the list collapses to
 *  stacked cards and `label` becomes a caption above each value. */
export interface RecordColumn<T> {
  key: string;
  label: string;
  track: string;
  render: (row: T) => ReactNode;
  align?: 'start' | 'center' | 'end';
  /** Hide the per-cell caption on narrow (e.g. a self-describing meter). */
  hideLabelOnNarrow?: boolean;
  /** On narrow, take half of the card's width (short values side by side). */
  narrowHalf?: boolean;
}

/** Below this width of its own box the list is always stacked cards. */
const STACKED_BELOW = 560;

/**
 * True while the list must show stacked cards: its box is narrow, or its
 * columns do not fit it (a 1024 px page minus the sidebar). The width at
 * which the table overflowed is kept, so the list goes back to the table
 * only when that much room exists again.
 */
function useStacked(listRef: React.RefObject<HTMLDivElement | null>, deps: unknown[]): boolean {
  const [stacked, setStacked] = useState(false);
  const needed = useRef(0);
  useLayoutEffect(() => {
    const list = listRef.current;
    const box = list?.parentElement;
    if (!list || !box) return;
    const decide = () => {
      const width = box.clientWidth;
      if (width <= STACKED_BELOW) return setStacked(true);
      if (!list.hasAttribute('data-stacked')) {
        if (list.scrollWidth > list.clientWidth + 1) {
          needed.current = list.scrollWidth;
          setStacked(true);
        }
      } else if (width >= needed.current) {
        needed.current = 0;
        setStacked(false);
      }
    };
    decide();
    const ro = new ResizeObserver(decide);
    ro.observe(box);
    return () => ro.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [stacked, ...deps]);
  return stacked;
}

/** A responsive record list: ONE DOM, ONE stylesheet. On a wide box it reads
 *  as a table (cells align across rows via CSS subgrid); the SAME markup
 *  becomes stacked cards when the box is narrow or the columns do not fit it.
 *  Adapts to its own width wherever placed (a 640px drawer, a full page). */
export default function RecordList<T>({
  label,
  rows,
  columns,
  rowKey,
  empty,
  onRowClick,
  highlightKey = null,
  isDimmed,
}: {
  /** The accessible name of the table. */
  label: string;
  rows: T[];
  columns: RecordColumn<T>[];
  rowKey: (row: T) => string;
  /** The empty state: an <EmptyState> (StatePlaceholders). */
  empty: ReactNode;
  onRowClick?: (row: T) => void;
  /** The key of a row to flash and scroll into view (a row the user just
   *  saved). */
  highlightKey?: string | null;
  /** Rows that are on their way out (a rule staged for removal): dimmed. */
  isDimmed?: (row: T) => boolean;
}) {
  const listRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!highlightKey) return;
    const el = listRef.current?.querySelector('[data-highlight]');
    el?.scrollIntoView?.({ block: 'nearest', behavior: 'smooth' });
  }, [highlightKey, rows.length]);
  const stacked = useStacked(listRef, [rows.length, columns.length]);
  if (rows.length === 0) {
    return <div className="dg-record-empty">{empty}</div>;
  }
  const wideTemplate = columns.map((col) => col.track).join(' ');
  return (
    <div
      ref={listRef}
      className="dg-record-list"
      data-stacked={stacked || undefined}
      role="table"
      aria-label={label}
      style={
        {
          '--rl-cols': wideTemplate,
        } as React.CSSProperties
      }
    >
      <div className="dg-record-head" role="row">
        {columns.map((col) => (
          <div
            key={col.key}
            className="dg-record-hcell"
            role="columnheader"
            data-align={col.align}
          >
            {col.label}
          </div>
        ))}
      </div>
      {rows.map((row) => {
        const clickable = !!onRowClick;
        const key = rowKey(row);
        return (
          <div
            key={key}
            className="dg-record-row"
            role="row"
            data-highlight={highlightKey === key || undefined}
            data-dimmed={isDimmed?.(row) || undefined}
            data-clickable={clickable || undefined}
            tabIndex={clickable ? 0 : undefined}
            onClick={clickable ? () => onRowClick(row) : undefined}
            onKeyDown={clickable ? activateOnKey(() => onRowClick(row)) : undefined}
          >
            {columns.map((col) => (
              <div
                key={col.key}
                className="dg-record-cell"
                role="cell"
                data-align={col.align}
                data-col={col.key}
                data-label={col.hideLabelOnNarrow ? undefined : col.label}
                data-half={col.narrowHalf ? '' : undefined}
              >
                {col.render(row)}
              </div>
            ))}
          </div>
        );
      })}
    </div>
  );
}
