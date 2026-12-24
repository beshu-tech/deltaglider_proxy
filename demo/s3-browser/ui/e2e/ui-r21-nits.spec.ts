/**
 * UX hunt r21 nits, in a real browser: every relative time shows its absolute time in the zone of the browser (R21-3),
 * classic Share offers the lifetimes of the new interface and says the end time (R21-5), every file download says so (R21-6),
 * one upload shows one toast (R21-7) and the classic Upload page keeps keyboard focus on the page when the upload ends (R21-8).
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const SHOTS = process.env.UI_R21_SHOTS;
const shot = async (page: Page, name: string) => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png` });
};

async function signIn(page: Page, baseURL: string | undefined, ui: 'next' | 'classic') {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript((u) => localStorage.setItem('dg-ui', u), ui);
}

const ZONES: [string, RegExp, string][] = [
  ['UTC', /^[A-Z][a-z]{2} \d{1,2}, \d{4}, \d{1,2}:\d{2}:\d{2} [AP]M UTC$/, 'Dec 24, 2026, 8:51:22 AM UTC'],
  ['Asia/Kolkata', /^[A-Z][a-z]{2} \d{1,2}, \d{4}, \d{1,2}:\d{2}:\d{2} [AP]M GMT\+5:30$/, 'Dec 24, 2026, 2:21:22 PM GMT+5:30'],
];
const STARTED = Date.UTC(2026, 11, 24, 8, 51, 22) / 1000;
const RUN = {
  id: 'maintenance:7', job_id: 'maintenance:7', kind: 'delete', name: 'releases', scope: { bucket: 'releases' }, trigger: 'oneoff', status: 'completed',
  progress: { processed: 12, total: 12, bytes: 0, failed: 0, skipped: 0 }, origin: 'file-browser', started_by: 'dana', started_at: STARTED, finished_at: STARTED + 30,
  detail: { prefixes: ['old/'], objects: 12 },
};

for (const [timezoneId, format, started] of ZONES) {
  test.describe(`time zone ${timezoneId}`, () => {
    test.use({ timezoneId, viewport: { width: 1280, height: 800 } });

    test('Sessions: the sign-in time of each session shows its absolute time in both interfaces', async ({ page, baseURL }) => {
      await signIn(page, baseURL, 'classic');
      await page.goto('/_/admin/access/sessions?ui=classic');
      const classic = page.locator('li', { hasText: /Signed in/ }).first().locator('span[title]').first();
      await expect(classic).toBeVisible({ timeout: 30_000 });
      expect(await classic.getAttribute('title')).toMatch(format);
      await shot(page, `sessions-classic-${timezoneId.replace('/', '-')}`);

      await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
      await page.goto('/_/admin/access/sessions?ui=next');
      const next = page.locator('[role=row], tr, .kit-row').filter({ hasText: /ago/ }).locator('span[title]').filter({ hasText: /ago/ }).first();
      await expect(next).toBeVisible({ timeout: 30_000 });
      expect(await next.getAttribute('title')).toMatch(format);
      await shot(page, `sessions-next-${timezoneId.replace('/', '-')}`);
    });

    test('Jobs: the start time of a run shows the same absolute time in both interfaces', async ({ page, baseURL }) => {
      await page.route('**/_/api/admin/jobs/runs**', (route) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ runs: [RUN] }) }));
      for (const ui of ['classic', 'next'] as const) {
        await signIn(page, baseURL, ui);
        await page.goto(`/_/admin/jobs?ui=${ui}`);
        await expect(page.getByTitle(started).first()).toBeVisible({ timeout: 30_000 });
        await shot(page, `jobs-${ui}-${timezoneId.replace('/', '-')}`);
      }
    });
  });
}

test.describe('classic Share', () => {
  test.use({ viewport: { width: 1280, height: 800 } });

  test('offers 1 hour, 24 hours, 7 days and Custom, and says the end time before the link is made', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    const bucket = `r21s-${Date.now().toString(36)}`;
    const http = page.context().request;
    expect((await http.put(`/${bucket}`)).ok()).toBe(true);
    expect((await http.put(`/${bucket}/share-me.txt`, { data: 'hello' })).ok()).toBe(true);
    await page.goto(`/_/browse/${bucket}/?ui=classic`);
    await page.getByText('share-me.txt').first().click({ timeout: 30_000 });
    await page.getByRole('button', { name: 'Share link' }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog.getByRole('radio')).toHaveCount(4);
    await expect(dialog.getByText(/Anyone with the link can download “share-me.txt” until [A-Z][a-z]{2} \d{1,2}, \d{4}, .+ [AP]M .+/)).toBeVisible();
    await page.waitForTimeout(500);
    await shot(page, 'classic-share-choice');
    await dialog.getByRole('radio', { name: '1 hour' }).check();
    await dialog.getByRole('button', { name: 'Create link' }).click();
    const url = await page.getByTestId('share-url').textContent();
    expect(url).toContain('X-Amz-Expires=3600');
    await expect(page.getByText(/Expires in 1 hour, on /)).toBeVisible();
    await shot(page, 'classic-share-ready');
    expect((await http.delete(`/${bucket}/share-me.txt`)).ok()).toBe(true);
  });
});

test.describe('downloads and uploads of the new interface', () => {
  test.use({ viewport: { width: 1280, height: 800 } });

  test('Save as deltaglider_proxy.yaml shows a toast', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    await page.goto('/_/admin/system?ui=next');
    await page.getByRole('button', { name: /Export Settings YAML/ }).click({ timeout: 30_000 });
    const save = page.getByRole('button', { name: 'Save as deltaglider_proxy.yaml' });
    await expect(save).toBeEnabled({ timeout: 30_000 });
    const download = page.waitForEvent('download');
    await save.click();
    expect((await download).suggestedFilename()).toBe('deltaglider_proxy.yaml');
    await expect(page.locator('.kit-toast')).toHaveText(/“deltaglider_proxy.yaml” downloaded/);
    await shot(page, 'next-save-as-toast');
  });

  test('one file upload shows one toast', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'next');
    const bucket = `r21u-${Date.now().toString(36)}`;
    expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
    await page.goto(`/_/browse/${bucket}/?ui=next`);
    await page.getByRole('button', { name: /^Upload/ }).first().click({ timeout: 30_000 });
    const dialog = page.getByRole('dialog', { name: 'Upload Files' });
    const chooser = page.waitForEvent('filechooser');
    await dialog.getByRole('button', { name: 'Select Files…' }).click();
    await (await chooser).setFiles([{ name: 'kbfile.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(3000, 7) }]);
    await dialog.getByRole('button', { name: /^Upload \d/ }).click();
    await expect(page.locator('.kit-toast').first()).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(1500);
    const texts = await page.locator('.kit-toast').allTextContents();
    await shot(page, 'next-upload-toast');
    expect(texts, 'one toast for the batch').toHaveLength(1);
    expect(texts[0]).toContain('“kbfile.bin” uploaded');
  });
});

test.describe('classic Upload page', () => {
  test.use({ viewport: { width: 1280, height: 800 } });

  test('focus stays on the page when the upload ends', async ({ page, baseURL }) => {
    await signIn(page, baseURL, 'classic');
    const bucket = `r21f-${Date.now().toString(36)}`;
    expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
    await page.goto(`/_/browse/${bucket}/?ui=classic`);
    await page.getByRole('button', { name: 'Upload files', exact: true }).click({ timeout: 30_000 });
    await expect(page.getByRole('heading', { name: new RegExp(`Upload to ${bucket}`) })).toBeVisible();
    await page.locator('input[type=file]').first().setInputFiles({ name: 'kbfile.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(3000, 7) });
    const send = page.getByRole('button', { name: /Upload \d+ files? to / });
    await send.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByText('Upload complete')).toBeVisible({ timeout: 30_000 });
    await page.waitForTimeout(500);
    const active = await page.evaluate(() => {
      const a = document.activeElement;
      return a && a !== document.body ? `${a.tagName}:${(a.textContent ?? '').trim().slice(0, 30)}` : 'BODY';
    });
    await shot(page, 'classic-upload-done-focus');
    expect(active, 'focus is on the page, not on the body').not.toBe('BODY');
  });
});
