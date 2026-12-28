/**
 * UX hunt r45, R45-1: the section chip in the title of the classic review dialog never breaks inside its word
 * ("storag|e") and never runs under the close button, at 360 px and at 1280 px.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'signs in through open auth');

const PASSWORD = 'testpass';

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
}

// Each page stages one edit; its section is the text of the chip.
const PAGES = [
  {
    section: 'advanced',
    path: '/_/admin/system',
    edit: async (page: Page) => {
      const field = page.getByRole('textbox', { name: 'Reference cache size (MiB)' });
      await expect(field).toBeVisible({ timeout: 30_000 });
      await field.fill('321');
    },
  },
  {
    section: 'storage',
    path: '/_/admin/storage/lifecycle',
    edit: async (page: Page) => {
      const run = page.getByRole('switch', { name: 'Run lifecycle rules on schedule' });
      await expect(run).toBeVisible({ timeout: 30_000 });
      await run.click();
    },
  },
];

for (const { section, path, edit } of PAGES)
for (const width of [360, 1280]) {
  test(`R45-1: at ${width} px the ${section} chip in the review title stays whole and clear of the close button`, async ({ page, baseURL }, testInfo) => {
    await page.setViewportSize({ width, height: 900 });
    await signIn(page, baseURL);
    await page.goto(path);
    await edit(page);
    await page.getByRole('button', { name: /Review & apply/ }).first().click();
    const dialog = page.getByRole('dialog');
    await expect(dialog.getByText('Review changes before applying')).toBeVisible();
    const chip = dialog.locator('.ant-modal-title code');
    await expect(chip).toHaveText(section);
    const box = await chip.evaluate((el) => {
      const range = document.createRange();
      range.selectNodeContents(el);
      const close = document.querySelector('.ant-modal-close')?.getBoundingClientRect();
      const r = el.getBoundingClientRect();
      return { pieces: Array.from(range.getClientRects()).filter((x) => x.width > 0).length, right: r.right, closeLeft: close?.left ?? Infinity, clipped: el.scrollWidth > el.clientWidth + 1 };
    });
    expect(box.pieces, 'the chip text is one piece: no break inside the word').toBe(1);
    expect(box.clipped, 'the chip is not clipped').toBe(false);
    expect(box.right, 'the chip stays left of the close button').toBeLessThanOrEqual(box.closeLeft + 1);
    await page.screenshot({ path: testInfo.outputPath(`review-${section}-${width}.png`) });
  });
}

// UX hunt r46, R46-5: a status chip of the next Dashboard keeps its state word whole, whatever the length of the backend name.
test('R46-5: at 360 px a backend chip with a long name keeps "Reachable" whole inside the pill', async ({ page, baseURL }, testInfo) => {
  const longName = 'backend-with-a-very-long-name-that-the-operator-picked-for-it';
  await page.setViewportSize({ width: 360, height: 900 });
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.route('**/_/api/admin/backends', async (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    const res = await route.fetch();
    const body = await res.json();
    body.backends[0].name = longName;
    body.backends[0].health = { status: 'healthy', probed_at: 1 };
    await route.fulfill({ response: res, json: body });
  });
  await page.goto('/_/admin/dashboard?ui=next');
  const chip = page.locator('.kit-chip', { hasText: 'Reachable' }).first();
  await expect(chip).toBeVisible({ timeout: 30_000 });
  await expect(chip.locator('.kit-chip__name')).toHaveAttribute('title', longName);
  const box = await chip.evaluate((el) => {
    const status = el.querySelector('.kit-status > span:last-child')!;
    const range = document.createRange();
    range.selectNodeContents(status);
    const c = el.getBoundingClientRect();
    const s = status.getBoundingClientRect();
    return { pieces: Array.from(range.getClientRects()).filter((x) => x.width > 0).length, statusRight: s.right, chipRight: c.right, chipLeft: c.left, viewport: window.innerWidth };
  });
  expect(box.pieces, 'the state word is one piece: no break inside the word').toBe(1);
  expect(box.statusRight, 'the state word stays inside the pill').toBeLessThanOrEqual(box.chipRight + 1);
  expect(box.chipRight, 'the pill stays inside the page').toBeLessThanOrEqual(box.viewport);
  await page.screenshot({ path: testInfo.outputPath('dashboard-chip-360.png') });
});
