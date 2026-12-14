import { describe, expect, test } from 'vitest';
import {
  accessFacts,
  authModeEffect,
  authModePatch,
  bootstrapEffect,
  bootstrapErrors,
  bootstrapPatch,
  iamModeEffect,
  iamModeOptions,
  passwordErrors,
  PASSWORD_EFFECT,
  removeBootstrapText,
} from '../next/credentialsView';

describe('accessFacts', () => {
  test('an empty section is GUI mode, auto-detect, and no declared IAM', () => {
    expect(accessFacts({})).toEqual({ iamMode: 'gui', authMode: 'auto', declaresIam: false });
  });
  test('users or groups count as declared IAM; providers alone do not (the server rule)', () => {
    expect(accessFacts({ iam_users: [{}] }).declaresIam).toBe(true);
    expect(accessFacts({ iam_groups: [{}] }).declaresIam).toBe(true);
    expect(accessFacts({ iam_users: [], iam_groups: [] }).declaresIam).toBe(false);
    expect(accessFacts({ iam_mode: 'declarative', authentication: 'none' })).toMatchObject({ iamMode: 'declarative', authMode: 'none' });
  });
});

test('declarative is offered only when the YAML declares users or groups, or is the mode now', () => {
  expect(iamModeOptions(false, 'gui')[1]).toMatchObject({ isDisabled: true, subtitle: expect.stringMatching(/^Not available/) });
  expect(iamModeOptions(true, 'gui')[1].isDisabled).toBe(false);
  expect(iamModeOptions(false, 'declarative')[1].isDisabled).toBe(false);
});

test('the declarative effect names the deletion, the own user and the read-only pages', () => {
  expect(iamModeEffect('declarative')).toMatch(/does not list are deleted, also the user you signed in as/);
  expect(iamModeEffect('declarative')).toMatch(/turn read-only/);
  expect(iamModeEffect('gui')).toMatch(/become editable/);
});

test('auto-detect sends null (the merge patch removes the key); absent would keep open access', () => {
  expect(authModePatch('auto')).toEqual({ authentication: null });
  expect(JSON.stringify(authModePatch('auto'))).toBe('{"authentication":null}');
  expect(authModePatch('none')).toEqual({ authentication: 'none' });
  expect(authModeEffect('none')).toMatch(/Anyone who can reach it/);
});

describe('bootstrap credentials', () => {
  test('a new key ID needs its secret; the same key ID keeps the stored secret when the field is empty', () => {
    expect(bootstrapErrors({ accessKeyId: 'AKNEW', secret: '' }, 'AKOLD').secret).toBeDefined();
    expect(bootstrapErrors({ accessKeyId: 'AKNEW', secret: '' }, null).secret).toBeDefined();
    expect(bootstrapErrors({ accessKeyId: 'AKOLD', secret: '' }, 'AKOLD')).toEqual({});
    expect(bootstrapErrors({ accessKeyId: ' ', secret: 'x' }, 'AKOLD').accessKeyId).toBe('Enter an access key ID');
    expect(bootstrapErrors({ accessKeyId: 'AK OLD', secret: 'x' }, null).accessKeyId).toBeDefined();
  });
  test('the patch holds only what changes; no change is null; the secret is never trimmed', () => {
    expect(bootstrapPatch({ accessKeyId: 'AKOLD', secret: '' }, 'AKOLD')).toBeNull();
    expect(bootstrapPatch({ accessKeyId: 'AKOLD', secret: ' s ' }, 'AKOLD')).toEqual({ secret_access_key: ' s ' });
    expect(bootstrapPatch({ accessKeyId: ' AKNEW ', secret: 's' }, 'AKOLD')).toEqual({ access_key_id: 'AKNEW', secret_access_key: 's' });
  });
  test('the effect is true in each branch: first pair, new key ID, new secret only', () => {
    expect(bootstrapEffect({ accessKeyId: 'AKNEW', secret: 's' }, null)).toBe('S3 clients can sign with AKNEW and its secret from now on');
    expect(bootstrapEffect({ accessKeyId: 'AKNEW', secret: 's' }, 'AKOLD')).toMatch(/^S3 clients that sign with AKOLD are refused after the change\. They must sign with AKNEW/);
    expect(bootstrapEffect({ accessKeyId: 'AKOLD', secret: 's' }, 'AKOLD')).toBe('S3 clients that sign with AKOLD and the old secret are refused after the change');
    expect(removeBootstrapText('AKOLD')).toMatch(/^S3 clients that sign with AKOLD are refused from now on/);
  });
});

test('the password rule is the server’s: 12 to 128 bytes', () => {
  expect(passwordErrors('', '')).toEqual({ current: 'Enter the current password', next: 'Enter a new password' });
  expect(passwordErrors('x', 'a'.repeat(11)).next).toBe('Use at least 12 characters');
  expect(passwordErrors('x', 'a'.repeat(12))).toEqual({});
  expect(passwordErrors('x', 'é'.repeat(65)).next).toBe('Use 128 characters or fewer');
  expect(passwordErrors('x', 'a'.repeat(128))).toEqual({});
});

test('the password effect says the caller stays signed in (the server keeps the session that sends the change)', () => {
  expect(PASSWORD_EFFECT).toMatch(/You stay signed in/);
  expect(PASSWORD_EFFECT).not.toMatch(/you included|signs out every admin/i);
});
