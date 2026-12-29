import { describe, expect, test, vi } from 'vitest';
import { ConfigConflictError } from '../adminApi';
import { answerNotes, EditGoneError, mergeEdit, ListChangedError, refusedEdit, warningSentence, writeList, type ListTarget } from '../next/settingWrite';

const same = (a: string[], b: string[]) => a.join() === b.join();

function target(over: Partial<ListTarget<string[]>> = {}): ListTarget<string[]> & { put: ReturnType<typeof vi.fn> } {
  return { load: vi.fn(async () => ({ value: ['a', 'b'], version: null })), put: vi.fn(async () => undefined), same, ...over } as ListTarget<string[]> & { put: ReturnType<typeof vi.fn> };
}

describe('answerNotes: what a page banner keeps from a write answer', () => {
  test('nothing for no answer or a plain success', () => {
    expect(answerNotes(undefined)).toEqual([]);
    expect(answerNotes({ ok: true })).toEqual([]);
  });

  test('a file that was not written, a restart and each warning, as sentences with no final period', () => {
    expect(
      answerNotes({ ok: true, persist_error: 'Read-only file system (os error 30)', requires_restart: true, restart_reasons: ['listen_addr changed'], warnings: ['Bucket x has no backend.'] }),
    ).toEqual([
      'Applied to the running proxy, but the config file is read-only, so this change is lost at the next restart. Export the YAML and update your deployment',
      'The change takes effect after a restart of the proxy: listen_addr changed',
      'Bucket x has no backend',
    ]);
    expect(answerNotes({ ok: true, requires_restart: true })).toEqual(['The change takes effect after a restart of the proxy']);
  });
});

describe('warningSentence: the encryption change of a bucket in plain words', () => {
  const tail = 'Objects stored before keep their old form and stay readable. To rewrite them, start a re-encrypt job on the bucket';
  const server = (a: string, b: string) => `bucket 'db-archive': new writes use ${a} instead of ${b}. ${tail}`;
  const plain = (middle: string) => `New writes to bucket db-archive use ${middle}. ${tail}`;
  test.each([
    ['none', "aes256-gcm-proxy (key id 'fp-3aa5')", 'no encryption instead of proxy encryption'],
    ["aes256-gcm-proxy (key id 'fp-3aa5')", 'none', 'proxy encryption instead of no encryption'],
    ["aes256-gcm-proxy (key id 'k2')", "aes256-gcm-proxy (key id 'k1')", 'a new proxy encryption key instead of the earlier one'],
    ['sse-kms', 'sse-s3', 'AWS KMS instead of S3-managed encryption'],
    ['sse-s3', "aes256-gcm-proxy (key id 'k1')", 'S3-managed encryption instead of proxy encryption'],
  ])('%s instead of %s', (after, before, middle) => {
    const sentence = warningSentence(server(after, before));
    expect(sentence).toBe(plain(middle));
    expect(sentence).not.toMatch(/aes256|sse-|key id|none/);
  });
  test('another warning stays as the server wrote it', () => {
    expect(warningSentence('Bucket x has no backend.')).toBe('Bucket x has no backend');
  });
});

describe('writeList: one list write that loses no edit', () => {
  test('with a version: the edit applies to what the user saw, and the version goes with it (If-Match)', async () => {
    const t = target();
    await writeList(t, { value: ['a'], version: 'v1' }, (cur) => [...cur, 'c']);
    expect(t.load).not.toHaveBeenCalled();
    expect(t.put).toHaveBeenCalledWith(['a', 'c'], 'v1');
  });

  test('a 409 (a stale version) is a changed list, not a failure', async () => {
    const t = target({ put: vi.fn(async () => Promise.reject(new ConfigConflictError('changed', 'v2'))) });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, (cur) => cur)).rejects.toBeInstanceOf(ListChangedError);
  });

  test('with no version: a fresh read that differs from what the user saw sends nothing', async () => {
    const t = target();
    await expect(writeList(t, { value: ['a'], version: null }, (cur) => [...cur, 'c'])).rejects.toBeInstanceOf(ListChangedError);
    expect(t.put).not.toHaveBeenCalled();
  });

  test('with no version: an equal fresh read is written with the edit', async () => {
    const t = target();
    await writeList(t, { value: ['a', 'b'], version: null }, (cur) => cur.filter((x) => x !== 'a'));
    expect(t.put).toHaveBeenCalledWith(['b'], null);
  });

  test('an edit that no longer applies (its item is gone) sends nothing', async () => {
    const t = target();
    await expect(writeList(t, { value: ['a', 'b'], version: null }, () => null)).rejects.toBeInstanceOf(EditGoneError);
    expect(t.put).not.toHaveBeenCalled();
  });

  test('a refusal in the answer (ok: false) is a failure with the server text', async () => {
    const t = target({ put: vi.fn(async () => ({ ok: false, error: 'invalid permissions: bad pattern' })) });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, (cur) => cur)).rejects.toThrow('invalid permissions: bad pattern');
  });

  test('other errors pass through', async () => {
    const t = target({ put: vi.fn(async () => Promise.reject(new Error('boom'))) });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, (cur) => cur)).rejects.toThrow('boom');
  });
});

// R2-11: a server warning reads as one plain sentence.
test('a warning starts with a capital; a rule that overlaps itself is named once', async () => {
  const { answerNotes } = await import('../next/settingWrite');
  const text =
    "replication rules 'also-none' and 'also-none' both write into the storage default (buckets 'a' and 'b') with overlapping prefixes — give each rule a distinct destination prefix.";
  expect(answerNotes({ ok: true, warnings: [text] })).toEqual([
    "Two replication rules are both named 'also-none', and they write into the same storage with overlapping prefixes. Rename one and give each a distinct destination prefix",
  ]);
  expect(answerNotes({ ok: true, warnings: ['the disk is low.'] })).toEqual(['The disk is low']);
});

describe('mergeEdit and refusedEdit: the base of a dialog after a refused save', () => {
  const origin = { name: 'd2', url: '__redacted__', events: ['A'], headers: { 'X-Alpha': '__redacted__' } };
  const draft = { ...origin, headers: { 'X-Alpha': '__redacted__', 'X-Gamma': 'g' } };
  const opts = { labels: { url: 'URL' }, isSecret: (p: string) => p === 'url' || p.startsWith('headers\u0000') };
  const refusal = (fresh: unknown) => new ListChangedError('409', fresh);

  test('a refusal carries a fresh read of the list', async () => {
    const t = target({ put: vi.fn(async () => { throw new ConfigConflictError('stale', null); }), load: vi.fn(async () => ({ value: ['x'], version: 'v9' })) });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, (cur) => cur)).rejects.toMatchObject({ fresh: ['x'] });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, () => null)).rejects.toMatchObject({ fresh: ['x'] });
  });

  test('a field that only the other admin changed keeps their value; a field that only you changed is yours; a header map merges by name', () => {
    const server = { ...origin, events: ['A', 'B'], headers: { 'X-Alpha': '__redacted__', 'X-Beta': '__redacted__' } };
    const m = mergeEdit(origin, server, draft, opts);
    expect(m.merged).toEqual({ name: 'd2', url: '__redacted__', events: ['A', 'B'], headers: { 'X-Alpha': '__redacted__', 'X-Beta': '__redacted__', 'X-Gamma': 'g' } });
    expect(m.kept).toEqual(['Events', 'Headers X-Beta (a secret)']);
    expect(m.conflicts).toEqual([]);
  });

  test('a field that both changed to different values is a conflict, and the merge holds your value', () => {
    const m = mergeEdit(origin, { ...origin, events: ['B'] }, { ...origin, events: ['C'] }, opts);
    expect(m.conflicts).toEqual([{ path: 'events', label: 'Events' }]);
    expect(m.merged.events).toEqual(['C']);
    expect(mergeEdit(origin, { ...origin, events: ['B'] }, { ...origin, events: ['B'] }, opts).conflicts).toEqual([]);
  });

  test('a secret shows as a mask: only its fingerprint says that the server changed it; with no fingerprint a typed value asks a tick, an untouched one does not', () => {
    const typed = { ...origin, url: 'https://new.example/' };
    expect(mergeEdit(origin, origin, typed, { ...opts, secretsChanged: new Set() }).conflicts).toEqual([]);
    expect(mergeEdit(origin, origin, typed, { ...opts, secretsChanged: new Set(['url']) }).conflicts).toEqual([{ path: 'url', label: 'URL (a secret)' }]);
    expect(mergeEdit(origin, origin, typed, { ...opts, secretsChanged: null }).conflicts).toEqual([{ path: 'url', label: 'URL (a secret)' }]);
    const untouched = mergeEdit(origin, origin, draft, { ...opts, secretsChanged: new Set(['url']) });
    expect(untouched.conflicts).toEqual([]);
    expect(untouched.merged.url).toBe('__redacted__');
    expect(untouched.kept).toEqual(['URL (a secret)']);
  });

  test('the text names fields only, never a value', () => {
    const server = { ...origin, events: ['B'], url: '__redacted__' };
    const r = refusedEdit(refusal([server]), origin, draft, 'destination', { ...opts, secretsChanged: new Set(['url']) });
    expect(r?.row).toEqual(server);
    expect(r?.text).toBe('Another admin changed the destination d2 after you opened this dialog, so nothing was saved. Their change stays: URL (a secret), Events. Your changes are kept: save again to add them to the stored destination');
  });

  test('a removed row has no base; an unchanged row or a new row leaves the caller sentence', () => {
    expect(refusedEdit(refusal([]), origin, draft, 'destination')).toEqual({ row: null, text: 'The destination d2 was removed by another admin, so nothing was saved' });
    expect(refusedEdit(refusal([origin]), origin, draft, 'destination', opts)).toBeNull();
    expect(refusedEdit(refusal([origin]), null, draft, 'destination')).toBeNull();
    expect(refusedEdit(new Error('x'), origin, draft, 'destination')).toBeNull();
  });
});
