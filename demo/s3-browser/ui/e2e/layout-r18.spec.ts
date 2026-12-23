/**
 * UX hunt r18, Objects layout (?ui=next): a phone title keeps the room its sides leave (R18-12), a name column
 * shows short names whole (R18-13), and an account with no bucket has no empty sidebar column (R18-14).
 */
import { test, expect, type Browser, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'releases';
const SHOTS = process.env.UI_R18_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

async function seed(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  const http = page.context().request;
  await http.put(`/${BUCKET}`);
  for (const key of ['uploads/a.txt', 'builds/b.txt', 'archive/c.txt']) expect((await http.put(`/${BUCKET}/${key}`, { data: key })).ok()).toBe(true);
  // A size such as "390.6 KiB" makes the Size column wide.
  expect((await http.put(`/${BUCKET}/build-0D.zip`, { data: Buffer.alloc(400_000, 'a') })).ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

/** The texts in a box that are cut: any descendant that clips wider content than its own width. */
const cutTexts = (page: Page, scope: string) =>
  page.evaluate((sel) => {
    const out: string[] = [];
    for (const root of document.querySelectorAll(sel)) {
      for (const el of root.querySelectorAll<HTMLElement>('*')) {
        if (el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0 && getComputedStyle(el).overflow !== 'visible') out.push(`${el.className}: ${el.textContent}`);
      }
    }
    return out;
  }, scope);

async function openPhone(browser: Browser, baseURL: string | undefined, width: number) {
  const context = await browser.newContext({ viewport: { width, height: 780 }, hasTouch: true, baseURL });
  const page = await context.newPage();
  await seed(page, baseURL);
  await page.goto(`/_/browse/${BUCKET}/?ui=next`);
  await expect(page.locator('tbody tr')).toHaveCount(4, { timeout: 30_000 });
  await expect(page.getByRole('button', { name: 'Upload Files to This Folder' })).toBeVisible();
  return { context, page };
}

test('R18-12: at 360 px the bucket title shows whole beside the Upload button', async ({ browser, baseURL }) => {
  const { context, page } = await openPhone(browser, baseURL, 360);
  await shot(page, 'objects-360');
  expect(await cutTexts(page, '.kit-topbar__center')).toEqual([]);
  // The title takes what its two sides leave (equal sides left it 58 px here).
  const room = await page.locator('.kit-topbar__center').evaluate((el) => el.clientWidth);
  expect(room).toBeGreaterThan(80);
  await context.close();
});

for (const width of [360, 320]) {
  test(`R18-13: at ${width} px the folder names show whole`, async ({ browser, baseURL }) => {
    const { context, page } = await openPhone(browser, baseURL, width);
    await shot(page, `objects-names-${width}`);
    const cut = await page.evaluate(() =>
      [...document.querySelectorAll<HTMLElement>('tbody tr td:nth-child(2)')]
        .filter((td) => /^(archive|builds|uploads)$/.test(td.textContent?.trim() ?? ''))
        .flatMap((td) => [...td.querySelectorAll<HTMLElement>('*')].filter((el) => el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 0 && getComputedStyle(el).overflow !== 'visible').map(() => td.textContent)),
    );
    expect(cut).toEqual([]);
    await context.close();
  });
}

for (const width of [1440, 1280, 1024]) {
  test(`R18-14: an account with no bucket has no empty sidebar at ${width} px`, async ({ browser, baseURL }) => {
    const context = await browser.newContext({ viewport: { width, height: 800 }, baseURL });
    const page = await context.newPage();
    await seed(page, baseURL);
    await page.route('**/_/api/whoami', (route) =>
      route.fulfill({ json: { mode: 'iam', version: 'test', auth_method: 'iam_browser', user: { name: 'noaccess', access_key_id: 'AKNOACCESS', is_admin: false, permissions: [] } } }),
    );
    await page.route(
      (url) => url.pathname === '/',
      (route) => route.fulfill({ contentType: 'application/xml', body: '<?xml version="1.0"?><ListAllMyBucketsResult><Owner><ID>x</ID></Owner><Buckets></Buckets></ListAllMyBucketsResult>' }),
    );
    await page.goto('/_/browse/?ui=next');
    await expect(page.getByRole('heading', { name: 'No Buckets' })).toBeVisible({ timeout: 30_000 });
    await shot(page, `noaccess-${width}`);
    await expect(page.locator('.next-side')).toHaveCount(0);
    await context.close();
  });
}
