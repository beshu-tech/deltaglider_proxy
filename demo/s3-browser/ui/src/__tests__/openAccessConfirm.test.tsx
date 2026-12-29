// A config change that gives requests with no key more access: one tick that names the effect, then the same write goes again with its token.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { removeBootstrapCredentials } from '../adminApi';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import SetupWizard from '../components/SetupWizard';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { withStorageConfirm } from '../confirmBroker';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import { ImportSettingsDialog } from '../next/SystemYamlDialogs';
import type { OpenAccessChange } from '../openAccess';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const HEADER = 'x-dgp-confirm-open-access';
const OPEN: OpenAccessChange = { token: 'open', level: 'open', before: 'closed', after: 'open' };
const OPEN_TEXT = /Anyone who can reach this proxy can read, write and delete every object, and create and delete buckets\. No key is needed/;
const PUBLIC: OpenAccessChange = { token: 'public@0123456789abcdef', before: 'closed', after: 'closed', public: [{ bucket: 'releases', prefix: 'pub/' }] };
const PUBLIC_TEXT = /Anyone who can reach this proxy can read and list the objects under pub\/ in bucket releases\. No key is needed/;

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
});
afterEach(() => vi.unstubAllGlobals());

describe('the hosts', () => {
  const REFUSED = { applied: false, error: 'refused', open_access: OPEN };
  const sender = () => vi.fn(async (c: { openAccess?: string } | undefined) => (c?.openAccess === 'open' ? { applied: true } : REFUSED));

  test('classic: Apply waits for the tick, then the write goes again with the token', async () => {
    renderWithQuery(<StorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('dialog');
    expect(within(dialog).getByText('Access without a key')).toBeInTheDocument();
    const apply = within(dialog).getByRole('button', { name: 'Apply' });
    expect(apply).toBeDisabled();
    await userEvent.setup().click(within(dialog).getByRole('checkbox', { name: OPEN_TEXT }));
    await userEvent.setup().click(apply);
    expect(await done).toEqual({ applied: true });
    expect(send.mock.calls.map((c) => c[0])).toEqual([undefined, { openAccess: 'open', downgrades: [] }]);
  });

  test('next: Apply Change waits for the tick, then the write goes again with the token', async () => {
    renderWithQuery(<NextStorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    expect(within(dialog).getByText('Access Without a Key')).toBeInTheDocument();
    const apply = within(dialog).getByRole('button', { name: 'Apply Change' });
    expect(apply).toBeDisabled();
    const user = userEvent.setup();
    await user.click(within(dialog).getByRole('checkbox', { name: OPEN_TEXT }));
    expect(apply).toBeEnabled();
    await user.click(apply);
    expect(await done).toEqual({ applied: true });
    expect(send.mock.calls[1][0]).toEqual({ openAccess: 'open', downgrades: [] });
  });

  test('next: Enter after the tick does not apply; only a press on Apply Change does', async () => {
    renderWithQuery(<NextStorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    const user = userEvent.setup();
    const tick = within(dialog).getByRole('checkbox', { name: OPEN_TEXT });
    await user.click(tick);
    expect(tick).toBeChecked();
    await user.keyboard('{Enter}');
    expect(screen.getByRole('alertdialog', { name: 'Apply the Change?' })).toBeInTheDocument();
    expect(send).toHaveBeenCalledTimes(1);
    await user.click(within(dialog).getByRole('button', { name: 'Apply Change' }));
    expect(await done).toEqual({ applied: true });
    expect(send).toHaveBeenCalledTimes(2);
  });

  test('next: Cancel sends nothing more', async () => {
    renderWithQuery(<NextStorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await userEvent.setup().click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(await done).toBe(REFUSED);
    expect(send).toHaveBeenCalledTimes(1);
  });
});

test('bootstrap removal: the 409 that names open access asks, and the DELETE goes again with the token', async () => {
  http.on('DELETE', '/_/api/admin/config/bootstrap-credentials', (req) => () =>
    req.headers[HEADER] === 'open' ? json({ removed: true, warnings: [] }) : json({ error: 'conflict', message: 'refused', open_access: OPEN }, 409));
  renderWithQuery(<NextStorageConfirmHost />);
  const done = withStorageConfirm((c) => removeBootstrapCredentials(c));
  const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
  const user = userEvent.setup();
  await user.click(within(dialog).getByRole('checkbox', { name: OPEN_TEXT }));
  await user.click(within(dialog).getByRole('button', { name: 'Apply Change' }));
  expect(await done).toEqual({ removed: true, warnings: [] });
  expect(http.callsTo('DELETE', '/_/api/admin/config/bootstrap-credentials').map((c) => c.headers[HEADER])).toEqual([undefined, 'open']);
});

/** The server: only the exact token confirms. */
function judge(token: string, change: OpenAccessChange, onOk: () => Response, status = 422) {
  return (req: { headers: Record<string, string> }) => () =>
    req.headers[HEADER] === token ? onOk() : json({ ok: false, applied: false, warnings: [], error: 'refused', open_access: change }, status);
}

const YAML = 'storage:\n  buckets:\n    releases:\n      public_prefixes: [pub/]';

describe('the YAML import dialogs', () => {
  test('next: the check lists the effect; Confirm needs the tick; the apply sends the token', async () => {
    http.on('POST', '/_/api/admin/config/validate', judge(PUBLIC.token, PUBLIC, () => json({ ok: true, warnings: [] })));
    http.on('POST', '/_/api/admin/config/apply', judge(PUBLIC.token, PUBLIC, () => json({ applied: true, warnings: [], requires_restart: false })));
    const onDone = vi.fn();
    renderWithQuery(<ImportSettingsDialog onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={onDone} />);
    const user = userEvent.setup();
    fireEvent.change(await screen.findByRole('textbox', { name: 'Settings YAML' }), { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Check YAML' }));
    expect(await screen.findByText('Access Without a Key')).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/X-DGP|x-dgp|--confirm/);
    const confirm = screen.getByRole('button', { name: 'Confirm and Check Again' });
    expect(confirm).toBeDisabled();
    await user.click(screen.getByRole('checkbox', { name: PUBLIC_TEXT }));
    await user.click(confirm);
    await user.click(await screen.findByRole('button', { name: 'Apply and Save' }));
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    expect(http.callsTo('POST', '/_/api/admin/config/validate').map((c) => c.headers[HEADER])).toEqual([undefined, PUBLIC.token]);
    expect(http.callsTo('POST', '/_/api/admin/config/apply')[0].headers[HEADER]).toBe(PUBLIC.token);
  });

  test('classic: the same tick, the same token on the check and on the apply', async () => {
    http.on('POST', '/_/api/admin/config/validate', judge(PUBLIC.token, PUBLIC, () => json({ ok: true, warnings: [] })));
    http.on('POST', '/_/api/admin/config/apply', judge(PUBLIC.token, PUBLIC, () => json({ applied: true, persisted: true, warnings: [], requires_restart: false })));
    renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
    const user = userEvent.setup();
    fireEvent.change(await screen.findByRole('textbox', { name: 'YAML to import' }), { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Validate' }));
    expect(await screen.findByText('Access without a key')).toBeInTheDocument();
    const confirm = screen.getByRole('button', { name: 'Confirm and Validate Again' });
    expect(confirm).toBeDisabled();
    await user.click(screen.getByRole('checkbox', { name: PUBLIC_TEXT }));
    await user.click(confirm);
    await screen.findByText('YAML is valid');
    await user.click(screen.getByRole('button', { name: 'Apply and Persist' }));
    await screen.findByText('Config applied');
    expect(http.callsTo('POST', '/_/api/admin/config/apply')[0].headers[HEADER]).toBe(PUBLIC.token);
  });
});

test('setup: the review names the public bucket; Save asks the host first and sends the token with its one apply', async () => {
  const change: OpenAccessChange = { token: 'public@feedfacefeedface', before: 'closed', after: 'closed', public: [{ bucket: 'downloads', prefix: '' }] };
  http.on('GET', '/_/api/admin/config', json({
    backends: [], default_backend: null,
    env_overrides: [
      { env: 'DGP_BE_TYPE', yaml_path: 'storage.backends[default].type', secret: false, value: 'filesystem', active: true },
      { env: 'DGP_ACCESS_KEY_ID', yaml_path: 'access.access_key_id', secret: true, active: true },
      { env: 'DGP_SECRET_ACCESS_KEY', yaml_path: 'access.secret_access_key', secret: true, active: true },
    ],
  }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
  const ok = { persisted: false, requires_restart: false, changes: [], bootstrap_keys_sign: true };
  // A setup dry run that waits only for the tick answers 200.
  http.on('POST', '/_/api/admin/config/setup/validate', judge(change.token, change, () => json({ ok: true, ...ok }), 200));
  http.on('POST', '/_/api/admin/config/setup', judge(change.token, change, () => json({ applied: true, persisted: true, requires_restart: false, warnings: [], changes: [] })));
  const onComplete = vi.fn();
  const user = userEvent.setup();
  renderWithQuery(<><SetupWizard onComplete={onComplete} onCancel={() => {}} /><StorageConfirmHost /></>);
  for (let i = 0; i < 4; i++) {
    const next = await screen.findByRole('button', { name: /Next/ });
    await waitFor(() => expect(next).toBeEnabled());
    await user.click(next);
  }
  expect(await screen.findByText(/Apply asks you to tick this change\. Anyone who can reach this proxy can read and list every object in bucket downloads/)).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: /Save and start/ }));
  const dialog = await screen.findByRole('dialog');
  const apply = within(dialog).getByRole('button', { name: 'Apply' });
  expect(apply).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: /every object in bucket downloads/ }));
  await user.click(apply);
  await waitFor(() => expect(onComplete).toHaveBeenCalled());
  // R51-3: the tick is asked from the review's refusal, so the one apply request carries the token (no 422 in the console).
  expect(http.callsTo('POST', '/_/api/admin/config/setup').map((c) => c.headers[HEADER])).toEqual([change.token]);
});

test.each([422, 200])('setup: a dry-run tick refusal at %i gets the plain sentence when the tick of Save and Start is cancelled', async (status) => {
  const change: OpenAccessChange = { token: 'public@feedfacefeedface', before: 'closed', after: 'closed', public: [{ bucket: 'downloads', prefix: '' }] };
  http.on('GET', '/_/api/admin/config', json({
    backends: [], default_backend: null,
    env_overrides: [
      { env: 'DGP_BE_TYPE', yaml_path: 'storage.backends[default].type', secret: false, value: 'filesystem', active: true },
      { env: 'DGP_ACCESS_KEY_ID', yaml_path: 'access.access_key_id', secret: true, active: true },
      { env: 'DGP_SECRET_ACCESS_KEY', yaml_path: 'access.secret_access_key', secret: true, active: true },
    ],
  }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
  const ok = { persisted: false, requires_restart: false, changes: [], bootstrap_keys_sign: true };
  http.on('POST', '/_/api/admin/config/setup/validate', (req: { headers: Record<string, string> }) => () =>
    req.headers[HEADER] === change.token ? json({ ok: true, ...ok }) : json({ applied: false, warnings: [], error: 'config refused: raw server words', open_access: change, ...ok }, status));
  http.on('POST', '/_/api/admin/config/setup', judge(change.token, change, () => json({ applied: true, persisted: true, requires_restart: false, warnings: [], changes: [] })));
  const user = userEvent.setup();
  renderWithQuery(<><SetupWizard onComplete={vi.fn()} onCancel={() => {}} /><StorageConfirmHost /></>);
  for (let i = 0; i < 4; i++) {
    const next = await screen.findByRole('button', { name: /Next/ });
    await waitFor(() => expect(next).toBeEnabled());
    await user.click(next);
  }
  await screen.findByText(/Apply asks you to tick this change/);
  await user.click(screen.getByRole('button', { name: /Save and start/ }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(document.body.textContent).not.toMatch(/raw server words/);
});
