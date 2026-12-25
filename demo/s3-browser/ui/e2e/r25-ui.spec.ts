// R25-2 and R25-5, in a real browser, in both interfaces: a file that is no backup, and the notice that the proxy does not answer.
import { join } from 'node:path';
import { expect, test, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'r25-notice';
const CHOOSE_A_ZIP = 'Choose the .zip file from Download backup.';
const NOTICE = 'The proxy does not answer';
const UIS = ['classic', 'next'] as const;

async function signIn(page: Page, baseURL: string | undefined) {
  const res = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(res.ok()).toBe(true);
}

for (const ui of UIS) {
  test(`${ui}: a text file as a backup gets one plain sentence`, async ({ page, baseURL }, info) => {
    await signIn(page, baseURL);
    await page.goto(`/_/admin/system?ui=${ui}`);
    const file = { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('hello not a backup\n') };
    if (ui === 'classic') {
      const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: /Restore backup/i }).first().click()]);
      await chooser.setFiles(file);
    } else {
      const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: 'Restore Backup…' }).click()]);
      await chooser.setFiles(file);
      await page.getByRole('dialog', { name: 'Restore Backup' }).getByRole('button', { name: 'Restore Backup' }).click();
    }
    await expect(page.getByText(CHOOSE_A_ZIP)).toHaveCount(1);
    await expect(page.getByText(/Unexpected token|not valid JSON/)).toHaveCount(0);
    await page.screenshot({ path: join(process.env.E2E_SHOT_DIR ?? info.outputDir, `r25-2-${ui}.png`) });
  });
}

/** Every element with text that the notice covers (its centre hits the notice, not the element). */
async function coveredByNotice(page: Page): Promise<string[]> {
  return page.evaluate((title) => {
    const notice = [...document.querySelectorAll<HTMLElement>('.ant-alert, .kit-banner')].find((n) => n.textContent?.includes(title));
    if (!notice) return ['no notice'];
    const covered: string[] = [];
    for (const el of document.body.querySelectorAll<HTMLElement>('*')) {
      if (notice.contains(el) || el.contains(notice) || ![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent?.trim())) continue;
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0 || r.bottom <= 0 || r.top >= innerHeight || r.right <= 0 || r.left >= innerWidth) continue;
      const hit = document.elementFromPoint(Math.min(Math.max(r.left + r.width / 2, 0), innerWidth - 1), Math.min(Math.max(r.top + r.height / 2, 0), innerHeight - 1));
      if (hit && notice.contains(hit)) covered.push(`${el.tagName.toLowerCase()} "${el.textContent?.trim().slice(0, 40)}"`);
    }
    return covered;
  }, NOTICE);
}

for (const ui of UIS) {
  for (const width of [1280, 360]) {
    test(`${ui} at ${width} px: the first failed request shows the notice in the page flow and it covers nothing`, async ({ page, baseURL }, info) => {
      await signIn(page, baseURL);
      const api = page.context().request;
      await api.put(`${baseURL}/${BUCKET}`);
      for (const key of ['a.txt', 'b.txt']) expect((await api.put(`${baseURL}/${BUCKET}/${key}`, { data: key })).ok()).toBe(true);
      await page.setViewportSize({ width, height: 800 });
      await page.goto(`/_/browse/${BUCKET}/?ui=${ui}`);
      await expect(page.getByText('a.txt').first()).toBeVisible();
      await expect(page.getByText(NOTICE)).toHaveCount(0);
      const origin = new URL(page.url()).origin;
      let down = true;
      await page.route(`${origin}/**`, (route) => (down ? route.abort('connectionrefused') : route.fallback()));
      await page.evaluate(() => fetch('/_/api/whoami').catch(() => undefined));
      await expect(page.getByText(NOTICE).first()).toBeVisible({ timeout: 2_000 });
      const notice = page.locator('.ant-alert, .kit-banner').filter({ hasText: NOTICE }).first();
      expect(await notice.evaluate((n) => getComputedStyle(n).position)).not.toMatch(/fixed|absolute|sticky/);
      expect(await coveredByNotice(page)).toEqual([]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      await page.screenshot({ path: join(process.env.E2E_SHOT_DIR ?? info.outputDir, `r25-5-${ui}-${width}.png`) });
      // The next answer clears it.
      down = false;
      await expect(page.getByText(NOTICE)).toHaveCount(0, { timeout: 10_000 });
    });
  }
}
