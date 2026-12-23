/**
 * Shell rules of the fourth UX pass that only a browser shows: one left edge for every Settings page,
 * placeholders that read as hints, no clipped text and no mid-word identifier break at 390 px, a menu
 * that clears the bottom tab bar, and a sign-in whose form does not move when it fails.
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';
const SETTINGS = [
  'diagnostics/trace', 'diagnostics/delta-efficiency', 'diagnostics/audit', 'diagnostics/logs',
  'access/credentials', 'access/users', 'access/groups', 'access/external-auth', 'access/admission', 'access/sessions',
  'storage/backends', 'storage/buckets', 'storage/replication', 'storage/lifecycle', 'jobs',
  'integrations/event-delivery', 'integrations/event-outbox', 'system',
].map((p) => `/_/admin/${p}`);

async function signIn(page: Page, baseURL: string | undefined, theme: 'light' | 'dark' = 'light') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((t) => {
    localStorage.setItem('dg-ui', 'next');
    localStorage.setItem('dg-theme', t);
  }, theme);
}

async function ready(page: Page, path: string) {
  await page.goto(`${path}?ui=next`);
  await expect(page.locator('h1.next-title').first()).toBeVisible({ timeout: 30_000 });
  await page.evaluate(() => document.fonts.ready);
}

test.describe('open access', () => {
  test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

  test('every Settings page starts its content on the same left edge', async ({ page, baseURL }) => {
    test.setTimeout(120_000);
    await signIn(page, baseURL);
    await page.setViewportSize({ width: 1440, height: 900 });
    const edges: Record<string, number> = {};
    for (const path of SETTINGS) {
      await ready(page, path);
      edges[path] = await page.locator('.next-clamp').evaluate((el) => Math.round(el.getBoundingClientRect().left));
    }
    expect([...new Set(Object.values(edges))], JSON.stringify(edges)).toHaveLength(1);
  });

  for (const theme of ['light', 'dark'] as const) {
    test(`an empty field's placeholder is a lighter italic hint, not a value (${theme})`, async ({ page, baseURL }) => {
      await signIn(page, baseURL, theme);
      await page.setViewportSize({ width: 1280, height: 900 });
      await ready(page, '/_/admin/diagnostics/trace');
      const hint = await page.locator('input.kit-erow__input[placeholder]').first().evaluate((el) => {
        const ph = getComputedStyle(el, '::placeholder');
        const ink = getComputedStyle(el);
        // A mixed colour computes to color(srgb 0.4 0.4 0.5), a plain one to rgb(12, 22, 41).
        const rgb = (c: string) => (c.match(/[\d.]+/g) ?? []).slice(0, 3).map((v) => Number(v) * (c.startsWith('color(') ? 255 : 1));
        const lum = (c: string) => {
          const [r, g, b] = rgb(c).map((v) => ((v / 255) <= 0.03928 ? v / 255 / 12.92 : (((v / 255) + 0.055) / 1.055) ** 2.4));
          return 0.2126 * r + 0.7152 * g + 0.0722 * b;
        };
        const [a, b] = [lum(ph.color), lum(ink.color)].sort((x, y) => y - x);
        return { style: ph.fontStyle, ratio: (a + 0.05) / (b + 0.05), placeholder: ph.color, ink: ink.color };
      });
      expect(hint.style).toBe('italic');
      expect(hint.ratio, `${hint.placeholder} against ${hint.ink}`).toBeGreaterThanOrEqual(2.6);
    });
  }

  test.describe('at 390 px', () => {
    test.use({ viewport: { width: 390, height: 844 } });

    test('no dropdown and no placeholder of a Settings page is clipped', async ({ page, baseURL }) => {
      test.setTimeout(120_000);
      await signIn(page, baseURL);
      // A bucket of 17 digits and letters is the value that a select of the page may hold (other specs create such names).
      expect((await page.context().request.put('/a-179798442444800')).ok()).toBe(true);
      const clipped: string[] = [];
      for (const path of SETTINGS) {
        await ready(page, path);
        const found = await page.evaluate(() => {
          const out: string[] = [];
          for (const el of document.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>('input[placeholder], textarea[placeholder]')) {
            if (el.value !== '' || el.getClientRects().length === 0) continue;
            const text = el.placeholder.split('\n')[0];
            const s = getComputedStyle(el, '::placeholder');
            const ctx = document.createElement('canvas').getContext('2d')!;
            ctx.font = `${s.fontStyle} ${s.fontWeight} ${s.fontSize} ${s.fontFamily}`;
            if (ctx.measureText(text).width > el.clientWidth) out.push(`placeholder "${text}"`);
          }
          // A select clips when its box is narrower than its chosen value (the list of options opens at its own width).
          for (const el of document.querySelectorAll<HTMLSelectElement>('select.kit-select')) {
            if (el.getClientRects().length === 0) continue;
            const used = el.getBoundingClientRect().width;
            const s = getComputedStyle(el);
            const ctx = document.createElement('canvas').getContext('2d')!;
            ctx.font = `${s.fontStyle} ${s.fontWeight} ${s.fontSize} ${s.fontFamily}`;
            // The value, the padding and the arrow of the control (18 px).
            const wanted = ctx.measureText(el.selectedOptions[0]?.label ?? '').width + parseFloat(s.paddingLeft) + parseFloat(s.paddingRight) + 18;
            if (wanted > used + 1 || el.getBoundingClientRect().right > innerWidth) out.push(`select "${el.selectedOptions[0]?.label}" (${Math.round(used)} < ${Math.round(wanted)})`);
          }
          return out;
        });
        for (const f of found) clipped.push(`${path}: ${f}`);
      }
      expect(clipped).toEqual([]);
    });

    test('an identifier in a row breaks only after an underscore', async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'dark');
      await ready(page, '/_/admin/system');
      const bad = await page.evaluate(() => {
        const out: string[] = [];
        for (const el of document.querySelectorAll('.kit-row__below, .kit-row__sub, .kit-group__caption, .kit-group__intro, .kit-erow__help')) {
          const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          for (let n = walker.nextNode(); n; n = walker.nextNode()) {
            const text = n.textContent ?? '';
            for (const m of text.matchAll(/[A-Za-z0-9]+(?:_[A-Za-z0-9]+)+/g)) {
              const range = document.createRange();
              let prevTop: number | undefined;
              for (let i = 0; i < m[0].length; i++) {
                range.setStart(n, m.index! + i);
                range.setEnd(n, m.index! + i + 1);
                const top = Math.round(range.getBoundingClientRect().top);
                if (prevTop !== undefined && top !== prevTop && m[0][i - 1] !== '_') out.push(`${m[0]} breaks before "${m[0].slice(i)}"`);
                prevTop = top;
              }
            }
          }
        }
        return out;
      });
      expect(bad).toEqual([]);
    });

    test('the main menu stays clear of the bottom tab bar', async ({ page, baseURL }) => {
      await signIn(page, baseURL);
      await page.setViewportSize({ width: 390, height: 380 });
      await ready(page, '/_/admin/storage/backends');
      await page.getByRole('button', { name: 'Main Menu' }).click();
      const menu = page.getByRole('menu', { name: 'Main Menu' });
      await expect(menu).toBeVisible();
      const bar = await page.locator('.kit-switcher--bottom').boundingBox();
      const box = await menu.locator('xpath=ancestor::*[contains(@class,"kit-popover")][1]').boundingBox();
      expect(bar).not.toBeNull();
      expect(box!.y + box!.height, 'the bottom of the menu against the top of the tab bar').toBeLessThanOrEqual(bar!.y);
    });
  });
});

test.describe('bootstrap sign-in', () => {
  test.skip(process.env.E2E_AUTH !== 'bootstrap', 'needs a password sign-in');

  test('the sign-in has the wordmark; a wrong password moves nothing above the button and refocuses the field', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.goto('/_/admin/storage/backends?ui=next');
    const field = page.getByLabel('Admin Password');
    await expect(field).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('.next-wordmark')).toContainText(/DeltaGlider\s+Proxy/i);
    const top = async () => ({ h1: (await page.locator('h1').boundingBox())!.y, field: (await field.boundingBox())!.y });
    const before = await top();
    await field.fill('not-the-password');
    await page.getByRole('button', { name: 'Sign In' }).click();
    await expect(page.getByRole('alert')).toBeVisible({ timeout: 15_000 });
    expect(await top()).toEqual(before);
    await expect(field).toBeFocused();
  });
});
