/**
 * A session that expires while the page sits open (overnight: the TTL is 4 h)
 * must send the user to sign in again. The page used to stay on screen and
 * keep listing files (the S3 keys live in memory), but the bulk actions, the
 * folder sizes and the admin reads disappeared without a word.
 */
import { act, screen, waitFor, within } from '@testing-library/react';
import { message } from '../toast';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import userEvent from '@testing-library/user-event';
import { useLeaveGuard } from '../leaveGuard';

vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return {
    ...real,
    listObjects: async () => ({ objects: [], folders: [], isTruncated: false }),
    listBuckets: async () => [{ name: 'releases', creationDate: '' }],
    headObject: async () => ({ storageType: 'passthrough', storedSize: 0 }),
  };
});

import Root from '../Root';
import ThemeProvider from '../ThemeProvider';

let http: ReturnType<typeof mockFetch>;
let sessionValid: boolean;
beforeEach(() => {
  window.history.replaceState(null, '', '/_/browse/releases/');
  sessionValid = true;
  http = mockFetch();
  for (const m of ['GET', 'POST', 'PUT', 'DELETE']) http.on(m, /./, json({}, 404));
  http.on('GET', '/_/api/admin/session/s3-credentials', json({
    endpoint: 'http://localhost:9000', region: 'us-east-1', bucket: 'releases', access_key_id: 'AK', secret_access_key: 'secret',
  }));
  http.on('GET', '/_/api/admin/session', () => json({ valid: sessionValid, admin_gui: sessionValid }));
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', version: '2.3.3', user: { name: 'admin', is_admin: true, permissions: [] } }));
  http.on('POST', '/_/api/admin/logout', new Response(null, { status: 204 }));
  Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

// A loaded machine (CI, parallel builds) takes seconds, not the default 1 s.
const SLOW = { timeout: 10_000 };

test('a session found expired when the tab comes back sends the user to sign in, and says why', async () => {
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
  await screen.findByRole('navigation', { name: 'Breadcrumb' }, SLOW);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/whoami').length).toBeGreaterThan(0), SLOW);

  // A spy, not the real toast: AntD renders it in a root of its own, whose
  // late work outlived jsdom on a loaded machine ("window is not defined").
  const warning = vi.spyOn(message, 'warning').mockImplementation(() => (() => {}) as never);
  sessionValid = false;
  act(() => {
    document.dispatchEvent(new Event('visibilitychange'));
  });

  await waitFor(() => expect(warning).toHaveBeenCalledWith(expect.stringMatching(/Your session expired/)), SLOW);
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/logout')).toHaveLength(1), SLOW);
  expect(await screen.findByLabelText('Admin password', {}, SLOW)).toBeInTheDocument();
});

/** A page with typed input: it holds a leave guard that answers "keep editing". */
function FormWithInput() {
  useLeaveGuard(() => Promise.resolve(false));
  return null;
}

test('a session that expires over unsaved input signs in again over the page and keeps the input (R3-03)', async () => {
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', version: '2.3.3', user: { name: 'admin', is_admin: true, permissions: [] } }));
  http.on('POST', '/_/api/admin/login', json({ ok: true }));
  const success = vi.spyOn(message, 'success').mockImplementation(() => (() => {}) as never);
  // The tab comes back in the very task that paints the page.
  const seen = new MutationObserver(() => {
    if (!document.querySelector('nav[aria-label="Breadcrumb"]')) return;
    seen.disconnect();
    sessionValid = false;
    document.dispatchEvent(new Event('visibilitychange'));
  });
  seen.observe(document.body, { childList: true, subtree: true });
  renderWithQuery(<ThemeProvider><Root /><FormWithInput /></ThemeProvider>);
  const dialog = await screen.findByRole('dialog', { name: /Your session expired/ }, SLOW);
  sessionValid = true;
  await userEvent.type(within(dialog).getByLabelText('Admin password'), 'testpass');
  await userEvent.click(within(dialog).getByRole('button', { name: 'Sign in' }));
  await waitFor(() => expect(success).toHaveBeenCalledWith(expect.stringMatching(/Your changes are still here/)), SLOW);
  // Still on the page: no sign-out, no sign-in screen.
  expect(http.callsTo('POST', '/_/api/admin/logout')).toHaveLength(0);
  expect(screen.queryByLabelText('Admin password')).toBeNull();
  expect(screen.getByRole('navigation', { name: 'Breadcrumb' })).toBeInTheDocument();
});

test('an admin signed in with keys and then demoted goes to the sign-in screen once, with the reason', async () => {
  // Fake timers that still advance: the 2 s guard and the 5-min poll run only when the test says so.
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const live = { mode: 'iam', version: '2.3.3' };
  http.on('GET', '/_/api/whoami', json({ ...live, user: { name: 'dana', access_key_id: 'AKDANA', is_admin: true, enabled: true, permissions: [] } }));
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
  await screen.findByRole('navigation', { name: 'Breadcrumb' }, SLOW);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/whoami').length).toBeGreaterThan(0), SLOW);

  const warning = vi.spyOn(message, 'warning').mockImplementation(() => (() => {}) as never);
  // A login-as session acts only as an admin: the demotion ends what it may do.
  sessionValid = false;
  http.on('GET', '/_/api/whoami', json({ ...live, user: { name: 'dana', access_key_id: 'AKDANA', is_admin: false, enabled: true, permissions: [] } }));
  act(() => {
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await waitFor(() => expect(warning).toHaveBeenCalledWith('You are no longer an administrator.'), SLOW);
  act(() => {
    document.dispatchEvent(new Event('visibilitychange'));
  });

  expect(await screen.findByRole('region', { name: 'DeltaGlider sign in' }, SLOW)).toBeInTheDocument();
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/logout')).toHaveLength(1), SLOW);
  expect(warning).toHaveBeenCalledTimes(1);

  // Past the guard window and a whole poll period: nothing asks again, nothing repeats the reason.
  const checks = http.callsTo('GET', '/_/api/admin/session').length;
  await act(async () => {
    await vi.advanceTimersByTimeAsync(3000);
    for (let i = 0; i < 3; i++) document.dispatchEvent(new Event('visibilitychange'));
    await vi.advanceTimersByTimeAsync(5 * 60 * 1000);
  });
  expect(http.callsTo('GET', '/_/api/admin/session')).toHaveLength(checks);
  expect(warning).toHaveBeenCalledTimes(1);
  expect(screen.getByRole('region', { name: 'DeltaGlider sign in' })).toBeInTheDocument();
});
