/** UX hunt r46 R46-6 and r47 R47-1: on a phone the classic editor gets the height, and the wheel scrolls it to Save. */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'signs in through open auth');

const PASSWORD = 'testpass';

async function signIn(page: Page, baseURL: string | undefined, ui: 'classic' | 'next') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((v) => localStorage.setItem('dg-ui', v), ui);
}

const PAGES = [
  {
    page: 'Users',
    path: '/_/admin/access/users?ui=classic',
    api: '**/_/api/admin/users',
    rows: Array.from({ length: 12 }, (_, i) => ({
      id: i + 1, name: `user-${i}`, access_key_id: `key${String(i).padStart(4, '0')}`, enabled: true, created_at: '2026-12-21 22:01:39',
      permissions: [{ id: i + 1, effect: 'Allow', actions: ['*'], resources: ['*'] }], group_ids: [], auth_source: 'local', version: `v${i}`,
    })),
    row: /^user-0 /,
    save: 'user-save',
  },
  {
    page: 'Groups',
    path: '/_/admin/access/groups?ui=classic',
    api: '**/_/api/admin/groups',
    rows: Array.from({ length: 12 }, (_, i) => ({
      id: i + 1, name: `group-${i}`, description: '', permissions: [{ id: i + 1, effect: 'Allow', actions: ['*'], resources: ['*'] }], member_ids: [], created_at: '2026-12-21 22:01:39', version: `v${i}`,
    })),
    row: /^group-0 /,
    save: 'group-save',
  },
];

for (const { page: title, path, api, rows, row, save } of PAGES)
for (const [width, height] of [[360, 640], [360, 800], [1280, 800]]) {
  test(`R46-6: ${title} at ${width}x${height}: the editor is not squeezed into a small box`, async ({ page, baseURL }, testInfo) => {
    await signIn(page, baseURL, 'classic');
    await page.setViewportSize({ width, height });
    await page.route(api, (r) => (r.request().method() === 'GET' ? r.fulfill({ json: rows }) : r.continue()));
    await page.goto(path);
    await page.getByRole('button', { name: row }).click();
    const name = page.getByRole('textbox', { name: /^Name/ }).first();
    await expect(name).toBeVisible({ timeout: 30_000 });
    // The scroll box that holds the editor: the first ancestor of its first field that scrolls.
    const box = await name.evaluate((el) => {
      let p: HTMLElement | null = el.parentElement;
      while (p && !/(auto|scroll)/.test(getComputedStyle(p).overflowY)) p = p.parentElement;
      return { scroller: p?.className ?? '', height: p?.clientHeight ?? 0, viewport: window.innerHeight };
    });
    expect(box.height, `the editor scrolls in a box of ${box.height} px (${box.scroller}) in a ${box.viewport} px window`).toBeGreaterThanOrEqual(box.viewport * 0.55);
    // A real wheel over the editor must bring Save into the window (a clipped box scrolls nothing).
    const saveButton = page.getByTestId(save);
    const box0 = await name.boundingBox();
    await page.mouse.move(box0!.x + box0!.width / 2, box0!.y + box0!.height / 2);
    const inWindow = async () => saveButton.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return r.top >= 0 && r.bottom <= window.innerHeight;
    });
    for (let i = 0; i < 30 && !(await inWindow()); i++) {
      await page.mouse.wheel(0, 300);
      await page.waitForTimeout(50);
    }
    expect(await inWindow(), 'Save is in the window after the wheel scrolled the editor').toBe(true);
    await page.screenshot({ path: testInfo.outputPath(`${title}-${width}x${height}.png`) });
  });
}
