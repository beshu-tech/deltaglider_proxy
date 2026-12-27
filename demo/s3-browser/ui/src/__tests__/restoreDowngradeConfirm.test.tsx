// A backup restore that only an encryption downgrade refuses: the host asks once, a tick sends the restore again, Cancel restores nothing.
import { act, renderHook, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { EncryptionDowngrade } from '../encryptionDowngrade';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

vi.mock('../queries/config', () => ({
  useIamMode: () => ({ iamMode: 'gui', readOnly: false, loadError: null }),
}));

import { StorageConfirmHost } from '../components/StorageConfirmHost';
import { RESTORE_DOWNGRADE_NOT_CONFIRMED } from '../adminApi';
import { useBackupImportExport } from '../hooks/useBackupImportExport';
import { Modal } from '../components/Modal';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import { RestoreBackupDialog } from '../next/SystemYamlDialogs';
import { message } from '../toast';

const HEADER = 'x-dgp-confirm-encryption-downgrade';
const BACKUP = '/_/api/admin/backup';
const DOWN: EncryptionDowngrade = { subject: 'releases', token: 'releases', kind: 'bucket', name: 'releases', before: 'aes256-gcm-proxy' };
const DOWN_TEXT = /New objects in bucket releases will be stored without encryption/;
const RESULT = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };
const file = new File(['zip'], 'dgp-backup.zip', { type: 'application/zip' });

/** The server refuses until the request confirms the downgrade of `releases`. */
function refusesTheDowngrade() {
  http.on('POST', BACKUP, (req) => () =>
    req.headers[HEADER] === 'releases'
      ? json(RESULT)
      : json({ error: 'apply_config_yaml: config.yaml: refused', stage: 'apply_config_yaml', upstream_status: 422, encryption_downgrades: [DOWN] }, 422),
  );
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
  test('the downgrade is ticked in the host once, then the restore goes again with it', async () => {
    refusesTheDowngrade();
    renderWithQuery(<StorageConfirmHost />);
    const { result } = renderHook(() => useBackupImportExport());
    let done!: Promise<void>;
    act(() => {
      done = result.current.runBackupImport(file, 'full', 'replace');
    });
    const user = userEvent.setup();
    const dialog = await screen.findByRole('dialog');
    const apply = within(dialog).getByRole('button', { name: 'Apply' });
    expect(apply).toBeDisabled();
    await user.click(within(dialog).getByRole('checkbox', { name: DOWN_TEXT }));
    await user.click(apply);
    await act(() => done);
    expect(sent()).toEqual([undefined, 'releases']);
    expect(modal.success).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  test('Cancel restores nothing, asks no second time, and says why', async () => {
    refusesTheDowngrade();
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
    expect(toast.info).toHaveBeenCalledWith(RESTORE_DOWNGRADE_NOT_CONFIRMED, 8);
    expect(toast.error).not.toHaveBeenCalled();
    expect(screen.queryByRole('dialog')).toBeNull();
  });
});

describe('next restore', () => {
  test('the downgrade is ticked in the host once, then the restore goes again with it', async () => {
    refusesTheDowngrade();
    const onDone = vi.fn();
    renderWithQuery(<><RestoreBackupDialog file={file} onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={onDone} /><NextStorageConfirmHost /></>);
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'Restore Backup' }));
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await user.click(within(dialog).getByRole('checkbox', { name: DOWN_TEXT }));
    await user.click(within(dialog).getByRole('button', { name: 'Apply Change' }));
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(1));
    expect(sent()).toEqual([undefined, 'releases']);
  });

  test('Cancel restores nothing and says why', async () => {
    refusesTheDowngrade();
    const onDone = vi.fn();
    renderWithQuery(<><RestoreBackupDialog file={file} onClose={vi.fn()} onSessionExpired={vi.fn()} onDone={onDone} /><NextStorageConfirmHost /></>);
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'Restore Backup' }));
    const dialog = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    expect(await screen.findByText(RESTORE_DOWNGRADE_NOT_CONFIRMED)).toBeInTheDocument();
    expect(sent()).toEqual([undefined]);
    expect(onDone).not.toHaveBeenCalled();
  });
});
