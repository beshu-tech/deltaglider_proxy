/**
 * The Buckets and Settings Sections drawers (?ui=next, 390 and 820 px) keep Tab inside while they
 * are open, and Esc gives focus back to the toggle that opened them.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'drawer-focus-bucket';

async function seed(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.context().request.put(`/${BUCKET}`);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

const PAGES = [
  { toggle: 'Buckets', path: `/_/browse/${BUCKET}/?ui=next`, ready: '.kit-path__list, .kit-table' },
  { toggle: 'Settings Sections', path: '/_/admin/diagnostics/logs?ui=next', ready: 'h1' },
];

for (const width of [390, 820]) {
  for (const { toggle: name, path, ready } of PAGES) {
    test(`at ${width} px the ${name} drawer keeps Tab inside and Esc returns focus to its toggle`, async ({ page, baseURL }) => {
      await page.setViewportSize({ width, height: 900 });
      await seed(page, baseURL);
      await page.goto(path);
      await expect(page.locator(ready).first()).toBeVisible({ timeout: 30_000 });
      const toggle = page.getByRole('button', { name, exact: true });
      await toggle.click();
      const drawer = page.locator('.kit-drawer');
      await expect(drawer).toBeVisible();
      for (let i = 0; i < 12; i++) {
        await page.keyboard.press('Tab');
        expect(await drawer.evaluate((d) => d.contains(document.activeElement)), `Tab ${i + 1} stays in the drawer`).toBe(true);
      }
      await page.keyboard.press('Shift+Tab');
      expect(await drawer.evaluate((d) => d.contains(document.activeElement)), 'Shift+Tab stays in the drawer').toBe(true);
      await page.keyboard.press('Escape');
      await expect(drawer).toBeHidden();
      await expect(toggle).toBeFocused();
    });
  }
}
