// Pure, dependency-free hast transform for docs tables, shared by the product
// viewer (rehype plugin) and the website (marketing/src/lib/renderDoc.ts).
// Long tables get data hooks for the filter; the formats table becomes cards.

/** A table with this many body rows gets a filter box. */
export const SEARCHABLE_TABLE_MIN_ROWS = 20;
/** Columns of a long table that get a dropdown of their values, shown as chips. */
export const FACET_COLUMNS: readonly string[] = ['Industry', 'Kind'];
/** The column whose values become coloured badges; a long table with it renders as cards. */
const FIT_COLUMN = 'Delta fit';

export interface HastNode {
  type?: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
}

function elements(n: HastNode | undefined, tag: string): HastNode[] {
  return (n?.children ?? []).filter((c) => c.type === 'element' && c.tagName === tag);
}

function textOf(n: HastNode | undefined): string {
  if (!n) return '';
  if (n.type === 'text') return n.value ?? '';
  return (n.children ?? []).map(textOf).join('');
}

function addClass(n: HastNode, cls: string): void {
  const prev = n.properties?.className;
  const list = Array.isArray(prev) ? prev : typeof prev === 'string' ? prev.split(' ') : [];
  n.properties = { ...n.properties, className: [...list, cls] };
}

const span = (cls: string, text: string): HastNode => ({
  type: 'element',
  tagName: 'span',
  properties: { className: cls.split(' ') },
  children: [{ type: 'text', value: text }],
});

/** The values of one facet cell: `Games, Mobile` holds two. */
function facetValues(cellText: string): string[] {
  return cellText.split(',').map((v) => v.trim()).filter(Boolean);
}

/** A row matches when its text holds every word of the filter (case-insensitive). */
export function rowMatchesFilter(rowText: string, filter: string): boolean {
  const text = rowText.toLowerCase();
  return filter.toLowerCase().split(/\s+/).filter(Boolean).every((w) => text.includes(w));
}

/** `Good — add it` → tone `good` and note `add it`. */
export function fitBadge(value: string): { tone: 'good' | 'depends' | 'poor' | 'other'; label: string; note: string | null } {
  const [label, note] = value.split('—').map((s) => s.trim());
  const tone = label === 'Good' ? 'good' : label === 'Depends' ? 'depends' : label === 'Poor' ? 'poor' : 'other';
  return { tone, label, note: note || null };
}

/** Sort key of a shown row: 0 when the filter words all match its Extension cell, so those come first. */
export function rowRank(extensionText: string, filter: string): number {
  const words = filter.trim();
  return words && rowMatchesFilter(extensionText, words) ? 0 : 1;
}

/** `Delta fit` → `delta-fit`: the `data-col` of a column. */
export function columnSlug(header: string): string {
  return header.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '');
}

export interface Facet {
  column: number;
  name: string;
  values: string[];
}

/**
 * Decorate one `<table>` in place and return its facets. Every table: fit
 * cells become badges. A long table: `docs-table-filterable`, `data-col` on
 * each cell, facet cells become chips with `data-values`; with a fit column,
 * `docs-table-cards` too.
 */
export function decorateTable(table: HastNode): Facet[] {
  const headRow = elements(elements(table, 'thead')[0], 'tr')[0];
  const ths = elements(headRow, 'th');
  const headers = ths.map((th) => textOf(th).trim());
  // A table whose header cells are all empty (`| | |`) has no header: an empty cell reads as a defect to a screen reader.
  if (ths.length > 0 && headers.every((h) => h === '')) {
    const thead = elements(table, 'thead')[0];
    table.children = (table.children ?? []).filter((c) => c !== thead);
  }
  const rows = elements(table, 'tbody').flatMap((tbody) => elements(tbody, 'tr'));
  const long = rows.length >= SEARCHABLE_TABLE_MIN_ROWS;
  const fitCol = headers.indexOf(FIT_COLUMN);
  const facetCols = long ? FACET_COLUMNS.map((name) => headers.indexOf(name)).filter((i) => i >= 0) : [];
  const values = new Map<number, Set<string>>(facetCols.map((i) => [i, new Set()]));
  if (long) {
    addClass(table, 'docs-table-filterable');
    if (fitCol >= 0) addClass(table, 'docs-table-cards');
    ths.forEach((th, i) => (th.properties = { ...th.properties, dataCol: columnSlug(headers[i]) }));
  }
  for (const tr of rows) {
    elements(tr, 'td').forEach((td, i) => {
      if (long) td.properties = { ...td.properties, dataCol: columnSlug(headers[i] ?? '') };
      if (i === fitCol) {
        const { tone, label, note } = fitBadge(textOf(td).trim());
        // "add it" = the type is not on the built-in list.
        const shown = note === 'add it' ? 'off by default' : note;
        const badge = span('docs-fit', label);
        badge.properties = { ...badge.properties, dataTone: tone };
        td.children = [badge, ...(shown ? [{ type: 'text', value: ' ' }, span('docs-fit-note', shown)] : [])];
      } else if (values.has(i)) {
        const vs = facetValues(textOf(td));
        vs.forEach((v) => values.get(i)!.add(v));
        td.properties = { ...td.properties, dataValues: vs.join('|') };
        td.children = vs.flatMap((v, k) => [...(k ? [{ type: 'text', value: ' ' }] : []), span('docs-chip', v)]);
      }
    });
  }
  return facetCols.map((column) => ({
    column,
    name: headers[column],
    values: [...values.get(column)!].sort((a, b) => a.localeCompare(b)),
  }));
}

/** rehype plugin form of {@link decorateTable}, for react-markdown. */
export function rehypeDocTables() {
  return (tree: HastNode) => {
    const walk = (n: HastNode) => {
      if (n.type === 'element' && n.tagName === 'table') decorateTable(n);
      else (n.children ?? []).forEach(walk);
    };
    walk(tree);
  };
}
