import { expect, test } from 'vitest';
import { SETUP_TEXT, adminStepErrors, appliedWarningsTitle, envBackendText, fsPathError, joinList, keysAfterSetup, overwriteText, s3StepError, stepFromSearch, voidsConnectionTest } from '../setupWizardView';

const NO_ENV = { adminAccessKeyId: false, adminSecretKey: false, backendKind: null } as const;
const admin = (o: Partial<Parameters<typeof adminStepErrors>[0]> = {}) => ({ adminAccessKeyId: '', adminSecretKey: '', adminSecretKeyConfirm: '', ...o });

test('joinList reads as a sentence', () => {
  expect(joinList([])).toBe('');
  expect(joinList(['a'])).toBe('a');
  expect(joinList(['a', 'b', 'c'])).toBe('a, b and c');
});

test('the step of the URL is clamped; a load without it starts at 0', () => {
  expect(stepFromSearch('')).toBe(0);
  expect(stepFromSearch('?step=3')).toBe(3);
  expect(stepFromSearch('?ui=next&step=99')).toBe(4);
  expect(stepFromSearch('?step=-2')).toBe(0);
  expect(stepFromSearch('?step=x')).toBe(0);
});

test('only a connection field voids a passed test', () => {
  expect(voidsConnectionTest({ s3Region: 'x' })).toBe(true);
  expect(voidsConnectionTest({ s3SecretKey: 'x' })).toBe(true);
  expect(voidsConnectionTest({ fsPath: '/x' })).toBe(false);
  expect(voidsConnectionTest({ s3ForcePathStyle: false })).toBe(false);
});

test('the data directory must be absolute; an empty one is an error only after Next', () => {
  expect(fsPathError('', false)).toBeUndefined();
  expect(fsPathError('', true)).toBe('Enter the data directory.');
  expect(fsPathError('./data', false)).toMatch(/absolute/i);
  expect(fsPathError('/var/lib/dg', true)).toBeUndefined();
});

test('the S3 step explains a Next that stopped, never one that was not pressed or one that passed', () => {
  const keys = { s3AccessKey: 'a', s3SecretKey: 's' };
  expect(s3StepError(keys, NO_ENV, false, false)).toBeUndefined();
  expect(s3StepError(keys, NO_ENV, true, true)).toBeUndefined();
  expect(s3StepError(keys, { ...NO_ENV, backendKind: 's3' }, false, true)).toBeUndefined();
  expect(s3StepError(keys, NO_ENV, false, true)).toBe('Test the connection. Next needs a test that passes.');
  expect(s3StepError({ s3AccessKey: '', s3SecretKey: '' }, NO_ENV, false, true)).toMatch(/Fill in the access key ID/);
});

test('the admin step: each field has its sentence, the mismatch shows early, env answers have none', () => {
  expect(adminStepErrors(admin(), NO_ENV, false)).toEqual({});
  expect(adminStepErrors(admin(), NO_ENV, true)).toMatchObject({ keyId: 'Enter an access key ID.', secret: 'Enter a secret access key.' });
  expect(adminStepErrors(admin({ adminAccessKeyId: 'abc' }), NO_ENV, true).keyId).toBe('Use 4 or more characters.');
  expect(adminStepErrors(admin({ adminSecretKey: 'short' }), NO_ENV, true).secret).toBe('Use at least 12 characters.');
  const typed = admin({ adminSecretKey: 'a-long-secret-1', adminSecretKeyConfirm: 'other' });
  expect(adminStepErrors(typed, NO_ENV, false).confirm).toBe('The two secret access keys are not the same.');
  expect(adminStepErrors(admin({ adminSecretKey: 'a-long-secret-1' }), NO_ENV, false).confirm).toBeUndefined();
  expect(adminStepErrors(admin({ adminSecretKey: 'a-long-secret-1' }), NO_ENV, true).confirm).toBe('Enter the secret access key again.');
  expect(adminStepErrors(admin(), { adminAccessKeyId: true, adminSecretKey: true, backendKind: null }, true)).toEqual({});
});

test('the overwrite warning names what is lost, or says that it cannot tell', () => {
  expect(overwriteText(['bucket settings', 'request rules'], '')).toContain('bucket settings and request rules');
  expect(overwriteText(null, 'The current configuration did not load.')).toContain('cannot tell what would be lost');
  expect(appliedWarningsTitle(1)).toBe('The configuration is applied, with 1 warning');
  expect(appliedWarningsTitle(2)).toBe('The configuration is applied, with 2 warnings');
});

test('a tab takes the new bootstrap keys only when it signed with the replaced ones, or with none', () => {
  const answers = { adminAccessKeyId: 'NEW', adminSecretKey: 'new-secret-1234' };
  const taken = { accessKeyId: 'NEW', secretAccessKey: 'new-secret-1234' };
  expect(keysAfterSetup(answers, NO_ENV, 'OLD', 'OLD')).toEqual(taken);
  expect(keysAfterSetup(answers, NO_ENV, '', '')).toEqual(taken);
  expect(keysAfterSetup(answers, NO_ENV, 'AKIA-DANA', 'OLD')).toBeNull();
  expect(keysAfterSetup(answers, { ...NO_ENV, adminSecretKey: true }, 'OLD', 'OLD')).toBeNull();
  expect(keysAfterSetup(answers, { ...NO_ENV, adminAccessKeyId: true }, 'OLD', 'OLD')).toEqual({ ...taken, accessKeyId: 'OLD' });
});

// R18-5: the first-run wizard speaks plain words: it never names a config key or an environment variable.
const CONFIG_KEY_OR_ENV = /\bDGP_[A-Z0-9_]+\b|\b[a-z]+(?:_[a-z0-9]+)+\b/;

test('no wizard sentence names a config key or an environment variable', () => {
  const sentences = [
    ...Object.values(SETUP_TEXT).flatMap((v) => (typeof v === 'string' ? [v] : [])),
    envBackendText('s3'),
    envBackendText('filesystem'),
    overwriteText(['the bucket policies'], ''),
    overwriteText(null, 'The check failed.'),
    appliedWarningsTitle(2),
  ];
  expect(sentences.filter((t) => CONFIG_KEY_OR_ENV.test(t))).toEqual([]);
});
