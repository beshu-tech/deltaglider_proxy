/**
 * QA pass, names, notices and sign-in state (UX hunt r22), against a real proxy (scripts/qa-e2e.sh, bootstrap mode).
 * Both interfaces show a hidden control character of a name as a mark, a session without S3 keys says so (and never
 * claims an empty bucket), and a warning or a success toast is a polite status, not an alert.
 * Nightly; it skips itself without QA_REGRESSION=1. SHOTS=<dir> saves a screenshot of each check.
 */
import { test, expect, type Page, request, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);
const SHOTS = process.env.SHOTS;
const MARK = '⟨U+202E⟩';
const NO_KEYS = 'This session holds no S3 keys. Sign in with an access key to list or open objects.';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ timeout: 120_000 });
test.use({ actionTimeout: 15_000, viewport: { width: 1280, height: 800 } });

const UIS = ['next', 'classic'] as const;

async function signIn(page: Page, ui: (typeof UIS)[number], url: string) {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

async function shot(page: Page, name: string) {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
}

for (const ui of UIS) {
  test(`${ui}: a name with a bidi control character shows the mark, not reversed text`, async ({ page }) => {
    const bucket = `bidi-${ui}-${RUN}`;
    const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });
    await s3.send(new CreateBucketCommand({ Bucket: bucket }));
    await s3.send(new PutObjectCommand({ Bucket: bucket, Key: 'rtl/report \u202eexe.txt\u202c.txt', Body: 'x' }));
    await s3.send(new PutObjectCommand({ Bucket: bucket, Key: 'top \u202eexe.txt', Body: 'x' }));
    await signIn(page, ui, `/_/browse/${bucket}/`);
    await expect(page.getByText('top ⟨U+202E⟩exe.txt').first()).toBeVisible({ timeout: 30_000 });
    await shot(page, `r22-3-${ui}-list`);
    await page.getByRole('link', { name: /^rtl/ }).or(page.getByText(/^rtl\/?$/)).first().click();
    await expect(page.getByText(`report ${MARK}exe.txt⟨U+202C⟩.txt`).first()).toBeVisible({ timeout: 30_000 });
    await shot(page, `r22-3-${ui}-folder`);
    // No control character stays in the text of the page.
    expect(await page.evaluate(() => /[\u202a-\u202e\u2066-\u2069]/.test(document.body.innerText))).toBe(false);
  });

  test(`${ui}: a session without S3 keys says so and claims no empty bucket`, async ({ page }) => {
    const bucket = `nokeys-${ui}-${RUN}`;
    const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });
    await s3.send(new CreateBucketCommand({ Bucket: bucket }));
    await s3.send(new PutObjectCommand({ Bucket: bucket, Key: 'a.txt', Body: 'x' }));
    await signIn(page, ui, `/_/browse/${bucket}/`);
    await expect(page.getByText('a.txt').first()).toBeVisible({ timeout: 30_000 });
    expect((await page.request.delete('/_/api/admin/session/s3-credentials')).status()).toBeLessThan(300);
    await page.goto(`/_/browse/${bucket}/`);
    await expect(page.getByText(NO_KEYS).first()).toBeVisible({ timeout: 30_000 });
    await shot(page, `r22-2-${ui}`);
    const body = page.locator('body');
    await expect(body).not.toContainText(/Empty Bucket|No objects yet|You do not have permission|Ask an administrator|AccessDenied/);
  });
}

test('classic: a fixed warning and a success toast are polite statuses, not alerts', async ({ page }) => {
  await signIn(page, 'classic', '/_/admin/system');
  const warning = page.getByText(/Restores can replace the users/).first();
  await expect(warning).toBeVisible({ timeout: 30_000 });
  await shot(page, 'r22-4-classic-system');
  expect(await warning.evaluate((el) => el.closest('[role=alert]') !== null)).toBe(false);
  expect(await warning.evaluate((el) => el.closest('[role=status]') !== null)).toBe(true);
  const ctx = await request.newContext({ baseURL: proxy.url });
  await ctx.dispose();
  await page.goto('/_/browse');
  await page.getByRole('button', { name: 'Create bucket' }).click();
  await page.getByRole('textbox', { name: 'Bucket name' }).fill(`toast-${RUN}`);
  await page.getByRole('button', { name: 'Create', exact: true }).click();
  const toast = page.locator('.ant-message-notice').first();
  await expect(toast).toBeVisible({ timeout: 30_000 });
  await shot(page, 'r22-6-classic-toast');
  await expect(toast).toHaveAttribute('role', 'status');
  expect(await page.locator('.ant-message [role=alert]').count()).toBe(0);
});
