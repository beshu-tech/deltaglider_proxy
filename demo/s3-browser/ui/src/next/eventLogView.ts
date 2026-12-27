// Pure logic of Settings › Event Log on the new interface: no React, no I/O.
import type { DeliveryState, EndpointDelivery, EventOutboxRecord, EventOutboxStatus } from '../adminApi';
import type { TableSort } from '../kit/logic';
import type { StatusTone } from '../kit/Status';
import { filterItems } from '../masterDetailFilter';
import { relativeTime, quantity as plural } from '../utils';
import { listSort, listSortValue } from './listQuery';

/** One server page; the server sorts and pages, the filter reads only the loaded page. */
const EVENT_PAGE_SIZE = 50;

export type EventColumn = 'occurred_at' | 'status' | 'key';
const DEFAULT_SORT: TableSort<EventColumn> = { column: 'occurred_at', order: 'descend' };
const COLUMNS: readonly EventColumn[] = ['occurred_at', 'status', 'key'];

export type StatusFilter = EventOutboxStatus | 'all';
const STATUSES: readonly StatusFilter[] = ['all', 'pending', 'in_progress', 'failed', 'delivered', 'not_sent'];

export interface EventLogQuery {
  q: string;
  status: StatusFilter;
  sort: TableSort<EventColumn>;
  /** 1-based. */
  page: number;
}

/** The view in a query string: `?q=`, `?status=failed`, `?sort=key-asc`, `?page=2`. */
export function parseEventLogQuery(search: string): EventLogQuery {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  const status = (STATUSES as readonly string[]).includes(p.get('status') ?? '') ? (p.get('status') as StatusFilter) : 'all';
  const page = Math.max(1, Math.floor(Number(p.get('page')) || 1));
  return { q: p.get('q') ?? '', status, sort: listSort(p.get('sort'), COLUMNS, DEFAULT_SORT), page };
}

/** The query values of a view; null drops a default. */
export function eventLogParams(v: EventLogQuery): Record<string, string | null> {
  return { q: v.q || null, status: v.status === 'all' ? null : v.status, sort: listSortValue(v.sort, DEFAULT_SORT) || null, page: v.page > 1 ? String(v.page) : null };
}

/** The server request of a view. */
export function eventLogRequest(v: EventLogQuery) {
  return { limit: EVENT_PAGE_SIZE, offset: (v.page - 1) * EVENT_PAGE_SIZE, status: v.status, sort: v.sort.column, order: v.sort.order === 'ascend' ? ('asc' as const) : ('desc' as const) };
}

/** The rows of the loaded page that the filter keeps. */
export function filterEvents(rows: EventOutboxRecord[], q: string): EventOutboxRecord[] {
  return filterItems(rows, q.trim(), (r) => [r.kind, r.bucket, r.key, r.source, r.status, r.last_error ?? '']);
}

const STATUS_TEXT: Record<EventOutboxStatus, string> = { pending: 'Pending', in_progress: 'In progress', failed: 'Failed', delivered: 'Delivered', not_sent: 'Not sent' };

/** The status filter choices (sentence case, as options), with the server counts. */
export function statusChoices(counts: Record<EventOutboxStatus, number>): Array<{ value: StatusFilter; label: string }> {
  return [{ value: 'all', label: 'All statuses' }, ...(['pending', 'in_progress', 'failed', 'delivered', 'not_sent'] as const).map((s) => ({ value: s, label: `${STATUS_TEXT[s]} (${counts[s]})` }))];
}

/** The status of an event in words, with its tone: a pending event that failed once is retrying (warn). */
export function eventStatus(r: Pick<EventOutboxRecord, 'status' | 'attempts'>): { text: string; tone: StatusTone } {
  const tone: StatusTone = r.status === 'delivered' ? 'ok' : r.status === 'failed' ? 'bad' : r.status === 'pending' && r.attempts > 0 ? 'warn' : 'neutral';
  return { text: r.status === 'pending' && r.attempts > 0 ? 'Retrying' : STATUS_TEXT[r.status], tone };
}


/** The second line of the status: attempts and how many endpoints took the event; for a not-sent event, why. */
export function attemptsText(r: Pick<EventOutboxRecord, 'attempts' | 'deliveries'> & Partial<Pick<EventOutboxRecord, 'status'>>): string {
  if (r.status === 'not_sent') return 'No destination matches';
  const ds = r.deliveries ?? [];
  const ok = ds.filter((d) => d.status === 'delivered').length;
  return ds.length === 0 ? plural(r.attempts, 'attempt') : `${plural(r.attempts, 'attempt')} · ${ok} of ${plural(ds.length, 'endpoint')}`;
}

const at = (secs: number | null | undefined, now: number) => relativeTime(secs ? secs * 1000 : null, { now, future: true });

/** What happens next to the event. */
export function nextStep(r: EventOutboxRecord, now: number): string {
  if (r.delivered_at) return `${r.status === 'not_sent' ? 'Checked' : 'Delivered'} ${at(r.delivered_at, now)}`;
  if (r.status === 'failed') return 'Retries used up';
  if (r.next_attempt_at) return r.next_attempt_at * 1000 <= now ? 'Next try due now' : `Next try ${at(r.next_attempt_at, now)}`;
  return `Queued ${at(r.created_at, now)}`;
}

/** One destination of an event, for its detail dialog: who took the event, who failed, with the attempts, the next try and the error. */
export interface DestinationLine {
  id: string;
  name: string;
  status: 'Delivered' | 'Retrying' | 'Failed';
  tone: StatusTone;
  text: string;
}

/** The destinations of an event in the order the server sent them; one that failed while the event still retries says "Retrying" and shows the event's next try. */
export function eventDestinationLines(r: EventOutboxRecord, now: number): DestinationLine[] {
  const retries = r.status === 'pending' || r.status === 'in_progress';
  return (r.deliveries ?? []).map((d: EndpointDelivery) => {
    const facts = [plural(d.attempts, 'attempt')];
    if (d.status === 'delivered') facts.push(at(d.updated_at, now));
    else {
      facts.push(`last try ${at(d.updated_at, now)}`);
      if (r.status === 'pending' && r.next_attempt_at) facts.push(nextStep(r, now));
    }
    const error = d.last_error?.trim().replace(/\.$/, '');
    return {
      id: d.endpoint_id,
      name: d.label ?? 'A destination that is no longer configured',
      status: d.status === 'delivered' ? 'Delivered' : retries ? 'Retrying' : 'Failed',
      tone: d.status === 'delivered' ? 'ok' : retries ? 'warn' : 'bad',
      text: error ? `${facts.join(' · ')}. ${error}` : facts.join(' · '),
    };
  });
}

/** When the event happened. */
export const occurred = (r: EventOutboxRecord, now: number) => at(r.occurred_at, now);

/** The line under the table: the rows on this page out of the total. */
export function pageCaption(page: number, shown: number, total: number): string {
  if (total === 0) return 'No events';
  const first = (page - 1) * EVENT_PAGE_SIZE + 1;
  return `${first}–${first + shown - 1} of ${total}`;
}

export const lastPage = (total: number) => Math.max(1, Math.ceil(total / EVENT_PAGE_SIZE));

const DELIVERY: Record<DeliveryState, { text: string; tone: StatusTone }> = {
  disabled: { text: 'Delivery is off', tone: 'neutral' },
  'no-endpoint': { text: 'Delivery is on, with no destination on', tone: 'warn' },
  active: { text: 'Delivery is on', tone: 'ok' },
  failing: { text: 'Delivery is failing', tone: 'bad' },
};
export const deliveryText = (s: DeliveryState) => DELIVERY[s];

/** The Delete Failed Events confirmation. */
export function purgeText(failed: number): { title: string; text: string } {
  return {
    title: failed === 1 ? 'Delete the Failed Event?' : `Delete ${failed} Failed Events?`,
    text: 'They used up their retries; a requeue fails again while the target is broken. This cannot be undone',
  };
}
