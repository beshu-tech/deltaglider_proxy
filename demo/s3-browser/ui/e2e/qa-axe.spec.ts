/**
 * Axe over the main pages of BOTH interfaces (classic and `dg-ui=next`) at 1440 and 390 px.
 * A serious or critical violation fails the spec. The pages are the sign-in page, the object
 * browser, a folder, the upload page, the docs and every Settings page of the sidebar.
 * Also: under `prefers-reduced-motion` no static control of the classic interface still animates.
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { settle, violations, within } from './axeHelpers';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const BUCKET = `qa-axe-${Date.now().toString(36)}`;
const STEP_LIMIT_MS = 60_000;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');
test.describe.configure({ timeout: 420_000 });

const setInterface = (page: Page, ui: 'classic' | 'next') =>
  page.evaluate((v) => { localStorage.setItem('dg-ui', v); sessionStorage.removeItem('dg-ui'); }, ui);

test.beforeAll(async () => {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY } });
  await s3.send(new CreateBucketCommand({ Bucket: BUCKET }));
  for (const key of ['builds/app-v1.zip', 'builds/app-v2.zip', 'notes.txt']) {
    await s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: key, Body: `${key}\n`.repeat(64) }));
  }
});

for (const ui of ['classic', 'next'] as const) {
  for (const width of [1440, 390] as const) {
    test(`axe: no serious or critical violation, ${ui} at ${width} px`, async ({ page }) => {
      const label = `${ui}@${width}`;
      const found: string[] = [];
      await page.setViewportSize({ width, height: width === 1440 ? 900 : 844 });
      // The sign-in page, in this interface, before any session.
      await page.goto('/_/browse');
      await setInterface(page, ui);
      await page.reload();
      await expect(page.getByRole('heading', { level: 1, name: /sign in/i })).toBeVisible({ timeout: 30_000 });
      found.push(...(await within(`${label} sign-in`, STEP_LIMIT_MS, () => violations(page, `${label} sign-in`))));

      // Sign in (the form of either interface), then list the Settings pages in the classic sidebar.
      await page.getByLabel(/^admin password$/i).fill(PASSWORD);
      await page.getByRole('button', { name: /^sign in$/i }).click();
      await expect(page.getByRole('heading', { level: 1, name: /sign in/i })).toHaveCount(0, { timeout: 30_000 });
      // A next page still open rewrites `dg-ui=next` when its URL changes: leave it by URL, then store the choice on the classic page.
      await page.goto('/_/admin/dashboard?ui=classic');
      await setInterface(page, 'classic');
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto('/_/admin/dashboard');
      const nav = page.getByRole('navigation', { name: 'Admin navigation' });
      await expect(nav).toBeVisible({ timeout: 30_000 });
      const adminPaths = await nav.locator('a[href]').evaluateAll((as) => as.map((a) => a.getAttribute('href') as string));
      expect(adminPaths.length).toBeGreaterThan(10);

      await setInterface(page, ui);
      await page.setViewportSize({ width, height: width === 1440 ? 900 : 844 });
      const paths = [`/_/browse/${BUCKET}/`, `/_/browse/${BUCKET}/builds/`, '/_/upload', '/_/docs', ...adminPaths];
      for (const path of paths) {
        const where = `${label} ${path}`;
        const started = Date.now();
        await within(where, STEP_LIMIT_MS, async () => {
          await page.goto(path);
          await settle(page, 1_500);
          found.push(...(await violations(page, where)));
        });
        console.log(`axe ${where}: ${((Date.now() - started) / 1000).toFixed(1)} s`);
      }
      expect(found, found.join('\n')).toEqual([]);
    });
  }
}

test('reduced motion: no static control of the classic interface animates', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.goto('/_/browse');
  await setInterface(page, 'classic');
  await page.reload();
  await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
  for (const path of [`/_/browse/${BUCKET}/`, '/_/admin/access/users', '/_/docs']) {
    await page.goto(path);
    await settle(page);
    const moving = await page.evaluate(() => {
      const found: string[] = [];
      for (const el of document.querySelectorAll('*')) {
        for (const pseudo of [null, '::before', '::after']) {
          const durations = getComputedStyle(el, pseudo).transitionDuration.split(',').map((d) => parseFloat(d) * (d.includes('ms') ? 0.001 : 1));
          if (durations.some((d) => d > 0.02)) found.push(`${el.tagName}.${String(el.className).slice(0, 50)}${pseudo ?? ''}`);
        }
      }
      return found;
    });
    expect(moving, `${path}: ${moving.join(', ')}`).toEqual([]);
  }
});
