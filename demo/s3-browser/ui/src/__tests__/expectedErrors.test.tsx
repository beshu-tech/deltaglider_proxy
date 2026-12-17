// The browser logs every 401 and 403 to the console, so a request that is sure to fail is never sent (R2-37).
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { hasLiveSession, loginAs } from '../adminApi';
import { json, mockFetch } from '../test/fetchMock';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => vi.unstubAllGlobals());

const identity = (is_admin: boolean) => json({ mode: 'iam', version: '2.3.3', user: { name: 'dana', access_key_id: 'AK', is_admin, permissions: [] } });

test('a user who is not an admin never sends login-as, which can only answer 403', async () => {
  http.on('POST', '/_/api/iam/identity', identity(false));
  // No login-as route: sending it fails the test.
  expect(await loginAs('AK', 'SK')).toMatchObject({ ok: false, status: 403 });
  expect(http.calls.map((c) => c.path)).toEqual(['/_/api/iam/identity']);
});

test('an admin still signs in through login-as', async () => {
  http.on('POST', '/_/api/iam/identity', identity(true));
  http.on('POST', '/_/api/admin/login-as', json({ ok: true }));
  expect(await loginAs('AK', 'SK')).toEqual({ ok: true });
});

test('when the identity cannot be read, login-as decides', async () => {
  http.on('POST', '/_/api/iam/identity', json({ error: 'forbidden' }, 403));
  http.on('POST', '/_/api/admin/login-as', json({ error: 'forbidden' }, 403));
  expect(await loginAs('AK', 'SK')).toMatchObject({ ok: false, status: 403 });
});

test('a live session is known from the public whoami, so the sign-in page asks no session endpoint', async () => {
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
  expect(await hasLiveSession()).toBe(false);
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', version: '2.3.3', user: null }));
  expect(await hasLiveSession()).toBe(true);
  http.on('GET', '/_/api/whoami', json({ error: 'down' }, 503));
  expect(await hasLiveSession()).toBeNull();
});
