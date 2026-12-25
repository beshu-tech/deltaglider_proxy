import { describe, expect, test } from 'vitest';
import { ImportBackupError, legacyBackupBody, NotABackupFile, restoreFileSentence } from '../adminApi';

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

// R25-2: a text file got the parser's own text, `Unexpected token 'h', "hello" is not valid JSON`.
describe('a file that is neither a zip nor an IAM export', () => {
  test.each([
    ['text', 'hello not a backup\n'],
    ['empty', ''],
    ['a JSON array', '[1,2]'],
    ['a JSON string', '"x"'],
    ['JSON null', 'null'],
  ])('%s is refused with the sentence that names the zip', async (_what, content) => {
    const e = await legacyBackupBody(new Blob([content])).catch((err: unknown) => err);
    expect(e).toBeInstanceOf(NotABackupFile);
    expect(restoreFileSentence(e)).toBe('Choose the .zip file from Download backup.');
    expect((e as Error).message).toBe('Choose the .zip file from Download backup.');
  });

  test('an IAM export (a JSON object) is read', async () => {
    expect(await legacyBackupBody(new Blob(['{"users":[]}']))).toEqual({ users: [] });
  });
});

test('a refused restore shows its reason with no status code (R16-2)', async () => {
  const { plainError } = await import('../plainError');
  const e = new ImportBackupError(409, { error: 'import_failed', stage: 'restore_iam', detail: 'the group Engineering is in use' });
  expect(plainError(e, 'The import failed.').text).toBe('The group Engineering is in use.');
});
