/**
 * UX hunt r13, in a real browser: a classic dialog title keeps clear of its close button at every width (R13-3),
 * every Settings and Objects dialog of the new interface gives focus back to its opener on Esc (R13-5),
 * the classic 404 path wraps (R13-6), a bad restore file gets a plain sentence in both interfaces (R13-7a),
 * the classic stale-write dialog lays its buttons out as the kit dialog (R13-9) and a short choice of a Jobs filter
 * stays beside its label on a phone whatever the longest option is (R13-10).
 */
import { test, expect, type Locator, type Page } from './fixtures';
import { settled } from './dialogs';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const SHOTS = process.env.UI_R13_SHOTS;
const shot = async (page: Page, name: string) => {
  await settled(page);
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};
const LONG_BUCKET = `r13-${'long-bucket-name-'.repeat(3)}x`.slice(0, 63).replace(/-$/, 'x');

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

/** Two buckets' worth of objects: src/{a,b,c}.json, and dst/{a,b}.json that the copy of a and b would replace. */
async function seed(page: Page) {
  const http = page.context().request;
  await http.put('/r13');
  for (const key of ['src/a.json', 'src/b.json', 'src/c.json', 'dst/a.json', 'dst/b.json']) {
    expect((await http.put(`/r13/${key}`, { data: `x ${key}` })).ok()).toBe(true);
  }
}

/** Every dialog title whose text area reaches the close button of its dialog (4 px of air). */
async function titlesUnderClose(page: Page): Promise<string[]> {
  return (await measureTitles(page)).bad;
}

/** The dialogs with a close button that are in the page, and the titles of them that reach it. */
async function measureTitles(page: Page): Promise<{ checked: number; bad: string[] }> {
  return page.evaluate(() => {
    const out: string[] = [];
    let checked = 0;
    for (const root of document.querySelectorAll('.ant-modal-container')) {
      const close = root.querySelector(':scope > .ant-modal-close');
      if (!close) continue;
      const c = close.getBoundingClientRect();
      for (const title of root.querySelectorAll('.ant-modal-title, .ant-modal-confirm-title')) {
        const box = title.getBoundingClientRect();
        if (box.width === 0) continue;
        checked += 1;
        // The box decides, not the words: a longer title of another dialog reaches the same edge.
        const edge = box.right - parseFloat(getComputedStyle(title).paddingInlineEnd);
        if (edge > c.left - 4 && box.left < c.right && box.bottom > c.top && box.top < c.bottom) out.push(`${title.textContent}: text area ends at ${Math.round(edge)}, close starts at ${Math.round(c.left)}`);
      }
    }
    return { checked, bad: out };
  });
}

/** The two objects of src that dst holds already: the classic copy asks what to do with them. */
async function openClassicConflict(page: Page): Promise<Locator> {
  await page.goto('/_/browse/r13/src/?ui=classic');
  await page.getByLabel('Select a.json').check();
  await page.getByLabel('Select b.json').check();
  await page.getByRole('button', { name: /^Copy/ }).click();
  const picker = page.locator('.ant-modal').last();
  await picker.getByRole('combobox').first().click();
  await page.locator('.ant-select-item-option', { hasText: /^r13$/ }).click();
  await picker.locator('input').last().fill('dst/');
  await picker.getByRole('button', { name: /^Copy / }).click();
  const ask = page.locator('.ant-modal-confirm').last();
  await expect(ask.locator('.ant-modal-confirm-title')).toHaveText('2 objects already exist at the destination');
  return ask;
}

for (const width of [390, 820, 1280]) {
  test.describe(`classic dialogs at ${width} px`, () => {
    test.use({ viewport: { width, height: 844 } });

    test('the Copy conflict question keeps its title off the close button and lays its answers out as one row group', async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'classic');
      await seed(page);
      const ask = await openClassicConflict(page);
      expect(await titlesUnderClose(page), 'no title line under the close button').toEqual([]);
      // Cancel, then the quiet red one, then the primary: each is as wide as its label needs, none is clipped.
      const buttons = await ask.locator('.dg-answers > .ant-btn').evaluateAll((els) => els.map((el) => ({ text: el.textContent, ...el.getBoundingClientRect().toJSON(), scroll: el.scrollWidth - el.clientWidth })));
      expect(buttons.map((b) => b.text)).toEqual(['Cancel', 'Replace Existing', 'Skip Existing']);
      for (const b of buttons) expect(b.scroll, `“${b.text}” is not clipped`).toBeLessThanOrEqual(0);
      await shot(page, `classic-conflict-${width}`);
    });
  });
}

for (const width of [390, 1280]) {
  test(`every classic dialog that a page opens keeps its title clear of the close button at ${width} px`, async ({ page, baseURL }) => {
    test.setTimeout(120_000);
    await page.setViewportSize({ width, height: 844 });
    await signIn(page, baseURL, 'classic');
    let checked = 0;
    const bad: string[] = [];
    const OPENERS = /^(New |Show section|Export settings|Import settings|Change the limit)/;
    for (const path of ['access/users', 'access/groups', 'storage/backends', 'storage/buckets', 'access/external-auth', 'access/admission', 'storage/replication', 'storage/lifecycle', 'system']) {
      await page.goto(`/_/admin/${path}?ui=classic`);
      await expect(page.locator('main, [role=main], .ant-layout-content').first()).toBeVisible({ timeout: 30_000 });
      const names = (await page.locator('.ant-layout-content button, main button').allInnerTexts()).map((t) => t.trim()).filter((t) => OPENERS.test(t));
      for (const name of [...new Set(names)]) {
        await page.locator('.ant-layout-content button, main button').filter({ hasText: name }).first().click();
        await page.waitForTimeout(400);
        const m = await measureTitles(page);
        checked += m.checked;
        bad.push(...m.bad.map((b) => `${path} › ${name}: ${b}`));
        await page.keyboard.press('Escape');
        await page.waitForTimeout(200);
      }
    }
    expect(checked, 'the sweep measured dialogs').toBeGreaterThan(3);
    expect(bad).toEqual([]);
  });
}

test.describe('classic stale write', () => {
  test.use({ viewport: { width: 1280, height: 900 } });

  test('the conflict dialog holds Keep editing, Reload and Review in one row group, as the kit dialog', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    await page.route('**/_/api/admin/config/section/storage', (route) => (route.request().method() === 'PUT' ? route.fulfill({ status: 409, json: { error: 'config_conflict' }, headers: { etag: '"v-other"' } }) : route.continue()));
    await page.goto('/_/admin/storage/lifecycle?ui=classic');
    const interval = page.locator('input[value="1h"]').first();
    await interval.fill('2h');
    await page.getByRole('button', { name: /Review & apply/ }).click();
    await page.getByRole('button', { name: /Apply/ }).last().click();
    const ask = page.locator('.ant-modal-confirm').last();
    await expect(ask.locator('.ant-modal-confirm-title')).toContainText('changed in another tab or by another admin', { timeout: 30_000 });
    const names = await ask.locator('.dg-answers > .ant-btn').allInnerTexts();
    expect(names, 'Cancel first, the destructive answer second, the primary last').toEqual(['Keep editing', 'Reload (discard my edits)', 'Review my edits against the new version']);
    const rects = await ask.locator('.dg-answers > .ant-btn').evaluateAll((els) => els.map((el) => el.getBoundingClientRect().toJSON()));
    // Every button of a row has the same height, and the buttons end at the same right edge as the group when they share a row.
    const heights = new Set(rects.map((r) => Math.round(r.height)));
    expect([...heights], 'one button height').toHaveLength(1);
    const group = await ask.locator('.dg-answers').evaluate((el) => el.getBoundingClientRect().toJSON());
    for (const r of rects) {
      expect(r.left, 'inside the group').toBeGreaterThanOrEqual(group.left - 1);
      expect(r.right, 'inside the group').toBeLessThanOrEqual(group.right + 1);
    }
    // A row that holds more than one button is full: the last one ends at the group's edge.
    const rows = new Map<number, typeof rects>();
    for (const r of rects) rows.set(Math.round(r.top), [...(rows.get(Math.round(r.top)) ?? []), r]);
    for (const row of rows.values()) expect(Math.max(...row.map((r) => r.right)), 'a row reaches the group edge').toBeGreaterThanOrEqual(group.right - 1);
    await shot(page, 'classic-stale-1280');
  });
});

test.describe('classic 404 page', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('a long path wraps inside the page', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    const name = 'a'.repeat(64);
    await page.goto(`/_/admin/access/users/${name}?ui=classic`);
    await expect(page.getByText('This settings page does not exist')).toBeVisible({ timeout: 30_000 });
    const code = page.locator('[data-state="empty"] code').first();
    const box = await code.evaluate((el) => {
      const range = document.createRange();
      range.selectNodeContents(el);
      const rects = [...range.getClientRects()];
      return { right: Math.max(...rects.map((r) => r.right)), lines: new Set(rects.map((r) => Math.round(r.top))).size, doc: document.documentElement.scrollWidth, view: window.innerWidth };
    });
    expect(box.right, 'the path ends inside the viewport').toBeLessThanOrEqual(box.view);
    expect(box.lines, 'the path wraps onto more than one line').toBeGreaterThan(1);
    expect(box.doc, 'the page does not scroll sideways').toBeLessThanOrEqual(box.view);
    await shot(page, 'classic-404-390');
  });
});

test.describe('restore with a file that is not a zip', () => {
  test.use({ viewport: { width: 1280, height: 900 } });
  const BAD = { name: 'bad.zip', mimeType: 'application/zip', buffer: Buffer.from('this is not a zip at all') };
  const SENTENCE = 'This file is not a backup zip.';

  test('next: the dialog says so in a plain sentence', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await page.goto('/_/admin/system?ui=next');
    await expect(page.getByRole('button', { name: 'Restore Backup…' })).toBeVisible({ timeout: 30_000 });
    await page.locator('input[type=file]').last().setInputFiles(BAD);
    const dialog = page.getByRole('dialog', { name: 'Restore Backup' });
    await dialog.getByRole('button', { name: 'Restore Backup' }).click();
    await expect(dialog.getByRole('alert')).toContainText(SENTENCE);
    await expect(dialog.getByRole('alert')).not.toContainText(/parse_zip|EOCD|400/);
    await shot(page, 'next-restore-bad');
  });

  test('classic: the message says so in a plain sentence', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    await page.goto('/_/admin/system?ui=classic');
    const [chooser] = await Promise.all([page.waitForEvent('filechooser'), page.getByRole('button', { name: /Restore backup/i }).click()]);
    await chooser.setFiles(BAD);
    await page.locator('.ant-modal').last().getByRole('button', { name: /^Restore/ }).click();
    const toast = page.locator('.ant-message-notice').last();
    await expect(toast).toContainText(SENTENCE);
    await expect(toast).not.toContainText(/parse_zip|EOCD|400/);
    await shot(page, 'classic-restore-bad');
  });
});

test.describe('next Jobs filters at 390 px', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('a short choice sits beside its label in every filter, a long bucket name does not push the others', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    expect((await page.context().request.put(`/${LONG_BUCKET}`)).ok()).toBe(true);
    await page.goto('/_/admin/jobs?ui=next');
    const rows = page.locator('.kit-srow');
    await expect(rows).toHaveCount(3, { timeout: 30_000 });
    const geometry = await rows.evaluateAll((els) =>
      els.map((row) => {
        const label = row.querySelector('label')!.getBoundingClientRect();
        const select = row.querySelector('select')!.getBoundingClientRect();
        return { name: row.querySelector('label')!.textContent, sameLine: select.top < label.bottom && select.bottom > label.top, height: Math.round(row.getBoundingClientRect().height) };
      }),
    );
    for (const g of geometry) expect(g.sameLine, `${g.name}: the select is beside its label`).toBe(true);
    expect(new Set(geometry.map((g) => g.height)).size, 'the three filters are one row high').toBe(1);
    await shot(page, 'next-jobs-filters-390');

    // A chosen value that is long takes the whole row, under its label.
    await page.getByLabel('Bucket', { exact: true }).selectOption(LONG_BUCKET);
    const stacked = await page.getByLabel('Bucket', { exact: true }).locator('xpath=ancestor::div[contains(@class,"kit-srow")]').evaluate((row) => {
      const label = row.querySelector('label')!.getBoundingClientRect();
      const select = row.querySelector('select')!.getBoundingClientRect();
      return { below: select.top >= label.bottom - 1, right: select.right, view: window.innerWidth };
    });
    expect(stacked.below, 'a long value stacks under the label').toBe(true);
    expect(stacked.right, 'inside the viewport').toBeLessThanOrEqual(stacked.view);
    await shot(page, 'next-jobs-filters-390-long');
  });
});

/** Esc closes the dialog; one that holds typed input asks first, and Discard answers it. */
async function escape(page: Page) {
  await page.keyboard.press('Escape');
  const ask = page.getByRole('alertdialog', { name: 'Discard Your Input?' });
  if (await ask.isVisible().catch(() => false)) await ask.getByRole('button', { name: 'Discard' }).click();
  await expect(page.locator('[role=dialog], [role=alertdialog]')).toHaveCount(0);
}

test.describe('next dialogs return focus to their opener', () => {
  test.use({ viewport: { width: 1280, height: 900 } });

  /** Each opener by name: pressed with Enter from the keyboard, closed with Esc, and focus is back on it. */
  const BUTTONS: Array<{ page: string; opener: string }> = [
    { page: '/_/browse/r13/src/', opener: 'New Bucket…' },
    { page: '/_/admin/storage/buckets', opener: 'New Bucket…' },
    { page: '/_/admin/access/users', opener: 'New User…' },
    { page: '/_/admin/access/groups', opener: 'New Group…' },
    { page: '/_/admin/access/credentials', opener: 'Change Admin Password…' },
    { page: '/_/admin/storage/backends', opener: 'Add Backend…' },
    { page: '/_/admin/access/external-auth', opener: 'Add Provider…' },
    { page: '/_/admin/access/admission', opener: 'Add Rule…' },
    { page: '/_/admin/storage/replication', opener: 'Add Rule…' },
    { page: '/_/admin/integrations/event-delivery', opener: 'Add Destination…' },
    { page: '/_/admin/system', opener: 'Change Caches…' },
    { page: '/_/admin/system', opener: 'Show Section YAML…' },
    { page: '/_/admin/system', opener: 'Import Settings YAML…' },
  ];
  for (const { page: path, opener } of BUTTONS) {
    test(`${path}: ${opener}`, async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'next');
      await seed(page);
      await page.goto(`${path}?ui=next`);
      const trigger = page.getByRole('button', { name: opener, exact: true }).or(page.getByRole('link', { name: opener, exact: true })).first();
      await expect(trigger).toBeVisible({ timeout: 30_000 });
      await trigger.focus();
      await page.keyboard.press('Enter');
      await expect(page.locator('[role=dialog], [role=alertdialog]').first()).toBeVisible();
      await escape(page);
      await expect(trigger, 'focus is back on the opener').toBeFocused();
    });
  }

  /** A row menu: its button opens the menu, an item opens the dialog, and focus comes back to the menu button. */
  const ITEMS: Array<{ page: string; menu: string; item: RegExp }> = [
    { page: '/_/browse/r13/src/', menu: 'a.json Menu', item: /^Rename/ },
    { page: '/_/browse/r13/src/', menu: 'Folder Menu', item: /^New Folder/ },
    { page: '/_/admin/storage/buckets', menu: 'r13 Menu', item: /^Delete Bucket/ },
  ];
  for (const { page: path, menu, item } of ITEMS) {
    test(`${path}: ${menu} › ${item}`, async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'next');
      await seed(page);
      await page.goto(`${path}?ui=next`);
      const button = page.getByRole('button', { name: menu, exact: true });
      await expect(button).toBeVisible({ timeout: 30_000 });
      await button.focus();
      await page.keyboard.press('Enter');
      const entry = page.getByRole('menuitem', { name: item });
      await expect(entry).toBeVisible();
      await entry.focus();
      await page.keyboard.press('Enter');
      await expect(page.locator('[role=dialog], [role=alertdialog]').first()).toBeVisible();
      await escape(page);
      await expect(button, 'focus is back on the menu button').toBeFocused();
    });
  }

  // Delete has no dialog (an Undo toast follows): the row leaves, and focus stays in the list, on a neighbour.
  test('/_/browse/r13/src/: a.json Menu › Delete keeps focus in the list', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await seed(page);
    await page.goto('/_/browse/r13/src/?ui=next');
    const button = page.getByRole('button', { name: 'a.json Menu', exact: true });
    await expect(button).toBeVisible({ timeout: 30_000 });
    await button.focus();
    await page.keyboard.press('Enter');
    const entry = page.getByRole('menuitem', { name: /^Delete/ });
    await entry.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('row', { name: /a\.json/ })).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => {
      const a = document.activeElement;
      return a !== null && a !== document.body && a.closest('main') !== null && a.tagName !== 'H1';
    }), 'focus is on a control of the page, not on the heading or the body').toBe(true);
  });
});
