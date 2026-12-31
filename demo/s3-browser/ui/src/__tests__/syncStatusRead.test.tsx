/** R60-1: the client reads the flat answer of the server, so a failing upload gives a problem sentence. */
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { getSyncStatus } from '../adminApi';
import { syncProblem } from '../syncStatus';
import { json, mockFetch } from '../test/fetchMock';
import { SYNC_STATUS_SERVER } from '../test/syncStatusFixture';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

test('a failing upload of the server answer reads as a problem; a healthy one does not', async () => {
  http.on('GET', '/_/api/admin/config/sync', json(SYNC_STATUS_SERVER.failing));
  expect(syncProblem(await getSyncStatus())).toContain('failed');
  http.on('GET', '/_/api/admin/config/sync', json(SYNC_STATUS_SERVER.healthy));
  expect(syncProblem(await getSyncStatus())).toBeNull();
});

test('no sync bucket (404) reads as no status', async () => {
  http.on('GET', '/_/api/admin/config/sync', json({ error: 'not_found', message: 'no config sync bucket configured' }, 404));
  expect(await getSyncStatus()).toBeNull();
});
