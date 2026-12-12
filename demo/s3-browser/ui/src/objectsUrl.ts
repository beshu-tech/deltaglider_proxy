/**
 * The URL of the opt-in Objects screen (src/next/) and the remembered choice
 * between it and the classic browser. Pure except the two storage helpers.
 *
 * The Objects screen keeps the browser location of `buildBrowserUrl` (bucket,
 * folder, `?q=`, `?object=`) under the `/_/objects/` segment and adds the sort
 * (`?sort=size-desc`; the default name order is not written). The browser
 * hooks build `/_/browse/…` URLs; `toObjectsUrl` moves them to the screen.
 */
import type { SortColumn, SortState } from './browserNav';
import { readStorage, writeStorage } from './safeStorage';
import { BASE } from './urlState';

const BROWSE = `${BASE}browse`;
const OBJECTS = `${BASE}objects`;
const SORT_PARAM = 'sort';
const SORT_COLUMNS: readonly SortColumn[] = ['name', 'size', 'modified'];

/** The order of a listing with no `?sort=`: names A–Z. */
export const DEFAULT_SORT: SortState = { column: 'name', order: 'ascend' };

/** The sort in a query string; anything unknown reads as the default. */
export function parseSort(search: string): SortState {
  const raw = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search).get(SORT_PARAM) ?? '';
  const [column, dir] = raw.split('-');
  if (!SORT_COLUMNS.includes(column as SortColumn)) return DEFAULT_SORT;
  return { column: column as SortColumn, order: dir === 'desc' ? 'descend' : 'ascend' };
}

/** The `?sort=` value of a sort, or '' for the default order. */
export function sortValue(sort: SortState): string {
  if (sort.column === DEFAULT_SORT.column && sort.order === DEFAULT_SORT.order) return '';
  return `${sort.column}-${sort.order === 'descend' ? 'desc' : 'asc'}`;
}

/** `url` with `?sort=` set to `value` ('' removes it); other parameters keep their order. */
function withSort(url: string, value: string): string {
  const q = url.indexOf('?');
  const path = q < 0 ? url : url.slice(0, q);
  const params = new URLSearchParams(q < 0 ? '' : url.slice(q + 1));
  params.delete(SORT_PARAM);
  if (value) params.set(SORT_PARAM, value);
  const qs = params.toString();
  return qs ? `${path}?${qs}` : path;
}

/**
 * A browser URL (`/_/browse/…`, from `buildBrowserUrl`) as an Objects-screen
 * URL. `sort` is the sort to keep when the URL names none (`null` keeps none).
 * Any other URL is returned as it is.
 */
export function toObjectsUrl(url: string, sort: SortState | null = null): string {
  if (url !== BROWSE && !url.startsWith(`${BROWSE}/`) && !url.startsWith(`${BROWSE}?`)) return url;
  const moved = OBJECTS + url.slice(BROWSE.length);
  if (!sort || new URLSearchParams(moved.split('?')[1] ?? '').has(SORT_PARAM)) return moved;
  return withSort(moved, sortValue(sort));
}

/** An Objects-screen URL with another sort. */
export function withObjectsSort(url: string, sort: SortState): string {
  return withSort(url, sortValue(sort));
}

/** An Objects-screen URL as the classic browser URL of the same place (the sort is dropped). */
export function toBrowseUrl(url: string): string {
  if (url !== OBJECTS && !url.startsWith(`${OBJECTS}/`) && !url.startsWith(`${OBJECTS}?`)) return url;
  return withSort(BROWSE + url.slice(OBJECTS.length), '');
}

/** The storage name of the remembered interface choice. */
const UI_CHOICE_STORAGE = 'dg-ui';

/** True when the user last chose the Objects screen. The classic browser stays the default. */
export function prefersObjectsScreen(): boolean {
  return readStorage(UI_CHOICE_STORAGE) === 'objects';
}

/** Remember the interface the user is on. */
export function rememberInterface(choice: 'objects' | 'classic'): void {
  writeStorage(UI_CHOICE_STORAGE, choice);
}
