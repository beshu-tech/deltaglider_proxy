import { describe, expect, test } from 'vitest';
import {
  accessFacts,
  authModeEffect,
  authModePatch,
  bootstrapEffect,
  bootstrapErrors,
  bootstrapPatch,
  authModeDoneTitle,
  iamModeEffect,
  iamModeOptions,
  passwordEffect,
  passwordErrors,
  removeBootstrapText,
  signingState,
  type S3Facts,
} from '../next/credentialsView';

const s3 = (over: Partial<S3Facts> = {}): S3Facts => ({ pair: null, authMode: 'auto', iamUsers: [], ...over });
const ALICE = { name: 'alice', access_key_id: 'AKALICE' };
const LEGACY = { name: 'legacy-admin', access_key_id: 'AKOLD' };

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
  test('open access matches as the server does: case and spaces do not count', () => {
    expect(accessFacts({ authentication: ' None ' }).authMode).toBe('none');
    expect(accessFacts({ authentication: 'NONE' }).authMode).toBe('none');
    expect(accessFacts({ authentication: 'nonex' }).authMode).toBe('auto');
  });
});

test('declarative is offered only when the YAML declares users or groups, or is the mode now', () => {
  expect(iamModeOptions(false, 'gui')[1]).toMatchObject({ isDisabled: true, subtitle: expect.stringMatching(/^Not available/) });
  expect(iamModeOptions(true, 'gui')[1].isDisabled).toBe(false);
  expect(iamModeOptions(false, 'declarative')[1].isDisabled).toBe(false);
});

test('the declarative effect names the mapping rules, the own user only for a user session, and the read-only pages', () => {
  const user = iamModeEffect('declarative', { kind: 'user', name: 'dana' });
  expect(user).toMatch(/users, groups, providers and mapping rules that it does not list are deleted/);
  expect(user).toMatch(/If it does not list dana, the user you signed in as, that user is deleted too/);
  expect(user).toMatch(/turn read-only/);
  // An admin-password session has no user to lose.
  expect(iamModeEffect('declarative', { kind: 'admin' })).not.toMatch(/signed in as/);
  // Unknown session: the sentence is conditional, so it is true for both kinds.
  expect(iamModeEffect('declarative', null)).toMatch(/If you signed in as an IAM user or with an external account/);
  expect(iamModeEffect('gui', null)).toMatch(/become editable/);
});

test('auto-detect sends null (the merge patch removes the key); absent would keep open access', () => {
  expect(authModePatch('auto')).toEqual({ authentication: null });
  expect(JSON.stringify(authModePatch('auto'))).toBe('{"authentication":null}');
  expect(authModePatch('none')).toEqual({ authentication: 'none' });
});

describe('open access (the server ignores it while a bootstrap pair or an IAM user exists)', () => {
  test('with no credential, open access opens the proxy now', () => {
    expect(authModeEffect('none', s3())).toBe('The proxy checks no S3 request. Anyone who can reach it can read, write and delete every object, and create and delete buckets');
    expect(authModeDoneTitle('none', s3())).toBe('Open access on');
  });
  test('with a pair or IAM users, signing stays required, and the text says when the proxy opens', () => {
    for (const f of [s3({ pair: 'AKOLD' }), s3({ iamUsers: [ALICE] })]) {
      const text = authModeEffect('none', f);
      expect(text).toMatch(/^Nothing changes now: signing stays required while IAM users or bootstrap credentials exist/);
      expect(text).toMatch(/When the last IAM user and the bootstrap credentials are gone, the proxy checks no S3 request/);
      expect(authModeDoneTitle('none', f)).toBe('Open access set. Signing stays required while credentials exist');
    }
  });
  test('auto-detect says what happens when the last credential goes', () => {
    expect(authModeEffect('auto', s3({ pair: 'AKOLD' }))).toMatch(/the proxy refuses every S3 request instead/);
    expect(authModeEffect('auto', s3())).toMatch(/^The proxy refuses every S3 request until/);
    expect(authModeDoneTitle('auto', s3())).toBe('Auto-detect on');
  });
});

describe('the Signing row follows the server rule (IAM users, else the pair, else open access, else refuse all)', () => {
  test('each branch', () => {
    expect(signingState(s3({ iamUsers: [ALICE] }))).toMatchObject({ value: 'Required', tone: 'ok' });
    expect(signingState(s3({ iamUsers: [ALICE], authMode: 'none' })).below).toMatch(/^1 IAM user exists, so every S3 request must be signed/);
    expect(signingState(s3({ iamUsers: [ALICE], pair: 'AKOLD' })).below).toMatch(/The bootstrap credentials sign nothing while IAM users exist/);
    const carried = signingState(s3({ iamUsers: [ALICE, LEGACY], pair: 'AKOLD' })).below;
    expect(carried).toMatch(/The bootstrap key ID AKOLD belongs to the IAM user legacy-admin, so it signs as that user$/);
    expect(carried).not.toMatch(/sign nothing/);
    expect(signingState(s3({ pair: 'AKOLD', authMode: 'none' }))).toMatchObject({ value: 'Required', below: 'Every S3 request must be signed with the bootstrap credentials' });
    expect(signingState(s3({ authMode: 'none' }))).toMatchObject({ value: 'Off', below: 'Anyone who can reach the proxy can read, write and delete every object, and create and delete buckets' });
    expect(signingState(s3())).toMatchObject({ value: 'Every request refused', tone: 'bad' });
  });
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
  test('with no IAM user the effect is true in each branch: first pair, new key ID, new secret only', () => {
    expect(bootstrapEffect({ accessKeyId: 'AKNEW', secret: 's' }, s3())).toBe('S3 clients can sign with AKNEW and its secret from now on');
    expect(bootstrapEffect({ accessKeyId: 'AKNEW', secret: 's' }, s3({ pair: 'AKOLD' }))).toMatch(/^S3 clients that sign with AKOLD are refused after the change\. They must sign with AKNEW/);
    expect(bootstrapEffect({ accessKeyId: 'AKOLD', secret: 's' }, s3({ pair: 'AKOLD' }))).toBe('S3 clients that sign with AKOLD and the old secret are refused after the change');
    expect(removeBootstrapText(s3({ pair: 'AKOLD' }))).toMatch(/^No IAM user exists, so after this the proxy refuses every S3 request/);
  });
  test('with IAM users the key signs as the IAM user that carries its key ID, else the pair signs nothing', () => {
    const f = s3({ pair: 'AKOLD', iamUsers: [ALICE, LEGACY] });
    const change = bootstrapEffect({ accessKeyId: 'AKNEW', secret: 's' }, f);
    expect(change).toMatch(/^The bootstrap key ID AKOLD belongs to the IAM user legacy-admin, so this changes no S3 client now/);
    expect(change).toMatch(/This change does not update that user: it keeps signing until someone deletes it or rotates its key on the Users page/);
    expect(change).not.toMatch(/sign nothing|refused/);
    const remove = removeBootstrapText(f);
    expect(remove).toMatch(/^The bootstrap key ID AKOLD belongs to the IAM user legacy-admin, so no S3 client changes now\. The user keeps signing until someone deletes it or rotates its key on the Users page/);
    expect(remove).not.toMatch(/sign nothing/);
    const none = s3({ pair: 'AKOLD', iamUsers: [ALICE] });
    expect(removeBootstrapText(none)).toMatch(/^The bootstrap credentials sign nothing while IAM users exist, so no S3 client changes now/);
    expect(removeBootstrapText(none)).not.toMatch(/belongs to/);
    expect(bootstrapEffect({ accessKeyId: 'AKNEW', secret: 's' }, none)).toMatch(/^The bootstrap credentials sign nothing while IAM users exist, so this changes no S3 client now/);
  });
  test('remove with open access and no IAM user says the proxy opens to everyone', () => {
    expect(removeBootstrapText(s3({ pair: 'AKOLD', authMode: 'none' }))).toMatch(/^Open access is set and no IAM user exists, so after this the proxy checks no S3 request\. Anyone who can reach it can read, write and delete every object, and create and delete buckets/);
    expect(removeBootstrapText(s3({ pair: 'AKOLD', authMode: 'none', iamUsers: [ALICE] }))).toMatch(/Open access is set: when the last IAM user is deleted, anyone who can reach the proxy can read, write and delete every object, and create and delete buckets/);
  });
});

test('the password rule is the server’s: 12 to 128 bytes', () => {
  expect(passwordErrors('', '')).toEqual({ current: 'Enter the current password', next: 'Enter a new password' });
  expect(passwordErrors('x', 'a'.repeat(11)).next).toBe('Use at least 12 characters');
  expect(passwordErrors('x', 'a'.repeat(12))).toEqual({});
  expect(passwordErrors('x', 'é'.repeat(65)).next).toBe('Use 128 characters or fewer');
  expect(passwordErrors('x', 'a'.repeat(128))).toEqual({});
});

test('the password effect says the caller stays signed in, and that other instances keep their sessions (the store is per instance)', () => {
  expect(passwordEffect(false)).toMatch(/You stay signed in/);
  expect(passwordEffect(false)).not.toMatch(/you included|signs out every admin|other proxy instances/i);
  expect(passwordEffect(true)).toMatch(/Sessions on the other proxy instances stay until they expire/);
});
