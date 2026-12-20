/**
 * The URL of the opt-in Objects screen (src/next/). Pure.
 *
 * The Objects screen uses the classic browser location (`buildBrowserUrl`:
 * bucket, folder, `?q=`, `?object=`) plus the new-interface flag
 * (`?ui=next`, see nextUi.ts) and the sort (`?sort=size-desc`; the default
 * name order is not written). The path stays under `/_/browse/`, a route the
 * server already serves.
 */
import type { SortColumn, SortState } from './browserNav';
import { withNextFlag, withoutNextFlag, withParams } from './nextUi';
import { parseBrowserLocation, parseViewLocation } from './urlState';

const SORT_PARAM = 'sort';
const SORT_COLUMNS: readonly SortColumn[] = ['name', 'size', 'modified'];

/** The order of a listing with no `?sort=`: names A–Z. */
export const DEFAULT_SORT: SortState = { column: 'name', order: 'ascend' };

function params(search: string): URLSearchParams {
  return new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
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

/**
 * A browser URL (from `buildBrowserUrl`) as an Objects-screen URL. `sort` is
 * the sort to keep when the URL names none (`null` keeps none).
 */
export function toObjectsUrl(url: string, sort: SortState | null = null): string {
  const named = params(url.split('?')[1] ?? '').has(SORT_PARAM);
  return withNextFlag(sort && !named ? withParams(url, { [SORT_PARAM]: sortValue(sort) }) : url);
}

/** An Objects-screen URL with another sort. */
export function withObjectsSort(url: string, sort: SortState): string {
  return withParams(url, { [SORT_PARAM]: sortValue(sort) });
}

/** An Objects-screen URL as the classic browser URL of the same place. */
export function toBrowseUrl(url: string): string {
  return withoutNextFlag(withParams(url, { [SORT_PARAM]: null }));
}

/** Whether the Objects screen shows exactly this folder now: a toast offers "Open Folder" only when it does not. */
export function isFolderOnScreen(pathname: string, bucket: string, prefix: string): boolean {
  if (parseViewLocation(pathname).view !== 'browser') return false;
  const here = parseBrowserLocation(pathname, '');
  return here.bucket === bucket && here.prefix === prefix;
}
