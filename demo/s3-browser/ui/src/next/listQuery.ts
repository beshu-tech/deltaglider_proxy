// The sort of a list in a query string (`?sort=column-desc`): pure.
import type { TableSort } from '../kit/logic';

/** The sort a `?sort=` value names, or `fallback` for a missing or unknown column. */
export function listSort<C extends string>(value: string | null, columns: readonly C[], fallback: TableSort<C>): TableSort<C> {
  const at = (value ?? '').lastIndexOf('-');
  const column = (at < 0 ? value : value!.slice(0, at)) as C;
  if (!columns.includes(column)) return fallback;
  return { column, order: value!.slice(at + 1) === 'desc' ? 'descend' : 'ascend' };
}

/** The `?sort=` value of a sort, or '' for the default. */
export function listSortValue<C extends string>(sort: TableSort<C>, fallback: TableSort<C>): string {
  if (sort.column === fallback.column && sort.order === fallback.order) return '';
  return `${sort.column}-${sort.order === 'descend' ? 'desc' : 'asc'}`;
}
