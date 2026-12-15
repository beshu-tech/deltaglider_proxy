import { describe, expect, test } from 'vitest';
import type { LogEntry } from '../adminApi';
import { citeProblems, fact } from '../test/serverFacts';
import { countText, EMPTY_TAIL, emptyText, fieldText, levelTone, LOGS_CAPTION, MAX_LINES, moduleOf, shownLines, streamText, withBacklog, withGap, withLine, withHello, withLines, withUnsent } from '../next/logsView';

/** The server facts every text of System Logs comes from. Each one names the Rust code that holds it (file under src/ + token). */
const FACTS = {
  ringSize: fact('the ring holds DGP_LOG_RING_SIZE lines, 2000 by default; the oldest goes first', ['config/tuning.rs', 'num log_ring_size: usize = Num::new(2000)'], ['logs.rs', 'guard.entries.pop_front();']),
  ringLevel: fact('lines below DGP_LOG_RING_LEVEL (info by default) are not kept', ['config/tuning.rs', 'env "DGP_LOG_RING_LEVEL", "Server", "info"'], ['logs.rs', 'if *meta.level() > floor {']),
  perInstance: fact('an in-memory static of this process; a restart clears it; no sync', ['logs.rs', 'static LOG_RING: OnceLock<Mutex<Ring>>'], ['logs.rs', 'entries: VecDeque::new(),']),
  noRedaction: fact('message and fields are kept as the event wrote them, no redaction step; a text over 2048 bytes is cut', ['logs.rs', 'message: cap_text(visitor.message),'], ['logs.rs', '.map(|(k, v)| (k, cap_value(v)))'], ['audit.rs', 'pub const AUDIT_FIELD_MAX_BYTES: usize = 2048;']),
  backlogLimit: fact('the backlog answer is newest first, at most 2000 lines', ['api/admin/logs.rs', 'const MAX_LIMIT: usize = logs::REPLAY_MAX;'], ['logs.rs', 'pub const REPLAY_MAX: usize = 2000;'], ['logs.rs', 'pub fn backlog(ring: &[Arc<LogEntry>]']),
  targetCase: fact('the module filter is a case-sensitive substring of the target', ['logs.rs', '!entry.target.contains(t.as_str())']),
  qCase: fact('the search is a case-insensitive substring of the message and the fields as JSON', ['logs.rs', 'let needle = q.to_ascii_lowercase();'], ['logs.rs', 'contains_lowercase(&fields, &needle)']),
  seqHandover: fact('every line has a `seq`; the stream with `after=<last_seq>` sends each later line once (a replay from the ring after a lag or a reconnect)', ['api/admin/logs.rs', 'if entry.seq <= self.last_seen {'], ['api/admin/logs.rs', 'state.last_seen = after;']),
  truncated: fact('the backlog filters the whole ring and answers `truncated` when more lines matched than `limit`', ['logs.rs', 'let truncated = entries.len() > limit;'], ['logs.rs', '.take(limit.saturating_add(1))']),
  gap: fact('a `gap` event {from_seq, to_seq} names lines not sent: the ring evicted them, or they fell beyond the replay bound (logs::REPLAY_MAX)', ['api/admin/logs.rs', '.event("gap")'], ['api/admin/logs.rs', 'logs::replay_plan(&snapshot.entries, after, &query, logs::REPLAY_MAX)']),
  bootId: fact('the backlog and the first stream event (`hello`) carry the process id; `seq` restarts at 1 in a new process', ['api/admin/logs.rs', '"boot_id": logs::boot_id(),'], ['logs.rs', 'ID.get_or_init(|| uuid::Uuid::new_v4().to_string())'], ['logs.rs', 'next_seq: 1,']),
  sessionEnd: fact('the stream ends when the admin session lapses (logout, revocation, expiry, a disabled or demoted principal); a new connection is refused', ['api/admin/logs.rs', 'end_when_admin_session_lapses(stream, session)'], ['api/admin/auth.rs', 'let stream = stream.take_until(async move {']),
  globalLevel: fact('the ring sees only what the global log level lets through; DGP_LOG_RING_LEVEL can narrow it, never widen it', ['config/tuning.rs', 'The ring sees only events that the global log filter (log_level) lets through']),
  errorEvent: fact('a line that cannot be serialised comes as an `error` event; the stream goes on', ['api/admin/logs.rs', '.data(format!("serialise log: {e}")),']),
} as const;
type Fact = keyof typeof FACTS;
const UNSTATED: Partial<Record<Fact, string>> = { sessionEnd: 'streamText("stopped") states it; the hook test drives it' };
const used = new Set<Fact>();
const uses = (...f: Fact[]) => {
  for (const x of f) used.add(x);
  return f.join(', ');
};

const BOOT = 'boot-a';
const line = (n: number, over: Partial<LogEntry> = {}): LogEntry => ({ seq: n, ts: `2026-12-14T10:00:${String(n % 60).padStart(2, '0')}.${n}Z`, level: 'INFO', target: 'deltaglider_proxy::api', message: `line ${n}`, fields: {}, ...over });
// Newest first, as the proxy answers.
const range = (from: number, to: number) => Array.from({ length: to - from }, (_, i) => line(to - 1 - i));
const loaded = (entries: LogEntry[], truncated = false) => withBacklog(EMPTY_TAIL, entries, truncated, entries[0]?.seq ?? 0, BOOT);

describe('the tail model: ordered and deduplicated by seq, bounded, no silent drop', () => {
  test(`[${uses('backlogLimit')}] stream lines sit on top of the backlog, newest first`, () => {
    let s = loaded(range(0, 3));
    s = withLine(s, line(3));
    s = withLine(s, line(4));
    expect(shownLines(s).map((e) => e.message)).toEqual(['line 4', 'line 3', 'line 2', 'line 1', 'line 0']);
  });

  test(`[${uses('seqHandover')}] a stream that starts after the backlog's last_seq and a backlog that overlaps it show no line twice`, () => {
    let s = withLines(EMPTY_TAIL, [line(5), line(6)]);
    s = withBacklog(s, range(0, 6), false, 5, BOOT);
    expect(shownLines(s).map((e) => e.seq)).toEqual([6, 5, 4, 3, 2, 1, 0]);
    // The browser reconnects and the proxy replays from the same `after`.
    s = withLines(s, [line(5), line(6), line(7)]);
    expect(shownLines(s).map((e) => e.seq)).toEqual([7, 6, 5, 4, 3, 2, 1, 0]);
  });

  test('two lines with the same text and time but another seq both stay; the same seq twice is one line', () => {
    expect(shownLines(loaded([line(2, { message: 'x' }), line(1, { message: 'x', ts: line(2).ts })]))).toHaveLength(2);
    expect(shownLines(withLines(loaded([line(2)]), [line(2)]))).toHaveLength(1);
  });

  test('lines that arrive out of order are shown in seq order', () => {
    const s = withLines(loaded([line(1)]), [line(4), line(2), line(3)]);
    expect(shownLines(s).map((e) => e.seq)).toEqual([4, 3, 2, 1]);
  });

  test('a refresh keeps the lines the page holds and adds the new ones', () => {
    const s = withBacklog(loaded(range(0, 3)), range(2, 5), false, 4, BOOT);
    expect(shownLines(s).map((e) => e.seq)).toEqual([4, 3, 2, 1, 0]);
  });

  test(`[${uses('ringSize')}] past ${MAX_LINES} lines the oldest go, and the page counts them`, () => {
    let s = loaded(range(0, MAX_LINES));
    for (let i = MAX_LINES; i < MAX_LINES + 5; i += 1) s = withLine(s, line(i));
    expect(shownLines(s)).toHaveLength(MAX_LINES);
    expect(shownLines(s)[0].message).toBe(`line ${MAX_LINES + 4}`);
    expect(shownLines(s)[MAX_LINES - 1]?.message).toBe('line 5');
    expect(s.dropped).toBe(5);
    expect(countText(s).join('\n')).toContain('5 older lines left this page: it keeps the newest 2000');
  });

  test(`[${uses('truncated')}] a backlog the proxy cut says that older matching lines exist`, () => {
    expect(countText(loaded([line(1)], true)).join('\n')).toContain('The proxy holds older lines that match');
    expect(countText(loaded([line(1)], false)).join('\n')).not.toContain('older lines that match');
  });

  test(`[${uses('gap')}] a gap event names the lost seq range; a range the page already read is no loss`, () => {
    let s = withGap(loaded([line(4)]), { from_seq: 5, to_seq: 10 });
    expect(countText(s).join('\n')).toContain('Lines seq 5–10 were not sent');
    expect(s.gaps).toEqual([{ from: 5, to: 10 }]);
    // Lines up to 10 are now accounted for: a replay after a reconnect names 3–12, only 11–12 are new.
    s = withGap(s, { from_seq: 3, to_seq: 12 });
    expect(s.gaps).toEqual([{ from: 5, to: 10 }, { from: 11, to: 12 }]);
    expect(withGap(s, { from_seq: 1, to_seq: 12 })).toBe(s);
  });

  test(`[${uses('gap')}] the gap text says the lines were not sent, and that the replay bound is a cause`, () => {
    const text = countText(withGap(loaded([line(4)]), { from_seq: 5, to_seq: 10 })).join('\n');
    expect(text).toContain(`fell beyond the ${MAX_LINES} lines that one catch-up sends`);
    expect(text).not.toContain('were lost');
  });

  test(`[${uses('bootId')}] a backlog of another process drops the old lines, and the page says the proxy restarted`, () => {
    let s = withGap(loaded(range(40, 50)), { from_seq: 51, to_seq: 55 });
    expect(s.restarted).toBe(false);
    // The new process starts at seq 1: line 3 of the new process is not line 3 of the old one.
    s = withBacklog(s, [line(3, { message: 'new 3' }), line(2, { message: 'new 2' })], false, 3, 'boot-b');
    expect(shownLines(s).map((e) => e.message)).toEqual(['new 3', 'new 2']);
    expect(s.gaps).toEqual([]);
    expect(s.top).toBe(3);
    expect(countText(s).filter((t) => t.startsWith('The proxy restarted'))).toHaveLength(1);
    // Inside the new process the usual dedupe by seq holds and the note stays.
    s = withLines(s, [line(3, { message: 'dupe' }), line(4)]);
    expect(shownLines(s).map((e) => e.seq)).toEqual([4, 3, 2]);
    expect(s.restarted).toBe(true);
  });

  test(`[${uses('bootId')}] a hello of the same process changes nothing; one of another process drops the lines`, () => {
    const s = loaded(range(0, 3));
    expect(withHello(s, BOOT)).toBe(s);
    const r = withHello(s, 'boot-b');
    expect(shownLines(r)).toEqual([]);
    expect(r.restarted).toBe(true);
    expect(r.bootId).toBe('boot-b');
    expect(countText(loaded(range(0, 3))).join('\n')).not.toContain('restarted');
  });

  test(`[${uses('errorEvent')}] a line the proxy could not send is counted, not lost silently`, () => {
    const s = withUnsent(loaded([line(1)]), 'serialise log: bad');
    expect(countText(s).join('\n')).toContain('The proxy could not send 1 line of the live stream');
  });
});

describe('texts', () => {
  test(`[${uses('ringSize', 'ringLevel', 'perInstance', 'noRedaction')}] the caption: this instance, memory, size, level, restart, no redaction`, () => {
    for (const t of ['this instance only', 'the newest 2000 by default (DGP_LOG_RING_SIZE)', 'at info and above by default (DGP_LOG_RING_LEVEL)', 'A restart clears them', 'as the proxy wrote them', 'a text over 2048 bytes is cut', 'access key ids']) expect(LOGS_CAPTION).toContain(t);
  });

  test(`[${uses('truncated', 'globalLevel')}] the caption and the empty text name the search window and the global level`, () => {
    expect(LOGS_CAPTION).toContain('never more than the proxy’s own log level lets through');
    expect(LOGS_CAPTION).toContain('The page searches all of them and loads the newest 2000 that match');
    expect(emptyText('warn', '', '').description).toContain('No line in the proxy’s memory matches');
  });

  test(`[${uses('targetCase', 'qCase')}] the empty texts name the filters`, () => {
    expect(emptyText('all', '', '')).toEqual({ title: 'No Log Lines', description: expect.stringContaining('The proxy keeps no line in memory now') });
    expect(emptyText('warn', 'api', 'AKIA')).toEqual({ title: 'No Lines Match', description: 'No line in the proxy’s memory matches search “AKIA”, module “api”, level warnings and errors' });
  });

  test('the stream states', () => {
    expect(streamText('off')).toBeNull();
    expect(streamText('open')).toBeNull();
    expect(streamText('broken')).toContain('the proxy then sends the lines it missed');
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

test('every cite of a server fact names code that holds its token', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});
