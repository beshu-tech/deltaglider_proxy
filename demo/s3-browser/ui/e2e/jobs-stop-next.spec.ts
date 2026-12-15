/**
 * The Jobs page of the new interface (?ui=next): a Stop that the proxy never answers ends after 15 s
 * (STOP_ANSWER_MS in src/next/jobStop.ts) with "not known", and the focus stays on the page.
 * The browser clock jumps over the 15 s; the cancel request is held and never answered.
 */
import { test, expect, type Page } from './fixtures';

const PASSWORD = 'testpass';
const JOB = 'maintenance:7';
const RUN = {
  id: JOB,
  job_id: JOB,
  kind: 'delete',
  name: 'releases',
  scope: { bucket: 'releases' },
  trigger: 'oneoff',
  status: 'running',
  progress: { processed: 1200, total: 5000, bytes: 0, failed: 0, skipped: 0 },
  origin: 'file-browser',
  started_by: 'dana',
  started_at: 1_700_000_000,
  detail: { prefixes: ['old/'], objects: 0 },
};

async function signIn(page: Page, url: string) {
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
}

test('a Stop that gets no answer ends after 15 s: the dialog closes, Retry Stop shows, the focus stays on the page', async ({ page }) => {
  await page.clock.install();
  const json = (body: unknown) => ({ status: 200, contentType: 'application/json', body: JSON.stringify(body) });
  await page.route('**/_/api/admin/jobs/runs**', (route) => route.fulfill(json({ runs: [RUN] })));
  await page.route('**/_/api/admin/jobs/maintenance%3A7', (route) => route.fulfill(json(RUN)));
  let cancels = 0;
  // Never answered: the request stays open until the page gives up.
  await page.route('**/_/api/admin/jobs/maintenance%3A7/cancel', () => {
    cancels += 1;
  });
  await signIn(page, '/_/admin/jobs?ui=next&job=maintenance%3A7');

  await page.getByRole('button', { name: 'Stop Job…' }).click();
  await page.getByRole('alertdialog').getByRole('button', { name: 'Stop Job' }).click();
  await expect(page.getByText('Sending the stop…')).toBeVisible();
  await expect.poll(() => cancels).toBe(1);

  // Just before the deadline the page still waits.
  await page.clock.fastForward(14_000);
  await expect(page.getByText('Sending the stop…')).toBeVisible();
  await expect(page.getByRole('alertdialog')).toBeVisible();

  await page.clock.fastForward(1_500);
  await expect(page.getByRole('alertdialog')).toBeHidden();
  await expect(page.getByRole('button', { name: 'Retry Stop' })).toBeVisible();
  await expect(page.getByText(/not known whether the stop arrived/)).toBeVisible();

  // The focus is on the page, never lost to the document body.
  const focus = await page.evaluate(() => {
    const a = document.activeElement;
    return { body: a === document.body || a === null, inMain: Boolean(a?.closest('main')), name: a?.getAttribute('aria-label') ?? a?.textContent ?? '' };
  });
  expect(focus, JSON.stringify(focus)).toMatchObject({ body: false, inMain: true });
});
