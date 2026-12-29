/** UX hunt r47, R47-2: a status chip with a long name never grows past its card; the name cuts, the state word stays whole. */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'signs in through open auth');

const PASSWORD = 'testpass';
const LONG = 'backend-with-a-very-long-name-that-cannot-fit-in-a-phone-card-1';

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

for (const width of [360, 1280]) {
  test(`R47-2: at ${width} px a long-name backend chip stays inside its card`, async ({ page, baseURL }, testInfo) => {
    await signIn(page, baseURL);
    await page.setViewportSize({ width, height: 900 });
    await page.route('**/_/api/admin/backends', async (route) => {
      if (route.request().method() !== 'GET') return route.fallback();
      const res = await route.fetch();
      const body = await res.json();
      body.backends[0].name = LONG;
      body.backends[0].health = { status: 'healthy', probed_at: 1 };
      await route.fulfill({ response: res, json: body });
    });
    await page.goto('/_/admin/dashboard?ui=next');
    const chip = page.locator('.kit-chip').first();
    await expect(chip).toBeVisible({ timeout: 30_000 });
    const m = await chip.evaluate((el) => {
      const card = el.closest('.kit-card')!;
      const cs = getComputedStyle(card);
      const inner = card.getBoundingClientRect().right - parseFloat(cs.paddingRight) - parseFloat(cs.borderRightWidth);
      const status = el.querySelector('.kit-status')!;
      return { chipRight: el.getBoundingClientRect().right, inner, stateClipped: status.scrollWidth > status.clientWidth + 1 };
    });
    expect(m.chipRight, 'the chip ends inside the card').toBeLessThanOrEqual(m.inner + 0.5);
    expect(m.stateClipped, 'the state word is whole').toBe(false);
    await page.screenshot({ path: testInfo.outputPath(`chip-${width}.png`) });
  });
}
