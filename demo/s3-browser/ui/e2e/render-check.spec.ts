/**
 * Render check of the opt-in screens (src/next/, `?ui=next`): each state of
 * Objects (listing, selection mode, details pane) and Settings (Backends list,
 * backend detail, Edit Connection dialog, narrow sidebar; Users list, user
 * detail, New User dialog and its secret step, Add Permission Rule dialog) at 390, 730 and 1280 px,
 * in the light and the dark theme. A state fails on horizontal page overflow,
 * a clipped cell, row or button (unless it is marked `data-truncate`),
 * overlapping siblings in a bar or row, a visible `hidden` element, a row menu
 * outside the viewport, or any axe violation. One test sets the kit handles
 * (src/kit/theme.ts) and reads them back from real elements. Screenshots go to the test
 * output; set RENDER_CHECK_SHOTS=<dir> to copy them there too.
 */
import { copyFileSync, mkdirSync } from 'node:fs';
import { basename, join } from 'node:path';
import AxeBuilder from '@axe-core/playwright';
import { test, expect, request, type Page, type TestInfo } from '@playwright/test';
import { kitThemeCss } from '../src/kit/theme';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const BUCKET = `rc-${Date.now().toString(36)}`;
const KEYS = [
  'app/v1.0.0/app-linux-x86_64.tar.gz',
  'app/v1.0.1/app-linux-x86_64.tar.gz',
  'docs/readme.md',
  'nightly/2026/12/build-0001.zip',
  'CHANGELOG.md',
  'notes.txt',
  'a-very-long-object-name-that-has-to-truncate-in-the-table-and-never-overflow-the-page.bin',
];
const WIDTHS = [390, 730, 1280];
const THEMES = ['light', 'dark'] as const;
const TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'];

test.describe.configure({ timeout: 120_000 });

test.beforeAll(async ({ playwright, baseURL }) => {
  const api = await playwright.request.newContext({ baseURL });
  expect((await api.put(`/${BUCKET}`)).ok()).toBe(true);
  const body = Buffer.alloc(40_000, 7);
  for (const key of KEYS) expect((await api.put(`/${BUCKET}/${key}`, { data: body })).ok()).toBe(true);
  await api.dispose();
});

/** Layout defects of the current page, one line each (empty = clean). */
async function layoutDefects(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    const d = document.documentElement;
    const name = (el: Element) =>
      `${el.tagName.toLowerCase()}${el.className && typeof el.className === 'string' ? '.' + el.className.trim().split(/\s+/).join('.') : ''} "${(el.textContent ?? '').trim().slice(0, 30)}"`;
    const shown = (el: Element) => {
      const r = el.getBoundingClientRect();
      const s = getComputedStyle(el);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
    };
    if (d.scrollWidth > d.clientWidth) out.push(`page overflows: scrollWidth ${d.scrollWidth} > ${d.clientWidth}`);

    for (const el of document.querySelectorAll('td, th, tr, button, a, [role="menuitem"], .kit-topbar > *, .kit-actionbar')) {
      // Visually hidden text (sr-only, 1 px) and marked truncation are meant to clip.
      if (!shown(el) || el.getBoundingClientRect().width <= 1 || el.closest('[data-truncate]')) continue;
      if (el.scrollWidth > el.clientWidth + 1) out.push(`clipped: ${name(el)} (${el.scrollWidth} > ${el.clientWidth})`);
    }

    const rows = document.querySelectorAll('.kit-topbar, .kit-topbar > *, .kit-actionbar, .kit-table__row, .kit-path__list, .next-pane-actions, .kit-switcher');
    for (const row of rows) {
      const kids = [...row.children].filter(shown);
      for (let i = 0; i < kids.length; i++)
        for (let j = i + 1; j < kids.length; j++) {
          const a = kids[i].getBoundingClientRect();
          const b = kids[j].getBoundingClientRect();
          const w = Math.min(a.right, b.right) - Math.max(a.left, b.left);
          const h = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
          if (w > 1 && h > 1) out.push(`overlap in ${name(row)}: ${name(kids[i])} / ${name(kids[j])}`);
        }
    }

    // A collapsed `hidden="until-found"` panel keeps a zero-size box: shown() skips it.
    for (const el of document.querySelectorAll('[hidden]')) {
      if (shown(el) && el.checkVisibility()) out.push(`hidden but shown: ${name(el)}`);
    }

    // Every row text has one type style (size and spacing); names and keys in mono are their own style.
    const styles = new Map<string, string>();
    for (const el of document.querySelectorAll('.kit-row__label, .kit-row__value')) {
      if (!shown(el) || el.closest('.kit-mono') || el.querySelector('.kit-mono')) continue;
      const s = getComputedStyle(el);
      const style = `${s.fontSize} word-spacing ${s.wordSpacing} letter-spacing ${s.letterSpacing}`;
      if (!styles.has(style)) styles.set(style, name(el));
    }
    if (styles.size > 1) out.push(`row text styles differ: ${[...styles].map(([s, n]) => `${n}: ${s}`).join(' / ')}`);
    return out;
  });
}

/** The visible focus rings around the focused element: itself and every ancestor with an outline. */
async function focusRings(page: Page): Promise<string[]> {
  return page.evaluate(() => {
    const out: string[] = [];
    for (let el = document.activeElement; el && el !== document.body; el = el.parentElement) {
      const s = getComputedStyle(el);
      if (s.outlineStyle !== 'none' && parseFloat(s.outlineWidth) > 0) out.push(String(el.className));
    }
    return out;
  });
}

/** The heights of the table rows, rounded to the pixel. */
async function rowHeights(page: Page): Promise<number[]> {
  return page.locator('tbody .kit-table__row').evaluateAll((rows) => rows.map((r) => Math.round(r.getBoundingClientRect().height)));
}

/** WCAG contrast of two computed colours, `rgb()` or `color(srgb …)` (alpha ignored). */
function contrast(a: string, b: string): number {
  const lum = (c: string) => {
    const scale = c.startsWith('color(srgb') ? 1 : 255;
    const [r, g, bl] = (c.replace('color(srgb', '').match(/[\d.]+/g) ?? []).slice(0, 3).map((v) => {
      const s = Number(v) / scale;
      return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * bl;
  };
  const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** Focus lands on `target`, by real keyboard events only. */
async function expectFocused(target: import('@playwright/test').Locator, what: string) {
  await expect(target, `${what}: focus returns`).toBeFocused({ timeout: 5_000 });
}

async function axeViolations(page: Page): Promise<string[]> {
  const { violations } = await new AxeBuilder({ page }).withTags(TAGS).analyze();
  return violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.slice(0, 3).map((n) => n.target.join(' ')).join(', ')}`);
}

async function shoot(page: Page, testInfo: TestInfo, label: string) {
  const file = testInfo.outputPath(`${label}.png`);
  await page.screenshot({ path: file });
  await testInfo.attach(label, { path: file, contentType: 'image/png' });
  const dir = process.env.RENDER_CHECK_SHOTS;
  if (dir) {
    mkdirSync(dir, { recursive: true });
    copyFileSync(file, join(dir, basename(file)));
  }
}

async function check(page: Page, testInfo: TestInfo, label: string) {
  // No transition or spinner mid-way: measure the settled page.
  await page.waitForFunction(() => document.getAnimations().every((a) => a.playState !== 'running' || a.effect?.getComputedTiming().iterations === Infinity));
  await shoot(page, testInfo, label);
  expect.soft(await layoutDefects(page), `${label}: layout`).toEqual([]);
  expect.soft(await axeViolations(page), `${label}: axe`).toEqual([]);
}

for (const theme of THEMES) {
  for (const width of WIDTHS) {
    test(`Objects screen renders cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
      await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
      await page.setViewportSize({ width, height: 800 });
      const tag = `${theme}-${width}`;

      // 1. The listing.
      await page.goto(`/_/browse/${BUCKET}/?ui=next`);
      const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
      await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
      await check(page, testInfo, `objects-${tag}`);
      // The bucket name shows once: in the title or in the path bar, never both.
      const named = await page.locator('.kit-topbar, .kit-path').evaluateAll(
        (els, b) => els.flatMap((el) => [...el.querySelectorAll('*')]).filter((n) => n.children.length === 0 && n.textContent?.trim() === b && n.getBoundingClientRect().width > 1).length,
        BUCKET,
      );
      expect.soft(named, `${tag}: the bucket name shows once at the bucket root`).toBe(1);
      const heights = await rowHeights(page);

      // The last row's menu opens inside the viewport.
      await page.getByRole('button', { name: 'notes.txt Menu' }).click();
      const menu = page.getByRole('menu');
      await expect(menu).toBeVisible();
      const box = await menu.boundingBox();
      expect(box, 'row menu box').not.toBeNull();
      expect.soft(box!.x >= 0 && box!.y >= 0 && box!.x + box!.width <= width && box!.y + box!.height <= 800, `row menu inside the viewport: ${JSON.stringify(box)}`).toBe(true);
      await shoot(page, testInfo, `row-menu-${tag}`);
      await page.keyboard.press('Escape');
      await expect(menu).toBeHidden();

      // 2. Selection mode.
      for (const name of ['notes.txt', 'CHANGELOG.md']) {
        await page.getByRole('checkbox', { name: `Select ${name}` }).focus();
        await page.keyboard.press('Space');
      }
      await expect(page.getByText('2 Selected')).toBeVisible();
      await expect(page.getByRole('toolbar', { name: 'Actions for Selection' })).toBeVisible();
      await check(page, testInfo, `selection-${tag}`);
      // Rows keep one height: in selection mode, selected or not.
      const selHeights = await rowHeights(page);
      expect.soft(new Set([...heights, ...selHeights]).size, `${tag}: row heights ${heights} / selection ${selHeights}`).toBe(1);
      await page.getByRole('button', { name: 'Cancel' }).click();
      await expect(page.getByText('2 Selected')).toBeHidden();

      // 3. The details pane (a deep link).
      await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
      const pane = page.getByRole('complementary', { name: 'notes.txt' });
      await expect(pane).toBeVisible({ timeout: 30_000 });
      await expect(pane.getByText('Content type')).toBeVisible();
      await check(page, testInfo, `details-${tag}`);
    });
  }
}

test('Objects screen: the kit handles restyle every kit surface', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?object=notes.txt&ui=next`);
  const pane = page.getByRole('complementary', { name: 'notes.txt' });
  await expect(pane.getByText('Content type')).toBeVisible({ timeout: 30_000 });
  const accent = 'rebeccapurple';
  await page.addStyleTag({ content: kitThemeCss({ radius: '0', accent, font: 'serif' }) });

  /** Computed `prop` of the first element that matches `selector`. */
  const css = (selector: string, prop: string) =>
    page.locator(selector).first().evaluate((el, p) => getComputedStyle(el).getPropertyValue(p), prop);
  /** How this browser computes a colour value: the reference for a background or an outline. */
  const computed = (value: string) =>
    page.evaluate((v) => {
      const probe = document.body.appendChild(document.createElement('i'));
      probe.style.backgroundColor = v;
      const out = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return out;
    }, value);

  // Radius 0: square corners on a button, a boxed group, a text field and a dialog.
  expect(await css('.kit-btn--suggested', 'border-radius')).toBe('0px');
  expect(await css('.kit-box', 'border-radius')).toBe('0px');
  await page.getByRole('button', { name: 'Filter Objects' }).click();
  expect(await css('.next-filter', 'border-radius')).toBe('0px');
  // The accent: the suggested button, the selection tint and the focus ring.
  expect(await css('.kit-btn--suggested', 'background-color')).toBe(await computed(accent));
  expect(await css('.kit-btn--suggested', 'font-family')).toBe('serif');
  const select = page.getByRole('checkbox', { name: 'Select CHANGELOG.md' });
  await select.focus();
  await page.keyboard.press('Space');
  await expect(select).toBeChecked();
  expect(await css('.kit-table__row[data-selected]', 'background-color')).toBe(await computed(`color-mix(in srgb, ${accent} 16%, transparent)`));
  expect(await css('.kit-checkbox[data-focus-visible] .kit-checkbox__box', 'outline-color')).toBe(await computed(accent));
  // The font reaches body text and a menu that renders outside the app (the button above too).
  expect(await css('.kit-table__cell', 'font-family')).toBe('serif');
  await page.keyboard.press('Space');
  await expect(select).not.toBeChecked();
  await page.getByRole('button', { name: 'notes.txt Menu' }).click();
  await expect(page.getByRole('menu')).toBeVisible();
  expect(await css('.kit-popover', 'font-family')).toBe('serif');
  expect(await css('.kit-popover', 'border-radius')).toBe('0px');
  await page.getByRole('menuitem', { name: 'Delete…' }).click();
  const dialog = page.getByRole('alertdialog', { name: 'Delete “notes.txt”?' });
  await expect(dialog).toBeVisible();
  expect(await css('.kit-dialog', 'border-radius')).toBe('0px');
  expect(await css('.kit-dialog', 'font-family')).toBe('serif');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
});

test('Objects screen: the URL holds the view, Back works, and the choice is remembered', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });

  // A folder row is a real link; Back returns to the bucket.
  const app = table.getByRole('link', { name: 'app', exact: true });
  await expect(app).toHaveAttribute('href', `/_/browse/${BUCKET}/app/?ui=next`);
  await app.click();
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=next$`));
  await expect(page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'app' })).toHaveAttribute('aria-current', 'page');
  await page.goBack();
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible();

  // The sort is in the URL and survives a reload.
  await page.getByRole('columnheader', { name: 'Size' }).getByRole('button').click();
  await expect(page).toHaveURL(/[?&]sort=size-asc/);
  await page.reload();
  await expect(page.getByRole('columnheader', { name: 'Size' })).toHaveAttribute('aria-sort', 'ascending');

  // An object opens the pane in the URL; Back closes it.
  await table.getByRole('link', { name: 'notes.txt' }).click();
  await expect(page).toHaveURL(/[?&]object=notes\.txt/);
  await expect(page.getByRole('complementary', { name: 'notes.txt' })).toBeVisible();
  await page.goBack();
  await expect(page.getByRole('complementary', { name: 'notes.txt' })).toBeHidden();
  await expect(page).not.toHaveURL(/object=/);

  // The choice is remembered: the classic URL now opens the Objects screen ...
  await page.goto(`/_/browse/${BUCKET}/`);
  await expect(page).toHaveURL(/[?&]ui=next/);
  await expect(table).toBeVisible();

  // ... until the main menu switches back, which is remembered too.
  await page.getByRole('button', { name: 'Main Menu' }).click();
  await page.getByRole('menuitem', { name: 'Use Classic Interface' }).click();
  await expect(page).not.toHaveURL(/ui=next/);
  await page.goto(`/_/browse/${BUCKET}/`);
  await expect(page).not.toHaveURL(/ui=next/);
  await expect(page.locator('.next-app')).toHaveCount(0);
});

test('Objects screen: one key is one navigation, and selection mode keeps the folder', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const folder = `/_/browse/${BUCKET}/nightly/2026/12/?ui=next`;
  await page.goto(folder);
  await expect(page.getByRole('link', { name: 'build-0001.zip' })).toBeVisible();
  const before = await page.evaluate(() => history.length);
  await page.locator('#objects-main').focus();
  await page.keyboard.press('Backspace');
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/nightly/2026/\\?ui=next$`));
  // A second handler of the same key would move again: give it the time to.
  await page.waitForTimeout(500);
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/nightly/2026/\\?ui=next$`));
  expect(await page.evaluate(() => history.length)).toBe(before + 1);

  await page.goto(folder);
  const select = page.getByRole('checkbox', { name: 'Select build-0001.zip' });
  await select.focus();
  await page.keyboard.press('Space');
  await expect(select).toBeChecked();
  await page.locator('#objects-main').focus();
  await page.keyboard.press('ArrowLeft');
  await page.waitForTimeout(500);
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/nightly/2026/12/\\?ui=next$`));
  await expect(select).toBeChecked();
});

test('Objects screen: a closed dialog, menu, pane or selection mode gives focus back', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
  await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });

  // A confirmation opened from a row menu: Esc, then Cancel.
  const rowMenu = page.getByRole('button', { name: 'notes.txt Menu' });
  for (const close of ['Escape', 'Cancel'] as const) {
    await rowMenu.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('menu')).toBeVisible();
    await page.keyboard.press('End');
    await page.keyboard.press('Enter');
    const ask = page.getByRole('alertdialog', { name: 'Delete “notes.txt”?' });
    await expect(ask).toBeVisible();
    if (close === 'Escape') await page.keyboard.press('Escape');
    else {
      await expect(ask.getByRole('button', { name: 'Cancel' })).toBeFocused();
      await page.keyboard.press('Enter');
    }
    await expect(ask).toBeHidden();
    await expectFocused(rowMenu, `delete confirmation, ${close}`);
  }

  // About, from the main menu.
  const mainMenu = page.getByRole('button', { name: 'Main Menu' });
  await mainMenu.focus();
  await page.keyboard.press('Enter');
  await page.getByRole('menuitem', { name: 'About DeltaGlider Proxy' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('alertdialog', { name: 'DeltaGlider Proxy' })).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('alertdialog')).toHaveCount(0);
  await expectFocused(mainMenu, 'About');

  // The details pane: its Close button returns to the row that opened it.
  const link = table.getByRole('link', { name: 'notes.txt' });
  await link.focus();
  await page.keyboard.press('Enter');
  const pane = page.getByRole('complementary', { name: 'notes.txt' });
  await expect(pane).toBeVisible();
  await pane.getByRole('button', { name: 'Close Details' }).focus();
  await page.keyboard.press('Enter');
  await expect(pane).toBeHidden();
  await expectFocused(link, 'details pane');

  // Selection mode: Copy To… comes back to its button; Cancel to the box that started the mode.
  const box = page.getByRole('checkbox', { name: 'Select notes.txt' });
  await box.focus();
  await page.keyboard.press('Space');
  const copyTo = page.getByRole('button', { name: 'Copy To…' });
  await copyTo.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expectFocused(copyTo, 'Copy To');
  await page.getByRole('button', { name: 'Cancel' }).focus();
  await page.keyboard.press('Enter');
  await expect(page.getByText('1 Selected')).toBeHidden();
  await expectFocused(box, 'selection mode Cancel');
});

const PASSWORD = 'testpass';

async function admin(baseURL: string | undefined) {
  const ctx = await request.newContext({ baseURL, extraHTTPHeaders: { Origin: baseURL ?? '' } });
  expect((await ctx.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  return ctx;
}

async function signIn(page: Page, url: string) {
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

test.describe('Settings', () => {
  // Never contacted: probes are off in e2e, and an unresolvable host is not an SSRF refusal.
  const S3 = 'rc-s3';
  const LIST = '/_/admin/storage/backends?ui=next';

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    const res = await ctx.post('/_/api/admin/backends', {
      data: { name: S3, type: 's3', endpoint: 'https://s3.render-check.invalid', region: 'eu-central-1', force_path_style: true, access_key_id: 'rc-key-id', secret_access_key: 'rc-secret', set_default: false },
    });
    expect(res.ok(), await res.text()).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    await ctx.delete(`/_/api/admin/backends/${S3}`);
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Backends screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The list.
        await signIn(page, LIST);
        await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });
        const row = page.getByRole('link', { name: new RegExp(`^${S3}`) });
        await expect(row).toContainText('S3-compatible');
        await check(page, testInfo, `backends-${tag}`);
        // A view switcher entry that opens a classic page says so; Dashboard is a view, not a section.
        const dash = page.getByRole('navigation', { name: 'Views' }).getByRole('link', { name: /^Dashboard.*opens the classic interface/ });
        await expect(dash).toBeVisible();
        // The leave mark stays on the label's line, also in the narrow bottom bar.
        const markLine = await dash.evaluate((a) => {
          const mid = (el: Element) => { const r = el.getBoundingClientRect(); return r.top + r.height / 2; };
          return Math.abs(mid(a.querySelector('.kit-leave')!) - mid(a.querySelector('.kit-leave')!.previousElementSibling!));
        });
        expect(markLine, 'leave mark is on the label line').toBeLessThanOrEqual(2);
        if (width >= 900) {
          const sections = page.getByRole('navigation', { name: 'Settings sections' });
          await expect(sections.getByRole('link', { name: /^Dashboard/ })).toHaveCount(0);
          await expect(sections.getByRole('link', { name: /^Buckets.*opens the classic interface/ })).toBeVisible();
          await expect(sections.getByRole('link', { name: 'Backends', exact: true })).toBeVisible();
        }

        // 2. The narrow sidebar is a drawer; Esc closes it.
        if (width < 900) {
          await page.getByRole('button', { name: 'Settings Sections' }).click();
          const nav = page.getByRole('navigation', { name: 'Settings sections' });
          await expect(nav.getByRole('link', { name: 'Backends' })).toBeFocused();
          await check(page, testInfo, `sidebar-${tag}`);
          await page.keyboard.press('Escape');
          await expect(nav).toBeHidden();
        }

        // 3. The detail.
        await row.click();
        await expect(page).toHaveURL(new RegExp(`/_/admin/storage/backends/${S3}\\?ui=next$`));
        await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Connection' })).toBeVisible();
        await check(page, testInfo, `backend-${tag}`);

        // 4. The Edit Connection dialog.
        await page.getByRole('button', { name: 'Edit Connection…' }).click();
        const dialog = page.getByRole('dialog', { name: `Edit Connection of ${S3}` });
        await expect(dialog.getByRole('textbox', { name: 'Region' })).toHaveValue('eu-central-1');
        await check(page, testInfo, `edit-connection-${tag}`);
        await dialog.getByRole('button', { name: 'Cancel' }).click();
        await expect(dialog).toBeHidden();
      });
    }
  }

  test('Backends: the URL holds the view, Back works, and the choice is remembered', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, LIST);
    await page.getByRole('link', { name: new RegExp(`^${S3}`) }).click();
    await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible({ timeout: 30_000 });

    // The path bar and browser Back both return to the list.
    await page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'Backends' }).click();
    await expect(page).toHaveURL(/\/_\/admin\/storage\/backends\?ui=next$/);
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: S3 })).toBeVisible();
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible();

    // A backend the server does not know is a page, not a crash.
    await page.goto('/_/admin/storage/backends/no-such-backend?ui=next');
    await expect(page.getByText('No Backend Named “no-such-backend”')).toBeVisible({ timeout: 30_000 });

    // The choice is remembered: the classic URL opens the new screen ...
    await page.goto('/_/admin/storage/backends');
    await expect(page).toHaveURL(/\?ui=next$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Backends' })).toBeVisible({ timeout: 30_000 });

    // ... until the main menu switches back, which is remembered too.
    await page.getByRole('button', { name: 'Main Menu' }).click();
    await page.getByRole('menuitem', { name: 'Use Classic Interface' }).click();
    await expect(page).not.toHaveURL(/ui=next/);
    await page.goto('/_/admin/storage/backends');
    await expect(page).not.toHaveURL(/ui=next/);
    await expect(page.locator('.next-app')).toHaveCount(0);
  });

  test('Backends: a closed dialog gives focus back to its button', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signIn(page, `/_/admin/storage/backends/${S3}?ui=next`);
    const edit = page.getByRole('button', { name: 'Edit Connection…' });
    await expect(edit).toBeVisible({ timeout: 30_000 });
    await edit.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('dialog', { name: `Edit Connection of ${S3}` })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expectFocused(edit, 'Edit Connection');
  });
});

// Last in the file: an IAM user turns the open proxy into an IAM proxy until the last user is deleted.
test.describe('Users', () => {
  test.describe.configure({ mode: 'serial' });
  const GROUP = 'rc-engineering';
  const CI = 'rc-ci-uploader';
  const LIST = '/_/admin/access/users?ui=next';
  // Fixed test keys of a throwaway admin user: once a user exists, sign-in asks for keys.
  const ADMIN_KEY = 'RCADMINKEY0001';
  const ADMIN_SECRET = 'rc-admin-secret-0123456789abcdef';

  async function signInWithKeys(page: Page, url: string) {
    await page.goto(url);
    await page.getByLabel('Access key ID', { exact: true }).fill(ADMIN_KEY);
    await page.getByLabel('Secret access key', { exact: true }).fill(ADMIN_SECRET);
    await page.getByRole('button', { name: /^Sign in$/i }).click();
  }

  test.beforeAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    const group = await ctx.post('/_/api/admin/groups', { data: { name: GROUP, description: '', permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] } });
    expect(group.ok(), await group.text()).toBe(true);
    const users = [
      { name: CI, enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'write', 'list'], resources: ['releases/firmware/*'] }, { id: 0, effect: 'Deny', actions: ['delete'], resources: ['releases/*'] }] },
      { name: 'rc-backup-reader', enabled: false, permissions: [] },
      { name: 'rc-a-very-long-user-name-that-has-to-truncate-in-the-table', enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] },
      { name: 'rc-admin', enabled: true, access_key_id: ADMIN_KEY, secret_access_key: ADMIN_SECRET, permissions: [{ id: 0, effect: 'Allow', actions: ['*'], resources: ['*'] }] },
    ];
    for (const u of users) {
      const res = await ctx.post('/_/api/admin/users', { data: u });
      expect(res.ok(), await res.text()).toBe(true);
      if (u.name === CI) {
        const add = await ctx.post(`/_/api/admin/groups/${(await group.json()).id}/members`, { data: { user_id: (await res.json()).id } });
        expect(add.ok(), await add.text()).toBe(true);
      }
    }
    await ctx.dispose();
  });

  test.afterAll(async ({ baseURL }) => {
    // Every user, also the ones the dialog created: no user returns the proxy to open access.
    const ctx = await admin(baseURL);
    for (const u of (await (await ctx.get('/_/api/admin/users')).json()) as Array<{ id: number }>) await ctx.delete(`/_/api/admin/users/${u.id}`);
    for (const g of (await (await ctx.get('/_/api/admin/groups')).json()) as Array<{ id: number; name: string }>) {
      if (g.name === GROUP) await ctx.delete(`/_/api/admin/groups/${g.id}`);
    }
    expect((await (await ctx.get('/_/api/whoami')).json()).mode).toBe('open');
    await ctx.dispose();
  });

  for (const theme of THEMES) {
    for (const width of WIDTHS) {
      test(`Users screens render cleanly: ${theme}, ${width}px`, async ({ page }, testInfo) => {
        await page.addInitScript((t) => localStorage.setItem('dg-theme', t), theme);
        await page.setViewportSize({ width, height: 800 });
        const tag = `${theme}-${width}`;

        // 1. The list.
        await signInWithKeys(page, LIST);
        await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible({ timeout: 30_000 });
        const table = page.getByRole('table', { name: 'Users' });
        await expect(table.getByRole('link', { name: CI })).toBeVisible();
        await expect(table.getByRole('row').filter({ hasText: 'rc-backup-reader' })).toContainText('Disabled');
        await check(page, testInfo, `users-${tag}`);
        await page.getByRole('searchbox', { name: 'Filter users' }).focus();
        expect.soft(await focusRings(page), `${tag}: the filter's focus rings`).toEqual(['next-filter']);

        // 2. The New User dialog, then its secret step in the same dialog.
        await page.getByRole('button', { name: 'New User' }).click();
        const dialog = page.getByRole('dialog', { name: 'New User' });
        const create = dialog.getByRole('button', { name: 'Create User' });
        await expect(create).toBeDisabled();
        const name = `rc-new-${tag}`;
        await dialog.getByRole('textbox', { name: 'Name' }).fill(name);
        await dialog.getByRole('combobox', { name: 'Group' }).selectOption(GROUP);
        await expect(dialog.getByText('Name is available')).toBeVisible();
        // An entry row shows focus as one ring on the row, not on its input.
        await dialog.getByRole('textbox', { name: 'Name' }).focus();
        expect.soft(await focusRings(page), `${tag}: the Name row's focus rings`).toEqual(['kit-row kit-erow']);
        // A selected radio has the box and the label position of an unselected one.
        const radios = await dialog.locator('.kit-row--choice').evaluateAll((rows) =>
          rows.map((r) => {
            const dot = r.querySelector('.kit-radio__dot')!.getBoundingClientRect();
            return `${dot.width}x${dot.height} label at ${r.querySelector('.kit-row__label')!.getBoundingClientRect().x}`;
          }),
        );
        expect.soft(new Set(radios).size, `${tag}: radios ${radios.join(' / ')}`).toBe(1);
        await check(page, testInfo, `new-user-${tag}`);
        await create.click();
        const secret = page.getByRole('dialog', { name: 'User Created' });
        await expect(secret.getByRole('button', { name: 'Show Secret Key' })).toBeVisible({ timeout: 30_000 });
        await expect(page.getByRole('dialog')).toHaveCount(1);
        await check(page, testInfo, `secret-step-${tag}`);
        // Close asks once, in place; the second Close leaves.
        await secret.getByRole('button', { name: 'Close' }).click();
        const ask = page.getByRole('dialog', { name: 'Close Without the Secret Key?' });
        await expect(ask).toBeVisible();
        await ask.getByRole('button', { name: 'Close Without Saving' }).click();
        await expect(page.getByRole('dialog')).toHaveCount(0);
        await expect(table.getByRole('link', { name })).toBeVisible();

        // 3. The detail.
        await table.getByRole('link', { name: CI }).click();
        await expect(page).toHaveURL(new RegExp(`/_/admin/access/users/${CI}\\?ui=next$`));
        await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible();
        await expect(page.getByRole('heading', { level: 2, name: 'Permissions' })).toBeVisible();
        await check(page, testInfo, `user-${tag}`);

        // 4. The Add Permission Rule dialog, with its sentence.
        await page.getByRole('button', { name: 'Add Permission Rule…' }).click();
        const rule = page.getByRole('dialog', { name: 'Add Permission Rule' });
        await rule.getByRole('textbox', { name: 'Bucket and prefix' }).fill('releases/firmware/widget-3000/*');
        await rule.getByRole('checkbox', { name: /^Read/ }).focus();
        await page.keyboard.press('Space');
        await expect(rule).toContainText(`${CI} can read under releases/firmware/widget-3000/`);
        await check(page, testInfo, `add-rule-${tag}`);
        // A checked box has the size of an unchecked one.
        const boxes = await rule.locator('.kit-row--choice .kit-checkbox__box').evaluateAll((els) => els.map((b) => `${b.getBoundingClientRect().width}x${b.getBoundingClientRect().height}`));
        expect.soft(new Set(boxes).size, `${tag}: check boxes ${boxes.join(' / ')}`).toBe(1);
        // A placeholder is weaker than entered text and still readable (4.5:1 on the row).
        await rule.getByRole('button', { name: /^Conditions/ }).click();
        const listPrefix = rule.getByRole('textbox', { name: 'List prefix', exact: true });
        await expect(listPrefix).toHaveAttribute('placeholder', 'releases/');
        const ink = await listPrefix.evaluate((el) => ({
          placeholder: getComputedStyle(el, '::placeholder').color,
          text: getComputedStyle(el).color,
          bg: getComputedStyle(el.closest('.kit-box')!).backgroundColor,
        }));
        expect.soft(contrast(ink.placeholder, ink.bg), `${tag}: placeholder ${ink.placeholder} on ${ink.bg}`).toBeGreaterThanOrEqual(4.5);
        expect.soft(contrast(ink.placeholder, ink.text), `${tag}: placeholder ${ink.placeholder} against text ${ink.text}`).toBeGreaterThanOrEqual(2);
        await rule.getByRole('button', { name: 'Cancel' }).click();
        await expect(rule).toBeHidden();
      });
    }
  }

  test('Users: the URL holds the view, and Back works', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signInWithKeys(page, `${LIST}&q=ci-up`);
    const table = page.getByRole('table', { name: 'Users' });
    await expect(table.getByRole('link', { name: CI })).toBeVisible({ timeout: 30_000 });
    await expect(table.getByRole('link', { name: 'rc-backup-reader' })).toHaveCount(0);
    await expect(page.getByRole('searchbox', { name: 'Filter users' })).toHaveValue('ci-up');

    await table.getByRole('link', { name: CI }).click();
    await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible();
    await page.getByRole('navigation', { name: 'Location' }).getByRole('link', { name: 'Users' }).click();
    await expect(page).toHaveURL(/\/_\/admin\/access\/users\?ui=next$/);
    await page.goBack();
    await expect(page.getByRole('heading', { level: 1, name: CI })).toBeVisible();
    await page.goBack();
    await expect(page.getByRole('searchbox', { name: 'Filter users' })).toHaveValue('ci-up');

    // A user the server does not know is a page, not a crash.
    await page.goto('/_/admin/access/users/no-such-user?ui=next');
    await expect(page.getByText('No User Named “no-such-user”')).toBeVisible({ timeout: 30_000 });
  });

  test('Users: a closed dialog gives focus back, or to the user it created', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    await signInWithKeys(page, LIST);
    const table = page.getByRole('table', { name: 'Users' });
    await expect(table.getByRole('link', { name: CI })).toBeVisible({ timeout: 30_000 });

    // New User: Esc returns to its button.
    const newUser = page.getByRole('button', { name: 'New User' });
    await newUser.focus();
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog', { name: 'New User' });
    await expect(dialog.getByRole('textbox', { name: 'Name' })).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await expectFocused(newUser, 'New User, Esc');

    // A created user: after the secret step, focus is on the new user's row.
    await newUser.focus();
    await page.keyboard.press('Enter');
    const name = 'rc-focus-user';
    await page.keyboard.type(name);
    await expect(dialog.getByText('Name is available')).toBeVisible();
    await page.keyboard.press('Enter');
    const secret = page.getByRole('dialog', { name: 'User Created' });
    await expect(secret.getByRole('button', { name: 'Show Secret Key' })).toBeVisible({ timeout: 30_000 });
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog', { name: 'Close Without the Secret Key?' })).toBeVisible();
    await page.getByRole('button', { name: 'Close Without Saving' }).focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expectFocused(table.getByRole('link', { name }), 'secret step');

    // A confirmation from a row menu returns to that menu's button.
    const rowMenu = page.getByRole('button', { name: `${name} Menu` });
    await rowMenu.focus();
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem', { name: 'Delete User…' }).focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('alertdialog', { name: `Delete User ${name}?` })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('alertdialog')).toHaveCount(0);
    await expectFocused(rowMenu, 'Delete User confirmation');

    // The rule dialog returns to Add Permission Rule….
    await page.goto(`/_/admin/access/users/${CI}?ui=next`);
    const add = page.getByRole('button', { name: 'Add Permission Rule…' });
    await expect(add).toBeVisible({ timeout: 30_000 });
    await add.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('dialog', { name: 'Add Permission Rule' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expectFocused(add, 'rule dialog');
  });
});

// After the Users tests: the proxy is open again, and this test makes the first user in the New User dialog.
test.describe('First user', () => {
  const KEY = 'RCFIRSTKEY0001';
  const SECRET = 'rc-first-secret-0123456789abcdef';

  test.afterAll(async ({ baseURL }) => {
    const ctx = await admin(baseURL);
    for (const u of (await (await ctx.get('/_/api/admin/users')).json()) as Array<{ id: number }>) await ctx.delete(`/_/api/admin/users/${u.id}`);
    await ctx.dispose();
  });

  test('the first user from New User: the Objects screen then leads to Sign In, and back to the same place', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 800 });
    const url = `/_/browse/${BUCKET}/docs/?ui=next`;
    await page.goto(url);
    await expect(page.getByRole('link', { name: 'readme.md' })).toBeVisible({ timeout: 30_000 });

    // Settings with the admin password; the first user switches sign-in to access keys.
    await signIn(page, '/_/admin/access/users?ui=next');
    await page.getByRole('main').getByRole('button', { name: 'New User…' }).click();
    const dialog = page.getByRole('dialog', { name: 'New User' });
    await dialog.getByRole('textbox', { name: 'Name' }).fill('rc-first');
    await dialog.getByText('Enter existing keys').click();
    await dialog.getByRole('textbox', { name: 'Access key ID' }).fill(KEY);
    await dialog.getByRole('textbox', { name: 'Secret access key' }).fill(SECRET);
    await dialog.getByRole('combobox', { name: 'Own rules' }).selectOption({ label: 'Full access (admin)' });
    await dialog.getByRole('button', { name: 'Create User' }).click();
    const secret = page.getByRole('dialog', { name: 'User Created' });
    await expect(secret.getByText('You now sign in with an access key')).toBeVisible({ timeout: 30_000 });
    // A note in the dialog starts where the group captions start.
    const textStart = (sel: string) => secret.locator(sel).first().evaluate((el) => el.getBoundingClientRect().left + parseFloat(getComputedStyle(el).paddingLeft));
    expect.soft(await textStart('.next-dialog-note'), 'note inset').toBe(await textStart('.kit-group__caption'));
    await secret.getByRole('button', { name: 'Close' }).click();
    await page.getByRole('button', { name: 'Close Without Saving' }).click();

    // This page's sign-in no longer lists: Sign In, no count of a failed listing.
    await page.goto(url);
    const signInButton = page.getByRole('button', { name: 'Sign In…' });
    await expect(signInButton).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('.kit-path__caption')).toHaveCount(0);
    await signInButton.click();
    await page.getByLabel('Access key ID', { exact: true }).fill(KEY);
    await page.getByLabel('Secret access key', { exact: true }).fill(SECRET);
    await page.getByRole('button', { name: /^Sign in$/i }).click();
    await expect(page.getByRole('link', { name: 'readme.md' })).toBeVisible({ timeout: 30_000 });
    expect(new URL(page.url()).pathname + new URL(page.url()).search).toBe(url);
  });
});
