import { describe, expect, test } from 'vitest';
import type { LogEntry } from '../adminApi';
import { countText, EMPTY_TAIL, emptyText, fieldText, laggedCount, levelTone, LOGS_CAPTION, MAX_LINES, moduleOf, rowIds, shownLines, streamText, withBacklog, withLine, withLines, withLoadStart, withSkipped, withUnsent } from '../next/logsView';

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
  backlogScan: 'api/admin/logs.rs:53-54: the backlog filters only the newest 2000 ring lines, also when the ring holds more',
  globalLevel: 'config/tuning.rs:594-595: the ring sees only what the global log level lets through; DGP_LOG_RING_LEVEL can narrow it, never widen it',
  skipBeforeFilter: 'api/admin/logs.rs:88-94: a `lagged` count covers every missed line, before the level, module and search filters',
  errorEvent: 'api/admin/logs.rs:81-83: a line that cannot be serialised comes as an `error` event; the stream goes on',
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
    let s = withLoadStart(EMPTY_TAIL);
    s = withLine(s, line(5));
    s = withLine(s, line(6));
    s = withBacklog(s, range(0, 6));
    expect(shownLines(s).map((e) => e.message)).toEqual(['line 6', 'line 5', 'line 4', 'line 3', 'line 2', 'line 1', 'line 0']);
  });

  test('a new backlog leaves out tail lines from before its request: no old line above newer ones', () => {
    // The page held m3, m4 on top; the proxy's memory moved on to m5..m50 while the stream was away.
    let s = withLoadStart(EMPTY_TAIL);
    s = withBacklog(s, range(0, 3));
    s = withLines(s, [line(3), line(4)]);
    s = withLoadStart(s);
    s = withLine(s, line(51));
    s = withBacklog(s, range(5, 51));
    expect(shownLines(s).map((e) => e.message).slice(0, 4)).toEqual(['line 51', 'line 50', 'line 49', 'line 48']);
    expect(shownLines(s).map((e) => e.message)).not.toContain('line 4');
    expect(shownLines(s)).toHaveLength(47);
  });

  test('lines that arrive in one batch keep their order, newest on top', () => {
    const s = withLines(withBacklog(withLoadStart(EMPTY_TAIL), [line(0)]), [line(1), line(2), line(3)]);
    expect(shownLines(s).map((e) => e.message)).toEqual(['line 3', 'line 2', 'line 1', 'line 0']);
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
    expect(countText(s).join('\n')).toContain('The proxy skipped up to 15 lines of the live stream because this page fell behind');
    expect(countText(s).join('\n')).toContain('Refresh loads them while they are among the newest 2000 lines in the proxy’s memory');
  });

  test(`[${uses('skipBeforeFilter')}] the skipped count is an upper bound: the proxy counts before the filters`, () => {
    const s = withSkipped(withBacklog(EMPTY_TAIL, [line(1)]), 1);
    expect(countText(s).join('\n')).toContain('skipped up to 1 line of the live stream');
    expect(countText(s).join('\n')).toContain('It counts lines before the filters');
  });

  test(`[${uses('errorEvent')}] a line the proxy could not send is counted, not lost silently`, () => {
    const s = withUnsent(withBacklog(EMPTY_TAIL, [line(1)]), 'serialise log: bad');
    expect(countText(s).join('\n')).toContain('The proxy could not send 1 line of the live stream');
  });

  test('a new backlog fills the gap: the skip counts from before its request start again, later ones stay; dropped lines stay counted', () => {
    let s = withSkipped(withUnsent({ ...withBacklog(EMPTY_TAIL, []), dropped: 4 }, 'x'), 2);
    s = withLoadStart(s);
    s = withSkipped(s, 3);
    s = withBacklog(s, [line(1)]);
    expect([s.dropped, s.skipped, s.unsent]).toEqual([4, 3, 0]);
    expect(withBacklog(withLoadStart(withSkipped(EMPTY_TAIL, 2)), [line(1)]).skipped).toBe(0);
  });
});

test(`[${uses('backlogScan')}] a ring above 2000 lines: lines older than the new backlog leave the page and are counted`, () => {
  let s = withLines(withBacklog(EMPTY_TAIL, [line(5), line(4)]), [line(6), line(7)]);
  s = withBacklog(withLoadStart(s), [line(9), line(8)]);
  expect(shownLines(s).map((e) => e.message)).toEqual(['line 9', 'line 8']);
  expect(s.dropped).toBe(4);
  expect(countText(s).join('\n')).toContain('4 older lines left this page');
  // A refresh with nothing new: nothing leaves.
  expect(withBacklog(withLoadStart(s), [line(9), line(8)]).dropped).toBe(4);
});

test('row ids: one per line object, given once; an equal newer line gets its own and older rows keep theirs', () => {
  const idOf = rowIds();
  const a = line(1);
  const first = idOf(a);
  const twin = { ...a };
  expect(idOf(twin)).not.toBe(first);
  expect(idOf(a)).toBe(first);
});

describe('texts', () => {
  test(`[${uses('ringSize', 'ringLevel', 'perInstance', 'noRedaction')}] the caption: this instance, memory, size, level, restart, no redaction`, () => {
    for (const t of ['this instance only', 'the newest 2000 by default (DGP_LOG_RING_SIZE)', 'at info and above by default (DGP_LOG_RING_LEVEL)', 'A restart clears them', 'as the proxy wrote them', 'access key ids']) expect(LOGS_CAPTION).toContain(t);
  });

  test(`[${uses('backlogScan', 'globalLevel')}] the caption and the empty text name the 2000-line window and the global level`, () => {
    expect(LOGS_CAPTION).toContain('never more than the proxy’s own log level lets through');
    expect(LOGS_CAPTION).toContain('The page loads and searches the newest 2000 lines of it');
    expect(emptyText('warn', '', '').description).toContain('No line among the newest 2000 in the proxy’s memory matches');
  });

  test(`[${uses('targetCase', 'qCase')}] the empty texts name the filters`, () => {
    expect(emptyText('all', '', '')).toEqual({ title: 'No Log Lines', description: expect.stringContaining('The proxy keeps no line in memory now') });
    expect(emptyText('warn', 'api', 'AKIA')).toEqual({ title: 'No Lines Match', description: 'No line among the newest 2000 in the proxy’s memory matches search “AKIA”, module “api”, level warnings and errors' });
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
