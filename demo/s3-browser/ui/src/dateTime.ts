/**
 * The one date and time format of both interfaces: an absolute date, the time
 * and the time zone ("Dec 17, 2026, 12:24:05 AM GMT+1"). The locale is fixed,
 * so the classic and the next interface never differ. `when` is a Date, an ISO
 * string or epoch milliseconds; null or unparseable gives "—".
 */
import { relativeTime } from './utils';

const LOCALE = 'en-US';
const NO_VALUE = '—';

const DATE_TIME = new Intl.DateTimeFormat(LOCALE, { dateStyle: 'medium', timeStyle: 'long' });
const DATE = new Intl.DateTimeFormat(LOCALE, { dateStyle: 'medium' });
const CLOCK = new Intl.DateTimeFormat(LOCALE, { timeStyle: 'long' });
const CLOCK_SHORT = new Intl.DateTimeFormat(LOCALE, { timeStyle: 'medium' });

function pick(fmt: Intl.DateTimeFormat, when: Date | string | number | null | undefined): string {
  if (when == null) return NO_VALUE;
  const d = new Date(when);
  return Number.isNaN(d.getTime()) ? NO_VALUE : fmt.format(d);
}

/** "Dec 17, 2026, 12:24:05 AM GMT+1" */
export const formatDateTime = (when: Date | string | number | null | undefined) => pick(DATE_TIME, when);
/** "Dec 17, 2026" */
export const formatDate = (when: Date | string | number | null | undefined) => pick(DATE, when);
/** "12:24:05 AM GMT+1": a time of today, such as "stops at". */
export const formatClock = (when: Date | string | number | null | undefined) => pick(CLOCK, when);
/** "12:24:05 AM": a chart tick, where the zone is on the axis title. */
export const formatClockShort = (when: Date | string | number | null | undefined) => pick(CLOCK_SHORT, when);

/** The absolute time of a moment that a server states as an age: `ageSecs` before `asOfMs` (the time of the fetch). */
export const formatDateTimeBefore = (ageSecs: number, asOfMs: number) => formatDateTime(asOfMs - ageSecs * 1000);

/** "5m ago (Dec 17, 2026, 12:24:05 AM GMT+1)": a relative time inside a text, such as a tooltip, with its absolute time. */
export function agoWithDate(when: Date | string | number | null | undefined, opts: { now?: Date | number; future?: boolean } = {}): string {
  const text = relativeTime(when, opts);
  return text === NO_VALUE ? text : `${text} (${formatDateTime(when)})`;
}
