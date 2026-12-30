import { describe, expect, test, vi } from 'vitest';
import { ConfigConflictError } from '../adminApi';
import { answerNotes, byName, EditGoneError, editWrite, judgeEdit, mergeEdit, ListChangedError, openEdit, rebaseEdit, rebaseOnto, removedSentence, RowBase, tickBase, warningSentence, writeList, type ListTarget } from '../next/settingWrite';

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
    expect(t.put).toHaveBeenCalledWith(['a', 'c'], 'v1', ['a']);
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
    expect(t.put).toHaveBeenCalledWith(['b'], null, ['a', 'b']);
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

describe('mergeEdit and rebaseOnto: the base of a dialog after a refused save', () => {
  type D = { name: string; url: string; events: string[]; headers: Record<string, string> };
  const origin: D = { name: 'd2', url: '__redacted__', events: ['A'], headers: { 'X-Alpha': '__redacted__' } };
  const draft: D = { ...origin, headers: { 'X-Alpha': '__redacted__', 'X-Gamma': 'g' } };
  const opts = { labels: { url: 'URL' }, isSecret: (p: string) => p === 'url' || p.startsWith('headers\u0000') };
  const CHANGED = 'The list changed';
  const base = (rows: D[], version: string, prints: Map<string, string> | null = null) => RowBase.of<D, string>({ value: rows, version }, byName('d2'), async () => prints)!;
  const opened = (prints: Map<string, string> | null = null) => openEdit(base([origin], 'v1', prints));

  test('a refusal carries a fresh read of the list with its version; a failed read carries none', async () => {
    const t = target({ put: vi.fn(async () => { throw new ConfigConflictError('stale', null); }), load: vi.fn(async () => ({ value: ['x'], version: 'v9' })) });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, (cur) => cur)).rejects.toMatchObject({ fresh: { value: ['x'], version: 'v9' } });
    await expect(writeList(t, { value: ['a'], version: 'v1' }, () => null)).rejects.toMatchObject({ fresh: { value: ['x'], version: 'v9' } });
    const down = target({ put: vi.fn(async () => { throw new ConfigConflictError('stale', null); }), load: vi.fn(async () => { throw new TypeError('down'); }) });
    await expect(writeList(down, { value: ['a'], version: 'v1' }, (cur) => cur)).rejects.toMatchObject({ fresh: undefined });
  });

  test('a base is one read: its row, its list and the version of that read, and prints probed with that version', async () => {
    const printsOf = vi.fn(async (version: string) => new Map([['url', `fp-${version}`]]));
    const b = RowBase.of<D, string>({ value: [origin], version: 'v7' }, byName('d2'), printsOf)!;
    expect(b.row).toEqual(origin);
    expect(b.list).toEqual({ value: [origin], version: 'v7' });
    expect(await b.prints).toEqual(new Map([['url', 'fp-v7']]));
    expect(printsOf).toHaveBeenCalledWith('v7', origin);
    expect(RowBase.of<D, string>({ value: [], version: 'v7' }, byName('d2'))).toBeNull();
  });

  test('a field that only the other admin changed keeps their value; a field that only you changed is yours', () => {
    const server = { ...origin, events: ['A', 'B'] };
    const m = mergeEdit(origin, server, { ...origin, name: 'd3' }, opts);
    expect(m.merged).toEqual({ name: 'd3', url: '__redacted__', events: ['A', 'B'], headers: { 'X-Alpha': '__redacted__' } });
    expect(m.kept).toEqual(['events']);
    expect(m.conflicts).toEqual([]);
  });

  test('the headers merge with the receiver as one unit: their new header stays with yours, named, and asks a tick', () => {
    const server = { ...origin, headers: { 'X-Alpha': '__redacted__', 'X-Beta': '__redacted__' } };
    const m = mergeEdit(origin, server, draft, { ...opts, secretsChanged: new Set(['headers\u0000X-Beta']) });
    expect(m.conflicts).toEqual([{ path: 'headers\u0000X-Beta', label: 'headers X-Beta (a secret)', mix: true }]);
    expect(m.merged.headers).toEqual({ 'X-Alpha': '__redacted__', 'X-Beta': '__redacted__', 'X-Gamma': 'g' });
  });

  test('a field name is plain lowercase text in a sentence, except an initialism', () => {
    const labels = { url: 'URL', select: 'Object filter', bot_token: 'Bot token', access_key_id: 'Access Key ID' };
    const o = { select: { prefix: 'a' }, url: 'u', bot_token: 'b', access_key_id: 'k', max_size: 1 };
    const m = mergeEdit(o, { ...o, select: { prefix: 'b' }, url: 'v', bot_token: 'c', access_key_id: 'l', max_size: 2 }, { ...o, select: { prefix: 'c' }, url: 'w', bot_token: 'd', access_key_id: 'm', max_size: 3 }, { labels });
    expect(m.conflicts.map((c) => c.label)).toEqual(expect.arrayContaining(['object filter prefix', 'URL', 'bot token', 'access key ID', 'max size']));
  });

  test('a field that both changed to different values is a conflict, and the merge holds your value', () => {
    const m = mergeEdit(origin, { ...origin, events: ['B'] }, { ...origin, events: ['C'] }, opts);
    expect(m.conflicts).toEqual([{ path: 'events', label: 'events' }]);
    expect(m.merged.events).toEqual(['C']);
    expect(mergeEdit(origin, { ...origin, events: ['B'] }, { ...origin, events: ['B'] }, opts).conflicts).toEqual([]);
  });

  test('a secret shows as a mask: only its fingerprint says that the server changed it; with no fingerprint a typed value asks a tick, an untouched one does not', () => {
    const typed = { ...origin, url: 'https://new.example/' };
    expect(mergeEdit(origin, origin, typed, { ...opts, secretsChanged: new Set() }).conflicts).toEqual([]);
    expect(mergeEdit(origin, origin, typed, { ...opts, secretsChanged: new Set(['url']) }).conflicts).toEqual([{ path: 'url', label: 'URL (a secret)' }]);
    expect(mergeEdit(origin, origin, typed, { ...opts, secretsChanged: null }).conflicts).toEqual([
      { path: 'url', label: 'URL (a secret)', maybe: true, unseen: true },
      { path: 'headers\u0000X-Alpha', label: 'headers X-Alpha (a secret)', maybe: true, unseen: true },
    ]);
    const untouched = mergeEdit(origin, origin, { ...origin, name: 'd3' }, { ...opts, secretsChanged: new Set(['url']) });
    expect(untouched.conflicts).toEqual([]);
    expect(untouched.merged.url).toBe('__redacted__');
    expect(untouched.kept).toEqual(['URL (a secret)']);
  });

  test('the text names fields only, never a value, and the secrets that changed come from the prints of the two reads', async () => {
    const server = { ...origin, events: ['B'] };
    const r = await rebaseOnto(opened(new Map([['url', 'fp1']])), { value: [server], version: 'v2' }, draft, 'destination', CHANGED, { ...opts, printsOf: async () => new Map([['url', 'fp2']]) });
    expect(r?.edit.base?.row).toEqual(server);
    expect(r?.edit.base?.list.version).toBe('v2');
    expect(r?.edit.secretsChanged).toEqual(new Set(['url']));
    expect(r?.text).toBe('Another admin changed the destination d2 after you opened this dialog, so nothing was saved. Their change stays: URL (a secret), events. Their change and yours are parts of one setting, so the save writes them together: URL (a secret). Tick each one to save the values that the form shows, then save again');
  });

  test('a read that moved only the version (or set a field back) is still the next base, with the caller sentence', async () => {
    const prints = new Map([['url', 'fp1']]);
    const r = await rebaseOnto(opened(prints), { value: [origin], version: 'v3' }, draft, 'destination', CHANGED, { ...opts, printsOf: async () => prints });
    expect(r?.edit.base?.list.version).toBe('v3');
    expect(r?.text).toBe('The list changed. Your changes are kept: save again to add them to the stored destination');
    expect(editWrite(r!.edit, draft, []).base.list.version).toBe('v3');
  });

  test('nothing moved: null; a removed row keeps the base; an error that is no refusal: null', async () => {
    const e = opened();
    expect(await rebaseOnto(e, { value: [origin], version: 'v1' }, draft, 'destination', CHANGED)).toBeNull();
    expect(await rebaseOnto(e, { value: [], version: 'v2' }, draft, 'destination', CHANGED)).toEqual({ edit: e, text: 'The destination d2 was removed by another admin, so nothing was saved', removed: true });
    expect(await rebaseEdit(e, new Error('x'), draft, 'destination', CHANGED)).toBeNull();
  });

  test('removedSentence names a row that a read lacks, and nothing for a read with the row or no read', () => {
    const e = opened();
    expect(removedSentence(e, { value: [], version: 'v2' }, 'destination')).toBe('The destination d2 was removed by another admin, so nothing was saved');
    expect(removedSentence(e, { value: [origin], version: 'v2' }, 'destination')).toBeNull();
    expect(removedSentence(e, undefined, 'destination')).toBeNull();
  });

  test('no fresh read: no base, and Save waits until a read succeeds', async () => {
    const r = await rebaseEdit(opened(), new ListChangedError('409', undefined), draft, 'destination', CHANGED);
    expect(r?.edit.base).toBeNull();
    expect(r?.text).toMatch(/did not load\. Your changes are kept: select Read Again/);
    expect(judgeEdit(r!.edit, draft, []).waits).toBe(true);
    expect(() => editWrite(r!.edit, draft, [])).toThrow(/did not load/);
    const back = await rebaseOnto(r!.edit, { value: [origin], version: 'v1' }, draft, 'destination', CHANGED);
    expect(back?.edit.base?.list.version).toBe('v1');
  });

  test('a tick holds only for the base value it was given against: a new value of the field makes it pending again', async () => {
    const theirs = { ...origin, events: ['B'] };
    const mine = { ...origin, events: ['C'] };
    const first = await rebaseOnto(opened(), { value: [theirs], version: 'v2' }, mine, 'destination', CHANGED, opts);
    const tick = { path: 'events', base: tickBase(first!.edit.base!, 'events', opts) };
    expect(judgeEdit(first!.edit, mine, [tick], opts).waits).toBe(false);
    expect(editWrite(first!.edit, mine, [tick], opts).merged.events).toEqual(['C']);
    const third = await rebaseOnto(first!.edit, { value: [{ ...origin, events: ['D'] }], version: 'v3' }, mine, 'destination', CHANGED, opts);
    expect(judgeEdit(third!.edit, mine, [tick], opts).pending.map((c) => c.path)).toEqual(['events']);
    expect(() => editWrite(third!.edit, mine, [tick], opts)).toThrow(/Tick each field/);
  });

  test('a tick of a secret holds for the read it was given against only', async () => {
    const typed = { ...origin, url: 'https://new.example/' };
    const p = { ...opts, printsOf: async (v: string) => new Map([['url', v === 'v1' ? 'fp1' : 'fp2']]) };
    const first = await rebaseOnto(openEdit(base([origin], 'v1', new Map([['url', 'fp1']]))), { value: [origin], version: 'v2' }, typed, 'destination', CHANGED, p);
    const tick = { path: 'url', base: tickBase(first!.edit.base!, 'url', opts) };
    expect(judgeEdit(first!.edit, typed, [tick], opts).waits).toBe(false);
    const again = await rebaseOnto(first!.edit, { value: [origin], version: 'v3' }, typed, 'destination', CHANGED, p);
    expect(judgeEdit(again!.edit, typed, [tick], opts).waits).toBe(true);
  });
});
