/**
 * QA pass, r40, against a real proxy (scripts/qa-e2e.sh, bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * R40-1: the result toast of one delete never replaces the Undo toast of another delete that still waits (30 s waits: slow).
 * R40-2: an account that may only write gets the same answer in both interfaces for a name that exists already.
 */
import { S3Client, CreateBucketCommand, HeadObjectCommand, PutObjectCommand } from '@aws-sdk/client-s3';
import { test, expect, request, type Page, proxy, lazy } from './fixtures';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 15_000, viewport: { width: 1280, height: 800 } });

const s3 = lazy(() => new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } }));
const run = Date.now().toString(36);

async function signIn(page: Page, path: string) {
  await page.goto(path);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

const exists = (bucket: string, key: string) =>
  s3.send(new HeadObjectCommand({ Bucket: bucket, Key: key })).then(() => true, () => false);

test('R40-1: a finished delete leaves the Undo toast of a second delete alone', async ({ page }) => {
  const bucket = `r40-del-${run}`;
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  for (const k of ['k1.txt', 'k2.txt']) await s3.send(new PutObjectCommand({ Bucket: bucket, Key: k, Body: k }));
  await signIn(page, `/_/browse/${bucket}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${bucket}` });
  await expect(table.getByRole('link', { name: 'k1.txt' })).toBeVisible({ timeout: 30_000 });
  const del = async (name: string) => {
    await page.getByRole('checkbox', { name: `Select ${name}` }).check({ force: true });
    await page.getByRole('toolbar', { name: 'Actions for Selection' }).getByRole('button', { name: 'Delete', exact: true }).click();
  };
  await del('k1.txt');
  await page.waitForTimeout(8_000);
  await del('k2.txt');
  const toast = page.getByRole('status');
  const undo = toast.getByRole('button', { name: 'Undo' });
  await expect(undo).toBeVisible();
  await undo.hover();
  // The job of k1 ends about 30 s after its press; the job of k2 about 38 s.
  await expect.poll(() => exists(bucket, 'k1.txt'), { timeout: 45_000, intervals: [250] }).toBe(false);
  await page.waitForTimeout(1_500);
  expect(await exists(bucket, 'k2.txt'), 'the second job still waits').toBe(true);
  await expect(undo, 'its own Undo stays').toBeVisible();
  await undo.click();
  await expect(toast.getByText(/Delete undone/)).toBeVisible();
  expect(await exists(bucket, 'k2.txt')).toBe(true);
});

test.describe('a write-only account uploads a name that exists already', () => {
  const bucket = `r40-wo-${run}`;
  const key = 'wo-key-r40-0000001';
  const secret = 'wo-secret-r40-0123456789';

  test.beforeAll(async () => {
    const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
    expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
    const made = await admin.post('/_/api/admin/buckets', { data: { name: bucket, backend_name: 'default' } });
    expect(made.ok(), await made.text()).toBe(true);
    const user = await admin.post('/_/api/admin/users', {
      data: { name: 'wo-r40', access_key_id: key, secret_access_key: secret, enabled: true, permissions: [{ id: 1, effect: 'Allow', actions: ['write'], resources: [`${bucket}/*`] }] },
    });
    expect(user.ok(), await user.text()).toBe(true);
    await admin.dispose();
  });

  async function connect(page: Page) {
    const res = await page.context().request.post('/_/api/admin/session/browser-connect', {
      data: { access_key_id: key, secret_access_key: secret, endpoint: proxy.url, region: 'us-east-1', bucket },
      headers: { Origin: proxy.url },
    });
    expect(res.ok(), await res.text()).toBe(true);
  }

  async function uploadOnce(page: Page, ui: 'classic' | 'next', name: string) {
    await page.goto(`/_/browse/${bucket}/?ui=${ui}`);
    await page.getByRole('button', { name: /Upload/ }).first().click();
    await page.locator('input[type=file]').first().setInputFiles({ name, mimeType: 'text/plain', buffer: Buffer.from('one') });
    await page.locator('button', { hasText: /Upload 1 file|Upload$/i }).last().click();
  }

  test('classic says that the name exists, and offers Replace Existing', async ({ page }) => {
    await connect(page);
    await uploadOnce(page, 'classic', 'twice-classic.txt');
    await expect(page.getByText(/twice-classic\.txt/).first()).toBeVisible({ timeout: 30_000 });
    await uploadOnce(page, 'classic', 'twice-classic.txt');
    await expect(page.getByText('An object with this name already exists, so this file was not uploaded')).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText(/appeared during the upload/)).toHaveCount(0);
    await expect(page.getByRole('button', { name: /^Replace Existing/ })).toBeVisible();
  });

  test('next asks Skip or Replace', async ({ page }) => {
    await connect(page);
    await uploadOnce(page, 'next', 'twice-next.txt');
    await expect(page.getByText(/twice-next\.txt uploaded|1 file uploaded/).first()).toBeVisible({ timeout: 30_000 });
    await uploadOnce(page, 'next', 'twice-next.txt');
    const ask = page.getByRole('alertdialog', { name: '“twice-next.txt” already exists here' });
    await expect(ask).toBeVisible({ timeout: 30_000 });
    await expect(ask.getByRole('button', { name: 'Replace Existing' })).toBeVisible();
    await expect(ask.getByRole('button', { name: 'Skip Existing' })).toBeVisible();
  });
});
