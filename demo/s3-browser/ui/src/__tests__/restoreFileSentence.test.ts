import { describe, expect, test } from 'vitest';
import { ImportBackupError, restoreFileSentence } from '../adminApi';

describe('restoreFileSentence', () => {
  test('a file that is not a zip gets one plain sentence, in both interfaces', () => {
    const e = new ImportBackupError(400, { error: 'import_failed', stage: 'parse_zip', context: 'archive', detail: 'not a valid zip: invalid Zip archive: Could not find EOCD' });
    expect(restoreFileSentence(e)).toBe('This file is not a backup zip.');
  });

  test('any other refusal keeps its own text', () => {
    expect(restoreFileSentence(new ImportBackupError(400, { stage: 'parse_zip', context: 'archive', detail: 'archive has 99999 entries (cap 1000) — refusing' }))).toBeNull();
    expect(restoreFileSentence(new ImportBackupError(409, { stage: 'restore_iam', detail: 'x' }))).toBeNull();
    expect(restoreFileSentence(new Error('network down'))).toBeNull();
  });
});
