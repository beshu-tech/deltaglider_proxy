/**
 * UX audit P2.5: an accessibility gate. axe-core (WCAG 2.0/2.1/2.2 A and AA,
 * incl. `target-size`, the 24×24 px rule) runs on every admin page and on the
 * object browser, in the light and the dark theme. A serious or critical
 * violation fails the spec. The sign-in page is checked before sign-in, every
 * style is checked (Instrument, Editorial and Windows XP), and every popup a page offers
 * (`aria-haspopup` triggers: account menu, row and bucket actions) is opened
 * and checked too: a closed menu is invisible to axe.
 *
 * The admin pages come from the sidebar links themselves, so a new page is
 * checked without an edit here.
 *
 * One test per theme (style x mode), so each has its own time limit. The
 * whole sweep in ONE test took 4.7 min against a 5 min limit; past it the
 * nightly (#153) failed with `Test timeout` and `RangeError: Invalid string
 * length` (the report builder choking on the interrupted call), naming no
 * page. A step that outlasts STEP_LIMIT_MS now fails with its own name.
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh starts
 * the proxy). Without QA_REGRESSION=1 the spec skips itself.
 */
import { test, expect, type Page, proxy } from './fixtures';
import { settle, violations, within } from './axeHelpers';
import { S3Client, CreateBucketCommand, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const BUCKET = `qa-a11y-${Date.now().toString(36)}`;

/** One page (settle + scan + its popups) must end within this. */
const STEP_LIMIT_MS = 60_000;
/** One theme: every page, light or dark, one style. */
const THEME_LIMIT_MS = 240_000;

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');
test.describe.configure({ timeout: THEME_LIMIT_MS });

async function signIn(page: Page) {
  await page.goto('/_/browse');
  await page.getByLabel('Admin password', { exact: true }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByRole('navigation', { name: 'Bucket list' })).toBeVisible({ timeout: 30_000 });
}

const STYLES = ['instrument', 'editorial', 'xp'] as const;
const MODES = ['light', 'dark'] as const;

async function setTheme(page: Page, style: (typeof STYLES)[number], mode: (typeof MODES)[number]) {
  await page.evaluate(([s, m]) => {
    localStorage.setItem('dg-theme-style', s);
    localStorage.setItem('dg-theme', m);
  }, [style, mode]);
}

/** Open each popup the page offers, check it, close it. */
async function popupViolations(page: Page, where: string): Promise<string[]> {
  const found: string[] = [];
  const triggers = page.locator('[aria-haspopup]:visible');
  const count = await triggers.count();
  for (let i = 0; i < count; i++) {
    const trigger = triggers.nth(i);
    if (await trigger.isDisabled()) continue;
    const name = (await trigger.getAttribute('aria-label')) ?? (await trigger.innerText()).trim();
    await trigger.click();
    await expect(trigger).toHaveAttribute('aria-expanded', 'true');
    found.push(...(await violations(page, `${where} [open: ${name}]`)));
    await page.keyboard.press('Escape');
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
  }
  return found;
}

test.beforeAll(async () => {
  const s3 = new S3Client({
    endpoint: proxy.url,
    region: 'us-east-1',
    forcePathStyle: true,
    credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY },
  });
  await s3.send(new CreateBucketCommand({ Bucket: BUCKET }));
  for (const key of ['builds/app-v1.zip', 'builds/app-v2.zip', 'notes.txt']) {
    await s3.send(new PutObjectCommand({ Bucket: BUCKET, Key: key, Body: `${key}\n`.repeat(64) }));
  }
});

for (const style of STYLES) {
  for (const mode of MODES) {
    test(`axe: no serious or critical violation on any page, ${style}/${mode}`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      const found: string[] = [];
      await page.goto('/_/browse');
      await setTheme(page, style, mode);
      await page.reload();
      await expect(page.getByLabel('Admin password', { exact: true })).toBeVisible({ timeout: 30_000 });
      found.push(...(await within(`${style}/${mode} sign-in`, STEP_LIMIT_MS, () => violations(page, `${style}/${mode} sign-in`))));

      await signIn(page);
      await page.goto('/_/admin/dashboard');
      const nav = page.getByRole('navigation', { name: 'Admin navigation' });
      await expect(nav).toBeVisible({ timeout: 30_000 });
      const adminPaths = await nav.locator('a[href]').evaluateAll((as) => as.map((a) => a.getAttribute('href') as string));
      expect(adminPaths.length).toBeGreaterThan(10);
      const paths = [`/_/browse/${BUCKET}/`, `/_/browse/${BUCKET}/builds/`, '/_/upload', ...adminPaths];

      for (const path of paths) {
        const where = `${style}/${mode} ${path}`;
        const started = Date.now();
        await within(where, STEP_LIMIT_MS, async () => {
          await page.goto(path);
          await settle(page);
          found.push(...(await violations(page, where)));
          found.push(...(await popupViolations(page, where)));
        });
        console.log(`a11y ${where}: ${((Date.now() - started) / 1000).toFixed(1)} s`);
      }
      expect(found, found.join('\n')).toEqual([]);
    });
  }
}
