/**
 * UX hunt r16, in a real browser: a failed rule preview shows plain words (R16-2), the classic Home link and pager name
 * themselves in a tooltip (R16-7), the classic Upload page has one h1 for a reader and for an account with no access (R16-5),
 * and an untouched header row of the Add Destination dialog shows no error (R16-6).
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const SHOTS = process.env.UI_R16_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

test('classic rule drawer: a preview of a missing bucket shows plain words, no status code or error kind', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto('/_/admin/storage/replication?ui=classic');
  await page.getByRole('button', { name: 'New replication rule' }).first().click({ timeout: 30_000 });
  const drawer = page.locator('.ant-drawer-content-wrapper');
  await expect(drawer).toBeVisible({ timeout: 15_000 });
  await drawer.getByPlaceholder('prod-artifacts').fill('abc-missing-r16');
  const summary = drawer.getByRole('status', { name: 'Filter preview summary' });
  await summary.scrollIntoViewIfNeeded();
  await expect(summary).toContainText('The preview failed', { timeout: 15_000 });
  const words = (await summary.textContent()) ?? '';
  await shot(page, 'classic-preview-missing-bucket');
  expect(words).toContain('no longer exists');
  expect(words).not.toMatch(/\(\d{3}\)|\[[a-z_]+\]/);
});

const NOW = Math.floor(Date.now() / 1000);

test('classic: the Home link and every pager arrow name themselves in a tooltip', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.route(/\/_\/api\/admin\/event-outbox(\?|$)/, (route) =>
    route.fulfill({
      json: {
        rows: Array.from({ length: 3 }, (_, i) => ({
          id: i + 1, kind: 'object_created', bucket: 'releases', key: `r16/${i}.bin`, source: 's3_put', occurred_at: NOW - 60, payload: {},
          status: 'delivered', attempts: 1, next_attempt_at: null, claimed_by: null, claimed_at: null, delivered_at: NOW, last_error: null, created_at: NOW - 60, deliveries: [],
        })),
        counts: { pending: 0, in_progress: 0, delivered: 900, failed: 0 }, total: 900, limit: 100, offset: 300, status: null, sort: 'occurred_at', order: 'desc',
        delivery_enabled: true, delivery_active: true, delivery_state: 'active', last_delivery_error: null,
      },
    }),
  );
  await page.goto('/_/admin/integrations/event-outbox?ui=classic');
  const pager = page.locator('.ant-pagination').first();
  await expect(pager).toBeVisible({ timeout: 30_000 });
  const titles = await pager.evaluate((el) =>
    ['.ant-pagination-prev > button', '.ant-pagination-next > button', '.ant-pagination-jump-next > a'].map((s) => {
      const c = el.querySelector(s);
      return c ? `${c.getAttribute('aria-label')}|${c.getAttribute('title')}` : s;
    }),
  );
  await shot(page, 'classic-pager');
  expect(titles).toEqual(['Previous Page|Previous Page', 'Next Page|Next Page', 'Next 5 Pages|Next 5 Pages']);

  const bucket = `r16h-${Date.now().toString(36)}`;
  expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
  await page.goto(`/_/browse/${bucket}/?ui=classic`);
  const home = page.getByRole('link', { name: 'Home' });
  await expect(home).toBeVisible({ timeout: 30_000 });
  await expect(home).toHaveAttribute('title', 'Home');
  await shot(page, 'classic-home-link');
});

test.describe('the classic Upload page has one h1 for every identity', () => {
  const identities = {
    reader: { permissions: [{ id: 1, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }], heading: 'You cannot upload to this bucket' },
    noaccess: { permissions: [], heading: 'You cannot upload to this bucket' },
  };
  for (const [who, { permissions, heading }] of Object.entries(identities)) {
    test(who, async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'classic');
      const bucket = `r16u-${Date.now().toString(36)}`;
      expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
      await page.route('**/_/api/whoami', (route) =>
        route.fulfill({ json: { mode: 'iam', version: 'test', auth_method: 'iam_browser', user: { name: who, access_key_id: `AK${who}`, is_admin: false, permissions } } }),
      );
      await page.setViewportSize({ width: 1280, height: 800 });
      // The address of the Upload page, opened from a bucket (a bare /_/upload sends the app to the first bucket).
      await page.goto(`/_/browse/${bucket}/?ui=classic`);
      await expect(page.locator('main, [role="main"]').first()).toBeVisible({ timeout: 30_000 });
      await page.evaluate(() => {
        history.pushState({}, '', '/_/upload?ui=classic');
        window.dispatchEvent(new PopStateEvent('popstate'));
      });
      const h1 = page.getByRole('heading', { level: 1 });
      await expect(h1).toHaveCount(1, { timeout: 15_000 });
      expect(page.url()).toContain('/_/upload');
      await expect(h1).toHaveText(heading);
      await shot(page, `classic-upload-${who}`);
    });
  }
});

test('next Add Destination: an added header row with no text shows no error', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'next');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto('/_/admin/integrations/event-delivery?ui=next');
  await page.getByRole('button', { name: 'Add Destination…' }).click({ timeout: 30_000 });
  const add = page.getByRole('dialog', { name: 'Add Destination' });
  await add.getByRole('textbox', { name: 'URL' }).fill('https://hooks.example.com/r16');
  await add.getByRole('textbox', { name: 'URL' }).blur();
  await add.getByRole('button', { name: 'Add Header' }).click();
  await expect(add.getByRole('textbox', { name: 'Header Name 1' })).toBeVisible();
  await shot(page, 'next-add-destination-empty-header');
  await expect(add).not.toContainText('is not valid');
  await expect(add.getByRole('textbox', { name: 'Header Name 1' })).not.toHaveAttribute('aria-invalid', 'true');
});
