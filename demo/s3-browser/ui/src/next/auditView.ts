// Pure logic of Settings › Audit Log on the new interface: no React, no I/O.
import type { AuditEntry } from '../adminApi/audit';
import type { TableSort } from '../kit/logic';
import { auditTargetWords, auditUser } from '../auditWords';
import { filterItems } from '../masterDetailFilter';
import { listSort, listSortValue } from './listQuery';

export type AuditColumn = 'time' | 'action' | 'user';
const DEFAULT_SORT: TableSort<AuditColumn> = { column: 'time', order: 'descend' };
const COLUMNS: readonly AuditColumn[] = ['time', 'action', 'user'];

/** Which class of entry to show: `record` (admin and job actions), `traffic` (S3 events and actions without an admin session) or both. */
export type AuditKind = 'all' | 'record' | 'traffic';
export const AUDIT_KINDS: Array<{ value: AuditKind; label: string }> = [
  { value: 'all', label: 'All' },
  { value: 'record', label: 'Records' },
  { value: 'traffic', label: 'Traffic' },
];

/** The list state in a query string: the filter (`?q=`), the class (`?class=record`) and the sort (`?sort=action-asc`). */
export function parseAuditQuery(search: string): { q: string; sort: TableSort<AuditColumn>; kind: AuditKind } {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const kind = AUDIT_KINDS.find((k) => k.value === p.get('class'))?.value ?? 'all';
  return { q: p.get('q') ?? '', sort: listSort(p.get('sort'), COLUMNS, DEFAULT_SORT), kind };
}

/** The `?sort=` value, or '' for the default (newest first). */
export const auditSortValue = (sort: TableSort<AuditColumn>) => listSortValue(sort, DEFAULT_SORT);

const time = (e: AuditEntry) => Date.parse(e.timestamp) || 0;

/** The further fields of an entry as `name=value` pieces, in name order. */
export const auditExtra = (e: AuditEntry): string[] => Object.entries(e.extra ?? {}).sort(([a], [b]) => a.localeCompare(b)).map(([k, v]) => `${k}=${v}`);

/** The rows to show: filtered on every field an operator pastes (action, user, address, bucket, target, path, further fields), then sorted. */
export function visibleAudit(entries: AuditEntry[], q: string, sort: TableSort<AuditColumn>, kind: AuditKind): AuditEntry[] {
  const shown = filterItems(kind === 'all' ? entries : entries.filter((e) => e.class === kind), q.trim(), (e) => [e.action, auditUser(e), e.ip, e.bucket, e.target, auditTargetWords(e)?.text ?? '', e.path, ...auditExtra(e)]);
  const byTime = (a: AuditEntry, b: AuditEntry) => time(a) - time(b);
  const cmp =
    sort.column === 'action'
      ? (a: AuditEntry, b: AuditEntry) => a.action.localeCompare(b.action) || byTime(b, a)
      : sort.column === 'user'
        ? (a: AuditEntry, b: AuditEntry) => a.user.localeCompare(b.user) || byTime(b, a)
        : byTime;
  const sorted = [...shown].sort(cmp);
  return sort.order === 'descend' ? sorted.reverse() : sorted;
}

/** A refused sign-in or request: the one kind of entry that stands out. */
export const isRefusal = (action: string) => action.startsWith('login_fail') || action.endsWith('_denied');

/** What the entry acted on: the path when there is one, else the target (a refusal reason in words). */
export const auditWhat = (e: AuditEntry) => e.path || auditTargetWords(e)?.text || e.target;

/** The full text of the What cell, for its title: the target and path, then the further fields. */
export const auditWhatTitle = (e: AuditEntry) => {
  const words = auditTargetWords(e);
  const head = words ? `${words.text} (${words.raw})` : e.path && e.target ? `${e.target} · ${e.path}` : e.path || e.target;
  return [head, ...auditExtra(e)].filter(Boolean).join(' · ');
};
