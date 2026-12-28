// The headless section apply: one PUT with the If-Match of the read it was
// built on, and the config cache, for every caller.
import { QueryClient } from '@tanstack/react-query';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ConfigConflictError, SectionVersionMissingError, validateSection } from '../adminApi';
import { applySection, dryRunSection, sectionApplyErrorText } from '../applySection';
import { qk } from '../queries/keys';
import { mockFetch } from '../test/fetchMock';
import { sectionRead } from '../test/sectionRead';

const SECTION = '/_/api/admin/config/section/storage';
const VALIDATE = '/_/api/admin/config/section/storage/validate';
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

function reply(status: number, body: unknown, etag?: string): Response {
  const headers: Record<string, string> = { 'content-type': 'application/json' };
  if (etag) headers.etag = etag;
  return new Response(JSON.stringify(body), { status, headers });
}

test('a PUT sends the If-Match of its read and invalidates the config cache', async () => {
  http.on('PUT', SECTION, () => reply(200, { ok: true }, '"v2"'));
  const qc = new QueryClient();
  const invalidate = vi.spyOn(qc, 'invalidateQueries');
  const read = await sectionRead(http, 'storage', {}, '"v1"');
  const resp = await applySection(qc, 'storage', { backends: [] }, read);
  expect(resp.ok).toBe(true);
  expect(resp.version).toBe('"v2"');
  expect(http.callsTo('PUT', SECTION)[0].headers['if-match']).toBe('"v1"');
  expect(invalidate).toHaveBeenCalledWith({ queryKey: qk.config() });
});

test('a refused PUT does not invalidate the cache', async () => {
  http.on('PUT', SECTION, () => reply(200, { ok: false, error: 'bad key' }, '"v2"'));
  const qc = new QueryClient();
  const invalidate = vi.spyOn(qc, 'invalidateQueries');
  const resp = await applySection(qc, 'storage', {}, await sectionRead(http, 'storage', {}, '"v1"'));
  expect(resp).toMatchObject({ ok: false, error: 'bad key' });
  expect(invalidate).not.toHaveBeenCalled();
});

test('a read with no version builds no write', async () => {
  const read = await sectionRead(http, 'storage', {}, null);
  await expect(applySection(new QueryClient(), 'storage', {}, read)).rejects.toBeInstanceOf(SectionVersionMissingError);
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
});

test('a read of another section builds no write', async () => {
  const read = await sectionRead(http, 'advanced', {}, '"v1"');
  await expect(applySection(new QueryClient(), 'storage', {}, read)).rejects.toBeInstanceOf(SectionVersionMissingError);
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
});

test('the dry run sends the If-Match of its read; a 409 is a conflict', async () => {
  http.on('POST', VALIDATE, () => reply(409, { error: 'stale' }, '"v3"'));
  const read = await sectionRead(http, 'storage', {}, '"v1"');
  const err = await dryRunSection('storage', {}, read).catch((e: unknown) => e);
  expect(err).toBeInstanceOf(ConfigConflictError);
  expect(http.callsTo('POST', VALIDATE)[0].headers['if-match']).toBe('"v1"');
});

test('a 409 throws ConfigConflictError, and its text says a retry is safe', async () => {
  http.on('PUT', SECTION, () => reply(409, { error: 'stale' }, '"v3"'));
  const read = await sectionRead(http, 'storage', {}, '"v1"');
  const err = await applySection(new QueryClient(), 'storage', {}, read).catch((e: unknown) => e);
  expect(err).toBeInstanceOf(ConfigConflictError);
  expect(sectionApplyErrorText(err, 'Failed')).toMatch(/changed in another tab or by another admin.*Try again/);
  expect(sectionApplyErrorText(new Error('boom'), 'Failed')).not.toMatch(/another tab/);
});

test('review N4: the dry run has no form without a read (no write without an If-Match)', async () => {
  http.on('POST', VALIDATE, () => reply(200, { ok: true, warnings: [] }));
  // @ts-expect-error a dry run needs the read that its body came from
  await dryRunSection('storage', {}, undefined).catch(() => undefined);
  // @ts-expect-error the same for the one call below it
  await validateSection('storage', {}, undefined).catch(() => undefined);
  expect(http.callsTo('POST', VALIDATE).every((c) => c.headers['if-match'] !== undefined)).toBe(true);
});
