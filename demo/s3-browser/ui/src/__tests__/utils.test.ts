import assert from 'node:assert/strict';
import { test } from 'vitest';
import { clamp, formatDuration, relativeTime, formatBytes, getFileName, pluralize, noun, parentPrefix, isAbsolutePath, cacheEntrySubtitle } from '../utils';

test('isAbsolutePath (backend data directory, issue #92 comment item 3)', () => {
  assert.equal(isAbsolutePath('/var/lib/deltaglider'), true);
  assert.equal(isAbsolutePath('  /srv/data  '), true);
  assert.equal(isAbsolutePath('C:\\data'), true);
  assert.equal(isAbsolutePath('d:/data'), true);
  assert.equal(isAbsolutePath('./data'), false);
  assert.equal(isAbsolutePath('data'), false);
  assert.equal(isAbsolutePath('../data'), false);
  assert.equal(isAbsolutePath('~/data'), false);
  assert.equal(isAbsolutePath(''), false);
  assert.equal(isAbsolutePath('C:data'), false);
});

test('clamp', () => {
  assert.equal(clamp(50, 0, 100), 50);
  assert.equal(clamp(-10, 0, 100), 0);
  assert.equal(clamp(140, 0, 100), 100);
  assert.equal(clamp(0, 0, 100), 0);
  assert.equal(clamp(100, 0, 100), 100);
  // non-finite collapses to the lower bound
  assert.equal(clamp(NaN, 0, 100), 0);
  assert.equal(clamp(Infinity, 0, 100), 0);
  assert.equal(clamp(Infinity, -5, 5), -5);
  assert.equal(clamp(-Infinity, -5, 5), -5);
  // arbitrary bounds (used by DeltaEfficiencyPanel's [0,100] axis mapping)
  assert.equal(clamp(3, 1, 2), 2);
  assert.equal(clamp(0.5, 1, 2), 1);
});

test('a relative time never breaks across lines: no orphan "ago"', () => {
  const NOW = Date.UTC(2026, 0, 15, 12, 0, 0);
  const text = relativeTime(NOW - (2 * 3600_000 + 21 * 60_000), { now: NOW });
  assert.equal(text, '2h\u00A021m\u00A0ago');
  assert.equal(text.includes(' '), false);
  assert.equal(relativeTime(NOW - 43 * 60_000, { now: NOW }), '43m\u00A0ago');
});

test('formatDuration + relativeTime (the ONE relative-time vocabulary)', () => {
  // Units: s / m / h (+ m) / d / mo / y. Past: "<dur> ago". Future: "in <dur>"
  // only when asked (scheduled times); otherwise a future instant is clock skew
  // and reads "just now".
  assert.equal(formatDuration(0), '0s');
  assert.equal(formatDuration(47), '47s');
  assert.equal(formatDuration(90), '1m');
  assert.equal(formatDuration(59 * 60 + 59), '59m');
  assert.equal(formatDuration(2 * 3600), '2h');
  assert.equal(formatDuration(3 * 3600 + 21 * 60), '3h 21m');
  assert.equal(formatDuration(3 * 86400 + 5 * 3600), '3d');
  assert.equal(formatDuration(45 * 86400), '1mo');
  assert.equal(formatDuration(800 * 86400), '2y');
  assert.equal(formatDuration(-5), '0s', 'negative clamps to 0');

  const NOW = Date.UTC(2026, 0, 15, 12, 0, 0);
  const ago = (ms: number) => new Date(NOW - ms).toISOString();
  assert.equal(relativeTime(ago(0), { now: NOW }), 'just now');
  assert.equal(relativeTime(ago(5_000), { now: NOW }), '5s ago');
  assert.equal(relativeTime(ago(90_000), { now: NOW }), '1m ago');
  assert.equal(relativeTime(ago(2 * 3600_000), { now: NOW }), '2h ago');
  assert.equal(relativeTime(ago(2 * 3600_000 + 21 * 60_000), { now: NOW }), '2h 21m ago');
  assert.equal(relativeTime(ago(3 * 86400_000), { now: NOW }), '3d ago');
  assert.equal(relativeTime(ago(400 * 86400_000), { now: NOW }), '1y ago');
  // accepts Date, ISO string, epoch ms; `now` as Date or ms
  assert.equal(relativeTime(new Date(NOW - 5_000), { now: new Date(NOW) }), '5s ago');
  assert.equal(relativeTime(NOW - 5_000, { now: NOW }), '5s ago');
  // future: clock skew → "just now" by default, "in 5m" when scheduled
  assert.equal(relativeTime(NOW + 300_000, { now: NOW }), 'just now');
  assert.equal(relativeTime(NOW + 300_000, { now: NOW, future: true }), 'in 5m');
  assert.equal(relativeTime(NOW - 300_000, { now: NOW, future: true }), '5m ago');
  // missing / unparseable
  assert.equal(relativeTime(null), '—');
  assert.equal(relativeTime(undefined), '—');
  assert.equal(relativeTime('not a date'), '—');
});

test('formatBytes (regression guard for the shared analytics formatter)', () => {
  assert.equal(formatBytes(0), '0 B');
  assert.equal(formatBytes(512), '512 B');
  assert.equal(formatBytes(1536), '1.5 KiB');
  // sign-aware: a negative delta (stored > original) must not render "NaN undefined"
  assert.equal(formatBytes(-5), '-5 B');
  assert.equal(formatBytes(-1536), '-1.5 KiB');
  // fractional sub-byte input clamps to the B unit instead of units[-1]
  assert.equal(formatBytes(0.5), '1 B');
  // PiB exists, and the unit index clamps at the largest unit
  assert.equal(formatBytes(2 * 1024 ** 5), '2.0 PiB');
  assert.equal(formatBytes(2048 * 1024 ** 5), '2048.0 PiB');
  // non-finite input never reaches the log math
  assert.equal(formatBytes(NaN), '—');
  assert.equal(formatBytes(Infinity), '—');
});

test('formatBytes labels the 1024 base with IEC units (D25: one convention)', () => {
  assert.equal(formatBytes(10 * 1024 ** 3), '10.0 GiB');
  assert.equal(formatBytes(100 * 1024 ** 2), '100.0 MiB');
});

test('getFileName (shared filename extraction for Inspector + Preview)', () => {
  assert.equal(getFileName('a/b/c.txt'), 'c.txt');
  assert.equal(getFileName('flat.bin'), 'flat.bin');
  assert.equal(getFileName('deep/nested/path/'), 'deep/nested/path/'); // trailing slash -> falls back to key
  assert.equal(getFileName(''), '');
  assert.equal(getFileName('no-slash'), 'no-slash');
});

test('noun: the word alone ("1 objects" was shown in six places)', () => {
  assert.equal(noun(1, 'object'), 'object');
  assert.equal(noun(0, 'object'), 'objects');
  assert.equal(noun(2, 'object matches', 'objects match'), 'objects match');
});

test('pluralize', () => {
  assert.equal(pluralize(1, 'item'), '1 item');
  assert.equal(pluralize(0, 'item'), '0 items');
  assert.equal(pluralize(3, 'item'), '3 items');
  assert.equal(pluralize(2, 'entry', 'entries'), '2 entries');
  assert.equal(pluralize(1, 'entry', 'entries'), '1 entry');
});

test('parentPrefix (keyboard "up a folder" navigation)', () => {
  assert.equal(parentPrefix(''), '', 'root stays root');
  assert.equal(parentPrefix('a/'), '', 'one level up from top → root');
  assert.equal(parentPrefix('a/b/'), 'a/', 'nested → parent with trailing slash');
  assert.equal(parentPrefix('a/b/c/'), 'a/b/', 'deep nested → immediate parent');
  // tolerates a missing trailing slash (defensive — callers pass prefixes that
  // normally end in "/", but a stray non-slashed prefix must not throw)
  assert.equal(parentPrefix('a/b'), 'a/', 'no trailing slash still climbs one');
  assert.equal(parentPrefix('single'), '', 'single segment, no slash → root');
});

// Browser-review item 15: the average divided the cache SIZE (the max), so a
// 100 MB cache with one 2 MB baseline read "100 MB avg per entry".
test('cacheEntrySubtitle averages the used bytes over the entries', () => {
  assert.equal(cacheEntrySubtitle(2 * 1024 * 1024, 100 * 1024 * 1024, 1), '2.0 MiB average per entry');
  assert.equal(cacheEntrySubtitle(3 * 1024, 100 * 1024 * 1024, 2), '1.5 KiB average per entry');
  assert.equal(cacheEntrySubtitle(0, 100 * 1024 * 1024, 0), 'Empty');
  assert.equal(cacheEntrySubtitle(0, 0, 0), 'Cache disabled');
});

test('R20-8 formatBytes: a value that rounds to 1024 of a unit moves up, at the edge of every unit', () => {
  const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  for (let i = 0; i < UNITS.length - 1; i += 1) {
    const next = 1024 ** (i + 1);
    const up = `1.0 ${UNITS[i + 1]}`;
    // The last value that still shows in this unit, and the first that rounds to the next one.
    const below = i === 0 ? 1023.4 : next - 1024 ** i * 0.06;
    const atEdge = i === 0 ? 1023.5 : next - 1024 ** i * 0.05;
    assert.notEqual(formatBytes(below), up, `${below} stays in ${UNITS[i]}`);
    assert.ok(formatBytes(below).endsWith(UNITS[i]), formatBytes(below));
    assert.equal(formatBytes(atEdge), up, `${atEdge} moves up`);
    if (i > 0) assert.equal(formatBytes(next - 1), up, `${next - 1} moves up`);
    assert.equal(formatBytes(next), up);
    if (i > 0) assert.equal(formatBytes(-(next - 1)), `-${up}`);
  }
  assert.equal(formatBytes(1048575), '1.0 MiB');
  assert.equal(formatBytes(1024 ** 6 - 1), '1024.0 PiB');
});
