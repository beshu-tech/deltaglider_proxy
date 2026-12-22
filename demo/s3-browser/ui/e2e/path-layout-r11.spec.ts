/**
 * R11-1: an object path wraps and stays readable at 390 and 820 px (Event Log, Search, job failures, classic event card):
 * no element reaches past the viewport, a row stays short, and the Requeue button is whole. The answers are fixed, so the
 * paths are long and the failure rows exist on any proxy.
 */
import { test, expect, type Locator, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const LONG = 'releases-mirror/builds/2026-12/nightly/linux-x86_64/deltaglider-proxy-2.4.0-rc1+build.12345/installer-full.tar.gz';
const SIZES = [{ width: 390, height: 844, rowMax: 230 }, { width: 820, height: 900, rowMax: 150 }];
const NOW = Math.floor(Date.now() / 1000);

const eventRow = (id: number, over: Record<string, unknown>) => ({
  id, kind: 'ObjectCreated', bucket: 'releases-mirror', key: LONG.slice('releases-mirror/'.length), source: 'api', occurred_at: NOW - 600, payload: null,
  status: 'failed', attempts: 5, next_attempt_at: null, claimed_by: null, claimed_at: null, delivered_at: null, created_at: NOW - 600, deliveries: [],
  last_error: 'webhook sink-fail: webhook returned HTTP 500 Internal Server Error', ...over,
});
const OUTBOX = {
  rows: [
    eventRow(3, {}),
    eventRow(2, { status: 'pending', attempts: 2, next_attempt_at: NOW + 90, key: 'tmp/b.txt', bucket: 'releases-mirror' }),
    eventRow(1, { status: 'delivered', attempts: 1, delivered_at: NOW - 500, last_error: null }),
  ],
  counts: { pending: 1, in_progress: 0, delivered: 1, failed: 1 }, total: 3, limit: 100, offset: 0, status: null, sort: 'occurred_at', order: 'desc',
  delivery_enabled: true, delivery_active: true, delivery_state: 'active',
};

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

/** Visible elements that reach past the viewport, and a page wider than it. */
async function overflowing(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const w = document.documentElement.clientWidth;
    const out: string[] = [];
    if (document.documentElement.scrollWidth > w) out.push(`document ${document.documentElement.scrollWidth} > ${w}`);
    for (const el of Array.from(document.body.querySelectorAll<HTMLElement>('*'))) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0 || getComputedStyle(el).visibility === 'hidden') continue;
      if (el.closest('[data-scroll-x], pre, .ant-table-body, .kit-sr-only, [aria-hidden="true"]')) continue;
      if (r.right > w + 1 || r.left < -1) out.push(`${el.tagName.toLowerCase()}.${String(el.className).slice(0, 40)} ${Math.round(r.left)}..${Math.round(r.right)} of ${w}: ${(el.textContent ?? '').slice(0, 30)}`);
    }
    return out.slice(0, 8);
  });
}

/** The path is whole (not cut), wraps in a box wider than a letter, and its row stays short. */
async function readablePath(path: Locator, rowMax: number) {
  const box = await path.first().evaluate((el) => {
    const r = el.getBoundingClientRect();
    const row = el.closest('tr, li, [role="row"], .kit-row, .ant-table-row, .ant-list-item') as HTMLElement | null;
    return { width: r.width, scrollOver: el.scrollWidth - el.clientWidth, whiteSpace: getComputedStyle(el).whiteSpace, text: el.textContent ?? '', row: row ? row.getBoundingClientRect().height : r.height };
  });
  expect(box.whiteSpace).toBe('normal');
  expect(box.scrollOver).toBeLessThanOrEqual(1);
  expect(box.width).toBeGreaterThan(150);
  expect(box.row).toBeLessThan(rowMax);
}

for (const size of SIZES) {
  test.describe(`${size.width}px`, () => {
    test.use({ viewport: { width: size.width, height: size.height } });

    test('next Event Log: the path wraps, Requeue is whole', async ({ page, baseURL }, testInfo) => {
      await signIn(page, baseURL, 'next');
      await page.route('**/_/api/admin/event-outbox?*', (route) => route.fulfill({ json: OUTBOX }));
      await page.goto('/_/admin/integrations/event-outbox?ui=next');
      const table = page.getByRole('table', { name: 'Events' });
      await expect(table).toBeVisible({ timeout: 30_000 });
      await readablePath(table.getByText(LONG, { exact: true }), size.rowMax);
      const requeue = table.getByRole('button', { name: 'Requeue', exact: true });
      await expect(requeue).toBeVisible();
      const b = (await requeue.boundingBox())!;
      expect(b.x).toBeGreaterThanOrEqual(0);
      expect(b.x + b.width).toBeLessThanOrEqual(size.width);
      // The header cells that show a name do not overlap each other (a stacked table, under 600 px, shows no header row).
      const heads = await table.getByRole('columnheader').evaluateAll((cells) =>
        cells.filter((c) => (c.textContent ?? '').trim() !== '').map((c) => { const r = c.querySelector('button')?.getBoundingClientRect() ?? c.getBoundingClientRect(); return [r.left, r.right]; }));
      for (let i = 1; size.width >= 600 && i < heads.length; i++) expect(heads[i][0], `header ${i} starts after header ${i - 1}`).toBeGreaterThanOrEqual(heads[i - 1][1] - 1);
      expect(await overflowing(page)).toEqual([]);
      await page.screenshot({ path: testInfo.outputPath(`event-log-${size.width}.png`), fullPage: true });
    });

    test('next Search: the path wraps', async ({ page, baseURL }, testInfo) => {
      await signIn(page, baseURL, 'next');
      await page.route('**/_/api/admin/objects/search?*', (route) =>
        route.fulfill({ json: { matches: [{ key: LONG, size: 1234, last_modified: new Date().toISOString() }], scanned: 1, cursor: null, complete: true } }));
      const bucket = `pl-${Date.now().toString(36)}`;
      expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
      await page.goto(`/_/browse/${bucket}/?ui=next&view=search&find=installer`);
      await page.getByRole('searchbox').focus();
      await page.keyboard.press('Enter');
      const link = page.getByRole('link', { name: LONG });
      await expect(link).toBeVisible({ timeout: 30_000 });
      await readablePath(link.getByText(LONG, { exact: true }), size.rowMax);
      expect(await overflowing(page)).toEqual([]);
      await page.screenshot({ path: testInfo.outputPath(`search-${size.width}.png`), fullPage: true });
    });

    test('next job failures: the path wraps', async ({ page, baseURL }, testInfo) => {
      await signIn(page, baseURL, 'next');
      const run = {
        id: 'maintenance:7', job_id: 'maintenance:7', kind: 'copy', name: 'copy', scope: { bucket: 'releases-mirror' }, trigger: 'oneoff', status: 'completed',
        progress: { processed: 0, bytes: 0, failed: 1, skipped: 0 }, origin: 'api', started_by: 'dana', detail: {},
      };
      await page.route('**/_/api/admin/jobs/runs*', (route) => route.fulfill({ json: { runs: [run] } }));
      await page.route('**/_/api/admin/jobs/maintenance%3A7/failures*', (route) =>
        route.fulfill({ json: { total: 1, failures: [{ id: 1, occurred_at: NOW - 60, object_key: LONG.slice('releases-mirror/'.length), bucket: 'releases-mirror', error: 'The bucket tmpsrc does not exist' }] } }));
      await page.goto('/_/admin/jobs?ui=next&job=maintenance%3A7');
      const path = page.getByText(LONG, { exact: true });
      await expect(path.first()).toBeVisible({ timeout: 30_000 });
      await readablePath(path, size.rowMax);
      expect(await overflowing(page)).toEqual([]);
      await page.screenshot({ path: testInfo.outputPath(`job-failures-${size.width}.png`), fullPage: true });
    });

    test('classic event card: the path wraps', async ({ page, baseURL }, testInfo) => {
      await signIn(page, baseURL, 'classic');
      await page.route('**/_/api/admin/event-outbox?*', (route) => route.fulfill({ json: OUTBOX }));
      await page.goto('/_/admin/integrations/event-outbox?ui=classic');
      const path = page.getByText(LONG, { exact: true });
      await expect(path.first()).toBeVisible({ timeout: 30_000 });
      if (size.width < 600) await readablePath(path, size.rowMax);
      expect(await overflowing(page)).toEqual([]);
      await page.screenshot({ path: testInfo.outputPath(`classic-events-${size.width}.png`), fullPage: true });
    });
  });
}
