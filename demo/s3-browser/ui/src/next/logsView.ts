// Pure logic of Settings › System Logs: the level choices, the bounded tail model, and the texts. No React, no I/O.
import type { LogEntry } from '../adminApi';

/** The most lines the page holds (the server's backlog limit, api/admin/logs.rs MAX_LIMIT). */
export const MAX_LINES = 2000;

export type LevelChoice = 'all' | 'error' | 'warn' | 'info' | 'debug';
export const LEVELS: Array<{ value: LevelChoice; label: string }> = [
  { value: 'all', label: 'All levels' },
  { value: 'error', label: 'Errors' },
  { value: 'warn', label: 'Warnings and errors' },
  { value: 'info', label: 'Info and above' },
  { value: 'debug', label: 'Debug and above' },
];

/** The identity of a line: two lines differ in one of these fields, or they are one line seen twice. */
export function lineKey(e: LogEntry): string {
  return [e.ts, e.level, e.target, e.message, JSON.stringify(e.fields ?? {})].join('\u0000');
}

/**
 * The lines on the page, newest first: lines of the live stream since the last backlog request (`tail`), on top of
 * that backlog. `dropped`: older lines this page let go to stay at MAX_LINES; `skipped`: lines the proxy did not send
 * because the page fell behind.
 */
export interface TailState {
  backlog: LogEntry[];
  tail: LogEntry[];
  loaded: boolean;
  dropped: number;
  skipped: number;
}

export const EMPTY_TAIL: TailState = { backlog: [], tail: [], loaded: false, dropped: 0, skipped: 0 };

/** The lines to show, newest first. Pure. */
export function shownLines(s: TailState): LogEntry[] {
  return [...s.tail, ...s.backlog];
}

function capped(s: TailState): TailState {
  const over = s.tail.length + s.backlog.length - MAX_LINES;
  if (over <= 0) return s;
  const fromBacklog = Math.min(over, s.backlog.length);
  return {
    ...s,
    backlog: s.backlog.slice(0, s.backlog.length - fromBacklog),
    tail: s.tail.slice(0, s.tail.length - (over - fromBacklog)),
    dropped: s.dropped + over,
  };
}

/**
 * A new backlog (newest first). The stream was open before it was asked for, so each tail line is in it or newer:
 * lines it holds leave the tail. The gap counts start again, because the backlog holds what the page missed. Pure.
 */
export function withBacklog(s: TailState, backlog: LogEntry[]): TailState {
  const held = new Set(backlog.map(lineKey));
  return capped({ backlog, tail: s.tail.filter((e) => !held.has(lineKey(e))), loaded: true, dropped: 0, skipped: 0 });
}

/** A line of the live stream. Pure. */
export function withLine(s: TailState, e: LogEntry): TailState {
  return capped({ ...s, tail: [e, ...s.tail] });
}

/** The proxy skipped lines of the stream (`lagged` event). Pure. */
export function withSkipped(s: TailState, n: number): TailState {
  return { ...s, skipped: s.skipped + n };
}

/** The count of a `lagged` event ("dropped 12 log line(s) — consumer fell behind"); 0 when it names none. Pure. */
export function laggedCount(message: string): number {
  const m = /(\d+)/.exec(message);
  return m ? Number(m[1]) : 0;
}

/** The notes under the list: how many lines, and every line the page does not show. Pure. */
export function countText(s: TailState): string[] {
  const n = shownLines(s).length;
  const out = [`${n} ${n === 1 ? 'line' : 'lines'}, newest first`];
  if (s.dropped > 0) out.push(`${s.dropped} older ${s.dropped === 1 ? 'line' : 'lines'} left this page: it keeps the newest ${MAX_LINES}`);
  if (s.skipped > 0) out.push(`The proxy skipped ${s.skipped} ${s.skipped === 1 ? 'line' : 'lines'} of the live stream because this page fell behind. Refresh loads them from the proxy’s memory`);
  return out;
}

/** The text of a field value, as the proxy wrote it. Pure. */
export function fieldText(v: unknown): string {
  return typeof v === 'string' ? v : JSON.stringify(v);
}

/** The module of a line without the crate prefix. Pure. */
export function moduleOf(target: string): string {
  return target.replace(/^deltaglider_proxy::/, '');
}

/** The tone of a level. Pure. */
export function levelTone(level: string): 'bad' | 'warn' | 'neutral' {
  const l = level.toUpperCase();
  return l === 'ERROR' ? 'bad' : l === 'WARN' ? 'warn' : 'neutral';
}

/** The empty state: what was asked for. Pure. */
export function emptyText(level: LevelChoice, module: string, search: string): { title: string; description: string } {
  if (level === 'all' && !module && !search) return { title: 'No Log Lines', description: 'The proxy keeps no line in memory now. Lines show here as the proxy writes them' };
  const filters = [
    search && `search “${search}”`,
    module && `module “${module}”`,
    level !== 'all' && `level ${LEVELS.find((l) => l.value === level)?.label.toLowerCase()}`,
  ].filter(Boolean);
  return { title: 'No Lines Match', description: `No line in the proxy’s memory matches ${filters.join(', ')}` };
}

/** What the stream state means for the reader. Pure. */
export function streamText(state: 'off' | 'connecting' | 'open' | 'broken' | 'stopped'): string | null {
  switch (state) {
    case 'connecting':
      return 'Connecting to the live stream…';
    case 'broken':
      return 'The live stream broke. The browser connects again, and the page then loads the lines it missed';
    case 'stopped':
      return 'The proxy closed the live stream. Follow is off: sign in again if your session ended, then turn it on';
    default:
      return null;
  }
}

/** The facts under the page title. */
export const LOGS_CAPTION =
  'Lines of this instance only, kept in its memory: the newest 2000 by default (DGP_LOG_RING_SIZE), at info and above by default (DGP_LOG_RING_LEVEL). A restart clears them. Lines show as the proxy wrote them: they can name buckets, keys, client addresses and access key ids';
