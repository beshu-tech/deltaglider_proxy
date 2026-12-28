/**
 * The setup wizard's state, texts and rules, shared by the classic and the new
 * interface (components/SetupWizard.tsx, next/SetupPage.tsx). Pure: no React, no I/O.
 */
import type { SetupChange, TestS3Response } from './adminApi';
import { bucketNameError } from './bucketName';
import { OPEN_ACCESS_KEY_ID } from './signInView';
import { parseAdminQuery } from './urlState';
import { ABSOLUTE_PATH_ERROR, isAbsolutePath } from './utils';
import type { SetupEnvControl } from './setupYaml';

export type BackendKind = 'filesystem' | 's3';

export interface WizardState {
  backendKind: BackendKind;
  fsPath: string;
  s3Endpoint: string;
  s3Region: string;
  s3ForcePathStyle: boolean;
  s3AccessKey: string;
  s3SecretKey: string;
  adminAccessKeyId: string;
  adminSecretKey: string;
  adminSecretKeyConfirm: string;
  publicBucketName: string;
  enablePublicBucket: boolean;
}

export const INITIAL_WIZARD: WizardState = {
  backendKind: 'filesystem',
  // No prefill: a relative path such as ./data depends on the directory the
  // proxy starts in (systemd, Docker and a shell differ). Must be absolute.
  fsPath: '',
  s3Endpoint: '',
  s3Region: 'us-east-1',
  s3ForcePathStyle: true,
  s3AccessKey: '',
  s3SecretKey: '',
  adminAccessKeyId: '',
  adminSecretKey: '',
  adminSecretKeyConfirm: '',
  publicBucketName: '',
  enablePublicBucket: false,
};

/** Last valid wizard step index (0-based across the 5 screens). */
export const MAX_STEP = 4;

export const STEP_TITLES = ['Backend', 'Configure', 'Admin', 'Public?', 'Review'] as const;

/** A connection test result; a thrown test keeps the raw text for Details. */
export type TestOutcome = TestS3Response & { details?: string };

/** The fields of an S3 connection: an edit to one of them voids a passed test. */
const S3_TEST_FIELDS: ReadonlyArray<keyof WizardState> = ['s3Endpoint', 's3Region', 's3AccessKey', 's3SecretKey'];

/** True when a patch changes an S3 connection field. */
export function voidsConnectionTest(patch: Partial<WizardState>): boolean {
  return S3_TEST_FIELDS.some((f) => f in patch);
}

/** "a, b and c". */
export function joinList(items: string[]): string {
  return items.length > 1 ? `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}` : items[0] ?? '';
}

/** The step of `?step=N`, clamped to the steps; 0 when it is absent or not a number. */
export function stepFromSearch(search: string): number {
  const n = parseInt(parseAdminQuery(search).step ?? '', 10);
  return Number.isNaN(n) ? 0 : Math.max(0, Math.min(n, MAX_STEP));
}

export const SETUP_TEXT = {
  eyebrow: 'First-run setup',
  title: 'Get DeltaGlider Proxy running in under 3 minutes.',
  intro: 'Five quick questions. You can change every answer later in the admin GUI or in your YAML.',
  checking: 'Checking the current configuration…',
  pickTitle: 'Where should data live?',
  pickCaption: 'This proxy needs a backing store. Pick the one that matches your infrastructure. You can always change this later.',
  filesystemTitle: 'Filesystem',
  filesystemHint: 'good for homelab + local development',
  filesystemText: 'Store objects as files on a local directory. There are no external dependencies. Start and it runs.',
  s3Title: 'S3-compatible',
  s3Hint: 'recommended for production',
  s3Text: 'Target AWS S3, MinIO, Hetzner Object Storage, Backblaze, Cloudflare R2, or any SigV4-compatible endpoint. This proxy becomes a delta-compression + access-control layer on top.',
  pathTitle: 'Pick a data directory',
  pathCaption: 'Objects live under this path. Use an absolute path: a relative one would depend on the directory the proxy starts in. Make sure it is on a disk with enough room.',
  pathEnvCaption: 'The environment sets this directory. Its value is shown below.',
  pathHelp: 'Must be writable by the proxy user. The proxy creates a directory that does not exist. An existing empty directory must hold an empty file named .dg-root: create it first, for example with touch /var/lib/deltaglider/.dg-root.',
  s3ConnectTitle: 'Connect to your S3-compatible store',
  s3ConnectCaption: 'Enter the endpoint and credentials. Test the connection before you continue. You cannot go on until the test passes, because a typo is easier to find now than later.',
  s3ConnectEnvCaption: 'Environment variables connect this proxy to its S3 store. Their values are shown below.',
  endpointHelp: 'Leave empty for AWS default. Start with https://. The proxy refuses an http:// or loopback endpoint (such as a local MinIO) unless an administrator allows it for the backend in the configuration file, so this wizard cannot set one up.',
  regionHelp: 'Region of the S3 endpoint. Required by AWS SigV4; many S3-compatible stores accept any value.',
  accessKeyHelp: 'Access key the proxy uses to reach the upstream S3 backend.',
  secretKeyHelp: 'Secret paired with the access key ID. Stored in the backend config; never exposed to S3 clients.',
  s3EnvNote: 'Environment variables give these settings, so there is nothing to enter or test here.',
  noBuckets: 'The backend has no buckets. The proxy creates them when you need them.',
  adminTitle: 'Create your admin credentials',
  adminCaption: 'Bootstrap SigV4 credentials that S3 clients (including this browser) use to sign requests. These are the "first admin". You add more IAM users later in the Users panel.',
  adminKeyHelp: '4+ characters. Convention: uppercase, starts with AKIA.',
  adminSecretHelp: 'At least 12 characters. Use a password manager. The secret is not shown again after Save.',
  confirmHelp: 'Paste it again to catch typos.',
  publicTitle: 'A public bucket?',
  publicCaption: 'Do you want to let anyone read one of your buckets anonymously? Typical cases: a docs site, a public release feed, a CDN origin. You can skip this and add public buckets later from Storage → Buckets.',
  publicNoTitle: 'No, skip this step',
  publicNoText: 'All buckets stay authenticated-only.',
  publicYesTitle: 'Yes, set up one public bucket now',
  publicYesText: 'Anyone can download objects from this bucket without credentials. The wizard does not create the bucket: it must exist, or you create it under Buckets with this name.',
  bucketNameHelp: 'Lowercase letters, digits, dots, and hyphens, 3 to 63 characters. The wizard makes this bucket publicly readable.',
  reviewTitle: 'Review + apply',
  reviewCaption: 'The wizard writes only the settings below. Every other setting of this proxy stays as it is.',
  partialYamlNote: 'This YAML holds only the settings that the wizard writes. It is not a complete configuration, so do not import or apply it as one: an import replaces the whole configuration, and every setting that it leaves out goes back to its default. For a complete configuration, use Export YAML.',
  changesTitle: 'What changes',
  changesChecking: 'Checking what changes…',
  changesNone: 'Nothing changes: the proxy already has these settings.',
  /** The caption of the storage rows in the review (no final period). */
  reviewMoved: 'The configuration changed while the review checked it. Go back one step, then come back to check again.',
  copyNote: 'The copy holds the secret keys only while they show. Use Show secrets before you copy, or type the keys into the file.',
  nextHeading: 'What happens next',
  configuredTitle: 'This proxy is already configured',
  checkFailedTitle: 'Could not check the current configuration',
  applyFailed: 'The proxy did not apply the setup and gave no reason.',
} as const;

/** The note of a backend that the environment sets. */
export function envBackendText(kind: BackendKind): string {
  return `Environment variables set this proxy's backend (${kind === 's3' ? 'S3-compatible' : 'filesystem'}). To choose another one, change them and restart the proxy.`;
}

/** The notice of an already configured proxy: what the wizard can change (or why the check failed). */
export function configuredText(checkError: string | null): string {
  const scope =
    'The wizard changes only the admin access key, the storage backend and the one public bucket that you choose. Every other setting stays as it is. The Review step lists each change before you apply it.';
  return checkError ? `${checkError} ${scope}` : `This proxy is already set up. ${scope}`;
}

/**
 * The lines of "What happens next". `bootstrapKeysSign` comes from the server's dry run: false
 * while IAM users exist; undefined until the dry run answers (then the signing line is left out).
 */
export function nextItems(bootstrapKeysSign: boolean | undefined): string[] {
  const signing =
    bootstrapKeysSign === undefined
      ? []
      : [
          bootstrapKeysSign
            ? 'S3 clients can immediately sign with the bootstrap key you set.'
            : 'IAM users exist, so S3 clients sign with their own IAM keys. The bootstrap key that you set does not sign requests while IAM users exist, and this browser keeps its keys.',
        ];
  return [
    'The proxy checks the connection to the storage backend, then applies these settings at once and saves them in its configuration file. If it cannot connect, nothing changes and you see why.',
    ...signing,
    'You land on the admin Dashboard.',
  ];
}

/** The words of a backend field in a change line. */
const BACKEND_FIELDS: Record<string, string> = {
  type: 'type',
  path: 'data directory',
  endpoint: 'endpoint',
  region: 'region',
  force_path_style: 'address style',
  access_key_id: 'access key ID',
  secret_access_key: 'secret access key',
  allow_local: 'local endpoint permission',
};

/** Plain lines for the changes of a setup, one per change, in the server's order. */
export function setupChangeLines(changes: readonly SetupChange[]): string[] {
  return changes.map((c) => {
    switch (c.setting) {
      case 'access_key_id':
        return 'The admin access key ID.';
      case 'secret_access_key':
        return 'The admin secret access key.';
      case 'authentication':
        return 'Open access ends: S3 clients must sign their requests.';
      case 'backend': {
        const fields = [...new Set(c.fields.map((f) => BACKEND_FIELDS[f] ?? 'another setting'))];
        return `The storage backend “${c.backend}”: ${fields.length ? joinList(fields) : 'all settings'}.`;
      }
      case 'public_bucket':
        return `Anyone can read the bucket “${c.bucket}”.`;
      case 'other':
        return 'Another setting.';
    }
  });
}

/** The title of the notice after an apply that came with warnings. */
export function appliedWarningsTitle(n: number): string {
  return `The configuration is applied, with ${n} warning${n === 1 ? '' : 's'}`;
}

/** The data directory error: none until `show`, then empty or relative. */
export function fsPathError(path: string, show: boolean): string | undefined {
  if (!path.trim()) return show ? 'Enter the data directory.' : undefined;
  return isAbsolutePath(path) ? undefined : ABSOLUTE_PATH_ERROR;
}

/** The S3 step's error after a Next that could not go on, or undefined. */
/** An endpoint with no scheme (`host:9000`): the proxy cannot read it as a URL, so the sentence names the missing part. */
export function endpointSchemeProblem(endpoint: string): string | null {
  const e = endpoint.trim();
  return e !== '' && !/^[a-z][a-z0-9+.-]*:\/\//i.test(e) ? `The endpoint “${e}” has no scheme. Start it with https://` : null;
}

export function s3StepError(s: Pick<WizardState, 's3AccessKey' | 's3SecretKey'>, env: SetupEnvControl, tested: boolean, show: boolean): string | undefined {
  if (!show || env.backendKind !== null || tested) return undefined;
  return !s.s3AccessKey || !s.s3SecretKey
    ? 'Fill in the access key ID and the secret access key, then test the connection.'
    : 'Test the connection. Next needs a test that passes.';
}

export interface AdminStepErrors {
  keyId?: string;
  secret?: string;
  confirm?: string;
}

/**
 * The admin step's error of each field: the same rule as `setupStepComplete` (step 2), one sentence
 * per field. A mismatch shows as soon as the second field has text; an empty one only after Next.
 */
export function adminStepErrors(s: Pick<WizardState, 'adminAccessKeyId' | 'adminSecretKey' | 'adminSecretKeyConfirm'>, env: SetupEnvControl, show: boolean): AdminStepErrors {
  const keyId = s.adminAccessKeyId.trim();
  const out: AdminStepErrors = {};
  if (!env.adminAccessKeyId && show) out.keyId = !keyId ? 'Enter an access key ID.' : keyId.length < 4 ? 'Use 4 or more characters.' : undefined;
  if (!env.adminSecretKey && show) out.secret = !s.adminSecretKey ? 'Enter a secret access key.' : s.adminSecretKey.length < 12 ? 'Use at least 12 characters.' : undefined;
  if (!env.adminSecretKey && s.adminSecretKey) {
    out.confirm = s.adminSecretKeyConfirm
      ? s.adminSecretKeyConfirm !== s.adminSecretKey ? 'The two secret access keys are not the same.' : undefined
      : show ? 'Enter the secret access key again.' : undefined;
  }
  return out;
}

/** The public bucket name's error: the server's naming rules, and an empty name once Next was pressed. */
export function publicBucketError(s: Pick<WizardState, 'enablePublicBucket' | 'publicBucketName'>, show: boolean): string | undefined {
  if (!s.enablePublicBucket) return undefined;
  if (s.publicBucketName === '') return show ? 'Enter the bucket name, or choose “No, skip this step”.' : undefined;
  return bucketNameError(s.publicBucketName) ?? undefined;
}

/** The title of a finished connection test. */
export function testTitle(t: TestOutcome): string {
  return t.success ? `Connected: ${t.buckets?.length ?? 0} bucket(s) visible` : 'Connection failed';
}

/** The body of a finished connection test: the buckets it saw, or the failure text. */
export function testBody(t: TestOutcome): string {
  return t.success ? t.buckets?.slice(0, 10).join(', ') || SETUP_TEXT.noBuckets : t.error ?? '';
}

/**
 * The bootstrap S3 keys that this tab signs with after an apply; null: keep its keys. Only a tab
 * that signed with the replaced bootstrap keys, with none, or as the open-access identity, takes the new
 * ones, and only while the bootstrap keys sign requests (no IAM users). Pure.
 */
export function keysAfterSetup(
  state: Pick<WizardState, 'adminAccessKeyId' | 'adminSecretKey'>,
  env: Pick<SetupEnvControl, 'adminAccessKeyId' | 'adminSecretKey'>,
  signedWith: string,
  replacedKeyId: string,
  bootstrapKeysSign: boolean,
): { accessKeyId: string; secretAccessKey: string } | null {
  if (!bootstrapKeysSign) return null;
  const accessKeyId = env.adminAccessKeyId ? replacedKeyId : state.adminAccessKeyId || replacedKeyId;
  if (env.adminSecretKey || !state.adminSecretKey || !accessKeyId) return null;
  return signedWith && signedWith !== replacedKeyId && signedWith !== OPEN_ACCESS_KEY_ID ? null : { accessKeyId, secretAccessKey: state.adminSecretKey };
}
