// A backup restore that moves where stored objects are served: the rows go through the host, round after round, and a cancel restores nothing.
import { act, renderHook, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { StorageChange } from '../storageChange';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

vi.mock('../queries/config', () => ({
  useIamMode: () => ({ iamMode: 'gui', readOnly: false, loadError: null }),
}));

import { StorageConfirmHost } from '../components/StorageConfirmHost';
import { CHOOSE_A_ZIP, NOT_A_BACKUP, RESTORE_NOT_CONFIRMED } from '../adminApi';
import { useBackupImportExport } from '../hooks/useBackupImportExport';
import { Modal } from '../components/Modal';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import { RestoreBackupDialog } from '../next/SystemYamlDialogs';
import { message } from '../toast';

const HEADER = 'x-dgp-confirm-storage-change';
const BACKUP = '/_/api/admin/backup';
const MOVE: StorageChange = { class: 'bucket', subject: "bucket 'releases'", token: 'bucket:releases', covers: [], before: "backend 'hetzner-fsn1'", after: "backend 'local-disk'", confirmed: false };
const GONE: StorageChange = { class: 'backend', subject: "backend 'aws-dr'", token: 'backend:aws-dr', covers: ["bucket 'db-archive'"], before: 'filesystem /d', after: 'is removed', confirmed: false };
const MOVE_TEXT = /Bucket 'releases' now maps to backend 'local-disk'/;
const GONE_TEXT = /Backend 'aws-dr' is removed/;
const refused = (rows: StorageChange[], all: string) =>
  json({ error: 'apply_config_yaml: config.yaml: refused', stage: 'apply_config_yaml', upstream_status: 422, storage_changes: rows, storage_confirm_all: all }, 422);
const RESULT = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
const file = new File(['zip'], 'dgp-backup.zip', { type: 'application/zip' });

/** The server: no header lists MOVE (all@d1); all@d1 lists GONE (the config changed: all@d2); all@d2 restores. */
function twoRounds() {
  http.on('POST', BACKUP, (req) => () => {
    const h = req.headers[HEADER];
    if (h === 'all@d2') return json(RESULT);
    return h === 'all@d1' ? refused([GONE], 'all@d2') : refused([MOVE], 'all@d1');
  });
}
const sent = () => http.callsTo('POST', BACKUP).map((c) => c.headers[HEADER]);

let http: ReturnType<typeof mockFetch>;
const toast = {} as { error: ReturnType<typeof vi.spyOn>; info: ReturnType<typeof vi.spyOn> };
const modal = {} as { success: ReturnType<typeof vi.spyOn> };
beforeEach(() => {
  http = mockFetch();
  toast.error = vi.spyOn(message, 'error').mockImplementation(() => undefined as never);
  toast.info = vi.spyOn(message, 'info').mockImplementation(() => undefined as never);
  modal.success = vi.spyOn(Modal, 'success').mockImplementation(() => undefined as never);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('classic restore', () => {
  test('each round of rows is ticked in the host, then the restore goes again with that all@', async () => {
    twoRounds();
    renderWithQuery(<StorageConfirmHost />);
    const { result } = renderHook(() => useBackupImportExport());
    let done!: Promise<void>;
    act(() => {
      done = result.current.runBackupImport(file, 'full', 'replace');
    });
    const user = userEvent.setup();
    for (const row of [MOVE_TEXT, GONE_TEXT]) {
      const dialog = await screen.findByRole('dialog');
      await user.click(within(dialog).getByRole('checkbox', { name: row }));
      await user.click(within(dialog).getByRole('button', { name: 'Apply' }));
      await waitFor(() => expect(within(dialog).queryByRole('checkbox', { name: row })).toBeNull());
    }
    await act(() => done);
    expect(sent()).toEqual([undefined, 'all@d1', 'all@d2']);
    expect(modal.success).toHaveBeenCalledTimes(1);
    expect(toast.error).not.toHaveBeenCalled();
  });

  test('Cancel restores nothing and says so', async () => {
    twoRounds();
    renderWithQuery(<StorageConfirmHost />);
    const { result } = renderHook(() => useBackupImportExport());
    let done!: Promise<void>;
    act(() => {
      done = result.current.runBackupImport(file, 'full', 'replace');
    });
    const dialog = await screen.findByRole('dialog');
    await userEvent.setup().click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await act(() => done);
    expect(sent()).toEqual([undefined]);
    // R26-1: the user's own cancel is a neutral notice, never an error toast.
    expect(toast.info).toHaveBeenCalledWith(RESTORE_NOT_CONFIRMED, 8);
    expect(toast.error).not.toHaveBeenCalled();
    expect(modal.success).not.toHaveBeenCalled();
  });
});

describe('next restore', () => {
  test('each round of rows is ticked in the host, then the restore goes again with that all@', async () => {
    twoRounds();
    const onDone = vi.fn();
    renderWithQuery(<><RestoreBackupDialog file={file} onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={onDone} /><NextStorageConfirmHost /></>);
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'Restore Backup' }));
    for (const row of [MOVE_TEXT, GONE_TEXT]) {
      const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
      await user.click(within(dialog).getByRole('checkbox', { name: row }));
      await user.click(within(dialog).getByRole('button', { name: 'Apply Change' }));
      await waitFor(() => expect(screen.queryByRole('checkbox', { name: row })).toBeNull());
    }
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    expect(sent()).toEqual([undefined, 'all@d1', 'all@d2']);
  });

  test('Cancel restores nothing and says so', async () => {
    twoRounds();
    const onDone = vi.fn();
    renderWithQuery(<><RestoreBackupDialog file={file} onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={onDone} /><NextStorageConfirmHost /></>);
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'Restore Backup' }));
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    // R25-4: the user's own cancel is a plain notice, not red error text and not an alert.
    const note = await screen.findByText(RESTORE_NOT_CONFIRMED);
    expect(note).not.toHaveClass('kit-dialog__error');
    expect(note.closest('[role="alert"]')).toBeNull();
    expect(sent()).toEqual([undefined]);
    expect(onDone).not.toHaveBeenCalled();
  });
});

// R25-2: a text file, or a zip under another name, got the parser's own text.
describe('a file that is not a backup', () => {
  const text = new File(['hello not a backup\n'], 'notes.txt', { type: 'text/plain' });

  test('classic: one toast with the plain sentence, and no request', async () => {
    const { result } = renderHook(() => useBackupImportExport());
    await act(() => result.current.runBackupImport(text, 'iam-only', 'replace'));
    expect(toast.error).toHaveBeenCalledTimes(1);
    expect(toast.error).toHaveBeenCalledWith(CHOOSE_A_ZIP, 8);
    expect(sent()).toEqual([]);
  });

  test('next: the same sentence in the dialog, and no request', async () => {
    renderWithQuery(<RestoreBackupDialog file={text} onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={vi.fn()} />);
    await userEvent.setup().click(screen.getByRole('button', { name: 'Restore Backup' }));
    expect(await screen.findByText(CHOOSE_A_ZIP)).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/Unexpected token|not valid JSON/);
    expect(sent()).toEqual([]);
  });
});

// R26-3: a real backup under another name is a zip; only its name is wrong, and a `.zip` that holds no backup keeps the other sentence.
describe('the name of the file decides the sentence', () => {
  const renamed = new File(['PK'], 'dgp-backup.bin', { type: '' });
  const fake = new File(['not a zip'], 'notes.zip', { type: 'application/zip' });
  const notZip = () => http.on('POST', BACKUP, json({ error: 'import_failed', stage: 'parse_zip', context: 'archive', detail: 'not a valid zip: invalid Zip archive' }, 400));

  test.each([
    ['classic, renamed backup', renamed, CHOOSE_A_ZIP],
    ['classic, a .zip that is no backup', fake, NOT_A_BACKUP],
  ])('%s', async (_name, f, sentence) => {
    if (f === fake) notZip();
    const { result } = renderHook(() => useBackupImportExport());
    await act(() => result.current.runBackupImport(f, 'full', 'replace'));
    expect(toast.error).toHaveBeenCalledWith(sentence, 8);
  });

  test.each([
    ['next, renamed backup', renamed, CHOOSE_A_ZIP],
    ['next, a .zip that is no backup', fake, NOT_A_BACKUP],
  ])('%s', async (_name, f, sentence) => {
    if (f === fake) notZip();
    renderWithQuery(<RestoreBackupDialog file={f} onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={vi.fn()} />);
    await userEvent.setup().click(screen.getByRole('button', { name: 'Restore Backup' }));
    expect(await screen.findByText(sentence)).toBeInTheDocument();
  });
});
