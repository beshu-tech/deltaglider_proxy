import { useEffect, useLayoutEffect, useRef, useState, type ComponentProps } from 'react';
import { Input, Select } from 'antd';
import { FACET_COLUMNS, columnSlug, rowMatchesFilter, rowRank } from '../docTables';
import { SPACE, TYPE } from './shared-styles';
import { cssVar } from '../themeVars';
import ScrollBox from './ScrollBox';

interface Facet {
  column: number;
  name: string;
  values: string[];
}

function bodyRows(table: HTMLTableElement | null): HTMLTableRowElement[] {
  return Array.from(table?.tBodies ?? []).flatMap((b) => Array.from(b.rows));
}

/** A facet cell's values, from the `data-values` that rehypeDocTables set. */
function cellValues(row: HTMLTableRowElement, column: number): string[] {
  return (row.cells[column]?.dataset.values ?? '').split('|').filter(Boolean);
}

/** The dropdowns of a table: one per FACET_COLUMNS header, with the values its cells hold. */
function readFacets(table: HTMLTableElement | null): Facet[] {
  const cols = Array.from(table?.tHead?.rows[0]?.cells ?? []).map((c) => c.dataset.col ?? '');
  const rows = bodyRows(table);
  return FACET_COLUMNS.flatMap((name) => {
    const column = cols.indexOf(columnSlug(name));
    if (column < 0) return [];
    const values = new Set(rows.flatMap((r) => cellValues(r, column)));
    return [{ column, name, values: [...values].sort((a, b) => a.localeCompare(b)) }];
  });
}

/** A long docs table with a filter box and a dropdown per facet column: rows that do not match are hidden. */
export default function DocTable(props: ComponentProps<'table'>) {
  const ref = useRef<HTMLTableElement>(null);
  const [filter, setFilter] = useState('');
  const [facets, setFacets] = useState<Facet[]>([]);
  const [picked, setPicked] = useState<Record<number, string>>({});
  const [counts, setCounts] = useState<{ shown: number; total: number } | null>(null);
  useLayoutEffect(() => setFacets(readFacets(ref.current)), []);
  useEffect(() => {
    const rows = bodyRows(ref.current);
    let shown = 0;
    for (const row of rows) {
      const hit =
        rowMatchesFilter(row.textContent ?? '', filter) &&
        Object.entries(picked).every(
          ([col, value]) => !value || cellValues(row, Number(col)).includes(value),
        );
      row.hidden = !hit;
      // A cards table orders its rows with CSS `order`: extension matches first.
      const ext = row.querySelector<HTMLElement>('td[data-col="extension"]');
      row.style.order = ext ? String(rowRank(ext.textContent ?? '', filter)) : '';
      if (hit) shown++;
    }
    setCounts({ shown, total: rows.length });
  }, [filter, picked]);
  const narrowed = filter.trim() !== '' || Object.values(picked).some(Boolean);
  const countText = !counts
    ? ''
    : !narrowed
      ? `${counts.total.toLocaleString('en-US')} rows`
      : counts.shown === 0
        ? 'No row matches'
        : `${counts.shown.toLocaleString('en-US')} of ${counts.total.toLocaleString('en-US')} rows`;
  return (
    <>
      {/* The controls fill the table width; the count gets its own line. */}
      <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: SPACE.xs, marginTop: SPACE.lg }}>
        <Input
          type="search"
          allowClear
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="Filter the table"
          aria-label="Filter the table below"
          style={{ flex: '1.2 1 200px', minWidth: 0 }}
        />
        {facets.map((f) => (
          <Select
            key={f.column}
            allowClear
            value={picked[f.column] || undefined}
            onChange={(v?: string) => setPicked((p) => ({ ...p, [f.column]: v ?? '' }))}
            placeholder={`Any ${f.name.toLowerCase()}`}
            aria-label={`Filter by ${f.name.toLowerCase()}`}
            options={f.values.map((v) => ({ value: v, label: v }))}
            style={{ flex: '1 1 180px', minWidth: 0 }}
          />
        ))}
        <span aria-live="polite" style={{ flexBasis: '100%', fontSize: TYPE.sm, color: cssVar('TEXT_MUTED') }}>
          {countText}
        </span>
      </div>
      <ScrollBox label="Table" className="docs-table-wrap" style={{ marginTop: SPACE.xs }}>
        <table ref={ref} {...props} />
      </ScrollBox>
    </>
  );
}
