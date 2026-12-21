/**
 * R10-9: the classic interface never scrolls the page, only the panes in it do. A minimum height on the layout let the
 * sidebar's natural height (893 px) and a long log list make the document taller than a short window.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const PAGES = [
  'dashboard', 'diagnostics/trace', 'diagnostics/delta-efficiency', 'diagnostics/audit', 'diagnostics/logs',
  'access/credentials', 'access/users', 'access/groups', 'access/external-auth', 'access/admission', 'access/sessions',
  'storage/backends', 'storage/buckets', 'storage/replication', 'storage/lifecycle', 'jobs',
  'integrations/event-delivery', 'integrations/event-outbox', 'system',
].map((p) => `/_/admin/${p}`);

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
}

for (const size of [{ width: 1280, height: 600 }, { width: 390, height: 844 }]) {
  test(`the document is as tall as the window on every classic admin page at ${size.width}x${size.height}`, async ({ page, baseURL }) => {
    test.setTimeout(180_000);
    await signIn(page, baseURL);
    await page.setViewportSize(size);
    const taller: string[] = [];
    for (const path of PAGES) {
      await page.goto(`${path}?ui=classic`);
      await expect(page.getByRole('navigation', { name: 'Admin navigation' }).or(page.getByRole('button', { name: 'Open navigation' }))).toBeVisible({ timeout: 30_000 });
      await page.waitForLoadState('networkidle', { timeout: 5_000 }).catch(() => undefined);
      await page.waitForTimeout(300);
      const height = await page.evaluate(() => document.documentElement.scrollHeight);
      if (height > size.height) taller.push(`${path}: ${height} > ${size.height}`);
    }
    expect(taller).toEqual([]);
  });
}
