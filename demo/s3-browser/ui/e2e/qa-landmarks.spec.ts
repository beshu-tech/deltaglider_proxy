/**
 * QA pass, landmarks (axe `region`, R1-37): every piece of content sits inside a landmark, also an open
 * AntD menu, which mounts in a portal. Nightly; it skips itself without QA_REGRESSION=1.
 */
import AxeBuilder from '@axe-core/playwright';
import { test, expect, type Page, proxy } from './fixtures';
import { S3Client, CreateBucketCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const BUCKET = `qa-landmarks-${Date.now().toString(36)}`;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.use({ actionTimeout: 15_000 });

test.beforeAll(async () => {
  const s3 = new S3Client({ endpoint: proxy.url, region: 'us-east-1', forcePathStyle: true, credentials: { accessKeyId: 'qa-admin-key', secretAccessKey: 'qa-admin-secret-0123456789' } });
  await s3.send(new CreateBucketCommand({ Bucket: BUCKET }));
});

/** Nodes outside every landmark, by the axe `region` rule (any impact). */
async function outsideLandmarks(page: Page): Promise<string[]> {
  const result = await new AxeBuilder({ page }).withRules(['region']).analyze();
  return result.violations.flatMap((v) => v.nodes.map((n) => n.target.join(' ')));
}

async function signIn(page: Page, ui: 'classic' | 'next') {
  await page.goto('/_/browse');
  await page.evaluate((v) => localStorage.setItem('dg-ui', v), ui);
  await page.reload();
  await page.getByLabel(/^admin password$/i).fill(PASSWORD);
  await page.getByRole('button', { name: /^sign in$/i }).click();
  await expect(page.getByRole('heading', { level: 1, name: /sign in/i })).toHaveCount(0, { timeout: 30_000 });
}

test('classic: an open bucket menu and an open select list sit inside a landmark', async ({ page }) => {
  await signIn(page, 'classic');
  await page.goto(`/_/browse/${BUCKET}/`);
  expect(await outsideLandmarks(page), 'page').toEqual([]);
  await page.getByRole('button', { name: `Actions for bucket ${BUCKET}` }).click();
  await expect(page.getByRole('menu')).toBeVisible();
  await page.waitForTimeout(500);
  expect(await outsideLandmarks(page), 'open bucket menu').toEqual([]);
  await page.keyboard.press('Escape');

  await page.goto('/_/admin/storage/buckets');
  const select = page.locator('.ant-select').first();
  await select.waitFor({ state: 'visible', timeout: 30_000 });
  await select.click();
  await expect(page.locator('.ant-select-dropdown:not(.ant-select-dropdown-hidden)').first()).toBeVisible();
  await page.waitForTimeout(500);
  expect(await outsideLandmarks(page), 'open select list').toEqual([]);
});
