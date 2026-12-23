/**
 * UX hunt r15, in a real browser: a text-only scroll box takes keyboard focus (R15-5), the classic Audit filter shows its
 * whole placeholder at 320 px (R15-10), a long rule name is cut in the drawer title (R15-11), the next Event log keeps an
 * object key whole (R15-13) and an icon-only button names itself in a tooltip in both interfaces (R15-14).
 */
import AxeBuilder from '@axe-core/playwright';
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const SHOTS = process.env.UI_R15_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

test('classic Audit log at 200% zoom: the table scroller takes focus and has a name', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 640, height: 800 });
  await page.goto('/_/admin/diagnostics/audit?ui=classic');
  const scroller = page.getByRole('region', { name: /^Audit log/ });
  await expect(scroller).toBeVisible({ timeout: 30_000 });
  await expect(scroller).toHaveAttribute('tabindex', '0');
  await scroller.focus();
  await expect(scroller).toBeFocused();
  const axe = await new AxeBuilder({ page }).withRules(['scrollable-region-focusable']).analyze();
  expect(axe.violations.map((v) => v.id)).toEqual([]);
  await shot(page, 'classic-audit-640');
});

// A phone has a coarse pointer: its fields are 16 px (theme.css), so the placeholder is wider.
test.describe('on a phone', () => {
  test.use({ hasTouch: true });
for (const width of [320, 390]) {
  test(`classic Audit log: the whole filter placeholder shows at ${width}px`, async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    await page.setViewportSize({ width, height: 844 });
    await page.goto('/_/admin/diagnostics/audit?ui=classic');
    const input = page.getByRole('textbox', { name: 'Filter audit entries' });
    await expect(input).toBeVisible({ timeout: 30_000 });
    const facts = await input.evaluate((el) => {
      const field = el as HTMLInputElement;
      const css = getComputedStyle(field);
      const ctx = document.createElement('canvas').getContext('2d')!;
      ctx.font = css.font;
      const inner = field.clientWidth - parseFloat(css.paddingLeft) - parseFloat(css.paddingRight);
      return { placeholder: field.placeholder, inner, text: ctx.measureText(field.placeholder).width };
    });
    await shot(page, `classic-audit-filter-${width}`);
    expect(facts.text, JSON.stringify(facts)).toBeLessThanOrEqual(facts.inner);
  });
}
});

test('classic rule drawer: a 400-character name is cut in the title, inside the drawer', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'classic');
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto('/_/admin/storage/replication?ui=classic');
  await page.getByRole('button', { name: 'New replication rule' }).first().click({ timeout: 30_000 });
  const title = page.locator('.ant-drawer-title');
  await expect(title).toBeVisible();
  await page.getByRole('textbox', { name: /rule name/i }).fill('x'.repeat(400));
  await expect(title).toContainText('Replication');
  const wrapper = page.locator('.ant-drawer-content-wrapper');
  // The drawer slides in: measure after it rests inside the viewport.
  await expect.poll(async () => (await wrapper.boundingBox())!.x + (await wrapper.boundingBox())!.width).toBeLessThanOrEqual(1281);
  const facts = await title.evaluate((el) => {
    const box = el.closest('.ant-drawer-content-wrapper')!.getBoundingClientRect();
    const r = el.getBoundingClientRect();
    return { right: r.right, drawerRight: box.right, scroll: el.scrollWidth, client: el.clientWidth };
  });
  await shot(page, 'classic-drawer-long-name');
  expect(facts.right, JSON.stringify(facts)).toBeLessThanOrEqual(facts.drawerRight);
  expect(facts.scroll, JSON.stringify(facts)).toBeLessThanOrEqual(facts.client + 1);
  // The draft tag stays reachable at the end of the title.
  await expect(title.locator('.ant-tag')).toBeVisible();
});

const NOW = Math.floor(Date.now() / 1000);
const outboxRow = (id: number, over: Record<string, unknown> = {}) => ({
  id, kind: 'object_created', bucket: 'releases', key: `sessup/big16/${id}.bin`, source: 's3_put', occurred_at: NOW - 60, payload: {},
  status: 'failed', attempts: 5, next_attempt_at: null, claimed_by: null, claimed_at: null, delivered_at: null,
  last_error: 'Connection refused (os error 111) while posting to the webhook', created_at: NOW - 60, deliveries: [], ...over,
});

async function mockOutbox(page: Page) {
  await page.route(/\/_\/api\/admin\/event-outbox\?/, (route) =>
    route.fulfill({
      json: {
        rows: [outboxRow(1), outboxRow(2, { key: 'sessup/big16/a-much-longer-object-name-than-the-others-0.bin' }), outboxRow(3, { status: 'delivered', last_error: null, attempts: 1 })],
        counts: { pending: 0, in_progress: 0, delivered: 1, failed: 2 }, total: 3, limit: 100, offset: 0, status: null, sort: 'occurred_at', order: 'desc',
        delivery_enabled: true, delivery_active: true, delivery_state: 'failing', last_delivery_error: 'Connection refused',
      },
    }),
  );
}

test('next Event log at 1440px: an object key stays whole on one line', async ({ page, baseURL }) => {
  await signIn(page, baseURL, 'next');
  await mockOutbox(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/_/admin/integrations/event-outbox?ui=next');
  const cell = page.getByText('releases/sessup/big16/1.bin', { exact: true });
  await expect(cell).toBeVisible({ timeout: 30_000 });
  await shot(page, 'next-event-log-1440');
  const facts = await page.getByRole('table').evaluate((table) => {
    const rows = [...table.querySelectorAll('tbody tr')].map((tr) => {
      const span = tr.querySelector('td .kit-mono') as HTMLElement;
      const chars: { c: string; top: number }[] = [];
      const walker = document.createTreeWalker(span, NodeFilter.SHOW_TEXT);
      for (let n = walker.nextNode() as Text | null; n; n = walker.nextNode() as Text | null) {
        for (let i = 0; i < n.length; i++) {
          const r = document.createRange();
          r.setStart(n, i);
          r.setEnd(n, i + 1);
          chars.push({ c: n.data[i], top: Math.round(r.getBoundingClientRect().top) });
        }
      }
      const badBreaks = chars.flatMap((x, i) => (i > 0 && x.top !== chars[i - 1].top && !/[/\-_.]/.test(chars[i - 1].c) ? [i] : []));
      return { text: span.textContent, badBreaks, width: span.getBoundingClientRect().width };
    });
    return { rows, table: table.getBoundingClientRect().width };
  });
  // A key breaks only after a slash, hyphen, underscore or dot (never inside a word), and the object column takes at least a third of the table.
  for (const r of facts.rows) expect(r.badBreaks, JSON.stringify(facts)).toEqual([]);
  for (const r of facts.rows) expect(r.width, JSON.stringify(facts)).toBeGreaterThan(facts.table / 3);
});

// Every classic admin page (adminNavigation.tsx).
const CLASSIC_PAGES = [
  'dashboard', 'diagnostics/trace', 'diagnostics/delta-efficiency', 'diagnostics/audit', 'diagnostics/logs',
  'access/credentials', 'access/users', 'access/groups', 'access/external-auth', 'access/admission', 'access/sessions',
  'storage/backends', 'storage/buckets', 'storage/replication', 'storage/lifecycle', 'jobs',
  'integrations/event-delivery', 'integrations/event-outbox', 'system',
].map((p) => `/_/admin/${p}`);

test.describe('an icon-only button names itself in a tooltip', () => {
  test('next: the row menu of an object', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await page.setViewportSize({ width: 1280, height: 800 });
    const bucket = `r15t-${Date.now().toString(36)}`;
    expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
    expect((await page.context().request.put(`/${bucket}/a.txt`, { data: 'hello' })).ok()).toBe(true);
    await page.goto(`/_/browse/${bucket}/?ui=next`);
    const menu = page.getByRole('button', { name: /^a\.txt Menu$/ });
    await expect(menu).toBeVisible({ timeout: 30_000 });
    const box = (await menu.boundingBox())!;
    // Stepped moves make a real pointer: react-aria shows a tooltip on pointer hover, not on a jump.
    await page.mouse.move(box.x - 40, box.y - 40);
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2, { steps: 12 });
    await expect(page.getByRole('tooltip')).toHaveText(/a\.txt Menu/, { timeout: 5_000 });
    await shot(page, 'next-row-menu-tooltip');
  });

  // One test per page: each has its own 30 s budget, so a slow host fails one page and names it.
  for (const page_ of [...CLASSIC_PAGES, '/_/browse/<bucket>/']) {
    test(`classic ${page_}: every icon-only button and link, the pager arrows included, has a title that starts with its name`, async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'classic');
      await page.setViewportSize({ width: 1280, height: 800 });
      await mockOutbox(page);
      let path = page_;
      if (page_.includes('<bucket>')) {
        const bucket = `r16i-${Date.now().toString(36)}`;
        expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
        path = page_.replace('<bucket>', bucket);
      }
      await page.goto(`${path}?ui=classic`);
      await expect(page.locator('main, [role="main"]').first()).toBeVisible({ timeout: 30_000 });
      // The page draws its lists and filters after its first answers: look at the whole page.
      await page.waitForLoadState('networkidle', { timeout: 5_000 }).catch(() => undefined);
      const bare = await page.evaluate(() =>
        [...document.querySelectorAll('button, a')]
          .filter((b) => !(b.textContent ?? '').trim() && b.getAttribute('aria-label') && b.getBoundingClientRect().width > 0)
          .filter((b) => !(b.getAttribute('title') ?? '').startsWith(b.getAttribute('aria-label') ?? '\0'))
          .map((b) => b.getAttribute('aria-label')),
      );
      expect(bare, path).toEqual([]);
      await shot(page, `classic-icon-buttons-${page_.replace(/\W+/g, '-')}`);
    });
  }
});
