import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';
import { configFileNote } from '../configFileNote';
import { describe, expect, test } from 'vitest';
import { CUSTOM_LOG_LEVEL } from '../components/admin/logLevelPresets';
import { limitSourceWords } from '../derivedLimits';
import {
  cacheErrors,
  cacheForm,
  cachePatch,
  cacheValue,
  CACHE_FIELDS,
  limitBelow,
  limitEffect,
  limitError,
  limitPatch,
  limitText,
  listenError,
  listenPatch,
  logError,
  logLevelWords,
  logPatch,
  REQUEST_LIMITS,
  syncError,
  syncPatch,
  syncState,
  tlsError,
  tlsForm,
  tlsPatch,
  tlsSummary,
  type CacheField,
} from '../next/systemView';
import { citeProblems, fact } from '../test/serverFacts';

/** The server facts that the System texts state. */
const FACTS = {
  tlsPair: fact('a certificate path without a key path (or the reverse) stops the start', ['tls.rs', 'tls.cert_path.is_some() != tls.key_path.is_some()']),
  tlsSelfSigned: fact('no path at all means a self-signed certificate', ['tls.rs', 'cert_params.self_signed(&key_pair)']),
  restartList: fact('only the listener, TLS, blocking threads and the sync bucket need a restart', ['config/startup_binding.rs', 'blocking thread count changed — restart required'], ['config/startup_binding.rs', 'TLS settings changed — restart required'], ['config/startup_binding.rs', 'config sync bucket changed — restart required']),
  timeout504: fact('a request that runs too long ends with 504', ['request_deadline.rs', 'Verdict::Expired => return StatusCode::GATEWAY_TIMEOUT.into_response()']),
  timeoutPauses: fact('large bodies and backend transfers pause the clock and end when they stall', ['request_deadline.rs', 'pub fn pause() -> Pause'], ['deltaglider/stall_guard.rs', 'pub(crate) struct PacedBody']),
  requestsWait: fact('a request above the limit waits for a free slot', ['api/s3_router.rs', 'slots.global.clone().acquire_owned().await']),
  limitSources: fact('a limit has the source auto, explicit or env', ['config/limits.rs', 'Source::Explicit if self.env_set.contains(&var) => "env"']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

describe('largest file', () => {
  test('empty is Automatic: the stored value goes (merge patch null)', () => {
    expect(limitPatch('')).toEqual({ max_object_size: null });
    expect(limitPatch('  ')).toEqual({ max_object_size: null });
  });
  test('a number is GiB, in bytes (1024³)', () => {
    expect(limitPatch('2')).toEqual({ max_object_size: 2 * 1024 ** 3 });
    expect(limitPatch('0.5')).toEqual({ max_object_size: 512 * 1024 ** 2 });
  });
  test('the field shows a stored number in GiB, and nothing for Automatic', () => {
    expect(limitText(1024 ** 3)).toBe('1');
    expect(limitText('auto')).toBe('');
    expect(limitText(undefined)).toBe('');
  });
  test('errors: empty is fine; junk and zero are not', () => {
    expect(limitError('')).toBeUndefined();
    expect(limitError('4')).toBeUndefined();
    expect(limitError('abc')).toBeDefined();
    expect(limitError('0')).toBeDefined();
  });
  test('the effect names Automatic or the number', () => {
    expect(limitEffect('', 5 * 1024 ** 3)).toContain('follows the size of the disk');
    expect(limitEffect('3', undefined)).toContain('3 GiB');
  });
});

describe('space limits', () => {
  test('the source is in words, with the variable', () => {
    expect(limitSourceWords('auto')).toBe('Automatic');
    expect(limitSourceWords('env', 'DGP_SPOOL_MAX_BYTES')).toContain('DGP_SPOOL_MAX_BYTES');
  });
  test('a caption: who decided, then the one fact that is left', () => {
    expect(limitBelow('auto', 'auto: half of the free space')).toBe('Automatic. Half of the free space');
    expect(limitBelow('env', 'env: set by DGP_SPOOL_MAX_BYTES: no cap', 'DGP_SPOOL_MAX_BYTES')).toBe('Set by DGP_SPOOL_MAX_BYTES. No cap');
    expect(limitBelow('explicit', 'explicit: set by DGP_MAX_OBJECT_SIZE')).not.toMatch(/set by .*set by/i);
  });
});

describe('listener and TLS', () => {
  test('the address must be host:port; empty means the default', () => {
    expect(listenError('')).toBeUndefined();
    expect(listenError('0.0.0.0:9000')).toBeUndefined();
    expect(listenError('nonsense')).toBeDefined();
    expect(listenPatch('')).toEqual({ listen_addr: null });
    expect(listenPatch(' 0.0.0.0:80 ')).toEqual({ listen_addr: '0.0.0.0:80' });
  });
  test(`one path without the other is refused (${FACTS.tlsPair.says})`, () => {
    expect(tlsError({ enabled: true, cert: '/c.pem', key: '' })).toBeDefined();
    expect(tlsError({ enabled: true, cert: '', key: '/k.pem' })).toBeDefined();
    expect(tlsError({ enabled: true, cert: '', key: '' })).toBeUndefined();
    expect(tlsError({ enabled: false, cert: '/c.pem', key: '' })).toBeUndefined();
  });
  test('only the changed TLS fields are sent; off keeps the stored paths', () => {
    const off = { enabled: false, cert: '', key: '' };
    expect(tlsPatch({ enabled: false, cert: '/c', key: '/k' }, { enabled: true, cert: '/c', key: '/k' })).toEqual({ tls: { enabled: false } });
    expect(tlsPatch({ enabled: true, cert: '/c', key: '/k' }, off)).toEqual({ tls: { enabled: true, cert_path: '/c', key_path: '/k' } });
    expect(tlsPatch({ enabled: true, cert: '', key: '' }, off)).toEqual({ tls: { enabled: true } });
    // A field this dialog did not change is not sent: another admin's value stays.
    expect(tlsPatch({ enabled: true, cert: '/c2', key: '/k' }, { enabled: true, cert: '/c', key: '/k' })).toEqual({ tls: { cert_path: '/c2' } });
    expect(tlsPatch({ enabled: true, cert: '/c', key: '/k' }, { enabled: true, cert: '/c', key: '/k' })).toBeNull();
  });
  test('the form and the summary read the stored shape', () => {
    expect(tlsForm(undefined)).toEqual({ enabled: false, cert: '', key: '' });
    expect(tlsSummary(undefined).value).toBe('Off');
    expect(tlsSummary({ enabled: true }).below).toContain('self-signed');
    expect(tlsSummary({ enabled: true, cert_path: '/c.pem', key_path: '/k.pem' }).below).toContain('/c.pem');
  });
});

describe('caches', () => {
  const stored = cacheForm({ cache_size_mb: 100 });
  test('only changed fields go out; empty removes; an env-owned field never goes out', () => {
    const form = { ...stored, cache_size_mb: '', metadata_cache_mb: '64', codec_concurrency: '8' };
    const owned = new Set<CacheField>(['codec_concurrency']);
    expect(cachePatch(form, stored, owned)).toEqual({ cache_size_mb: null, metadata_cache_mb: 64 });
    expect(cachePatch(stored, stored, new Set())).toEqual({});
  });
  test('each field has its range', () => {
    expect(cacheErrors({ ...stored, cache_size_mb: '8' }).cache_size_mb).toBeDefined();
    expect(cacheErrors({ ...stored, cache_size_mb: '16' }).cache_size_mb).toBeUndefined();
    expect(cacheErrors({ ...stored, blocking_threads: '9000' }).blocking_threads).toBeDefined();
    expect(cacheErrors({ ...stored, codec_concurrency: '1.5' }).codec_concurrency).toBeDefined();
    expect(cacheErrors(cacheForm({}))).toEqual({});
  });
  test(`only the thread pool needs a restart (${FACTS.restartList.says})`, () => {
    expect(CACHE_FIELDS.filter((c) => c.restart).map((c) => c.id)).toEqual(['blocking_threads']);
  });
  test('a value shows with its unit, or what the empty field means', () => {
    const [ref] = CACHE_FIELDS;
    expect(cacheValue(ref, { cache_size_mb: 2048 })).toBe('2,048 MiB');
    expect(cacheValue(ref, {})).toBe('100 MiB');
  });
});

describe('logging', () => {
  test('a preset shows by name; a filter shows as typed', () => {
    expect(logLevelWords('deltaglider_proxy=info,tower_http=info')).toBe('Info');
    expect(logLevelWords('tower_http=info, deltaglider_proxy=info')).toBe('Info');
    expect(logLevelWords('deltaglider_proxy=debug')).toBe('deltaglider_proxy=debug');
  });
  test('Custom needs text', () => {
    expect(logError(CUSTOM_LOG_LEVEL, ' ')).toBeDefined();
    expect(logError(CUSTOM_LOG_LEVEL, 'x=debug')).toBeUndefined();
    expect(logError('deltaglider_proxy=warn,tower_http=warn', '')).toBeUndefined();
  });
  test('the patch is the preset, or the custom text', () => {
    expect(logPatch('deltaglider_proxy=warn,tower_http=warn', 'ignored')).toEqual({ log_level: 'deltaglider_proxy=warn,tower_http=warn' });
    expect(logPatch(CUSTOM_LOG_LEVEL, ' x=trace ')).toEqual({ log_level: 'x=trace' });
  });
});

describe('config database sync', () => {
  test('empty clears; a name is checked as a bucket', () => {
    expect(syncPatch('')).toEqual({ config_sync_bucket: null });
    expect(syncPatch(' cfg ')).toEqual({ config_sync_bucket: 'cfg' });
    expect(syncError('')).toBeUndefined();
    expect(syncError('Bad Name')).toBeDefined();
  });
  test('the state tells stored against running (a restart brings the change)', () => {
    expect(syncState(undefined, null).value).toBe('Off');
    expect(syncState('cfg', 'cfg')).toMatchObject({ tone: 'ok', value: 'Active' });
    expect(syncState('cfg', null)).toMatchObject({ tone: 'warn', value: 'Starts after a restart' });
    expect(syncState(undefined, 'cfg')).toMatchObject({ tone: 'warn', value: 'Turns off after a restart' });
    const failing = { healthy: false, pending_upload: true, push_error: 'Upload failed: NoSuchKey', pull_error: null, last_error_at: 1_798_700_000, last_pull_ok_at: null, last_push_ok_at: null };
    expect(syncState('cfg', 'cfg', failing)).toMatchObject({ tone: 'bad', value: 'Failing' });
    expect(syncState('cfg', 'cfg', failing).below).toContain('Upload failed: NoSuchKey');
    expect(syncState('cfg', 'cfg', { ...failing, healthy: true })).toMatchObject({ tone: 'ok', value: 'Active' });
    expect(syncState('cfg', null, failing).value).toBe('Starts after a restart');
  });
});

test(`the request limits are read-only rows with their variable (${FACTS.timeout504.says}; ${FACTS.requestsWait.says})`, () => {
  expect(REQUEST_LIMITS.map((l) => l.env)).toEqual(['DGP_REQUEST_TIMEOUT_SECS', 'DGP_MAX_CONCURRENT_REQUESTS', 'DGP_MAX_MULTIPART_UPLOADS']);
  expect(REQUEST_LIMITS[0].help).toContain('504');
});

test('the read-only config file note names the fields that need a restart and no server path', () => {
  expect(configFileNote()).not.toMatch(/\/|undefined/);
  expect(configFileNote()).toContain('blocking threads');
  expect(configFileNote()).not.toContain('cache size');
});

// A second copy of the note said "cache size" needs a restart, which it does not: the text lives in one module.
test('the list of settings that need a restart is written in configFileNote.ts only', () => {
  const root = join(__dirname, '..');
  const walk = (dir: string): string[] =>
    readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
      e.isDirectory() ? (e.name === '__tests__' ? [] : walk(join(dir, e.name))) : /\.tsx?$/.test(e.name) && !/\.test\./.test(e.name) ? [join(dir, e.name)] : [],
    );
  const copies = walk(root).filter((f) => /\(listener, TLS/.test(readFileSync(f, 'utf8'))).map((f) => relative(root, f));
  expect(copies).toEqual(['configFileNote.ts']);
});
