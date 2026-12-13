import { renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { useAdminGate } from '../components/admin/useAdminGate';
import { json, mockFetch } from '../test/fetchMock';

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: { name: 'dana', access_key_id: 'AKDANA', is_admin: true, permissions: [] } }));
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: true }));
});
afterEach(() => {
  vi.unstubAllGlobals();
  window.history.replaceState(null, '', '/');
});

async function signedIn(side: 'classic' | 'next') {
  const view = renderHook(() => useAdminGate(side));
  await waitFor(() => expect(view.result.current.checkingSession).toBe(false));
  return view;
}

test('a switch from a new to a classic Settings page keeps the sign-in: no gate screen in between', async () => {
  window.history.replaceState(null, '', '/_/admin/access/users?ui=next');
  const next = await signedIn('next');
  expect(next.result.current.authed).toBe(true);
  window.history.pushState(null, '', '/_/admin/access/groups');
  next.unmount();
  const classic = renderHook(() => useAdminGate('classic'));
  // The first render: signed in at once, not checking.
  expect(classic.result.current.checkingSession).toBe(false);
  expect(classic.result.current.authed).toBe(true);
  await waitFor(() => expect(classic.result.current.authed).toBe(true));
});

test('the classic gate renders before the new one unmounts (one commit swaps them): no gate screen either', async () => {
  window.history.replaceState(null, '', '/_/admin/access/users?ui=next');
  const next = await signedIn('next');
  window.history.pushState(null, '', '/_/admin/access/groups');
  const classic = renderHook(() => useAdminGate('classic'));
  next.unmount();
  expect(classic.result.current.checkingSession).toBe(false);
  expect(classic.result.current.authed).toBe(true);
});

test('a classic Settings page that mounts again (from the browser) still checks first, as before', async () => {
  window.history.replaceState(null, '', '/_/admin/access/groups');
  const first = await signedIn('classic');
  window.history.pushState(null, '', '/_/browse/');
  first.unmount();
  window.history.pushState(null, '', '/_/admin/access/groups');
  const again = renderHook(() => useAdminGate('classic'));
  expect(again.result.current.checkingSession).toBe(true);
  expect(again.result.current.authed).toBe(false);
});
