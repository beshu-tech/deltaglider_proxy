/**
 * Browser-only checks of the Objects, docs and Sessions screens (?ui=next unless named): every menu stays in the
 * visible area above the fixed bars, the Name column keeps its width beside the Details pane, no docs page
 * scrolls sideways at 390 px, a search link says what Enter searches for, the Sessions lines of a phone are whole,
 * and an account without access to a bucket sends no request for it.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'objects-r8';
const FILES = Array.from({ length: 12 }, (_, i) => `file-${String(i + 1).padStart(2, '0')}.txt`);

async function seed(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  const http = page.context().request;
  await http.put(`/${BUCKET}`);
  for (const key of FILES) expect((await http.put(`/${BUCKET}/${key}`, { data: `body of ${key}` })).ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

/** What a menu must hold: its box inside the visible area above the fixed bars, and every item reachable (scrolled to inside the box, then hit). */
// RAC keeps a new popover at opacity 0 until it is placed; wait for opacity 1 before this.
async function menuProblems(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const problems: string[] = [];
    const pop = document.querySelector('.kit-popover');
    if (!pop) return ['no menu is open'];
    const bars = [...document.querySelectorAll('.kit-switcher--bottom, .kit-actionbar')].map((b) => b.getBoundingClientRect()).filter((r) => r.height > 0 && r.top > innerHeight / 2);
    const floor = Math.min(innerHeight, ...bars.map((r) => r.top));
    const box = pop.getBoundingClientRect();
    if (box.top < 8) problems.push(`the menu starts at ${Math.round(box.top)}`);
    if (box.bottom > floor - 8) problems.push(`the menu ends at ${Math.round(box.bottom)}, the visible area at ${Math.round(floor)}`);
    for (const item of pop.querySelectorAll<HTMLElement>('[role=menuitem]')) {
      item.scrollIntoView({ block: 'nearest' });
      const r = item.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      if (!hit || !item.contains(hit) || r.bottom > floor) problems.push(`"${item.textContent?.trim()}" cannot be hit`);
    }
    return problems;
  });
}

for (const [width, height] of [[390, 844], [820, 700], [1280, 600]]) {
  test(`at ${width}x${height} every row menu of Objects stays in the visible area and each item can be hit`, async ({ browser, baseURL }) => {
    const context = await browser.newContext({ viewport: { width, height }, hasTouch: width < 500, baseURL });
    const page = await context.newPage();
    await seed(page, baseURL);
    await page.goto(`/_/browse/${BUCKET}/?ui=next`);
    const rows = page.locator('tbody tr');
    await expect(rows).toHaveCount(FILES.length, { timeout: 30_000 });
    for (const i of [0, 3, 8, FILES.length - 1]) {
      await rows.nth(i).scrollIntoViewIfNeeded();
      await rows.nth(i).getByRole('button', { name: /Menu$/ }).click();
      await expect(page.locator('.kit-popover')).toHaveCSS('opacity', '1');
      expect(await menuProblems(page), `row ${i}`).toEqual([]);
      await page.keyboard.press('Escape');
      await expect(page.locator('.kit-popover')).toBeHidden();
    }
    await context.close();
  });
}

test('a short phone viewport keeps the Main Menu in the visible area', async ({ browser, baseURL }) => {
  const context = await browser.newContext({ viewport: { width: 390, height: 420 }, hasTouch: true, baseURL });
  const page = await context.newPage();
  await seed(page, baseURL);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await page.getByRole('button', { name: 'Main Menu' }).click();
  await expect(page.locator('.kit-popover')).toHaveCSS('opacity', '1');
  expect(await menuProblems(page)).toEqual([]);
  await context.close();
});

test('beside the Details pane the Name column keeps 240 px from 1000 to 1300 px', async ({ page, baseURL }) => {
  test.setTimeout(120_000);
  await seed(page, baseURL);
  for (let width = 1000; width <= 1300; width += 20) {
    await page.setViewportSize({ width, height: 800 });
    await page.goto(`/_/browse/${BUCKET}/?ui=next&object=${FILES[0]}`);
    await expect(page.locator('.kit-pane')).toBeVisible({ timeout: 30_000 });
    const name = await page.getByRole('columnheader', { name: 'Name' }).evaluate((th) => th.getBoundingClientRect().width);
    expect(name, `Name column at ${width} px`).toBeGreaterThanOrEqual(240);
  }
});

test('no docs page scrolls sideways at 390 px, in the new and the classic interface', async ({ browser, baseURL }) => {
  test.setTimeout(300_000);
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, baseURL });
  const page = await context.newPage();
  await seed(page, baseURL);
  const docs = (await (await context.request.get('/_/api/docs')).json()) as { docs: { path: string }[] };
  const ids = docs.docs.map((d) => d.path.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, ''));
  expect(ids.length, 'the docs the binary serves').toBeGreaterThan(40);
  const wide: string[] = [];
  for (const ui of ['next', 'classic']) {
    await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
    for (const id of ids) {
      await page.goto(`/_/docs/${id}${ui === 'next' ? '?ui=next' : ''}`);
      // An article, or the index page (the README: its heading is for screen readers).
      await expect(page.locator('.docs-content, h1').first()).toBeAttached({ timeout: 30_000 });
      const over = await page.evaluate(() =>
        [document.documentElement, document.body, ...document.querySelectorAll('main, .docs-content')]
          .filter((el) => el.scrollWidth > el.clientWidth + 1)
          .map((el) => `${el.tagName} ${el.scrollWidth}>${el.clientWidth}`),
      );
      if (over.length > 0) wide.push(`${ui} ${id}: ${over.join(', ')}`);
    }
  }
  expect(wide).toEqual([]);
  await context.close();
});

test('a search link says which text Enter searches for, and starts no scan by itself', async ({ page, baseURL }) => {
  await seed(page, baseURL);
  let scans = 0;
  page.on('request', (r) => { if (r.url().includes('/api/admin/objects/search')) scans += 1; });
  await page.goto(`/_/browse/${BUCKET}/?ui=next&view=search&find=file`);
  await expect(page.getByRole('searchbox', { name: /^Search objects in / })).toHaveValue('file', { timeout: 30_000 });
  await expect(page.getByText('Press Enter to search')).toContainText('“file”');
  expect(scans).toBe(0);
  await page.keyboard.press('Enter');
  await expect(page.getByRole('link', { name: FILES[0] })).toBeVisible();
});

test('on a phone the Sessions lines show how, when and the address in full', async ({ browser, baseURL }) => {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, hasTouch: true, baseURL });
  const page = await context.newPage();
  await seed(page, baseURL);
  await page.goto('/_/admin/access/sessions?ui=next');
  const lines = page.locator('.next-wrap');
  await expect(lines.first()).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('main')).toContainText('From 127.0.0.1');
  const cut = await lines.evaluateAll((els) => els.filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => el.textContent));
  expect(cut, 'lines that are cut').toEqual([]);
  await context.close();
});

test('an account whose rules reach no part of the bucket sends no request for it', async ({ page, baseURL }) => {
  await seed(page, baseURL);
  await page.route('**/_/api/whoami', (route) =>
    route.fulfill({ json: { mode: 'iam', version: 'test', auth_method: 'iam_browser', user: { name: 'noaccess', access_key_id: 'AKNOACCESS', is_admin: false, permissions: [] } } }),
  );
  const asked: string[] = [];
  page.on('request', (r) => {
    const { pathname } = new URL(r.url());
    if (pathname.startsWith(`/${BUCKET}`)) asked.push(`${r.method()} ${pathname}`);
  });
  const errors: string[] = [];
  page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
  await page.goto(`/_/browse/${BUCKET}/uploads/?ui=next`);
  await expect(page.locator('main')).toBeVisible({ timeout: 30_000 });
  await page.waitForTimeout(1500);
  expect(asked, 'requests for the bucket').toEqual([]);
  expect(errors).toEqual([]);
});
