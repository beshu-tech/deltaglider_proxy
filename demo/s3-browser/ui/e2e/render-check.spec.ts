/**
 * Render check of the opt-in Objects screen (src/next/, `?ui=objects`):
 * each state (listing, selection mode, details pane) at 390, 730 and 1280 px,
 * in the light and the dark theme. A state fails on horizontal page overflow,
 * a clipped cell, row or button (unless it is marked `data-truncate`),
 * overlapping siblings in a bar or row, a visible `hidden` element, a row menu
 * outside the viewport, or any axe violation. Screenshots go to the test
 * output; set RENDER_CHECK_SHOTS=<dir> to copy them there too.
 */
import { copyFileSync, mkdirSync } from 'node:fs';
import { basename, join } from 'node:path';
import AxeBuilder from '@axe-core/playwright';
import { test, expect, type Page, type TestInfo } from '@playwright/test';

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
    return out;
  });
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
      await page.goto(`/_/browse/${BUCKET}/?ui=objects`);
      const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });
      await expect(table.getByRole('link', { name: 'notes.txt' })).toBeVisible({ timeout: 30_000 });
      await check(page, testInfo, `objects-${tag}`);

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
      await page.getByRole('button', { name: 'Cancel' }).click();
      await expect(page.getByText('2 Selected')).toBeHidden();

      // 3. The details pane (a deep link).
      await page.goto(`/_/browse/${BUCKET}/?ui=objects&object=notes.txt`);
      const pane = page.getByRole('complementary', { name: 'notes.txt' });
      await expect(pane).toBeVisible({ timeout: 30_000 });
      await expect(pane.getByText('Content type')).toBeVisible();
      await check(page, testInfo, `details-${tag}`);
    });
  }
}

test('Objects screen: the URL holds the view, Back works, and the choice is remembered', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto(`/_/browse/${BUCKET}/?ui=objects`);
  const table = page.getByRole('table', { name: `Objects in ${BUCKET}` });

  // A folder row is a real link; Back returns to the bucket.
  const app = table.getByRole('link', { name: 'app', exact: true });
  await expect(app).toHaveAttribute('href', `/_/browse/${BUCKET}/app/?ui=objects`);
  await app.click();
  await expect(page).toHaveURL(new RegExp(`/_/browse/${BUCKET}/app/\\?ui=objects$`));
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
  await expect(page).toHaveURL(/[?&]ui=objects/);
  await expect(table).toBeVisible();

  // ... until the main menu switches back, which is remembered too.
  await page.getByRole('button', { name: 'Main Menu' }).click();
  await page.getByRole('menuitem', { name: 'Use Classic Browser' }).click();
  await expect(page).not.toHaveURL(/ui=objects/);
  await page.goto(`/_/browse/${BUCKET}/`);
  await expect(page).not.toHaveURL(/ui=objects/);
  await expect(page.locator('.next-app')).toHaveCount(0);
});
