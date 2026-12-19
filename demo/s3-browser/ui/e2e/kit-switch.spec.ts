/**
 * The knob of a kit switch (?ui=next) sits flush left when the switch is off and flush right when
 * it is on: the gap between the knob and the track edge on the side it moved to equals the gap at
 * the top and at the bottom. The knob once stopped 8 px short of the right edge, because the track
 * was laid out in content-box. A click also never scrolls the page: the hidden input of a switch
 * that is not positioned sat at the page's edge, so focusing it scrolled the page and the next
 * click (Dashboard, Refresh Automatically) landed on another element.
 */
import { test, expect, type Locator, type Page } from './fixtures';

const PASSWORD = 'testpass';
const TOLERANCE = 1;
const PAGES = ['/_/admin/dashboard?ui=next', '/_/admin/diagnostics/logs?ui=next', '/_/admin/diagnostics/audit?ui=next'];

async function gaps(row: Locator) {
  const track = (await row.locator('.kit-switch').boundingBox())!;
  const knob = (await row.locator('.kit-switch__knob').boundingBox())!;
  return {
    left: knob.x - track.x,
    right: track.x + track.width - (knob.x + knob.width),
    top: knob.y - track.y,
    bottom: track.y + track.height - (knob.y + knob.height),
  };
}

/** Wait for the knob's slide, then check it touches the gap on the side of the state. */
async function expectFlush(row: Locator, on: boolean) {
  await expect
    .poll(async () => {
      const g = await gaps(row);
      const side = on ? g.right : g.left;
      return Math.max(Math.abs(side - g.top), Math.abs(side - g.bottom));
    }, { message: `knob is flush ${on ? 'right' : 'left'}` })
    .toBeLessThanOrEqual(TOLERANCE);
}

/** The page itself never scrolls: the app scrolls inside its panes. */
async function expectPageStill(page: Page) {
  expect(await page.evaluate(() => document.scrollingElement?.scrollTop ?? 0)).toBe(0);
}

async function expectState(row: Locator, on: boolean) {
  await expect.poll(async () => (await row.getAttribute('data-selected')) === 'true').toBe(on);
}

async function seeSwitches(page: Page, baseURL: string | undefined, path: string) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.goto(path);
  const rows = page.locator('.kit-row--switch');
  await expect(rows.first()).toBeVisible({ timeout: 30_000 });
  return rows;
}

for (const path of PAGES) {
  test(`the switch knob is flush at both ends: ${path}`, async ({ page, baseURL }) => {
    const rows = await seeSwitches(page, baseURL, path);
    const count = await rows.count();
    expect(count).toBeGreaterThan(0);
    for (let i = 0; i < count; i++) {
      const row = rows.nth(i);
      const startsOn = (await row.getAttribute('data-selected')) === 'true';
      await expectFlush(row, startsOn);
      await row.click();
      await expectState(row, !startsOn);
      await expectFlush(row, !startsOn);
      await expectPageStill(page);
      await row.click();
      await expectState(row, startsOn);
      await expectFlush(row, startsOn);
      await expectPageStill(page);
    }
  });
}
