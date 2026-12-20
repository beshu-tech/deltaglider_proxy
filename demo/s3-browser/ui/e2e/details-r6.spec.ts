/**
 * Geometry and toggles of the Objects screen (?ui=next) that only a browser shows: the current crumb stays
 * inside the bar at 390 px and beside the Details pane at 820 px, and the bucket toggle says if it is open.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'long-bucket-name-abcdefghij-0123456789-abcdefghij';
const DEEP = 'deep/folder with a long long long long long long name/another-level-of-nesting-very-long-name/';

async function seed(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  const http = page.context().request;
  await http.put(`/${BUCKET}`);
  expect((await http.put(`/${BUCKET}/${DEEP}file.txt`, { data: 'abc' })).ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

async function open(page: Page, path: string, ready: string) {
  await page.goto(`${path}?ui=next`);
  await expect(page.locator(ready).first()).toBeVisible({ timeout: 30_000 });
  await page.evaluate(() => document.fonts.ready);
}

const crumbBox = (page: Page) =>
  page.evaluate(() => {
    const r = document.querySelector('.kit-path__item:last-child .kit-path__link')!.getBoundingClientRect();
    return { left: r.left, right: r.right, width: r.width };
  });

test('at 390 px the current crumb ends inside the screen', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await seed(page, baseURL);
  await open(page, `/_/browse/${BUCKET}/${DEEP}`, '.kit-path__list');
  const box = await crumbBox(page);
  expect(box.right, `the current crumb ends at ${Math.round(box.right)} of 390`).toBeLessThanOrEqual(390);
  expect(box.width, 'and keeps a readable stub').toBeGreaterThanOrEqual(60);
});

test('at 820 px the current crumb stays left of the Details pane', async ({ page, baseURL }) => {
  await page.setViewportSize({ width: 820, height: 900 });
  await seed(page, baseURL);
  await open(page, `/_/browse/${BUCKET}/${DEEP}`, '.kit-table');
  await page.getByRole('link', { name: 'file.txt' }).click();
  await expect(page.locator('.kit-pane')).toBeVisible();
  const pane = await page.locator('.kit-pane').evaluate((el) => el.getBoundingClientRect().left);
  const box = await crumbBox(page);
  expect(box.right, `the current crumb ends at ${Math.round(box.right)}, the pane starts at ${Math.round(pane)}`).toBeLessThanOrEqual(pane);
  expect(box.width, 'and keeps a readable stub').toBeGreaterThanOrEqual(60);
});

for (const width of [390, 820]) {
  test(`at ${width} px the Buckets toggle says if its drawer is open`, async ({ page, baseURL }) => {
    await page.setViewportSize({ width, height: 900 });
    await seed(page, baseURL);
    await open(page, `/_/browse/${BUCKET}/`, '.kit-path__list, .kit-table');
    const toggle = page.getByRole('button', { name: 'Buckets', exact: true });
    await expect(toggle).toHaveAttribute('aria-expanded', 'false');
    await toggle.click();
    await expect(page.locator('.kit-drawer')).toBeVisible();
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  });
}
