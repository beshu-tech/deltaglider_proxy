/**
 * Geometry of the Objects and Users screens (?ui=next) that only a browser shows: a long bucket name
 * stays clear of the top-bar icons and the crumbs stay readable at 390 px, selecting rows moves no
 * column, and a checkbox is a 44 px target on a phone.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
// 60 characters: the longest bucket name the hunt used.
const BUCKET = 'list-r5-abcdefghij-abcdefghij-abcdefghij-abcdefghij-abcdefgh';
const DEEP = 'deep-folder-one/deep-folder-two/deep-folder-three/';

async function seed(page: Page, baseURL: string | undefined, bucket = BUCKET) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  const http = page.context().request;
  await http.put(`/${bucket}`);
  for (const key of ['a.txt', 'b.txt', 'c.txt', `${DEEP}x.txt`]) expect((await http.put(`/${bucket}/${key}`, { data: `body of ${key}` })).ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

async function open(page: Page, path: string, ready: string) {
  await page.goto(`${path}?ui=next`);
  await expect(page.locator(ready).first()).toBeVisible({ timeout: 30_000 });
  await page.evaluate(() => document.fonts.ready);
}

// R7-13: a short first crumb sits next to its chevron; a floor on the item padded it with ~50 px.
test('a short first crumb has no gap before its chevron', async ({ page, baseURL }) => {
  await seed(page, baseURL, 'crumb-r7');
  await open(page, `/_/browse/crumb-r7/${DEEP}`, '.kit-path__list');
  const gap = await page.evaluate(() => {
    const link = document.querySelector('.kit-path__item .kit-path__link')!;
    const range = document.createRange();
    range.selectNodeContents(link);
    const textRight = Math.max(...[...range.getClientRects()].map((r) => r.right));
    return document.querySelector('.kit-path__sep')!.getBoundingClientRect().left - textRight;
  });
  expect(gap, 'pixels between the first crumb and its chevron').toBeLessThanOrEqual(16);
});

test.describe('at 390 px', () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test('a long bucket name in a deep folder stays clear of the top-bar icons and the crumbs stay readable', async ({ page, baseURL }) => {
    await seed(page, baseURL);
    await open(page, `/_/browse/${BUCKET}/${DEEP}`, '.kit-path__list');
    const m = await page.evaluate(() => {
      const rect = (el: Element) => el.getBoundingClientRect();
      const title = document.querySelector('.kit-topbar__title')!;
      // The title's own box: a cut name draws inside it (the range of its text would count the clipped part).
      const t = rect(title);
      const controls = [...document.querySelectorAll('.kit-topbar__start > *, .kit-topbar__end > *')].map(rect);
      const covered = controls.filter((c) => t.left < c.right - 1 && t.right > c.left + 1 && t.top < c.bottom && t.bottom > c.top).length;
      const last = document.querySelector('.kit-path__item:last-child .kit-path__link')!;
      const items = [...document.querySelectorAll('.kit-path__list > li')].map(rect);
      const overlapping = items.filter((r, i) => i > 0 && r.left < items[i - 1].right - 1).length;
      return { covered, controls: controls.length, lastWidth: rect(last).width, lastText: last.textContent ?? '', overlapping, items: items.length };
    });
    expect(m.controls, 'the top bar has its icons').toBeGreaterThanOrEqual(3);
    expect(m.covered, 'no top-bar icon sits under the title').toBe(0);
    expect(m.overlapping, 'no crumb, separator or menu sits on its neighbour').toBe(0);
    expect(m.lastWidth, `the current crumb "${m.lastText}" keeps a readable stub`).toBeGreaterThanOrEqual(60);
  });

  test('a checkbox is a 44 px target on Objects and Users', async ({ page, baseURL }) => {
    await seed(page, baseURL);
    await open(page, `/_/browse/${BUCKET}/`, '.kit-table .kit-checkbox');
    const small = async () =>
      page.locator('.kit-table .kit-checkbox').evaluateAll((els) =>
        els.map((el) => el.getBoundingClientRect()).filter((r) => r.width < 43.5 || r.height < 43.5).map((r) => `${Math.round(r.width)}×${Math.round(r.height)}`),
      );
    expect(await small(), 'Objects').toEqual([]);
    // Open access has no IAM users: the list is answered here.
    const user = (id: number, name: string) => ({ id, name, access_key_id: `AK${id}`, enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [] });
    await page.route('**/_/api/admin/users', (route) => route.fulfill({ json: [user(1, 'ci-uploader'), user(2, 'dana')] }));
    await page.route('**/_/api/admin/groups', (route) => route.fulfill({ json: [] }));
    await open(page, '/_/admin/access/users', '.kit-table .kit-checkbox');
    expect(await small(), 'Users').toEqual([]);
  });
});

test('selecting a row moves no column of the Objects table', async ({ page, baseURL }) => {
  await seed(page, baseURL);
  await page.setViewportSize({ width: 1280, height: 800 });
  await open(page, `/_/browse/${BUCKET}/`, '.kit-table .kit-checkbox');
  const edges = () =>
    page.locator('.kit-table thead th').evaluateAll((ths) => ths.map((th) => `${th.textContent}:${Math.round(th.getBoundingClientRect().left)}`));
  const before = await edges();
  await page.locator('[data-row-key] .kit-checkbox').first().click();
  await expect(page.getByText('1 Selected')).toBeVisible();
  expect(await edges()).toEqual(before);
});
