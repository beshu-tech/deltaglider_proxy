import { useEffect, useLayoutEffect, useRef, useState, type ComponentProps } from 'react';
import { Input, Select } from 'antd';
import { FACET_COLUMNS, facetValues, rowMatchesFilter } from '../docsMarkdown';
import { SPACE, TYPE } from './shared-styles';
import { cssVar } from '../themeVars';

interface Facet {
  column: number;
  name: string;
  values: string[];
}

function bodyRows(table: HTMLTableElement | null): HTMLTableRowElement[] {
  return Array.from(table?.tBodies ?? []).flatMap((b) => Array.from(b.rows));
}

/** The dropdowns of a table: one per FACET_COLUMNS header, with the values its cells hold. */
function readFacets(table: HTMLTableElement | null): Facet[] {
  const headers = Array.from(table?.tHead?.rows[0]?.cells ?? []).map((c) => (c.textContent ?? '').trim());
  const rows = bodyRows(table);
  return FACET_COLUMNS.flatMap((name) => {
    const column = headers.indexOf(name);
    if (column < 0) return [];
    const values = new Set(rows.flatMap((r) => facetValues(r.cells[column]?.textContent ?? '')));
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
          ([col, value]) => !value || facetValues(row.cells[Number(col)]?.textContent ?? '').includes(value),
        );
      row.hidden = !hit;
      if (hit) shown++;
    }
    setCounts({ shown, total: rows.length });
  }, [filter, picked]);
  const narrowed = filter.trim() !== '' || Object.values(picked).some(Boolean);
  const countText = !counts
    ? ''
    : !narrowed
      ? `${counts.total} rows`
      : counts.shown === 0
        ? 'No row matches'
        : `${counts.shown} of ${counts.total} rows`;
  return (
    <>
      <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: SPACE.sm, marginTop: SPACE.lg }}>
        <Input
          type="search"
          allowClear
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="Filter the table"
          aria-label="Filter the table below"
          style={{ maxWidth: 280 }}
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
            style={{ minWidth: 180 }}
          />
        ))}
        <span aria-live="polite" style={{ fontSize: TYPE.sm, color: cssVar('TEXT_MUTED') }}>
          {countText}
        </span>
      </div>
      <div className="docs-table-wrap" style={{ marginTop: SPACE.xs }}>
        <table ref={ref} {...props} />
      </div>
    </>
  );
}
