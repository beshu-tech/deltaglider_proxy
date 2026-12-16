/**
 * A screen that passes a new `onConnect` on every render (the classic ConnectPage does) must
 * not restart the sign-in detection: in open mode each restart connected again and re-rendered
 * the app, so the page never left "Restoring session".
 */
import { renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { useConnect } from '../hooks/useConnect';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
});
afterEach(() => {
  vi.unstubAllGlobals();
});

test('a new onConnect on each render does not detect the sign-in mode again', async () => {
  const { rerender } = renderHook((p: { onConnect: () => void }) => useConnect({ onConnect: p.onConnect, usersUrl: '/_/admin/access/users' }), {
    initialProps: { onConnect: () => {} },
  });
  await waitFor(() => expect(http.callsTo('GET', '/_/api/whoami')).toHaveLength(1));
  for (let i = 0; i < 3; i++) rerender({ onConnect: () => {} });
  await new Promise((r) => setTimeout(r, 50));
  expect(http.callsTo('GET', '/_/api/whoami')).toHaveLength(1);
});
