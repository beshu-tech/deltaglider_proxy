/**
 * QA pass, an upload of a name with a control character (UX hunt r23, R23-3, r24), against a real proxy
 * (scripts/qa-e2e.sh, bootstrap mode). The UI lists with encoding-type=url, so the folder check answers 200
 * (a plain listing cannot echo the character), the upload ends with no error and no "Try again", and the
 * file shows in the listing with its control character marked.
 * Nightly; it skips itself without QA_REGRESSION=1. SHOTS=<dir> saves a screenshot of each check.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const RUN = Date.now().toString(36);
const SHOTS = process.env.SHOTS;
const LISTED = 'ctl⟨U+0001⟩one.txt';
const NAME = 'ctl\u0001one.txt';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000, viewport: { width: 1280, height: 800 } });

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

async function makeBucket(name: string) {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  await s3.send(new CreateBucketCommand({ Bucket: name }));
}

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
}

test('next: a name with a control character uploads and lists, with no error', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'next');
  const bucket = `ctln-${RUN}`;
  await makeBucket(bucket);
  const statuses: number[] = [];
  page.on('response', (r) => {
    if (new URL(r.url()).pathname.replace(/\/$/, '') === `/${bucket}` && r.url().includes('prefix=')) statuses.push(r.status());
  });
  await page.goto(`/_/browse/${bucket}/?ui=next`);
  await page.getByRole('button', { name: 'Upload…' }).click({ timeout: 30_000 });
  const dialog = page.getByRole('dialog', { name: 'Upload Files' });
  await dialog.locator('input[type=file]:not([webkitdirectory])').setInputFiles({ name: NAME, mimeType: 'text/plain', buffer: Buffer.from('x') });
  await dialog.getByRole('button', { name: /^Upload \d/ }).click();
  await expect(page.getByText(LISTED).first()).toBeVisible({ timeout: 15_000 });
  await shot(page, 'r23-3-next-upload');
  await expect(page.getByText(/Try again|control character \(/)).toHaveCount(0);
  expect(statuses.length).toBeGreaterThan(0);
  expect(statuses.every((s) => s === 200), `the folder check answers 200: ${statuses}`).toBe(true);
});

test('classic: a name with a control character uploads and lists, with no error', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  const bucket = `ctlc-${RUN}`;
  await makeBucket(bucket);
  await page.goto(`/_/browse/${bucket}/?ui=classic`);
  await page.getByRole('button', { name: 'Upload files', exact: true }).click({ timeout: 30_000 });
  await page.locator('input[type=file]').first().setInputFiles({ name: NAME, mimeType: 'text/plain', buffer: Buffer.from('x') });
  await page.getByRole('button', { name: /Upload \d+ files? to / }).click();
  await expect(page.getByText(LISTED).first()).toBeVisible({ timeout: 15_000 });
  await shot(page, 'r23-3-classic-upload');
  await expect(page.getByText(/Try again|cannot check the folder|control character \(/)).toHaveCount(0);
});
