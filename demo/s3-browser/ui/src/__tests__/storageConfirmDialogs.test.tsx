// A config change that moves where stored objects are served: every row needs a tick, then the same write goes again with all@.
import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import SetupWizard from '../components/SetupWizard';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { withStorageConfirm } from '../confirmBroker';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import { ImportSettingsDialog } from '../next/SystemYamlDialogs';
import type { StorageChange } from '../storageChange';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { message } from '../toast';

const HEADER = 'x-dgp-confirm-storage-change';
const MOVE: StorageChange = { class: 'bucket', subject: "bucket 'releases'", token: 'bucket:releases', covers: [], before: "backend 'hetzner-fsn1'", after: "backend 'local-disk'", confirmed: false };
const GONE: StorageChange = { class: 'backend', subject: "backend 'aws-dr'", token: 'backend:aws-dr', covers: ["bucket 'db-archive'"], before: 'filesystem /d', after: 'is removed', confirmed: false };
const ROWS = [MOVE, GONE];
const ALL = 'all@d1';
const refusal = (extra: Record<string, unknown> = {}, status = 422) => json({ ok: false, applied: false, warnings: [], error: 'refused', storage_changes: ROWS, storage_confirm_all: ALL, ...extra }, status);
/** A setup dry run that waits only for a tick answers 200. */
const TICK_DRY_RUN = 200;

/** What the server judges: only `all@d1` confirms the rows. */
function judge(onOk: () => Response, status = 422) {
  return (req: { headers: Record<string, string> }) => () => (req.headers[HEADER] === ALL ? onOk() : refusal({}, status));
}

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
});
afterEach(() => vi.unstubAllGlobals());

const YAML = 'storage:\n  buckets:\n    releases:\n      backend: local-disk';
const MOVE_TEXT = /Bucket 'releases' now maps to backend 'local-disk'/;
const GONE_TEXT = /Backend 'aws-dr' is removed/;

describe('the YAML import dialogs', () => {
  test('next: Stored Objects Not Served lists each row; the confirm needs every tick and sends all@; the apply sends it again', async () => {
    http.on('POST', '/_/api/admin/config/validate', judge(() => json({ ok: true, warnings: [] })));
    http.on('POST', '/_/api/admin/config/apply', judge(() => json({ applied: true, warnings: [], requires_restart: false })));
    const onDone = vi.fn();
    renderWithQuery(<ImportSettingsDialog onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={onDone} />);
    const user = userEvent.setup();
    fireEvent.change(await screen.findByRole('textbox', { name: 'Settings YAML' }), { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Check YAML' }));
    expect(await screen.findByText('Stored Objects Not Served')).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/X-DGP|--confirm/);
    const confirm = screen.getByRole('button', { name: 'Confirm and Check Again' });
    expect(confirm).toBeDisabled();
    await user.click(screen.getByRole('checkbox', { name: MOVE_TEXT }));
    expect(confirm).toBeDisabled();
    await user.click(screen.getByRole('checkbox', { name: GONE_TEXT }));
    expect(confirm).toBeEnabled();
    await user.click(confirm);
    await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/validate')).toHaveLength(2));
    expect(http.callsTo('POST', '/_/api/admin/config/validate')[0].headers[HEADER]).toBeUndefined();
    expect(http.callsTo('POST', '/_/api/admin/config/validate')[1].headers[HEADER]).toBe(ALL);
    await user.click(await screen.findByRole('button', { name: 'Apply and Save' }));
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    const apply = http.callsTo('POST', '/_/api/admin/config/apply')[0];
    expect(apply.headers[HEADER]).toBe(ALL);
    expect(apply.body).toEqual({ yaml: YAML });
  });

  test('next: a change of the text clears the rows and the ticks', async () => {
    http.on('POST', '/_/api/admin/config/validate', judge(() => json({ ok: true, warnings: [] })));
    renderWithQuery(<ImportSettingsDialog onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={vi.fn()} />);
    const user = userEvent.setup();
    const box = await screen.findByRole('textbox', { name: 'Settings YAML' });
    fireEvent.change(box, { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Check YAML' }));
    await user.click(await screen.findByRole('checkbox', { name: MOVE_TEXT }));
    fireEvent.change(box, { target: { value: `${YAML}\n` } });
    expect(screen.queryByRole('checkbox')).toBeNull();
    await user.click(screen.getByRole('button', { name: 'Check YAML' }));
    expect(http.callsTo('POST', '/_/api/admin/config/validate')[1].headers[HEADER]).toBeUndefined();
  });

  test('classic: the same rows, the same ticks, the same all@ on the check and on the apply', async () => {
    http.on('POST', '/_/api/admin/config/validate', judge(() => json({ ok: true, warnings: [] })));
    http.on('POST', '/_/api/admin/config/apply', judge(() => json({ applied: true, persisted: true, warnings: [], requires_restart: false })));
    renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
    const user = userEvent.setup();
    const box = await screen.findByRole('textbox', { name: 'YAML to import' });
    fireEvent.change(box, { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Validate' }));
    expect(await screen.findByText('Stored Objects Not Served')).toBeInTheDocument();
    expect(screen.queryByText('Validation error')).toBeNull();
    const confirm = screen.getByRole('button', { name: 'Confirm and Validate Again' });
    expect(confirm).toBeDisabled();
    await user.click(screen.getByRole('checkbox', { name: MOVE_TEXT }));
    expect(confirm).toBeDisabled();
    await user.click(screen.getByRole('checkbox', { name: GONE_TEXT }));
    await user.click(confirm);
    await screen.findByText('YAML is valid');
    expect(http.callsTo('POST', '/_/api/admin/config/validate')[1].headers[HEADER]).toBe(ALL);
    await user.click(screen.getByRole('button', { name: 'Apply and Persist' }));
    await screen.findByText('Config applied');
    expect(http.callsTo('POST', '/_/api/admin/config/apply')[0].headers[HEADER]).toBe(ALL);
  });

  test('classic: an edit of the text clears the ticks', async () => {
    http.on('POST', '/_/api/admin/config/validate', judge(() => json({ ok: true, warnings: [] })));
    renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
    const user = userEvent.setup();
    const box = await screen.findByRole('textbox', { name: 'YAML to import' });
    fireEvent.change(box, { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Validate' }));
    await user.click(await screen.findByRole('checkbox', { name: MOVE_TEXT }));
    fireEvent.change(box, { target: { value: `${YAML}\n` } });
    expect(screen.queryByRole('checkbox')).toBeNull();
  });
});

describe('the hosts', () => {
  const REFUSED = { applied: false, error: 'refused', storage_changes: ROWS, storage_confirm_all: ALL };
  const sender = () => vi.fn(async (c: { storageAll?: string } | undefined) => (c?.storageAll === ALL ? { applied: true } : REFUSED));

  test('classic: Apply waits for every tick, then the write goes again with all@', async () => {
    renderWithQuery(<StorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('dialog');
    const apply = within(dialog).getByRole('button', { name: 'Apply' });
    expect(apply).toBeDisabled();
    const user = userEvent.setup();
    await user.click(within(dialog).getByRole('checkbox', { name: MOVE_TEXT }));
    expect(apply).toBeDisabled();
    await user.click(within(dialog).getByRole('checkbox', { name: GONE_TEXT }));
    await user.click(apply);
    expect(await done).toEqual({ applied: true });
    expect(send).toHaveBeenCalledTimes(2);
    expect(send.mock.calls[1][0]).toEqual({ storageAll: ALL, downgrades: [] });
  });

  test('classic: Cancel answers the refusal and sends nothing more', async () => {
    renderWithQuery(<StorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('dialog');
    await userEvent.setup().click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(await done).toBe(REFUSED);
    expect(send).toHaveBeenCalledTimes(1);
  });

  test('next: Apply Change waits for every tick, then the write goes again with all@', async () => {
    renderWithQuery(<NextStorageConfirmHost />);
    const send = sender();
    const done = withStorageConfirm(send);
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    expect(within(dialog).getByText('Stored Objects Not Served')).toBeInTheDocument();
    const apply = within(dialog).getByRole('button', { name: 'Apply Change' });
    expect(apply).toBeDisabled();
    const user = userEvent.setup();
    await user.click(within(dialog).getByRole('checkbox', { name: MOVE_TEXT }));
    expect(apply).toBeDisabled();
    await user.click(within(dialog).getByRole('checkbox', { name: GONE_TEXT }));
    await user.click(apply);
    expect(await done).toEqual({ applied: true });
    expect(send.mock.calls[1][0]).toEqual({ storageAll: ALL, downgrades: [] });
  });
});

function setupConfig() {
  http.on('GET', '/_/api/admin/config', json({
    backends: [], default_backend: null,
    env_overrides: [
      { env: 'DGP_BE_TYPE', yaml_path: 'storage.backends[default].type', secret: false, value: 'filesystem', active: true },
      { env: 'DGP_ACCESS_KEY_ID', yaml_path: 'access.access_key_id', secret: true, active: true },
      { env: 'DGP_SECRET_ACCESS_KEY', yaml_path: 'access.secret_access_key', secret: true, active: true },
    ],
  }));
  for (const s of ['admission', 'access', 'storage', 'advanced']) http.on('GET', `/_/api/admin/config/section/${s}`, json({}));
}

async function toReview(onComplete: () => void) {
  const user = userEvent.setup();
  renderWithQuery(<><SetupWizard onComplete={onComplete} onCancel={() => {}} /><StorageConfirmHost /></>);
  for (let i = 0; i < 4; i++) {
    const next = await screen.findByRole('button', { name: /Next/ });
    await waitFor(() => expect(next).toBeEnabled());
    await user.click(next);
  }
  return user;
}

const SETUP_OK = { persisted: false, requires_restart: false, changes: [], bootstrap_keys_sign: true };

test('setup: the review lists the rows; Save asks the host first and sends the setup with all@', async () => {
  setupConfig();
  // The dry run refused only for rows runs again with all@ (nothing applies), so the other checks run before "ready".
  http.on('POST', '/_/api/admin/config/setup/validate', judge(() => json({ ok: true, ...SETUP_OK }), TICK_DRY_RUN));
  http.on('POST', '/_/api/admin/config/setup', judge(() => json({ applied: true, persisted: true, requires_restart: false, warnings: [], changes: [] })));
  const onComplete = vi.fn();
  const user = await toReview(onComplete);
  const list = await screen.findByRole('list', { name: 'Stored Objects Not Served' });
  expect(list).toHaveTextContent(MOVE_TEXT);
  await user.click(screen.getByRole('button', { name: /Save and start/ }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('checkbox', { name: MOVE_TEXT }));
  await user.click(within(dialog).getByRole('checkbox', { name: GONE_TEXT }));
  await user.click(within(dialog).getByRole('button', { name: 'Apply' }));
  await waitFor(() => expect(onComplete).toHaveBeenCalled());
  const sent = http.callsTo('POST', '/_/api/admin/config/setup');
  // R51-3: the ticks are asked from the review's refusal, so the one apply request carries all@.
  expect(sent.map((c) => c.headers[HEADER])).toEqual([ALL]);
  expect(http.callsTo('POST', '/_/api/admin/config/setup/validate').map((c) => c.headers[HEADER])).toEqual([undefined, ALL]);
});

test('setup: rows that change between the two dry runs say so, not the raw refusal', async () => {
  setupConfig();
  http.on('POST', '/_/api/admin/config/setup/validate', () => json({ applied: false, error: 'refused', storage_changes: ROWS, storage_confirm_all: 'all@other', ...SETUP_OK }, TICK_DRY_RUN));
  await toReview(() => {});
  expect(await screen.findByText(/The configuration changed while the review checked it/)).toBeInTheDocument();
  expect(screen.queryByText(/^refused$/)).toBeNull();
});

test('setup: a check that fails after the rows are confirmed shows on the review, not "ready"', async () => {
  setupConfig();
  http.on('POST', '/_/api/admin/config/setup/validate', judge(() => json({ applied: false, error: 'backend default has no atomic writes', ...SETUP_OK }, 422), TICK_DRY_RUN));
  await toReview(() => {});
  expect(await screen.findByText(/backend default has no atomic writes/)).toBeInTheDocument();
  expect(screen.queryByRole('list', { name: 'Stored Objects Not Served' })).not.toBeInTheDocument();
});

describe('a row that keeps the objects in place but loses their key', () => {
  const S1: StorageChange = { ...MOVE, before: "backend 'enc'", after: "backend 'plain'", unreadable_key_ids: ['k1'], same_storage: true };
  const DOWN = { subject: 'releases', token: 'releases', kind: 'bucket', name: 'releases', before: "aes256-gcm-proxy (key id 'k1')", served_elsewhere: true };
  const s1Refusal = () => json({ ok: false, applied: false, warnings: [], error: 'refused', storage_changes: [S1], storage_confirm_all: ALL, encryption_downgrades: [DOWN] }, 422);

  test('next: the group says Not Readable, and the downgrade points to it instead of "keep"', async () => {
    http.on('POST', '/_/api/admin/config/validate', () => s1Refusal());
    renderWithQuery(<ImportSettingsDialog onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={vi.fn()} />);
    const user = userEvent.setup();
    fireEvent.change(await screen.findByRole('textbox', { name: 'Settings YAML' }), { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Check YAML' }));
    expect(await screen.findByText('Stored Objects Not Readable')).toBeInTheDocument();
    expect(screen.getByText(/the new settings have no key to read them/)).toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: /no key for key id 'k1'/ })).toBeInTheDocument();
    expect(document.body.textContent).toMatch(/may not be readable after this change: see Stored Objects Not Readable/);
    expect(document.body.textContent).not.toMatch(/keep their encryption|not served from the new place/);
  });

  test('classic: the same title and caption', async () => {
    http.on('POST', '/_/api/admin/config/validate', () => s1Refusal());
    renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
    const user = userEvent.setup();
    fireEvent.change(await screen.findByRole('textbox', { name: 'YAML to import' }), { target: { value: YAML } });
    await user.click(screen.getByRole('button', { name: 'Validate' }));
    expect(await screen.findByText('Stored Objects Not Readable')).toBeInTheDocument();
    expect(screen.getByText(/the new settings have no key to read them/)).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/keep their encryption|not served from the new place/);
    // R26-2: the hint of the downgrade block names the title of the group on screen.
    expect(document.body.textContent).toMatch(/may not be readable after this change: see Stored Objects Not Readable/);
    expect(document.body.textContent).not.toMatch(/see Stored Objects Not Served/);
  });

  test.each([
    ['next', async () => {
      renderWithQuery(<ImportSettingsDialog onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={vi.fn()} />);
      fireEvent.change(await screen.findByRole('textbox', { name: 'Settings YAML' }), { target: { value: YAML } });
      await userEvent.setup().click(screen.getByRole('button', { name: 'Check YAML' }));
    }],
    ['classic', async () => {
      renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
      fireEvent.change(await screen.findByRole('textbox', { name: 'YAML to import' }), { target: { value: YAML } });
      await userEvent.setup().click(screen.getByRole('button', { name: 'Validate' }));
    }],
  ])('%s: a moved bucket and a lost key name the title of the group on screen', async (_ui, open) => {
    const moved = json({ ok: false, applied: false, warnings: [], error: 'refused', storage_changes: [MOVE], storage_confirm_all: ALL, encryption_downgrades: [{ ...DOWN, served_elsewhere: true }] }, 422);
    http.on('POST', '/_/api/admin/config/validate', () => moved);
    await open();
    expect(await screen.findByText('Stored Objects Not Served')).toBeInTheDocument();
    expect(document.body.textContent).toMatch(/may not be readable after this change: see Stored Objects Not Served/);
  });
});

// R26-1: closing the tick dialog of Save is a cancel, not a failure.
test('setup: closing the tick dialog of Save shows no failure and no error toast', async () => {
  setupConfig();
  const errorToast = vi.spyOn(message, 'error').mockImplementation(() => undefined as never);
  http.on('POST', '/_/api/admin/config/setup/validate', judge(() => json({ ok: true, ...SETUP_OK }), TICK_DRY_RUN));
  http.on('POST', '/_/api/admin/config/setup', () => json({ applied: false, error: 'refused', storage_changes: ROWS, storage_confirm_all: ALL, ...SETUP_OK }, 422));
  const user = await toReview(() => {});
  await user.click(await screen.findByRole('button', { name: /Save and start/ }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(errorToast).not.toHaveBeenCalled();
  expect(screen.queryByText(/^refused$|did not apply the setup/)).toBeNull();
  expect(screen.queryAllByRole('alert').map((a) => a.textContent).join('')).not.toMatch(/refused|did not apply|could not/i);
});
