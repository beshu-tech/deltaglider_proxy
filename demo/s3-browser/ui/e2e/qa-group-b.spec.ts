/**
 * UX round 3, group B: the classic object panel reads the bucket of the URL (R3-07), and the
 * setup wizard moves focus to the step title and masks the secret key on Review (R3-17).
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const TAG = Date.now().toString(36);
const FIRST = `a-first-${TAG}`;
const SECOND = `b-second-${TAG}`;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');

async function signIn(page: Page, ui: 'classic' | 'next') {
  await page.goto('/_/browse');
  await page.evaluate(() => localStorage.setItem('dg-ui', 'classic'));
  await page.reload();
  await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
}

test.beforeAll(async () => {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  for (const b of [FIRST, SECOND]) await s3.send(new CreateBucketCommand({ Bucket: b }));
  await s3.send(new PutObjectCommand({ Bucket: SECOND, Key: 'only-in-second.txt', Body: 'second\n'.repeat(8) }));
});

test('classic interface: the object panel reads the object from the bucket in the URL (R3-07)', async ({ page }) => {
  await signIn(page, 'classic');
  await page.goto(`/_/browse/${SECOND}/`);
  const row = page.getByRole('row', { name: /only-in-second\.txt/ });
  await expect(row).toBeVisible({ timeout: 30_000 });
  await row.click();
  await expect(page.getByText('Object inspector: only-in-second.txt')).toBeAttached({ timeout: 30_000 });
  await expect(page.getByText(/This object does not exist/)).toHaveCount(0);
  await expect(page.getByRole('region', { name: 'Storage' })).toBeVisible({ timeout: 30_000 });
});

test('new interface: setup wizard focuses the step title and masks the secret key on Review (R3-17)', async ({ page }) => {
  await signIn(page, 'next');
  await page.goto('/_/admin/setup');
  await expect(page.getByRole('heading', { level: 1, name: 'Setup Wizard' })).toBeVisible({ timeout: 30_000 });
  const next = page.getByRole('button', { name: 'Next', exact: true });
  for (let step = 0; step < 6 && (await next.isVisible()) && (await next.isEnabled()); step++) {
    await next.click();
    await expect.poll(() => page.evaluate(() => document.activeElement?.getAttribute('data-wizard-focus'))).toBe('title');
  }
  const show = page.getByRole('button', { name: 'Show Secrets' });
  if (await show.isVisible()) {
    const preview = page.locator('pre');
    await expect(preview).toContainText('********');
    await show.click();
    await expect(page.getByRole('button', { name: 'Hide Secrets' })).toBeVisible();
  }
});

test('classic interface: on a phone the setup step list is one row and the question is above the fold (R3-18)', async ({ page }) => {
  await signIn(page, 'classic');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/_/admin/setup');
  // A configured proxy asks before it opens the wizard.
  await page.getByRole('button', { name: /start over anyway/i }).click({ timeout: 30_000 });
  const question = page.getByText('Where should data live?', { exact: true });
  await expect(question).toBeVisible({ timeout: 30_000 });
  const box = await question.boundingBox();
  expect(box?.y ?? 9999).toBeLessThan(450);
});
