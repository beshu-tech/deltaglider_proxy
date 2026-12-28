/**
 * R44-1: an admin who signs in inside the Settings gate (no reload) gets every host that waits for an
 * admin session: a storage-changing write opens the tick dialog instead of printing the raw refusal.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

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
import { requestRelogin } from '../sessionRelogin';
import { settingsHref } from '../next/settingsNav';
import ThemeProvider from '../ThemeProvider';
import { disconnect } from '../s3client';

const HEADER = 'x-dgp-confirm-storage-change';
const ALL = 'all@d1';
const MOVE = { class: 'backend', subject: "backend 'default'", token: 'backend:default', covers: [], before: 'filesystem /a', after: 'now points to another place (/b)', confirmed: false };
const SLOW = { timeout: 10_000 };

let http: ReturnType<typeof mockFetch>;
let adminSession: boolean;
beforeEach(() => {
  adminSession = false;
  http = mockFetch();
  for (const m of ['GET', 'POST', 'PUT', 'DELETE']) http.on(m, /./, json({}, 404));
  http.on('GET', '/_/api/whoami', json({ mode: 'open', version: '2.3.3', user: null }));
  // An open-access browser session: valid, but no administrator cookie until the gate signs in.
  http.on('GET', '/_/api/admin/session', () => json({ valid: true, admin_gui: adminSession }));
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', bucket: 'releases', access_key_id: 'anonymous', secret_access_key: 'anonymous' }));
  http.on('POST', '/_/api/admin/login', () => {
    adminSession = true;
    return json({ ok: true });
  });
  http.on('GET', '/_/api/admin/config', json({ backends: [], default_backend: null, env_overrides: [] }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
  const dry = { applied: false, persisted: false, requires_restart: false, warnings: [], changes: [], bootstrap_keys_sign: true };
  http.on('POST', '/_/api/admin/config/setup/validate', json(dry));
  http.on('POST', '/_/api/admin/config/setup', (req: { headers: Record<string, string> }) => () =>
    req.headers[HEADER] === ALL
      ? json({ applied: true, persisted: true, requires_restart: false, warnings: [], bootstrap_keys_sign: true })
      : json({ applied: false, error: 'Backend default now points to another place', storage_changes: [MOVE], storage_confirm_all: ALL }, 422));
  http.on('PUT', '/_/api/admin/session/s3-credentials', json({}));
  http.on('DELETE', '/_/api/admin/session/s3-credentials', json({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('POST', '/_/api/admin/backends', (req: { headers: Record<string, string> }) => () =>
    req.headers[HEADER] === ALL
      ? json({ success: true })
      : json({ success: false, error: 'Backend default now points to another place', storage_changes: [MOVE], storage_confirm_all: ALL }, 422));
  window.history.replaceState(null, '', '/_/admin/setup?ui=next');
});
afterEach(() => {
  disconnect();
  vi.unstubAllGlobals();
});

async function signInInTheGate(user: ReturnType<typeof userEvent.setup>) {
  await user.type(await screen.findByLabelText('Admin Password', {}, SLOW), 'testpass');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  await screen.findByRole('heading', { level: 1, name: 'Setup Wizard' }, SLOW);
}

test('after an in-page admin sign-in, Save and Start opens the tick dialog (no reload)', async () => {
  const user = userEvent.setup();
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
  await signInInTheGate(user);
  const next = () => screen.findByRole('button', { name: 'Next' }, SLOW);
  await user.click(await next());
  await user.type(await screen.findByLabelText('Data Directory'), '/mnt/other');
  await user.click(await next());
  await user.type(await screen.findByLabelText('Access Key ID'), 'WIZADMIN0000000001');
  await user.type(screen.getByLabelText('Secret Access Key'), 'r44WizardSecretNotReal12345');
  await user.type(screen.getByLabelText('Confirm Secret Access Key'), 'r44WizardSecretNotReal12345');
  await user.click(await next());
  await user.click(await next());
  await user.click(await screen.findByRole('button', { name: 'Save and Start' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/setup').length).toBeGreaterThan(0), SLOW);
  const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' }, SLOW);
  await user.click(within(dialog).getByRole('checkbox'));
  await user.click(within(dialog).getByRole('button', { name: 'Apply Change' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/setup').slice(-1)[0]?.headers[HEADER]).toBe(ALL), SLOW);
  expect(screen.queryByText(/now points to another place/)).toBeNull();
});

test('after an in-page admin sign-in, Add Backend opens the tick dialog too (no reload)', async () => {
  window.history.replaceState(null, '', `${settingsHref({ page: 'backends' })}?ui=next`);
  const user = userEvent.setup();
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
  await user.type(await screen.findByLabelText('Admin Password', {}, SLOW), 'testpass');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  await user.click(await screen.findByRole('button', { name: 'Add Backend…' }, SLOW));
  const form = await screen.findByRole('dialog', { name: 'Add Backend' });
  await user.type(within(form).getByRole('textbox', { name: 'Name' }), 'local-disk');
  await user.type(within(form).getByRole('textbox', { name: 'Data Directory' }), '/srv/data');
  await user.click(within(form).getByRole('button', { name: 'Add Backend' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Apply the Change?' }, SLOW);
  await user.click(within(ask).getByRole('checkbox'));
  await user.click(within(ask).getByRole('button', { name: 'Apply Change' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/backends').slice(-1)[0]?.headers[HEADER]).toBe(ALL), SLOW);
});

test('after an in-page admin sign-in, a request that finds the session gone asks to sign in again over the page', async () => {
  const user = userEvent.setup();
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
  await signInInTheGate(user);
  // The prompt is a lazy chunk: ask until it has registered.
  await waitFor(() => {
    void requestRelogin();
    expect(screen.getByRole('dialog', { name: 'Session Expired' })).toBeInTheDocument();
  }, SLOW);
});
