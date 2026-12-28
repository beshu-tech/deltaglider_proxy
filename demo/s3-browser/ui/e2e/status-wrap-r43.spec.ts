/**
 * UX hunt r43, R43-1: a refusal of any length stays inside the page on the setup wizard: the status line wraps,
 * so the fix it names is on screen at 360 and 1280 px, and step 2 names the .dg-root file before it is needed.
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';

const LONG = `Config transition refused (no state changed): config refused: backend 'default' failed its connection probe — data directory not served (${'/very/long/path'.repeat(8)} is empty and has no .dg-root file) — To use a new directory, create an empty file named .dg-root in it, then apply again.`;

async function toReview(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
  await page.goto('/_/admin/setup?ui=next');
  const start = page.getByRole('button', { name: 'Start Over Anyway' });
  await expect(start.or(page.getByRole('button', { name: 'Next', exact: true }))).toBeVisible({ timeout: 30_000 });
  if (await start.isVisible()) await start.click();
  const next = page.getByRole('button', { name: 'Next', exact: true });
  await next.click();
  await expect(page.getByText(/empty file named \.dg-root/)).toBeVisible();
  await next.click();
  await page.getByLabel('Access Key ID', { exact: true }).fill('R43ADMINKEY000001');
  await page.getByLabel('Secret Access Key', { exact: true }).fill('r43-secret-not-real-0123456789');
  await page.getByLabel('Confirm Secret Access Key', { exact: true }).fill('r43-secret-not-real-0123456789');
  await next.click();
  await next.click();
}

for (const width of [360, 1280]) {
  test(`R43-1: at ${width} px a 300-character refusal of Save and Start wraps inside the page`, async ({ page, baseURL }) => {
    await page.setViewportSize({ width, height: 900 });
    await page.route('**/api/admin/config/setup', async (route) => {
      if (route.request().method() !== 'POST') return route.fallback();
      return route.fulfill({ status: 422, contentType: 'application/json', body: JSON.stringify({ applied: false, error: LONG, changes: [], bootstrap_keys_sign: true }) });
    });
    await toReview(page, baseURL);
    await page.getByRole('button', { name: 'Save and Start' }).click();
    const alert = page.getByRole('alert').filter({ hasText: 'create an empty file named .dg-root' });
    await expect(alert).toBeVisible();
    expect(LONG.length).toBeGreaterThan(300);
    const box = await alert.boundingBox();
    expect(box!.x + box!.width).toBeLessThanOrEqual(width);
    // The page never scrolls sideways, and the last words of the refusal are on screen.
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    expect(await page.locator('main').evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await expect(page.getByText('then apply again.')).toBeInViewport({ ratio: 0.01 });
  });
}
