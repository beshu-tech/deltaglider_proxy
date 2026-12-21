// Pure logic of Settings › System Logs: the level choices, the bounded tail model, and the texts. No React, no I/O.
import type { LogEntry } from '../adminApi';
import { quantity } from '../utils';

/** The most lines the page holds and asks for (the server's backlog limit, api/admin/logs.rs MAX_LIMIT). */
export const MAX_LINES = 2000;

export type LevelChoice = 'all' | 'error' | 'warn' | 'info' | 'debug';
export const LEVELS: Array<{ value: LevelChoice; label: string }> = [
  { value: 'all', label: 'All levels' },
  { value: 'error', label: 'Errors' },
  { value: 'warn', label: 'Warnings and errors' },
  { value: 'info', label: 'Info and above' },
  { value: 'debug', label: 'Debug and above' },
];

/** A range of `seq` the proxy's ring evicted before this page read it. */
interface Gap {
  from: number;
  to: number;
}

/**
 * The lines on the page, newest first and unique by `seq` (the proxy's own order). `dropped`: older lines this page
 * let go to stay at MAX_LINES; `truncated`: the proxy holds older lines that match and are not here; `gaps`: ranges of
 * `seq` the proxy lost before the stream sent them; `unsent`: lines the proxy could not send; `top`: the newest `seq`
 * this page knows; `bootId`: the proxy process that wrote them (`seq` restarts with a new process); `restarted`: the
 * proxy restarted while this page was open, and the lines of the old process are gone.
 */
export interface TailState {
  lines: LogEntry[];
  loaded: boolean;
  dropped: number;
  truncated: boolean;
  gaps: Gap[];
  unsent: number;
  top: number;
  bootId: string | null;
  restarted: boolean;
}

export const EMPTY_TAIL: TailState = { lines: [], loaded: false, dropped: 0, truncated: false, gaps: [], unsent: 0, top: 0, bootId: null, restarted: false };

/** The lines to show, newest first. Pure. */
export function shownLines(s: TailState): LogEntry[] {
  return s.lines;
}

/** `have` and `arrived` merged by `seq`, newest first, cut to MAX_LINES; the cut count is returned. */
function merged(have: LogEntry[], arrived: LogEntry[]): { lines: LogEntry[]; cut: number } {
  const bySeq = new Map<number, LogEntry>();
  for (const e of have) bySeq.set(e.seq, e);
  for (const e of arrived) if (!bySeq.has(e.seq)) bySeq.set(e.seq, e);
  const lines = [...bySeq.values()].sort((a, b) => b.seq - a.seq);
  return lines.length > MAX_LINES ? { lines: lines.slice(0, MAX_LINES), cut: lines.length - MAX_LINES } : { lines, cut: 0 };
}

/** A new process: the old lines and counts go (`seq` restarts), and the page says so. */
function restartedTail(s: TailState, bootId: string): TailState {
  return { ...EMPTY_TAIL, loaded: s.loaded, bootId, restarted: true };
}

/** Whether `bootId` is another process than the one that wrote the lines on the page. */
function isNewBoot(s: TailState, bootId: string): boolean {
  return s.bootId !== null && s.bootId !== bootId;
}

/** The backlog answer (newest first): its lines join the page, a line seen twice stays once. `lastSeq`: the ring's newest `seq`. A new `bootId` drops the old lines first. Pure. */
export function withBacklog(s: TailState, entries: LogEntry[], truncated: boolean, lastSeq: number, bootId: string): TailState {
  const base = isNewBoot(s, bootId) ? restartedTail(s, bootId) : s;
  const m = merged(base.lines, entries);
  return { ...base, lines: m.lines, loaded: true, dropped: base.dropped + m.cut, truncated, top: Math.max(base.top, lastSeq), bootId };
}

/** The `hello` of a stream: a new `bootId` drops the old lines; the same one changes nothing. Pure. */
export function withHello(s: TailState, bootId: string): TailState {
  return isNewBoot(s, bootId) ? restartedTail(s, bootId) : s.bootId === null ? { ...s, bootId } : s;
}

/** Lines of the live stream; any line the page holds is ignored. Pure. */
export function withLines(s: TailState, arrived: LogEntry[]): TailState {
  if (arrived.length === 0) return s;
  const m = merged(s.lines, arrived);
  return { ...s, lines: m.lines, dropped: s.dropped + m.cut, top: Math.max(s.top, ...arrived.map((e) => e.seq)) };
}

/** A line of the live stream. Pure. */
export function withLine(s: TailState, e: LogEntry): TailState {
  return withLines(s, [e]);
}

/** A `gap` event: lines from `from_seq` to `to_seq` were not sent. Lines up to `top` the page already read are no loss. Pure. */
export function withGap(s: TailState, gap: { from_seq: number; to_seq: number }): TailState {
  const from = Math.max(gap.from_seq, s.top + 1);
  if (from > gap.to_seq) return s;
  return { ...s, gaps: [...s.gaps, { from, to: gap.to_seq }], top: gap.to_seq };
}

/** The proxy could not send a line (`error` event; its text names why). Pure. */
export function withUnsent(s: TailState, _why: string): TailState {
  return { ...s, unsent: s.unsent + 1 };
}

/** The notes under the list: how many lines, and every line the page does not show. Pure. */
export function countText(s: TailState): string[] {
  const n = shownLines(s).length;
  const out = [`${quantity(n, 'line')}, newest first`];
  if (s.truncated) out.push(`The proxy holds older lines that match: this page loads the newest ${MAX_LINES}. Narrow the filters to reach them`);
  if (s.dropped > 0) {
    out.push(`${s.dropped.toLocaleString('en-US')} older ${s.dropped === 1 ? 'line' : 'lines'} left this page: it keeps the newest ${MAX_LINES}, and a refresh loads the newest ${MAX_LINES} lines that match`);
  }
  if (s.restarted) out.push('The proxy restarted: the lines from before the restart are not on this page, and the numbers start again');
  for (const g of s.gaps) out.push(`Lines seq ${g.from}–${g.to} were not sent: they left the proxy’s memory first, or fell beyond the ${MAX_LINES} lines that one catch-up sends`);
  if (s.unsent > 0) out.push(`The proxy could not send ${quantity(s.unsent, 'line')} of the live stream`);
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
      return 'The live stream broke. The browser connects again, and the proxy then sends the lines it missed';
    case 'stopped':
      return 'The proxy closed the live stream. Follow is off: sign in again if your session ended, then turn it on';
    default:
      return null;
  }
}

/** The facts under the page title. */
export const LOGS_CAPTION =
  'Lines of this instance only, kept in its memory: the newest 2000 by default (DGP_LOG_RING_SIZE), at info and above by default (DGP_LOG_RING_LEVEL), and never more than the proxy’s own log level lets through. The page searches all of them and loads the newest 2000 that match. A restart clears them.\n\nLines show as the proxy wrote them, except that a text over 2048 bytes is cut: they can name buckets, keys, client addresses and access key ids';
