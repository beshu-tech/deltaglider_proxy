// The end of a classic restore: a restore that wrote nothing closes the dialog; any other reloads the page.
import { act, renderHook } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { Modal } from '../components/Modal';
import { useBackupImportExport } from '../hooks/useBackupImportExport';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const BASE = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0 };
const file = new File(['zip'], 'dgp-backup.zip', { type: 'application/zip' });
let success: ReturnType<typeof vi.spyOn>;
let reload: ReturnType<typeof vi.fn>;
beforeEach(() => {
  success = vi.spyOn(Modal, 'success').mockImplementation(() => undefined as never);
  reload = vi.fn();
  vi.stubGlobal('location', { ...window.location, reload });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function restoreWith(restored: { config: boolean; secrets: boolean; users: boolean }) {
  mockFetch().on('POST', '/_/api/admin/backup', json({ ...BASE, restored }));
  renderWithQuery(<div />);
  const { result } = renderHook(() => useBackupImportExport());
  await act(async () => {
    await result.current.runBackupImport(file, 'iam-only');
  });
  return success.mock.calls[0][0] as { title: string; okText: string; onOk?: () => void };
}

test('"Nothing restored" has a Close button that does not reload the page', async () => {
  const dialog = await restoreWith({ config: false, secrets: false, users: false });
  expect(dialog.title).toBe('Nothing restored');
  expect(dialog.okText).toBe('Close');
  dialog.onOk?.();
  expect(reload).not.toHaveBeenCalled();
});

test('a restore that wrote something has a Reload button that reloads the page', async () => {
  const dialog = await restoreWith({ config: false, secrets: false, users: true });
  expect(dialog.title).toBe('Backup restored');
  expect(dialog.okText).toBe('Reload');
  dialog.onOk?.();
  expect(reload).toHaveBeenCalledTimes(1);
});
