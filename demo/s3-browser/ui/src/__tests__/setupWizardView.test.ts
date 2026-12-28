import { expect, test } from 'vitest';
import { SETUP_TEXT, adminStepErrors, endpointSchemeProblem, appliedWarningsTitle, envBackendText, fsPathError, joinList, configuredText, keysAfterSetup, nextItems, s3StepError, setupChangeLines, stepFromSearch, voidsConnectionTest } from '../setupWizardView';
import type { SetupChange } from '../adminApi';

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

test('the notice of a configured proxy names what the wizard changes and that the rest stays', () => {
  expect(configuredText(null)).toMatch(/^This proxy is already set up\. The wizard changes only the admin access key, the storage backend and the one public bucket/);
  expect(configuredText(null)).toContain('Every other setting stays as it is.');
  expect(configuredText('The current configuration did not load.')).toMatch(/^The current configuration did not load\. The wizard changes only/);
  expect(appliedWarningsTitle(1)).toBe('The configuration is applied, with 1 warning');
  expect(appliedWarningsTitle(2)).toBe('The configuration is applied, with 2 warnings');
});

test('a tab takes the new bootstrap keys only when it signed with the replaced ones, or with none', () => {
  const answers = { adminAccessKeyId: 'NEW', adminSecretKey: 'new-secret-1234' };
  const taken = { accessKeyId: 'NEW', secretAccessKey: 'new-secret-1234' };
  expect(keysAfterSetup(answers, NO_ENV, 'OLD', 'OLD', true)).toEqual(taken);
  expect(keysAfterSetup(answers, NO_ENV, '', '', true)).toEqual(taken);
  expect(keysAfterSetup(answers, NO_ENV, 'AKIA-DANA', 'OLD', true)).toBeNull();
  expect(keysAfterSetup(answers, { ...NO_ENV, adminSecretKey: true }, 'OLD', 'OLD', true)).toBeNull();
  expect(keysAfterSetup(answers, { ...NO_ENV, adminAccessKeyId: true }, 'OLD', 'OLD', true)).toEqual({ ...taken, accessKeyId: 'OLD' });
  // R43-2: the open-mode identity is the one that the wizard replaces.
  expect(keysAfterSetup(answers, NO_ENV, 'anonymous', '', true)).toEqual(taken);
  expect(keysAfterSetup(answers, { ...NO_ENV, adminSecretKey: true }, 'anonymous', '', true)).toBeNull();
  // While IAM users exist the bootstrap keys sign nothing: the tab keeps its keys.
  expect(keysAfterSetup(answers, NO_ENV, 'OLD', 'OLD', false)).toBeNull();
  expect(keysAfterSetup(answers, NO_ENV, '', '', false)).toBeNull();
});

test('What happens next says how S3 clients sign after the apply, from the dry run', () => {
  expect(nextItems(true)).toContain('S3 clients can immediately sign with the bootstrap key you set.');
  expect(nextItems(false).join(' ')).toMatch(/IAM users exist, so S3 clients sign with their own IAM keys/);
  expect(nextItems(false).join(' ')).not.toMatch(/sign with the bootstrap key you set/);
  expect(nextItems(undefined).join(' ')).not.toMatch(/sign/);
  for (const v of [true, false, undefined]) expect(nextItems(v)[0]).toMatch(/checks the connection to the storage backend/);
});

// R18-5: the first-run wizard speaks plain words: it never names a config key or an environment variable.
const CONFIG_KEY_OR_ENV = /\bDGP_[A-Z0-9_]+\b|\b[a-z]+(?:_[a-z0-9]+)+\b/;

test('no wizard sentence names a config key or an environment variable', () => {
  const sentences = [
    ...Object.values(SETUP_TEXT).flatMap((v) => (typeof v === 'string' ? [v] : [])),
    envBackendText('s3'),
    envBackendText('filesystem'),
    configuredText(null),
    configuredText('The check failed.'),
    ...setupChangeLines(SETUP_CHANGES),
    ...[true, false, undefined].flatMap((v) => nextItems(v)),
    appliedWarningsTitle(2),
  ];
  expect(sentences.filter((t) => CONFIG_KEY_OR_ENV.test(t))).toEqual([]);
});

// Every kind of change a setup write names (src/api/admin/config/setup.rs `SetupChange`).
const SETUP_CHANGES: SetupChange[] = [
  { setting: 'access_key_id' },
  { setting: 'secret_access_key' },
  { setting: 'authentication' },
  { setting: 'backend', backend: 'default', fields: ['type', 'path', 'endpoint', 'region', 'force_path_style', 'access_key_id', 'secret_access_key', 'allow_local', 'encryption.mode'] },
  { setting: 'backend', backend: 'local-disk', fields: [] },
  { setting: 'public_bucket', bucket: 'downloads' },
  { setting: 'other', path: 'advanced.listen_addr' },
];

test('each change of a setup write reads as one plain line; a backend is one line', () => {
  expect(setupChangeLines(SETUP_CHANGES)).toEqual([
    'The admin access key ID.',
    'The admin secret access key.',
    'Open access ends: S3 clients must sign their requests.',
    'The storage backend “default”: type, data directory, endpoint, region, address style, access key ID, secret access key, local endpoint permission and another setting.',
    'The storage backend “local-disk”: all settings.',
    'Anyone can read the bucket “downloads”.',
    'Another setting.',
  ]);
  expect(setupChangeLines([])).toEqual([]);
});

test('a bucket name with dots reads whole in its change line', () => {
  expect(setupChangeLines([{ setting: 'public_bucket', bucket: 'my.site.example' }])).toEqual(['Anyone can read the bucket “my.site.example”.']);
});

test('R23-13: an endpoint with no scheme is named as such; an empty one and a URL are not a problem', () => {
  expect(endpointSchemeProblem('127.0.0.1:50940')).toBe('The endpoint “127.0.0.1:50940” has no scheme. Start it with https://');
  expect(endpointSchemeProblem(' minio.example.com ')).toContain('“minio.example.com”');
  expect(endpointSchemeProblem('')).toBeNull();
  expect(endpointSchemeProblem('   ')).toBeNull();
  expect(endpointSchemeProblem('https://s3.example.com:9000')).toBeNull();
  expect(endpointSchemeProblem('http://127.0.0.1:9000')).toBeNull();
});

// R43-1: step 2 tells the operator about the .dg-root file before the apply refuses the directory.
test('the data directory help names the empty .dg-root file', () => {
  expect(SETUP_TEXT.pathHelp).toContain('empty file named .dg-root');
});
