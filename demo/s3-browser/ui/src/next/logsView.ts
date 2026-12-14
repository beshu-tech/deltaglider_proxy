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
 * The lines on the page, newest first: lines of the live stream (`tail`) on top of the last backlog. `dropped`: older
 * lines this page let go to stay at MAX_LINES; `skipped`: lines the proxy did not send because the page fell behind
 * (an upper bound); `unsent`: lines the proxy could not send. `since`: what came after the latest backlog request
 * started, or null when none is open; only those lines and counts outlive its answer.
 */
export interface TailState {
  backlog: LogEntry[];
  tail: LogEntry[];
  loaded: boolean;
  dropped: number;
  skipped: number;
  unsent: number;
  since: { lines: number; skipped: number; unsent: number } | null;
}

export const EMPTY_TAIL: TailState = { backlog: [], tail: [], loaded: false, dropped: 0, skipped: 0, unsent: 0, since: null };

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
 * A new backlog (newest first). Only tail lines that arrived after its request started can be newer than it; older
 * ones are in it, or older than the newest MAX_LINES lines it was cut from: those go, and `dropped` counts every line
 * that leaves the page. Lines it holds leave the tail. The skip counts start again from its request. Pure.
 */
export function withBacklog(s: TailState, backlog: LogEntry[]): TailState {
  const held = new Set(backlog.map(lineKey));
  const since = s.since ?? { lines: 0, skipped: 0, unsent: 0 };
  const tail = s.tail.slice(0, since.lines).filter((e) => !held.has(lineKey(e)));
  const next = capped({ backlog, tail, loaded: true, dropped: 0, skipped: since.skipped, unsent: since.unsent, since: null });
  const kept = new Set(shownLines(next).map(lineKey));
  const left = shownLines(s).filter((e) => !kept.has(lineKey(e))).length;
  return { ...next, dropped: s.dropped + left };
}

/** A backlog request starts: lines and counts from now on outlive its answer. Pure. */
export function withLoadStart(s: TailState): TailState {
  return { ...s, since: { lines: 0, skipped: 0, unsent: 0 } };
}

/** Lines of the live stream, in the order they arrived. Pure. */
export function withLines(s: TailState, arrived: LogEntry[]): TailState {
  if (arrived.length === 0) return s;
  const since = s.since && { ...s.since, lines: s.since.lines + arrived.length };
  return capped({ ...s, tail: [...arrived].reverse().concat(s.tail), since });
}

/** A line of the live stream. Pure. */
export function withLine(s: TailState, e: LogEntry): TailState {
  return withLines(s, [e]);
}

/** The proxy skipped lines of the stream (`lagged` event). Pure. */
export function withSkipped(s: TailState, n: number): TailState {
  return { ...s, skipped: s.skipped + n, since: s.since && { ...s.since, skipped: s.since.skipped + n } };
}

/** The proxy could not send a line (`error` event; its text names why). Pure. */
export function withUnsent(s: TailState, _why: string): TailState {
  return { ...s, unsent: s.unsent + 1, since: s.since && { ...s.since, unsent: s.since.unsent + 1 } };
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
  if (s.dropped > 0) {
    out.push(`${s.dropped} older ${s.dropped === 1 ? 'line' : 'lines'} left this page: it keeps the newest ${MAX_LINES}, and a refresh keeps only lines among the newest ${MAX_LINES} in the proxy’s memory`);
  }
  if (s.skipped > 0) {
    out.push(`The proxy skipped up to ${s.skipped} ${s.skipped === 1 ? 'line' : 'lines'} of the live stream because this page fell behind. It counts lines before the filters. Refresh loads them while they are among the newest ${MAX_LINES} lines in the proxy’s memory`);
  }
  if (s.unsent > 0) out.push(`The proxy could not send ${s.unsent} ${s.unsent === 1 ? 'line' : 'lines'} of the live stream`);
  return out;
}

/** Row ids for a list: each line object gets one at its first sight and keeps it, so an equal newer line never takes an older row's id. */
export function rowIds(): (e: LogEntry) => number {
  const ids = new WeakMap<LogEntry, number>();
  let next = 0;
  return (e) => {
    let id = ids.get(e);
    if (id === undefined) {
      id = next++;
      ids.set(e, id);
    }
    return id;
  };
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
  return { title: 'No Lines Match', description: `No line among the newest ${MAX_LINES} in the proxy’s memory matches ${filters.join(', ')}` };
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
  'Lines of this instance only, kept in its memory: the newest 2000 by default (DGP_LOG_RING_SIZE), at info and above by default (DGP_LOG_RING_LEVEL), and never more than the proxy’s own log level lets through. The page loads and searches the newest 2000 lines of it. A restart clears them. Lines show as the proxy wrote them: they can name buckets, keys, client addresses and access key ids';
