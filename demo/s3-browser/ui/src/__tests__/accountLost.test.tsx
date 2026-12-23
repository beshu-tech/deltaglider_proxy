/** R17-B: any admin request refused because the account is no longer an administrator tells the app once, in both interfaces. */
import { afterEach, beforeEach, expect, test, vi, type Mock } from 'vitest';
import { adminFetch } from '../adminApi/core';
import { registerAccountLostHandler } from '../sessionRelogin';
import { json, mockFetch } from '../test/fetchMock';

let http: ReturnType<typeof mockFetch>;
let lost: Mock<() => void>;
let unregister: () => void;

beforeEach(() => {
  http = mockFetch();
  lost = vi.fn<() => void>();
  unregister = registerAccountLostHandler(lost);
});
afterEach(() => {
  unregister();
  vi.unstubAllGlobals();
});

test.each(['not_admin', 'admin_session_required'])('a 403 %s tells the app that the account is lost, and the caller still gets the answer', async (code) => {
  http.on('PUT', '/_/api/admin/groups/1', () => json({ error: code, message: 'No.' }, 403));
  const res = await adminFetch('/api/admin/groups/1', 'PUT', {});
  expect(res.status).toBe(403);
  expect(lost).toHaveBeenCalledTimes(1);
});

test('a 403 of another cause, a 404 and the session probe tell nothing', async () => {
  http.on('PUT', '/_/api/admin/groups/1', () => json({ error: 'iam_declarative', message: 'No.' }, 403));
  http.on('GET', '/_/api/admin/groups/2', () => json({ message: 'not found' }, 404));
  http.on('GET', '/_/api/admin/session', () => json({ error: 'not_admin' }, 403));
  await adminFetch('/api/admin/groups/1', 'PUT', {});
  await adminFetch('/api/admin/groups/2');
  await adminFetch('/api/admin/session');
  expect(lost).not.toHaveBeenCalled();
});
