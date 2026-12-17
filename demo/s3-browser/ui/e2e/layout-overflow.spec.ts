/**
 * Layout check of the main pages in both interfaces (classic and `?ui=next`) at
 * 1440, 1024, 768, 390 and 320 px: no page may overflow the viewport sideways, and
 * no visible element may reach past its right edge (a `pre`, a `data-scroll-x`
 * box and an AntD table body scroll on purpose).
 */
import { test, expect, request, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = `lo-${Date.now().toString(36)}`;
const WIDTHS = [1440, 1024, 768, 390, 320];
const ADMIN = [
  'dashboard',
  'diagnostics/trace',
  'diagnostics/delta-efficiency',
  'diagnostics/audit',
  'diagnostics/logs',
  'access/credentials',
  'access/users',
  'access/groups',
  'access/external-auth',
  'access/admission',
  'access/sessions',
  'storage/backends',
  'storage/buckets',
  'storage/replication',
  'storage/lifecycle',
  'jobs',
  'integrations/event-delivery',
  'integrations/event-outbox',
  'system',
].map((p) => `/_/admin/${p}`);
const PAGES = ['/_/browse', `/_/browse/${BUCKET}/`, `/_/browse/${BUCKET}/releases/1.610.0/`, ...ADMIN];
// A very long name in a folder with several versions: the name must truncate, never widen the page.
const KEYS = [
  'releases/1.62.0/app.zip',
  'releases/1.610.0/app.zip',
  `releases/1.610.0/${'a-very-long-object-name-'.repeat(6)}.bin`,
];

test.beforeAll(async ({ playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  for (const key of KEYS) expect((await api.put(`/${BUCKET}/${key}`, { data: Buffer.alloc(40_000, 7) })).ok()).toBe(true);
  await api.dispose();
});

/** The elements that reach past the right edge of the viewport, one line each. */
async function overflows(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const d = document.documentElement;
    if (d.scrollWidth > d.clientWidth) out.push(`page: scrollWidth ${d.scrollWidth} > clientWidth ${d.clientWidth}`);
    for (const el of [document.body, ...document.querySelectorAll('main, [role="main"]')]) {
      if (el.scrollWidth > el.clientWidth + 1 && getComputedStyle(el).overflowX === 'visible') out.push(`${el.tagName.toLowerCase()}: scrollWidth ${el.scrollWidth} > clientWidth ${el.clientWidth}`);
    }
    const vw = d.clientWidth;
    for (const el of document.querySelectorAll('body *')) {
      const r = el.getBoundingClientRect();
      if (r.width === 0 || r.height === 0 || r.right <= vw + 1) continue;
      const s = getComputedStyle(el);
      if (s.visibility === 'hidden' || s.display === 'none' || s.position === 'fixed' || Number(s.opacity) === 0) continue;
      let scrolls = false;
      for (let a: Element | null = el; a && a !== document.body; a = a.parentElement) {
        if (a.tagName === 'PRE' || a.hasAttribute('data-scroll-x') || a.matches('.ant-table-content, .ant-table-body')) scrolls = true;
      }
      if (scrolls) continue;
      const own = [...el.childNodes].some((n) => n.nodeType === 3 && (n.textContent ?? '').trim());
      if (el.children.length > 0 && !own && !['BUTTON', 'A', 'INPUT', 'SELECT'].includes(el.tagName)) continue;
      out.push(`${el.tagName.toLowerCase()}.${String(el.className).slice(0, 40)} right=${Math.round(r.right)} "${(el.textContent ?? '').trim().slice(0, 24)}"`);
    }
    return out.slice(0, 8);
  });
}

for (const ui of ['classic', 'next'] as const) {
  for (const width of WIDTHS) {
    test(`no main page overflows sideways: ${ui}, ${width}px`, async ({ page, baseURL }) => {
      test.setTimeout(240_000);
      const ctx = page.context();
      const login = await ctx.request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
      expect(login.ok()).toBe(true);
      await page.addInitScript((choice) => localStorage.setItem('dg-ui', choice), ui);
      await page.setViewportSize({ width, height: 900 });
      const defects: string[] = [];
      for (const path of PAGES) {
        await page.goto(ui === 'next' ? `${path}?ui=next` : path);
        await page.waitForLoadState('networkidle', { timeout: 5_000 }).catch(() => undefined);
        await page.waitForTimeout(300);
        for (const d of await overflows(page)) defects.push(`${path}: ${d}`);
      }
      expect(defects).toEqual([]);
    });
  }
}

test.afterAll(async ({ baseURL }) => {
  const api = await request.newContext({ baseURL });
  for (const key of KEYS) await api.delete(`/${BUCKET}/${key}`);
  await api.delete(`/${BUCKET}`);
  await api.dispose();
});
