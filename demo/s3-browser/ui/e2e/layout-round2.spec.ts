/**
 * Layout rules of the second UX pass that only a browser can show (R2-15, R2-16, R2-18, R2-19,
 * R1-47, R1-52): the disk banner takes one row, the phone header leaves the menu button free, an
 * unselected master-detail list is not capped, titles never break inside a word, no AntD table
 * scrolls sideways at 1024 and 768 px, and every control is 24 px at 390 px on a touch screen.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const ADMIN = [
  'dashboard', 'diagnostics/trace', 'diagnostics/delta-efficiency', 'diagnostics/audit', 'diagnostics/logs',
  'access/credentials', 'access/users', 'access/groups', 'access/external-auth', 'access/admission', 'access/sessions',
  'storage/backends', 'storage/buckets', 'storage/replication', 'storage/lifecycle', 'jobs',
  'integrations/event-delivery', 'integrations/event-outbox', 'system',
].map((p) => `/_/admin/${p}`);

async function signIn(page: Page, baseURL: string | undefined, ui: 'classic' | 'next') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((choice) => localStorage.setItem('dg-ui', choice), ui);
}

const settle = async (page: Page) => {
  await page.waitForLoadState('networkidle', { timeout: 5_000 }).catch(() => undefined);
  await page.waitForTimeout(300);
};

for (const width of [1440, 700]) {
  test(`R2-15: the filling-disk banner takes one row at ${width}px`, async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await page.setViewportSize({ width, height: 900 });
    await page.route('**/api/admin/storage/status', (route) =>
      route.fulfill({
        json: {
          state: 'filling_up',
          largest_file: 37e9,
          disk: { path: '/data', free_bytes: 40e9, total_bytes: 500e9 },
          measured_secs_ago: 3,
          cleanup: { unfinished_uploads: { count: 0, bytes: 0 }, cached_bytes: 0 },
        },
      }),
    );
    await page.goto('/_/admin/storage/backends?ui=next');
    const banner = page.locator('.kit-banner').first();
    await expect(banner).toBeVisible({ timeout: 30_000 });
    expect((await banner.boundingBox())!.height).toBeLessThan(70);
  });
}

test('R2-16: the phone header leaves the menu button free, the breadcrumb on its own row', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 320, height: 700 });
  await page.goto('/_/browse');
  const menu = page.getByRole('button', { name: 'Open navigation menu' });
  await expect(menu).toBeVisible({ timeout: 30_000 });
  const covered = await menu.evaluate((el) => {
    const r = el.getBoundingClientRect();
    const top = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    return !(top && el.contains(top));
  });
  expect(covered).toBe(false);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
});

test('R2-18: with no row open the list is not capped at 390px, and the empty detail pane is gone', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 390, height: 844 });
  for (const path of ['/_/admin/access/users', '/_/admin/access/groups']) {
    await page.goto(path);
    const list = page.locator('.dg-md-list');
    await expect(list).toBeVisible({ timeout: 30_000 });
    expect(await list.evaluate((el) => getComputedStyle(el).maxHeight), path).toBe('none');
    await expect(page.locator('.dg-md-detail')).toBeHidden();
  }
});

test.describe('R2-19: no page title of the new interface breaks inside a word at 390px', () => {
  for (const path of ADMIN) {
    test(path, async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'next');
      await page.setViewportSize({ width: 390, height: 844 });
      await page.goto(`${path}?ui=next`);
      await expect(page.locator('h1.next-title').first()).toBeVisible({ timeout: 30_000 });
      await page.evaluate(() => document.fonts.ready);
      const broken = await page.evaluate(() => {
        const out: string[] = [];
        for (const h of document.querySelectorAll('h1.next-title')) {
          const text = (h.textContent ?? '').trim();
          const range = document.createRange();
          for (const m of text.matchAll(/\S+/g)) {
            const node = [...h.childNodes].find((n) => n.nodeType === 3 && (n.textContent ?? '').includes(m[0]));
            if (!node) continue;
            const at = (node.textContent ?? '').indexOf(m[0]);
            range.setStart(node, at);
            range.setEnd(node, at + m[0].length);
            // One word on two lines has two client rects of different tops.
            if (new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size > 1) out.push(m[0]);
          }
        }
        return out;
      });
      expect(broken).toEqual([]);
    });
  }
});

for (const width of [1024, 768]) {
  test(`R1-47: no AntD table scrolls sideways at ${width}px`, async ({ page, baseURL }) => {
    test.setTimeout(120_000);
    await signIn(page, baseURL, 'classic');
    await page.setViewportSize({ width, height: 900 });
    const defects: string[] = [];
    for (const path of ADMIN) {
      await page.goto(path);
      await settle(page);
      const wide = await page.evaluate(() =>
        [...document.querySelectorAll('.ant-table-content, .ant-table-body')]
          .filter((el) => el.getClientRects().length > 0 && el.scrollWidth > el.clientWidth + 1)
          .map((el) => `${el.scrollWidth} > ${el.clientWidth}`),
      );
      for (const w of wide) defects.push(`${path}: ${w}`);
    }
    expect(defects).toEqual([]);
  });
}

/** The visible controls of the page that are under 24 px in a side, as text. */
async function smallControls(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const visible = (e: Element) => {
      const r = e.getBoundingClientRect();
      const s = getComputedStyle(e);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && Number(s.opacity) > 0.05;
    };
    const controls = [...document.querySelectorAll('a[href],button,input:not([type=hidden]),select,textarea,[role=button],[role=switch],[role=checkbox],[role=radio],[role=tab],[role=menuitem],[role=combobox],[tabindex="0"]')].filter(visible);
    return controls
      .filter((e) => !(e.tagName === 'A' && getComputedStyle(e).display === 'inline') && !e.closest('.sr-only'))
      .filter((e) => {
        const r = e.getBoundingClientRect();
        return r.height < 24 || r.width < 24;
      })
      .map((e) => {
        const r = e.getBoundingClientRect();
        return `${e.tagName.toLowerCase()}.${String(e.className).slice(0, 30)} ${Math.round(r.width)}x${Math.round(r.height)}`;
      });
  });
}

test('R1-52: every control is at least 24px at 390px on a touch screen (classic)', async ({ browser, baseURL }) => {
  test.setTimeout(180_000);
  const context = await browser.newContext({ baseURL, viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
  const page = await context.newPage();
  await signIn(page, baseURL, 'classic');
  // A table with rows draws its pager (AntD page links): the empty pages of a fresh proxy hide it.
  const row = { id: 1, kind: 'ObjectCreated', bucket: 'b', key: 'k', source: 's', occurred_at: 1e9, payload: {}, status: 'delivered', attempts: 1, next_attempt_at: null, claimed_by: null, claimed_at: null, delivered_at: 1e9, last_error: null, created_at: 1e9, deliveries: [] };
  await page.route('**/api/admin/event-outbox?*', (route) => route.fulfill({ json: { events: [row], records: [row], items: [row], total: 1, counts: {} } }));
  const small: string[] = [];
  for (const path of ['/_/browse', '/_/upload', ...ADMIN]) {
    await page.goto(path);
    await settle(page);
    const found = await smallControls(page);
    for (const f of found) small.push(`${path}: ${f}`);
  }
  // A field with text shows its clear icon (the log filters); it is a control too.
  await page.goto('/_/admin/diagnostics/logs');
  await settle(page);
  await page.getByLabel('Target (module)').fill('proxy');
  for (const f of await smallControls(page)) small.push(`logs with a filter: ${f}`);
  await context.close();
  expect(small).toEqual([]);
});
