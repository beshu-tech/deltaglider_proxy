/**
 * Classic interface on a phone: the Objects pager stays reachable under a status bar that wraps (open access seeds the
 * folder), and the sign-in divider "or use credentials" stays on one line (bootstrap mode: a provider shows on the sign-in page).
 */
import { test, expect, proxy, request, type Page } from './fixtures';

const PASSWORD = 'testpass';

/** The centre of `selector` hits the element itself (or a child), not something drawn over it. */
async function hitsItself(page: Page, selector: string): Promise<string> {
  return page.evaluate((sel) => {
    const el = document.querySelector<HTMLElement>(sel);
    if (!el) return 'missing';
    const r = el.getBoundingClientRect();
    const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
    return hit && el.contains(hit) ? 'ok' : `covered by ${hit?.tagName ?? 'nothing'} "${hit?.textContent?.slice(0, 60) ?? ''}"`;
  }, selector);
}

test.describe('Objects pager', () => {
  test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');
  const BUCKET = 'phone-pager';
  const COUNT = 700;

  test.beforeAll(async () => {
    const http = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
    expect((await http.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
    await http.put(`/${BUCKET}`);
    const keys = Array.from({ length: COUNT }, (_, i) => `seed/object-${String(i).padStart(4, '0')}.txt`);
    for (let i = 0; i < keys.length; i += 50) {
      const puts = keys.slice(i, i + 50).map((k) => http.put(`/${BUCKET}/${k}`, { data: `body of ${k}` }));
      for (const r of await Promise.all(puts)) expect(r.ok()).toBe(true);
    }
    await http.dispose();
  });

  for (const [width, height] of [[360, 740], [375, 667]]) {
    test(`at ${width} px the status bar leaves the page numbers and Next Page free, and Next Page opens page 2`, async ({ browser, baseURL }) => {
      const context = await browser.newContext({ viewport: { width, height }, hasTouch: true, baseURL });
      const page = await context.newPage();
      await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
      await page.goto(`/_/browse/${BUCKET}/seed/`);
      const status = page.getByRole('status').filter({ hasText: /Page 1 of 7/ });
      await expect(status).toBeVisible({ timeout: 30_000 });
      // No scrolling: the pager shows where the page puts it, as a phone user sees it.
      expect(await hitsItself(page, '.ant-pagination-item-2')).toBe('ok');
      expect(await hitsItself(page, '.ant-pagination-next')).toBe('ok');
      const box = (await page.locator('.ant-pagination-next').boundingBox())!;
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
      await expect(page.getByRole('status').filter({ hasText: /Page 2 of 7/ })).toBeVisible();
      await context.close();
    });
  }
});

test.describe('Sign-in divider', () => {
  test.skip(process.env.E2E_AUTH !== 'bootstrap', 'the sign-in page shows only with sign-in on');

  test('at 360 px "or use credentials" stays on one line between two lines', async ({ browser, baseURL }) => {
    const admin = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
    expect((await admin.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
    const made = await admin.post('/_/api/admin/ext-auth/providers', {
      data: { name: 'phone-idp', provider_type: 'oidc', enabled: true, display_name: 'Phone IdP', client_id: 'c', client_secret: 's', issuer_url: 'https://idp.phone.invalid', scopes: 'openid email' },
    });
    expect(made.ok(), await made.text()).toBe(true);
    const id = (await made.json()).id as number;
    try {
      const context = await browser.newContext({ viewport: { width: 360, height: 740 }, baseURL });
      const page = await context.newPage();
      await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
      await page.goto('/_/browse');
      await page.getByRole('button', { name: 'Sign in with credentials instead' }).click({ timeout: 30_000 });
      const text = page.getByText('or use credentials', { exact: true });
      await expect(text).toBeVisible({ timeout: 30_000 });
      const box = await page.evaluate(() => {
        const div = document.querySelector('.dg-login-divider')!;
        const label = [...div.children].find((c) => c.textContent?.trim() === 'or use credentials')!;
        const range = document.createRange();
        range.selectNodeContents(label);
        const tops = new Set([...range.getClientRects()].filter((r) => r.width > 0).map((r) => Math.round(r.top)));
        const lines = [...div.children].filter((c) => c !== label).map((c) => c.getBoundingClientRect().width);
        return { textLines: tops.size, labelFill: getComputedStyle(label).backgroundColor, lines };
      });
      expect(box.textLines, 'the label is one line').toBe(1);
      expect(box.labelFill, 'the label has no fill of its own').toBe('rgba(0, 0, 0, 0)');
      expect(box.lines).toHaveLength(2);
      for (const w of box.lines) expect(w, 'each divider line shows').toBeGreaterThan(16);
      await context.close();
    } finally {
      await admin.delete(`/_/api/admin/ext-auth/providers/${id}`, { headers: { 'If-Match': '*' } });
      await admin.dispose();
    }
  });
});
