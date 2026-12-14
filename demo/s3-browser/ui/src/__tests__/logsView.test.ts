import { describe, expect, test } from 'vitest';
import type { LogEntry } from '../adminApi';
import { countText, EMPTY_TAIL, emptyText, fieldText, laggedCount, levelTone, LOGS_CAPTION, MAX_LINES, moduleOf, shownLines, streamText, withBacklog, withLine, withSkipped } from '../next/logsView';

/** The server facts every text of System Logs comes from (checked in the source, file:line). */
const FACTS = {
  ringSize: 'logs.rs:48-52 + config/tuning.rs:592-593: the ring holds DGP_LOG_RING_SIZE lines, 2000 by default; logs.rs:70-77: the oldest goes first',
  ringLevel: 'logs.rs:157-166 + config/tuning.rs:594-595: lines below DGP_LOG_RING_LEVEL (info by default) are not kept',
  perInstance: 'logs.rs:18-19, 54-58: an in-memory static of this process; a restart clears it; no sync',
  noRedaction: 'logs.rs:157-185: message and fields are kept as the event wrote them; no redaction step',
  backlogLimit: 'api/admin/logs.rs:25, 50-59: the backlog answer is newest first, at most 2000 lines',
  targetCase: 'logs.rs:207-211: the module filter is a case-sensitive substring of the target',
  qCase: 'logs.rs:212-224: the search is a case-insensitive substring of the message and the fields as JSON',
  lagged: 'api/admin/logs.rs:88-95 + logs.rs:46, 61-67: a slow page gets a `lagged` event with the count of lines it lost (channel of 256)',
  sessionEnd: 'api/admin/logs.rs:103: the stream ends when the admin session lapses; a new connection is refused',
} as const;
type Fact = keyof typeof FACTS;
const UNSTATED: Partial<Record<Fact, string>> = { sessionEnd: 'streamText("stopped") states it; the hook test drives it' };
const used = new Set<Fact>();
const uses = (...f: Fact[]) => {
  for (const x of f) used.add(x);
  return f.join(', ');
};

const line = (n: number, over: Partial<LogEntry> = {}): LogEntry => ({ ts: `2026-12-14T10:00:${String(n % 60).padStart(2, '0')}.${n}Z`, level: 'INFO', target: 'deltaglider_proxy::api', message: `line ${n}`, fields: {}, ...over });
const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => line(to - 1 - i));

describe('the tail model: bounded, no reorder, no silent drop', () => {
  test(`[${uses('backlogLimit')}] stream lines sit on top of the backlog, newest first`, () => {
    let s = withBacklog(EMPTY_TAIL, range(0, 3));
    s = withLine(s, line(3));
    s = withLine(s, line(4));
    expect(shownLines(s).map((e) => e.message)).toEqual(['line 4', 'line 3', 'line 2', 'line 1', 'line 0']);
  });

  test('a backlog that already holds stream lines takes them out of the tail (no line twice)', () => {
    let s = withLine(EMPTY_TAIL, line(5));
    s = withLine(s, line(6));
    s = withBacklog(s, range(0, 6));
    expect(shownLines(s).map((e) => e.message)).toEqual(['line 6', 'line 5', 'line 4', 'line 3', 'line 2', 'line 1', 'line 0']);
  });

  test('two equal lines from one source both stay', () => {
    const s = withBacklog(EMPTY_TAIL, [line(1), line(1)]);
    expect(shownLines(s)).toHaveLength(2);
  });

  test(`[${uses('ringSize')}] past ${MAX_LINES} lines the oldest go, and the page counts them`, () => {
    let s = withBacklog(EMPTY_TAIL, range(0, MAX_LINES));
    for (let i = MAX_LINES; i < MAX_LINES + 5; i += 1) s = withLine(s, line(i));
    expect(shownLines(s)).toHaveLength(MAX_LINES);
    expect(shownLines(s)[0].message).toBe(`line ${MAX_LINES + 4}`);
    expect(shownLines(s)[MAX_LINES - 1]?.message).toBe('line 5');
    expect(s.dropped).toBe(5);
    expect(countText(s).join('\n')).toContain('5 older lines left this page: it keeps the newest 2000');
  });

  test('a tail alone past the cap drops its own oldest', () => {
    let s = withBacklog(EMPTY_TAIL, []);
    for (let i = 0; i < MAX_LINES + 2; i += 1) s = withLine(s, line(i));
    expect(shownLines(s)).toHaveLength(MAX_LINES);
    expect(s.dropped).toBe(2);
  });

  test(`[${uses('lagged')}] lines the proxy skipped are counted and named`, () => {
    expect(laggedCount('dropped 12 log line(s) — consumer fell behind')).toBe(12);
    const s = withSkipped(withSkipped(withBacklog(EMPTY_TAIL, [line(1)]), 12), 3);
    expect(countText(s).join('\n')).toContain('The proxy skipped 15 lines of the live stream because this page fell behind. Refresh loads them');
  });

  test('a new backlog fills the gap: both counts start again', () => {
    const s = withBacklog(withSkipped({ ...withBacklog(EMPTY_TAIL, []), dropped: 4 }, 2), [line(1)]);
    expect([s.dropped, s.skipped]).toEqual([0, 0]);
    expect(countText(s)).toEqual(['1 line, newest first']);
  });
});

describe('texts', () => {
  test(`[${uses('ringSize', 'ringLevel', 'perInstance', 'noRedaction')}] the caption: this instance, memory, size, level, restart, no redaction`, () => {
    for (const t of ['this instance only', 'the newest 2000 by default (DGP_LOG_RING_SIZE)', 'at info and above by default (DGP_LOG_RING_LEVEL)', 'A restart clears them', 'as the proxy wrote them', 'access key ids']) expect(LOGS_CAPTION).toContain(t);
  });

  test(`[${uses('targetCase', 'qCase')}] the empty texts name the filters`, () => {
    expect(emptyText('all', '', '')).toEqual({ title: 'No Log Lines', description: expect.stringContaining('The proxy keeps no line in memory now') });
    expect(emptyText('warn', 'api', 'AKIA')).toEqual({ title: 'No Lines Match', description: 'No line in the proxy’s memory matches search “AKIA”, module “api”, level warnings and errors' });
  });

  test('the stream states', () => {
    expect(streamText('off')).toBeNull();
    expect(streamText('open')).toBeNull();
    expect(streamText('broken')).toContain('the page then loads the lines it missed');
    expect(streamText('stopped')).toContain('Follow is off');
  });

  test('small helpers', () => {
    expect(fieldText('a')).toBe('a');
    expect(fieldText({ x: 1 })).toBe('{"x":1}');
    expect(moduleOf('deltaglider_proxy::api::auth')).toBe('api::auth');
    expect([levelTone('ERROR'), levelTone('warn'), levelTone('INFO')]).toEqual(['bad', 'warn', 'neutral']);
  });
});

test('every server fact drives a text test, or says why no text states it', () => {
  const missing = (Object.keys(FACTS) as Fact[]).filter((f) => !used.has(f) && !UNSTATED[f]);
  expect(missing).toEqual([]);
});
