import { expect, test } from 'vitest';
import type { BucketUsage, EffectiveEncryption } from '../adminApi';
import {
  bucketChangeBody,
  bucketMarks,
  jobMark,
  bucketRows,
  bucketSortValue,
  deleteBucketText,
  newBucketNameError,
  parseBucketsQuery,
  prefixError,
  prefixNote,
  publicPrefixes,
  quotaInput,
  quotaText,
  quotaUseText,
  ratioInput,
  visibleBuckets,
} from '../next/bucketsView';

const GIB = 1024 ** 3;
const enc = (encrypts: boolean) => ({ encrypts, mode: encrypts ? 'aes256-gcm-proxy' : 'none' }) as EffectiveEncryption;
const usage = (bucket: string, logical: number, stored: number) => ({ bucket, logical_bytes: logical, stored_bytes: stored, object_count: 3 }) as BucketUsage;
const ORIGINS = [
  { name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: enc(true) },
  { name: 'db-archive', backend_name: 'local-disk', read_only: 'Encrypted, and local-disk has no atomic writes', effective_encryption: enc(false) },
  { name: 'downloads', backend_name: 'hetzner-fsn1', effective_encryption: enc(false) },
];
const POLICIES = {
  releases: { quota_bytes: 50 * GIB },
  downloads: { public_prefixes: ['builds/', 'docs/'] },
  'future-bucket': { public: true },
};

test('rows: every bucket with its settings and counter, then settings with no bucket', () => {
  const rows = bucketRows(ORIGINS, POLICIES, [usage('releases', 100, 25)]);
  expect(rows.map((r) => [r.name, r.backend, r.missing])).toEqual([
    ['releases', 'hetzner-fsn1', false],
    ['db-archive', 'local-disk', false],
    ['downloads', 'hetzner-fsn1', false],
    ['future-bucket', null, true],
  ]);
  expect(rows[0].usage).toEqual({ logical_bytes: 100, stored_bytes: 25, object_count: 3 });
  expect(rows[1].usage).toBeNull();
  expect(publicPrefixes(rows[2].settings)).toEqual(['builds/', 'docs/']);
});

test('marks: in words, the problems first; a plain private bucket has none', () => {
  const [releases, archive, downloads, future] = bucketRows(ORIGINS, POLICIES, []);
  expect(bucketMarks(releases).map((m) => m.label)).toEqual(['Encrypted', 'Quota 50.0 GiB']);
  expect(bucketMarks(archive)).toEqual([{ tone: 'bad', label: 'Read-only' }]);
  expect(bucketMarks(downloads)).toEqual([{ tone: 'warn', label: '2 public prefixes' }]);
  expect(bucketMarks(future).map((m) => m.label)).toEqual(['No bucket', 'Public']);
  expect(bucketMarks(bucketRows([{ name: 'plain' }], {}, [])[0])).toEqual([]);
  // R32-4: a bucket that a job holds says so, with the progress, first.
  const plain = bucketRows([{ name: 'plain' }], {}, [])[0];
  expect(bucketMarks(plain, { kind: 'migrate', phase: 'copy', percent: 3 })).toEqual([{ tone: 'warn', label: 'Busy 3%' }]);
  expect(jobMark({ kind: 'reencrypt', phase: 'objects', percent: null })).toEqual({ tone: 'warn', label: 'Busy' });
  expect(jobMark({ kind: 'migrate', phase: 'cleanup', percent: 99 })).toEqual({ tone: 'neutral', label: 'Job finishing' });
  expect(jobMark(null)).toBeNull();
});

test('the URL state: filter, backend and sort; an unknown sort is the default', () => {
  expect(parseBucketsQuery('?q=rel&backend=local-disk&sort=size-desc&bucket=releases')).toEqual({
    q: 'rel',
    backend: 'local-disk',
    sort: { column: 'size', order: 'descend' },
    open: 'releases',
  });
  expect(parseBucketsQuery('?sort=colour-asc').sort).toEqual({ column: 'name', order: 'ascend' });
  expect(bucketSortValue({ column: 'name', order: 'ascend' })).toBe('');
  expect(bucketSortValue({ column: 'backend', order: 'descend' })).toBe('backend-desc');
});

test('the visible rows: one backend, a name filter, and size with unknown sizes last', () => {
  const rows = bucketRows(ORIGINS, POLICIES, [usage('releases', 100, 25), usage('downloads', 900, 900)]);
  expect(visibleBuckets(rows, '', 'hetzner-fsn1', { column: 'name', order: 'ascend' }).map((r) => r.name)).toEqual(['downloads', 'releases']);
  expect(visibleBuckets(rows, 'ARCH', '', { column: 'name', order: 'ascend' }).map((r) => r.name)).toEqual(['db-archive']);
  expect(visibleBuckets(rows, '', '', { column: 'size', order: 'descend' }).map((r) => r.name)).toEqual(['downloads', 'releases', 'future-bucket', 'db-archive']);
});

test('a change sends every field of the bucket, so a stale field cannot stay', () => {
  const body = bucketChangeBody('releases', { quota_bytes: 50 * GIB, compression: false }, { field: 'public', mode: 'entire' });
  expect(body).toEqual({
    buckets: {
      releases: {
        compression: false,
        max_delta_ratio: null,
        delta_extensions: null,
        backend: null,
        alias: null,
        public: null,
        public_prefixes: [''],
        quota_bytes: 50 * GIB,
        replication_target_only: null,
      },
    },
  });
});

test('back to all defaults removes the stored settings; a bucket with none and no change sends nothing', () => {
  expect(bucketChangeBody('downloads', { public: true }, { field: 'public', mode: 'none' })).toEqual({ buckets: { downloads: null } });
  expect(bucketChangeBody('downloads', { public_prefixes: ['builds/'] }, { field: 'prefixes', prefixes: [] })).toEqual({ buckets: { downloads: null } });
  expect(bucketChangeBody('plain', undefined, { field: 'compression', value: null })).toBeNull();
  expect(bucketChangeBody('plain', undefined, { field: 'quota', value: GIB })?.buckets.plain).toMatchObject({ quota_bytes: GIB, public_prefixes: null });
});

test('settings that hold the bucket’s own encryption, or a field this page does not know, are never removed', () => {
  const own = { public: true, backend: 'hetzner-fsn1', encryption: { mode: 'aes256-gcm-proxy', key_id: 'k1' } } as never;
  const body = bucketChangeBody('releases', own, { field: 'public', mode: 'none' });
  expect(body?.buckets.releases).toMatchObject({ public_prefixes: null, backend: 'hetzner-fsn1' });
  expect(body?.buckets.releases).not.toHaveProperty('encryption');
  const unknown = { public: true, future_field: 3 } as never;
  expect(bucketChangeBody('releases', unknown, { field: 'public', mode: 'none' })?.buckets.releases).not.toBeNull();
});

test('a public prefix: the server’s rules in words, and its stored form', () => {
  expect(prefixError('', [])).toBe('Enter a prefix');
  expect(prefixError('//', [])).toMatch(/^A bare \/ is the whole bucket/);
  expect(prefixError('a/../b/', [])).toBe('A prefix cannot hold .. or //');
  // R2-10: * and ? are no wildcards; the hint says so instead of asking for */.
  expect(prefixError('*', [])).toMatch(/not wildcards/);
  expect(prefixError('*/', [])).toMatch(/not wildcards/);
  expect(prefixError('builds', [])).toBe('End the prefix with /, such as builds/. Without it, builds-old/ is public too');
  expect(prefixError('/builds/', ['builds/'])).toBe('This prefix is in the list');
  expect(prefixError('/builds/', [])).toBeUndefined();
});

test('quota and cutoff: the typed text as a value, or the reason in a field sentence', () => {
  expect(quotaInput('')).toEqual({ ok: true, bytes: null });
  expect(quotaInput('0.5')).toEqual({ ok: true, bytes: GIB / 2 });
  expect(quotaInput('-5')).toEqual({ ok: false, error: 'Enter a number of GiB, such as 50 or 0.5, or leave it empty for no quota' });
  expect(ratioInput('1.5')).toMatchObject({ ok: false });
  expect(ratioInput('0.6')).toEqual({ ok: true, ratio: 0.6 });
  expect(quotaText(null)).toBe('');
  expect(quotaText(GIB * 1.5)).toBe('1.5');
  // R2-08: a stored small quota is not shown as 0.
  expect(quotaText(107374)).toBe('0.0001');
  expect(quotaInput(quotaText(107374))).toMatchObject({ ok: true });
  expect(quotaUseText(GIB * 2, { logical_bytes: GIB, stored_bytes: 1, object_count: 1, approximate: false })).toBe('1.0 GiB of 2.0 GiB used (50%)');
  // An estimate can be short: it never says how much of the quota is used.
  expect(quotaUseText(GIB * 2, { logical_bytes: GIB, stored_bytes: 1, object_count: 1, approximate: true })).toBeNull();
  expect(quotaUseText(null, null)).toBeNull();
});

test('a new name: the bucket name rules and a free name', () => {
  expect(newBucketNameError('', [], null)).toBe('Enter a name');
  expect(newBucketNameError('Bad_Name', [], 'Use only lowercase letters, digits, dots and hyphens.')).toBe('Use only lowercase letters, digits, dots and hyphens');
  expect(newBucketNameError('releases', ['releases'], null)).toBe('A bucket with this name exists');
  expect(newBucketNameError('new-one', ['releases'], null)).toBeUndefined();
});

test('Delete Bucket says what it can do: only an empty bucket goes, and kept settings are named', () => {
  expect(deleteBucketText('releases', { state: 'checking' }, undefined)).toEqual({ text: 'Checking whether releases is empty…', blocked: true });
  expect(deleteBucketText('releases', { state: 'known', count: 0, truncated: false }, { quota_bytes: 2 * 1024 ** 3 })).toEqual({
    text: 'The bucket is empty. Its settings stay (a quota of 2.0 GiB). A new bucket with this name gets them. This cannot be undone',
    blocked: false,
  });
  // A public bucket: the dialog says a new bucket with this name is public at once.
  expect(deleteBucketText('releases', { state: 'known', count: 0, truncated: false }, { public: true }).text).toContain('is public at once');
  expect(deleteBucketText('releases', { state: 'error' }, { public: true }).text).toContain('is public at once');
  expect(deleteBucketText('releases', { state: 'known', count: 1, truncated: false }, undefined).text).toBe(
    'releases holds 1 object. The proxy deletes only an empty bucket: delete or move the objects first',
  );
  expect(deleteBucketText('releases', { state: 'known', count: 100, truncated: true }, undefined)).toMatchObject({ blocked: true });
  expect(deleteBucketText('releases', { state: 'error' }, undefined)).toMatchObject({ blocked: false });
  // The cut listing says "100 or more"; the number of the bucket page wins when it is known (R2-33).
  expect(deleteBucketText('releases', { state: 'known', count: 100, truncated: true }, undefined).text).toContain('releases holds 100 or more objects');
  expect(deleteBucketText('releases', { state: 'known', count: 100, truncated: true }, undefined, 1514).text).toContain('releases holds 1,514 objects');
});

test('R2-10: a prefix with a space is allowed, with a note; a clean one has none', () => {
  expect(prefixError('a b/', [])).toBeUndefined();
  expect(prefixNote('a b/')).toMatch(/has a space/);
  expect(prefixNote('ok/')).toBeUndefined();
  expect(prefixNote('')).toBeUndefined();
});
