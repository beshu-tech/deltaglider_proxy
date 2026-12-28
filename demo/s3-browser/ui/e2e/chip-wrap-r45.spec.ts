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
