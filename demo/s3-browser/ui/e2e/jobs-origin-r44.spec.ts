/**
 * UX hunt r44, R44-2: in the classic Jobs list at 360 px the long "Started by" text (a run that the proxy started for a
 * quota check) wraps inside its half of the card and never runs under the "Started … took" text.
 * The answers are fixed, so the run exists on any proxy.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const NOW = Math.floor(Date.now() / 1000);
const RUN = {
  id: 'maintenance:44', job_id: 'maintenance:44', kind: 'bucket-scan', name: 'bucket-scan', scope: { bucket: 'releases' }, trigger: 'oneoff', status: 'completed',
  progress: { processed: 12, bytes: 1234, failed: 0, skipped: 0 }, origin: 'quota', started_by: null, detail: {},
  created_at: NOW - 720, started_at: NOW - 720, finished_at: NOW - 720,
};

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
}

/** The boxes of the text itself (not of its container) in the cell of one column. */
async function textBoxes(page: Page, col: string) {
  return page.locator(`[data-col="${col}"]`).first().evaluate((cell) => {
    const out: { left: number; right: number; top: number; bottom: number }[] = [];
    const walk = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      if (!(n.textContent ?? '').trim()) continue;
      const range = document.createRange();
      range.selectNodeContents(n);
      for (const r of Array.from(range.getClientRects())) if (r.width > 0) out.push({ left: r.left, right: r.right, top: r.top, bottom: r.bottom });
    }
    const box = cell.getBoundingClientRect();
    return { text: out, cellRight: box.right };
  });
}

for (const width of [360, 420]) {
  test(`R44-2: at ${width} px the "Started by" text does not run under "Started"`, async ({ page, baseURL }, testInfo) => {
    await page.setViewportSize({ width, height: 900 });
    await signIn(page, baseURL);
    await page.route('**/_/api/admin/jobs/runs*', (route) => route.fulfill({ json: { runs: [RUN] } }));
    await page.goto('/_/admin/jobs');
    await expect(page.getByText('The proxy, for a quota check')).toBeVisible({ timeout: 30_000 });
    const origin = await textBoxes(page, 'origin');
    const when = await textBoxes(page, 'when');
    expect(origin.text.length).toBeGreaterThan(0);
    expect(when.text.length).toBeGreaterThan(0);
    for (const o of origin.text) {
      expect(o.right, 'the origin text stays in its own half').toBeLessThanOrEqual(origin.cellRight + 1);
      for (const w of when.text) {
        const apart = o.right <= w.left + 1 || w.right <= o.left + 1 || o.bottom <= w.top + 1 || w.bottom <= o.top + 1;
        expect(apart, `origin ${JSON.stringify(o)} and started ${JSON.stringify(w)} do not touch`).toBe(true);
      }
    }
    await page.screenshot({ path: testInfo.outputPath(`jobs-${width}.png`), fullPage: true });
  });
}
