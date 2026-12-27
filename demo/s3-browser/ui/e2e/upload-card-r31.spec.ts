/**
 * Classic Upload page: a file with a very long name keeps its size, its status and its remove button
 * inside its card at 360 and 1280 px, both staged ("Files to upload") and in the upload queue, and
 * the name carries its full text as a title.
 */
import { test, expect, type Page } from './fixtures';
import { sidebarUpload } from './dialogs';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const LONG = `${'long-release-candidate-name-'.repeat(5)}build-2026-12-27-linux-amd64.tar.gz`;

async function signIn(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'classic'));
}

/** What sticks out of a card: the card itself scrolls sideways, or a row control ends past its right edge. */
const overflow = (page: Page, card: string, row: string) =>
  page.evaluate(
    ([cardSel, rowSel]) => {
      const el = document.querySelector<HTMLElement>(cardSel)!;
      const edge = el.getBoundingClientRect().right;
      const out: string[] = [];
      if (el.scrollWidth > el.clientWidth + 1) out.push(`card scrolls: ${el.scrollWidth} > ${el.clientWidth}`);
      for (const c of el.querySelectorAll<HTMLElement>(`${rowSel} button, ${rowSel} span`)) {
        const r = c.getBoundingClientRect();
        if (r.width > 0 && r.right > edge + 1) out.push(`${c.tagName} ends at ${Math.round(r.right)} > ${Math.round(edge)}`);
      }
      if (document.documentElement.scrollWidth > window.innerWidth + 1) out.push('the page scrolls sideways');
      return out;
    },
    [card, row],
  );

test('a long staged file name stays inside its card at 360 and 1280 px', async ({ page, baseURL }) => {
  await signIn(page, baseURL);
  await page.setViewportSize({ width: 1280, height: 800 });
  const bucket = `r31up-${Date.now().toString(36)}`;
  expect((await page.context().request.put(`/${bucket}`)).ok()).toBe(true);
  await page.goto(`/_/browse/${bucket}/?ui=classic`);
  await sidebarUpload(page).click({ timeout: 30_000 });
  await page.locator('input[type=file]').first().setInputFiles({ name: LONG, mimeType: 'application/octet-stream', buffer: Buffer.alloc(3000, 7) });
  const card = page.getByRole('region', { name: 'Files to upload' });
  await expect(card).toBeVisible();
  await expect(card.locator(`[title="${LONG}"]`).first()).toBeVisible();
  const widths = [1280, 360];
  for (const width of widths) {
    await page.setViewportSize({ width, height: 800 });
    await page.waitForTimeout(300);
    expect(await overflow(page, 'section[aria-label="Files to upload"]', 'li'), `staged, at ${width}px`).toEqual([]);
    await expect(card.getByRole('button', { name: `Remove ${LONG} from the list` })).toBeInViewport();
  }
  await page.getByRole('button', { name: /Upload \d+ files? to / }).click();
  await expect(page.getByText('Upload complete')).toBeVisible({ timeout: 30_000 });
  const queue = page.getByRole('list', { name: 'Upload queue' });
  await expect(queue.locator(`[title="${LONG}"]`).first()).toBeAttached();
  for (const width of widths) {
    await page.setViewportSize({ width, height: 800 });
    await page.waitForTimeout(300);
    expect(await overflow(page, '[aria-label="Upload queue"]', '[role="listitem"]'), `queued, at ${width}px`).toEqual([]);
  }
});
