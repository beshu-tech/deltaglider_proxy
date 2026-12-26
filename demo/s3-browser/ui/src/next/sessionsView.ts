// Pure logic of Settings › Sessions on the new interface: no React, no I/O.
import type { RevokeUserResult, SessionSummary } from '../adminApi';
import { sessionMethod, sessionPrincipal, shortSessionId, type UserNames } from '../components/sessionGroups';
import type { TableSort } from '../kit/logic';
import { filterItems } from '../masterDetailFilter';
import { agoText } from '../utils';
import { formatDateTimeBefore } from '../dateTime';
import { listSort, listSortValue } from './listQuery';

export type SessionColumn = 'who' | 'age';
// Newest first: the smallest age.
const DEFAULT_SORT: TableSort<SessionColumn> = { column: 'age', order: 'ascend' };
const COLUMNS: readonly SessionColumn[] = ['who', 'age'];

/** The list state in a query string: the filter (`?q=`) and the sort (`?sort=who-asc`). */
export function parseSessionsQuery(search: string): { q: string; sort: TableSort<SessionColumn> } {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  return { q: p.get('q') ?? '', sort: listSort(p.get('sort'), COLUMNS, DEFAULT_SORT) };
}

/** The `?sort=` value, or '' for the default (newest first). */
export const sessionSortValue = (sort: TableSort<SessionColumn>) => listSortValue(sort, DEFAULT_SORT);

/** One session as the table reads it. */
export interface SessionRow {
  session: SessionSummary;
  who: string;
  method: string;
  since: string;
  /** The absolute time of the sign-in, in the zone of the browser. */
  at: string;
  from: string | null;
  where: string;
  shortId: string;
}

/** The lines under a name on a phone, where the From and Where columns are gone: how and when, then the address. */
export function phoneDetails(r: SessionRow): string[] {
  return [`${r.method} · ${r.since}`, ...(r.from ? [`From ${r.from}`] : [])];
}

function sessionRow(s: SessionSummary, asOfMs: number, names?: UserNames): SessionRow {
  return {
    session: s,
    who: sessionPrincipal(s, names).label,
    method: sessionMethod(s),
    since: agoText(s.age_secs),
    at: formatDateTimeBefore(s.age_secs, asOfMs),
    from: s.ip,
    where: s.admin_gui ? 'Admin settings' : 'File browser',
    shortId: shortSessionId(s.id),
  };
}

/** The rows to show: filtered by who, how, address or ID; then sorted (by who: then newest first). */
export function visibleSessions(sessions: SessionSummary[], q: string, sort: TableSort<SessionColumn>, asOfMs: number, names?: UserNames): SessionRow[] {
  const rows = filterItems(sessions.map((s) => sessionRow(s, asOfMs, names)), q.trim(), (r) => [r.who, r.method, r.session.identity ?? '', r.from ?? '', r.session.id, r.where]);
  const byAge = (a: SessionRow, b: SessionRow) => a.session.age_secs - b.session.age_secs;
  const cmp = sort.column === 'who' ? (a: SessionRow, b: SessionRow) => a.who.localeCompare(b.who) || byAge(a, b) : byAge;
  const sorted = [...rows].sort(cmp);
  return sort.order === 'descend' ? sorted.reverse() : sorted;
}

/** The text of the Sign Out confirmation of one session. */
export function signOutText(r: SessionRow): string {
  return `${r.who}, signed in ${r.since} (${r.at})${r.from ? ` from ${r.from}` : ''}. Its browser goes back to the sign-in screen at its next request`;
}

/** What Sign Out Every Session asks, from the sessions this instance knows; null when there is nothing to sign out. */
export function identitySignOut(sessions: SessionSummary[], identity: string, multiInstance: boolean): { title: string; text: string; action: string } | { none: string } {
  const here = sessions.filter((s) => s.identity === identity).length;
  if (here > 0)
    return {
      title: here === 1 ? `Sign Out the Session of ${identity}?` : `Sign Out All ${here} Sessions of ${identity}?`,
      text: 'This ends the sessions on every instance. If it is your own identity, you are signed out too',
      action: 'Sign Out',
    };
  if (!multiInstance) return { none: `No live session uses ${identity}. This proxy runs as one instance, so there is nothing to sign out` };
  return {
    title: `Sign Out ${identity} on Other Instances?`,
    text: 'No live session on this instance uses this identity. A session can still be live on another instance: this ends those',
    action: 'Sign Out on Other Instances',
  };
}

/** The notice after Sign Out Every Session: a warning when the other instances do not get it. */
export function identitySignOutResult(r: RevokeUserResult, multiInstance: boolean): { title: string; warn: boolean } {
  const here = r.revoked_local === 1 ? '1 session signed out here' : `${r.revoked_local.toLocaleString('en-US')} sessions signed out here`;
  if (!multiInstance) return { title: here.replace(' here', ''), warn: false };
  if (!r.persisted) return { title: `${here}. The other instances did not get the sign-out: retry, or restart them`, warn: true };
  return { title: `${here}. Other instances follow within ${Math.ceil((r.propagation_bound_secs ?? 300) / 60)} min`, warn: false };
}
