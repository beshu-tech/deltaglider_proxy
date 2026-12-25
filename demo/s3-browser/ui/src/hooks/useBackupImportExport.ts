/**
 * Full Backup export + restore for the admin System page. A picked zip opens
 * the restore-mode chooser (`restoreFile` set); a legacy JSON restores as
 * IAM-only straight away. A successful restore reloads the page so every
 * panel refetches.
 */
import { createElement, useCallback, useState } from 'react';
import { Modal } from '../components/Modal';
import { message } from '../toast';
import {
  exportBackup,
  importBackup,
  restoreFileSentence,
  ImportBackupError,
  type ImportBackupMode,
  type ImportIamMode,
  RESTORE_NOT_CONFIRMED,
} from '../adminApi';
import { withStorageConfirm } from '../confirmBroker';
import { ConfirmableRefusal } from '../errorHandling';
import { isZipFile } from '../components/admin/backupFile';
import { restoreSummaryLines } from '../components/admin/backupRestore';
import { plainError } from '../plainError';
import { downloadBlob } from '../utils';

export function useBackupImportExport() {
  const [restoreFile, setRestoreFile] = useState<File | null>(null);

  const exportFullBackup = useCallback(async () => {
    try {
      const { blob, filename } = await exportBackup();
      downloadBlob(blob, filename, () => void message.success('Full backup exported'));
    } catch (e) {
      message.error(plainError(e, 'The export failed.').text);
    }
  }, []);

  const runBackupImport = useCallback(
    async (file: File, mode: ImportBackupMode, iam: ImportIamMode = 'replace') => {
    try {
      const result = isZipFile(file)
        ? await withStorageConfirm((c) => importBackup(file, mode, iam, c))
        : await importBackup(JSON.parse(await file.text()), 'iam-only', iam);
      // The page reloads to pick up the restored state; a toast followed by
      // an immediate reload was never seen, so the outcome waits for an OK.
      Modal.success({
        title: 'Backup restored',
        content: createElement(
          'div',
          null,
          ...restoreSummaryLines(result, isZipFile(file) ? mode : 'iam-only').map((line, i) => createElement('p', { key: i, style: { margin: '0 0 8px' } }, line)),
        ),
        okText: 'Reload',
        onOk: () => window.location.reload(),
      });
    } catch (e) {
      if (e instanceof ConfirmableRefusal) {
        message.error(RESTORE_NOT_CONFIRMED, 8);
      } else if (e instanceof ImportBackupError) {
        console.error('Full backup restore failed', {
          file: { name: file.name, type: file.type, size: file.size },
          status: e.status,
          response: e.response,
        });
        message.error(restoreFileSentence(e) ?? plainError(e, 'The import failed.').text, 8);
      } else {
        console.error('Full backup restore failed before request', e);
        message.error(plainError(e, 'The import failed. The file is not valid.').text);
      }
    } finally {
      setRestoreFile(null);
    }
    },
    []
  );

  const importFullBackup = useCallback(() => {
    const input = document.createElement('input');
    input.type = 'file';
    // Accept zip (new default) AND json (pre-v0.8.4 IAM-only backups
    // still round-trip via the content-type-sniffing import handler).
    input.accept = '.zip,.json,application/zip,application/json';
    input.onchange = async () => {
      const file = input.files?.[0];
      if (!file) return;
      if (isZipFile(file)) {
        setRestoreFile(file);
      } else {
        runBackupImport(file, 'iam-only');
      }
    };
    input.click();
  }, [runBackupImport]);

  const cancelRestore = useCallback(() => setRestoreFile(null), []);

  return { restoreFile, cancelRestore, runBackupImport, exportFullBackup, importFullBackup };
}
