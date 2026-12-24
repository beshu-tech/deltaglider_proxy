import type { HTMLAttributes, ReactNode } from 'react';
import { showText } from '../displayText';
import { Icon } from './Icon';
import { nextSort, type TableSort } from './logic';


export interface Column<R, C extends string = string> {
  id: C;
  label: string;
  /** The label is for assistive technology only (a checkbox or a menu column). */
  labelHidden?: boolean;
  header?: ReactNode;
  sortable?: boolean;
  /** Numbers are end-aligned; their sort arrow goes before the label. */
  align?: 'start' | 'end';
  /** The one column that takes the free width; the others are as wide as their content. */
  grow?: boolean;
  /** A narrow column for a single control (a checkbox, a row menu). */
  control?: boolean;
  render: (row: R) => ReactNode;
}

export interface DataTableProps<R, C extends string> {
  label: string;
  columns: Column<R, C>[];
  rows: R[];
  rowKey: (row: R) => string;
  /** On a phone each row stacks its cells under each other (the header becomes a line of sort buttons). */
  stack?: boolean;
  sort: TableSort<C>;
  onSort: (next: TableSort<C>) => void;
  /** `data-selected`: a checked row (accent tint); `data-current`: the row open in a pane (neutral fill). */
  rowProps?: (row: R) => HTMLAttributes<HTMLTableRowElement> & { 'data-selected'?: boolean; 'data-current'?: boolean; 'data-cursor'?: boolean };
}

/** A sortable `<table>`: `aria-sort` on the sorted header, a `<button>` in each sortable header. */
export function DataTable<R, C extends string>({ label, columns, rows, rowKey, stack, sort, onSort, rowProps }: DataTableProps<R, C>) {
  const cellClass = (c: Column<R, C>) =>
    ['kit-table__cell', c.align === 'end' && 'kit-table__cell--end', c.grow && 'kit-table__cell--grow', c.control && 'kit-table__cell--control']
      .filter(Boolean)
      .join(' ');
  return (
    <div className="kit-table-wrap">
      <table className={stack ? 'kit-table kit-table--stack' : 'kit-table'} aria-label={showText(label)} role={stack ? 'table' : undefined}>
        <thead role={stack ? 'rowgroup' : undefined}>
          <tr role={stack ? 'row' : undefined}>
            {columns.map((c) => {
              const sorted = c.sortable && sort.column === c.id;
              return (
                <th
                  key={c.id}
                  scope="col"
                  role={stack ? 'columnheader' : undefined}
                  className={cellClass(c)}
                  aria-sort={sorted ? (sort.order === 'ascend' ? 'ascending' : 'descending') : undefined}
                >
                  {c.header ??
                    (c.labelHidden ? (
                      <span className="kit-sr-only">{c.label}</span>
                    ) : c.sortable ? (
                      <button type="button" className="kit-sort" onClick={() => onSort(nextSort(sort, c.id))}>
                        <span>{c.label}</span>
                        {/* HIG: down = natural order, up = reversed. */}
                        <span className={sorted ? 'kit-sort__arrow' : 'kit-sort__arrow kit-sort__arrow--off'}>
                          <Icon name={sorted && sort.order === 'descend' ? 'up' : 'down'} />
                        </span>
                      </button>
                    ) : (
                      c.label
                    ))}
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody role={stack ? 'rowgroup' : undefined}>
          {rows.map((r) => {
            const props = rowProps?.(r) ?? {};
            return (
              <tr key={rowKey(r)} role={stack ? 'row' : undefined} {...props} className={['kit-table__row', props.className].filter(Boolean).join(' ')}>
                {columns.map((c) => (
                  <td key={c.id} role={stack ? 'cell' : undefined} className={cellClass(c)}>
                    {c.render(r)}
                  </td>
                ))}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
