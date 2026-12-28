// R44-1: the sign-in requests themselves say that an admin session exists, so no screen can sign in and skip it.
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { adminLogin, loginAs } from '../adminApi';
import { onAdminSignIn } from '../sessionSignal';
import { json, mockFetch } from '../test/fetchMock';

let http: ReturnType<typeof mockFetch>;
const heard = vi.fn();
let stop: () => void;
beforeEach(() => {
  heard.mockReset();
  stop = onAdminSignIn(heard);
  http = mockFetch();
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
});
afterEach(() => {
  stop();
  vi.unstubAllGlobals();
});

test('a password sign-in that works is announced once; a refused one is not', async () => {
  http.on('POST', '/_/api/admin/login', json({ ok: true }));
  expect(await adminLogin('testpass')).toEqual({ ok: true });
  expect(heard).toHaveBeenCalledTimes(1);
  http.on('POST', '/_/api/admin/login', json({ error: 'wrong' }, 401));
  expect((await adminLogin('bad')).ok).toBe(false);
  expect(heard).toHaveBeenCalledTimes(1);
});

test('an IAM admin sign-in that works is announced; a refused one is not', async () => {
  http.on('POST', '/_/api/admin/login-as', json({ ok: true }));
  expect(await loginAs('AK', 'sk')).toEqual({ ok: true });
  expect(heard).toHaveBeenCalledTimes(1);
  http.on('POST', '/_/api/admin/login-as', json({ error: 'no' }, 403));
  expect((await loginAs('AK', 'bad')).ok).toBe(false);
  expect(heard).toHaveBeenCalledTimes(1);
});
