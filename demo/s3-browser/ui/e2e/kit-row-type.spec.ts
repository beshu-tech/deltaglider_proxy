/**
 * A row with a title and a body (?ui=next) reads as two levels: the title is semibold, the body is
 * regular, they are at least 4 px apart, and the pair has at least 8 px above and below it in the row.
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';
const PAGES = ['/_/admin/diagnostics/audit?ui=next', '/_/admin/diagnostics/logs?ui=next'];

async function seeRows(page: Page, baseURL: string | undefined, path: string) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.goto(path);
  const rows = page.locator('.kit-row:has(> .kit-row__text > .kit-row__sub)');
  await expect(rows.first()).toBeVisible({ timeout: 30_000 });
  return rows;
}

for (const path of PAGES) {
  test(`a row title is semibold and spaced from its body: ${path}`, async ({ page, baseURL }) => {
    const rows = await seeRows(page, baseURL, path);
    const count = await rows.count();
    expect(count).toBeGreaterThan(0);
    for (let i = 0; i < count; i++) {
      const m = await rows.nth(i).evaluate((row) => {
        const label = row.querySelector('.kit-row__label')!;
        const sub = row.querySelector('.kit-row__sub')!;
        const [r, l, s] = [row, label, sub].map((e) => e.getBoundingClientRect());
        return { titleWeight: Number(getComputedStyle(label).fontWeight), bodyWeight: Number(getComputedStyle(sub).fontWeight), gap: s.top - l.bottom, above: l.top - r.top, below: r.bottom - s.bottom };
      });
      expect(m.titleWeight, 'title weight').toBeGreaterThanOrEqual(600);
      expect(m.bodyWeight, 'body weight').toBeLessThanOrEqual(400);
      expect(m.gap, 'gap between title and body').toBeGreaterThanOrEqual(4);
      expect(m.above, 'space above the pair').toBeGreaterThanOrEqual(8);
      expect(m.below, 'space below the pair').toBeGreaterThanOrEqual(8);
    }
  });
}
