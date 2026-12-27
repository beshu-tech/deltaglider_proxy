import { describe, expect, test } from 'vitest';
import type { AuditEntry, EventOutboxRecord, SessionSummary } from '../adminApi';
import { auditExtra, auditSortValue, auditWhat, auditWhatTitle, isRefusal, parseAuditQuery, visibleAudit } from '../next/auditView';
import {
  attemptsText,
  eventLogParams,
  eventLogRequest,
  eventStatus,
  filterEvents,
  lastPage,
  nextStep,
  pageCaption,
  parseEventLogQuery,
  purgeText,
  statusChoices,
} from '../next/eventLogView';
import { formatDateTime } from '../dateTime';
import { listSort, listSortValue } from '../next/listQuery';
import { identitySignOut, identitySignOutResult, parseSessionsQuery, phoneDetails, sessionSortValue, signOutText, visibleSessions } from '../next/sessionsView';

describe('the sort of a list in the URL', () => {
  const fallback = { column: 'a', order: 'ascend' } as const;
  test('a known column with its order; an unknown or missing one is the default; the default leaves no trace', () => {
    expect(listSort('occurred_at-asc', ['a', 'occurred_at'], fallback)).toEqual({ column: 'occurred_at', order: 'ascend' });
    expect(listSort('occurred_at-desc', ['a', 'occurred_at'], fallback)).toEqual({ column: 'occurred_at', order: 'descend' });
    expect(listSort('bogus-desc', ['a'], fallback)).toBe(fallback);
    expect(listSort(null, ['a'], fallback)).toBe(fallback);
    expect(listSortValue(fallback, fallback)).toBe('');
    expect(listSortValue({ column: 'a', order: 'descend' }, fallback)).toBe('a-desc');
  });
});

const session = (id: string, over: Partial<SessionSummary> = {}): SessionSummary => ({ id, ip: '10.0.0.1', age_secs: 60, admin_gui: true, auth: 'iam', identity: 'AKALICE', current: false, ...over });

const AS_OF = Date.UTC(2026, 11, 24, 8, 51, 22);

describe('Sessions', () => {
  const rows = [
    session('aaaaaaaaaa', { age_secs: 3600, identity: 'AKBOB' }),
    session('bbbbbbbbbb', { age_secs: 30, current: true }),
    session('cccccccccc', { age_secs: 600, identity: null, auth: 'bootstrap', ip: null, admin_gui: false }),
  ];

  test('every row states the absolute time of its sign-in, counted back from the fetch', () => {
    const [row] = visibleSessions(rows, 'ccc', parseSessionsQuery('').sort, AS_OF);
    expect(row.at).toBe(formatDateTime(AS_OF - 600_000));
    expect(row.at).toMatch(/^Dec 24, 2026, .+ [AP]M .+$/);
  });

  test('newest first by default; by who, then newest; the filter reads who, how, address and ID', () => {
    expect(parseSessionsQuery('').sort).toEqual({ column: 'age', order: 'ascend' });
    expect(visibleSessions(rows, '', parseSessionsQuery('').sort, AS_OF).map((r) => r.session.id)).toEqual(['bbbbbbbbbb', 'cccccccccc', 'aaaaaaaaaa']);
    const byWho = parseSessionsQuery('?sort=who-asc').sort;
    expect(sessionSortValue(byWho)).toBe('who-asc');
    expect(visibleSessions(rows, '', byWho, AS_OF).map((r) => r.who)).toEqual(['AKALICE', 'AKBOB', 'Bootstrap admin']);
    expect(visibleSessions(rows, 'bootstrap', byWho, AS_OF).map((r) => r.session.id)).toEqual(['cccccccccc']);
    expect(visibleSessions(rows, 'aaaaaa', byWho, AS_OF).map((r) => r.who)).toEqual(['AKBOB']);
    const [row] = visibleSessions(rows, 'ccc', byWho, AS_OF);
    expect(row).toMatchObject({ method: 'Bootstrap password', since: '10m ago', from: null, where: 'File browser', shortId: 'cccccc' });
  });

  test('on a phone the lines under a name hold how, when and the address; no address, no line', () => {
    const sort = parseSessionsQuery('').sort;
    expect(phoneDetails(visibleSessions(rows, 'AKBOB', sort, AS_OF)[0])).toEqual([expect.stringMatching(/ · 1h\u00A0ago$/), 'From 10.0.0.1']);
    expect(phoneDetails(visibleSessions(rows, 'ccc', sort, AS_OF)[0])).toEqual(['Bootstrap password · 10m ago']);
  });

  test('the confirmation says whose session, since when and from where', () => {
    const [bob] = visibleSessions(rows, 'AKBOB', parseSessionsQuery('').sort, AS_OF);
    expect(signOutText(bob)).toBe(`AKBOB, signed in 1h\u00A0ago (${formatDateTime(AS_OF - 3600_000)}) from 10.0.0.1. Its browser goes back to the sign-in screen at its next request`);
  });

  test('Sign Out Every Session: the sessions here, else the other instances, else nothing to do', () => {
    expect(identitySignOut(rows, 'AKBOB', true)).toMatchObject({ title: 'Sign Out the Session of AKBOB?', action: 'Sign Out' });
    expect(identitySignOut([...rows, session('d', { identity: 'AKBOB' })], 'AKBOB', false)).toMatchObject({ title: 'Sign Out All 2 Sessions of AKBOB?' });
    expect(identitySignOut(rows, 'AKNOBODY', true)).toMatchObject({ action: 'Sign Out on Other Instances' });
    expect(identitySignOut(rows, 'AKNOBODY', false)).toEqual({ none: 'No live session uses AKNOBODY. This proxy runs as one instance, so there is nothing to sign out' });
  });

  test('the result: a warning when the other instances did not get it; no word on instances with one instance', () => {
    const res = { revoked: 2, revoked_local: 2, persisted: true, pushed: true, propagation_bound_secs: 120 };
    expect(identitySignOutResult(res, true)).toEqual({ title: '2 sessions signed out here. Other instances follow within 2 min', warn: false });
    expect(identitySignOutResult({ ...res, persisted: false }, true).warn).toBe(true);
    expect(identitySignOutResult({ ...res, revoked_local: 1 }, false)).toEqual({ title: '1 session signed out', warn: false });
  });
});

const entry = (timestamp: string, over: Partial<AuditEntry> = {}): AuditEntry => ({ timestamp, class: 'record', action: 'login', user: 'admin', target: '', ip: '10.0.0.1', ua: '', bucket: '', path: '', ...over });

describe('Audit log', () => {
  const entries = [
    entry('2026-12-14T10:00:00Z', { action: 'delete_user', user: 'root', target: 'bob' }),
    entry('2026-12-14T12:00:00Z', { action: 'login_failed', user: 'mallory', ip: '203.0.113.9' }),
    entry('2026-12-14T11:00:00Z', { action: 'put_object_denied', user: 'ci', bucket: 'releases', path: 'releases/a.zip', target: 'releases' }),
  ];

  test('newest first by default; by action or user, then newest; the filter reads every field an operator pastes', () => {
    expect(parseAuditQuery('').sort, 'all').toEqual({ column: 'time', order: 'descend' });
    expect(visibleAudit(entries, '', parseAuditQuery('').sort, 'all').map((e) => e.user)).toEqual(['mallory', 'ci', 'root']);
    const byAction = parseAuditQuery('?sort=action-asc').sort;
    expect(auditSortValue(byAction)).toBe('action-asc');
    expect(visibleAudit(entries, '', byAction, 'all').map((e) => e.action)).toEqual(['delete_user', 'login_failed', 'put_object_denied']);
    expect(visibleAudit(entries, '203.0.113', byAction, 'all').map((e) => e.user)).toEqual(['mallory']);
    expect(visibleAudit(entries, 'a.zip', byAction, 'all').map((e) => e.user)).toEqual(['ci']);
  });

  test('the class filter: All by default, Records or Traffic from ?class=; an unknown value reads as All', () => {
    const mixed = [...entries, entry('2026-12-14T14:00:00Z', { action: 'public_read', user: 'anonymous', class: 'traffic' })];
    const sort = parseAuditQuery('').sort;
    expect(parseAuditQuery('').kind).toBe('all');
    expect(parseAuditQuery('?class=bogus').kind).toBe('all');
    expect(visibleAudit(mixed, '', sort, parseAuditQuery('?class=traffic').kind).map((e) => e.action)).toEqual(['public_read']);
    expect(visibleAudit(mixed, '', sort, parseAuditQuery('?class=record').kind)).toHaveLength(3);
    expect(visibleAudit(mixed, '', sort, 'all')).toHaveLength(4);
  });

  test('refusals stand out; the What cell is the path, else the target', () => {
    expect(entries.map((e) => isRefusal(e.action))).toEqual([false, true, true]);
    expect(entries.map(auditWhat)).toEqual(['bob', '', 'releases/a.zip']);
    expect(auditWhatTitle(entries[2])).toBe('releases · releases/a.zip');
  });

  test('a refused request with no user: the User cell says so, the What cell gives the reason in words (the raw reason stays in the title and the filter)', () => {
    const e = entry('2026-12-14T15:00:00Z', { class: 'traffic', action: 'login_failed', user: '', target: 'missing_header', ip: '88.198.43.77' });
    expect(auditWhat(e)).toBe('No credentials sent');
    expect(auditWhatTitle(e)).toBe('No credentials sent (missing_header)');
    const sort = parseAuditQuery('').sort;
    expect(visibleAudit([e], 'missing_header', sort, 'all')).toHaveLength(1);
    expect(visibleAudit([e], 'No credentials', sort, 'all')).toHaveLength(1);
    expect(visibleAudit([e], 'Not signed in', sort, 'all')).toHaveLength(1);
  });

  test('further fields of an entry (extra) show in the title, are listed in name order and can be searched', () => {
    const e = entry('2026-12-14T13:00:00Z', { action: 'public_read', target: 'b', extra: { method: 'GET', matched_block: 'pub-rule' } });
    expect(auditExtra(e)).toEqual(['matched_block=pub-rule', 'method=GET']);
    expect(auditExtra(entries[0])).toEqual([]);
    expect(auditWhatTitle(e)).toBe('b · matched_block=pub-rule · method=GET');
    expect(visibleAudit([...entries, e], 'pub-rule', parseAuditQuery('').sort, 'all')).toEqual([e]);
  });
});

const event = (id: number, over: Partial<EventOutboxRecord> = {}): EventOutboxRecord => ({
  id,
  kind: 'object_created',
  bucket: 'releases',
  key: `k${id}.zip`,
  source: 'put',
  occurred_at: 1_000,
  payload: {},
  status: 'pending',
  attempts: 0,
  next_attempt_at: null,
  claimed_by: null,
  claimed_at: null,
  delivered_at: null,
  last_error: null,
  created_at: 1_000,
  deliveries: [],
  ...over,
});

describe('Event log', () => {
  test('the view lives in the URL: filter, status, sort and page; defaults leave no trace; the server gets the page', () => {
    const v = parseEventLogQuery('?q=zip&status=failed&sort=key-asc&page=3');
    expect(v).toEqual({ q: 'zip', status: 'failed', sort: { column: 'key', order: 'ascend' }, page: 3 });
    expect(eventLogRequest(v)).toEqual({ limit: 50, offset: 100, status: 'failed', sort: 'key', order: 'asc' });
    expect(eventLogParams(parseEventLogQuery(''))).toEqual({ q: null, status: null, sort: null, page: null });
    expect(parseEventLogQuery('?status=bogus&page=-2')).toMatchObject({ status: 'all', page: 1 });
  });

  test('status words and tones: a pending event that failed once is retrying', () => {
    expect(eventStatus({ status: 'pending', attempts: 0 })).toEqual({ text: 'Pending', tone: 'neutral' });
    expect(eventStatus({ status: 'pending', attempts: 2 })).toEqual({ text: 'Retrying', tone: 'warn' });
    expect(eventStatus({ status: 'failed', attempts: 5 })).toEqual({ text: 'Failed', tone: 'bad' });
    expect(eventStatus({ status: 'delivered', attempts: 1 })).toEqual({ text: 'Delivered', tone: 'ok' });
    const d = { endpoint_id: 'a', label: null, attempts: 1, last_error: null, updated_at: 1 };
    expect(attemptsText({ attempts: 1, deliveries: [] })).toBe('1 attempt');
    expect(attemptsText({ attempts: 3, deliveries: [{ ...d, status: 'delivered' }, { ...d, status: 'failed' }] })).toBe('3 attempts · 1 of 2 endpoints');
  });

  test('an event that no destination selected is Not sent, never Delivered', () => {
    expect(eventStatus({ status: 'not_sent', attempts: 1 })).toEqual({ text: 'Not sent', tone: 'neutral' });
    expect(attemptsText({ status: 'not_sent', attempts: 1, deliveries: [] })).toBe('No destination matches');
    expect(nextStep(event(1, { status: 'not_sent', delivered_at: 1_990 }), 2_000_000)).toBe('Checked 10s ago');
    expect(parseEventLogQuery('?status=not_sent').status).toBe('not_sent');
  });

  test('what happens next, at any hour: the time is relative to the now it gets', () => {
    const now = 2_000_000;
    expect(nextStep(event(1, { delivered_at: 1_990 }), now)).toBe('Delivered 10s ago');
    expect(nextStep(event(1, { status: 'failed' }), now)).toBe('Retries used up');
    expect(nextStep(event(1, { next_attempt_at: 2_300 }), now)).toBe('Next try in 5m');
    expect(nextStep(event(1, { next_attempt_at: 1_900 }), now)).toBe('Next try due now');
    expect(nextStep(event(1, { created_at: 1_940 }), now)).toBe('Queued 1m ago');
  });

  test('the filter reads the loaded page; paging words; status choices carry the counts', () => {
    const rows = [event(1), event(2, { last_error: 'HTTP 500 from hook' })];
    expect(filterEvents(rows, 'http 500').map((r) => r.id)).toEqual([2]);
    expect(pageCaption(1, 50, 230)).toBe('1–50 of 230');
    expect(pageCaption(5, 30, 230)).toBe('201–230 of 230');
    expect(pageCaption(1, 0, 0)).toBe('No events');
    expect(lastPage(230)).toBe(5);
    expect(lastPage(0)).toBe(1);
    expect(statusChoices({ pending: 1, in_progress: 0, failed: 2, delivered: 3, not_sent: 4 }).map((c) => c.label)).toEqual(['All statuses', 'Pending (1)', 'In progress (0)', 'Failed (2)', 'Delivered (3)', 'Not sent (4)']);
    expect(purgeText(1).title).toBe('Delete the Failed Event?');
    expect(purgeText(4).title).toBe('Delete 4 Failed Events?');
  });
});
