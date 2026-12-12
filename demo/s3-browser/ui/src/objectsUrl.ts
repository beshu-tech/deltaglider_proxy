/**
 * The URL of the opt-in Objects screen (src/next/) and the remembered choice
 * between it and the classic browser. Pure except the two storage helpers.
 *
 * The Objects screen uses the classic browser location (`buildBrowserUrl`:
 * bucket, folder, `?q=`, `?object=`) plus `?ui=objects` and the sort
 * (`?sort=size-desc`; the default name order is not written). The path stays
 * under `/_/browse/`, a route the server already serves.
 */
import type { SortColumn, SortState } from './browserNav';
import { readStorage, writeStorage } from './safeStorage';

const UI_PARAM = 'ui';
const UI_OBJECTS = 'objects';
const SORT_PARAM = 'sort';
const SORT_COLUMNS: readonly SortColumn[] = ['name', 'size', 'modified'];

/** The order of a listing with no `?sort=`: names A–Z. */
export const DEFAULT_SORT: SortState = { column: 'name', order: 'ascend' };

function params(search: string): URLSearchParams {
  return new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
}

/** True when the query string asks for the Objects screen. */
export function isObjectsSearch(search: string): boolean {
  return params(search).get(UI_PARAM) === UI_OBJECTS;
}

/** The sort in a query string; anything unknown reads as the default. */
export function parseSort(search: string): SortState {
  const [column, dir] = (params(search).get(SORT_PARAM) ?? '').split('-');
  if (!SORT_COLUMNS.includes(column as SortColumn)) return DEFAULT_SORT;
  return { column: column as SortColumn, order: dir === 'desc' ? 'descend' : 'ascend' };
}

/** The `?sort=` value of a sort, or '' for the default order. */
export function sortValue(sort: SortState): string {
  if (sort.column === DEFAULT_SORT.column && sort.order === DEFAULT_SORT.order) return '';
  return `${sort.column}-${sort.order === 'descend' ? 'desc' : 'asc'}`;
}

/** `url` with each named parameter set ('' or null removes it); the others keep their order. */
function withParams(url: string, values: Record<string, string | null>): string {
  const q = url.indexOf('?');
  const path = q < 0 ? url : url.slice(0, q);
  const p = new URLSearchParams(q < 0 ? '' : url.slice(q + 1));
  for (const [name, value] of Object.entries(values)) {
    p.delete(name);
    if (value) p.set(name, value);
  }
  const qs = p.toString();
  return qs ? `${path}?${qs}` : path;
}

/**
 * A browser URL (from `buildBrowserUrl`) as an Objects-screen URL. `sort` is
 * the sort to keep when the URL names none (`null` keeps none).
 */
export function toObjectsUrl(url: string, sort: SortState | null = null): string {
  const named = params(url.split('?')[1] ?? '').has(SORT_PARAM);
  return withParams(url, { [UI_PARAM]: UI_OBJECTS, ...(sort && !named ? { [SORT_PARAM]: sortValue(sort) } : {}) });
}

/** An Objects-screen URL with another sort. */
export function withObjectsSort(url: string, sort: SortState): string {
  return withParams(url, { [SORT_PARAM]: sortValue(sort) });
}

/** An Objects-screen URL as the classic browser URL of the same place. */
export function toBrowseUrl(url: string): string {
  return withParams(url, { [UI_PARAM]: null, [SORT_PARAM]: null });
}

/** The storage name of the remembered interface choice. */
const UI_CHOICE_STORAGE = 'dg-ui';

/** True when the user last chose the Objects screen. The classic browser stays the default. */
export function prefersObjectsScreen(): boolean {
  return readStorage(UI_CHOICE_STORAGE) === UI_OBJECTS;
}

/** Remember the interface the user is on. */
export function rememberInterface(choice: 'objects' | 'classic'): void {
  writeStorage(UI_CHOICE_STORAGE, choice);
}
