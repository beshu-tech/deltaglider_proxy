/**
 * Dialog geometry that only a browser shows (hunt r6 #5): on a phone and a tablet the Upload dialog keeps its
 * title between Cancel and Upload and each file's size beside its name, and no button of the overwrite
 * question breaks its label into two lines.
 */
import { test, expect, type Page } from './fixtures';

test.skip(process.env.E2E_AUTH === 'bootstrap', 'seeds through open auth');

const PASSWORD = 'testpass';
const BUCKET = 'dialog-r6';

async function seed(page: Page, baseURL: string | undefined) {
  const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
  expect(login.ok()).toBe(true);
  const http = page.context().request;
  await http.put(`/${BUCKET}`);
  expect((await http.put(`/${BUCKET}/taken.txt`, { data: 'old' })).ok()).toBe(true);
  await page.addInitScript(() => localStorage.setItem('dg-ui', 'next'));
}

for (const width of [390, 820]) {
  test.describe(`at ${width} px`, () => {
    test.use({ viewport: { width, height: 844 } });

    test('the Upload dialog keeps its title between the buttons and a size beside its name; the question keeps each label on one line', async ({ page, baseURL }) => {
      await seed(page, baseURL);
      await page.goto(`/_/browse/${BUCKET}/?ui=next`);
      await page.getByRole('button', { name: /^Upload(…| Files to This Folder)$/ }).click();
      const dialog = page.getByRole('dialog', { name: 'Upload Files' });
      await dialog.locator('input[type=file]:not([webkitdirectory])').setInputFiles([
        { name: 'taken.txt', mimeType: 'text/plain', buffer: Buffer.from('new') },
        { name: 'a-rather-long-file-name-for-a-phone-screen.txt', mimeType: 'text/plain', buffer: Buffer.from('x'.repeat(2048)) },
      ]);
      await expect(dialog.getByText('2 files ready to upload')).toBeVisible();
      const head = await dialog.evaluate((el) => {
        const r = (sel: string) => el.querySelector(sel)!.getBoundingClientRect();
        const title = r('.kit-adialog__title');
        const start = r('.kit-adialog__start');
        const end = r('.kit-adialog__end');
        // Same row: the title's middle lies within the height of both buttons.
        const mid = (title.top + title.bottom) / 2;
        return { sameRow: mid > start.top && mid < start.bottom && mid > end.top && mid < end.bottom, titleLines: Math.round(title.height / 20) };
      });
      expect(head.sameRow, 'the title sits on the row of Cancel and Upload').toBe(true);
      expect(head.titleLines, 'the title takes one line').toBe(1);
      const rows = await dialog.locator('.next-upload-list > .kit-row').evaluateAll((els) =>
        els.map((el) => {
          const label = el.querySelector('.kit-row__label')!.getBoundingClientRect();
          const size = el.querySelector('.kit-row__value')!.getBoundingClientRect();
          const mid = (size.top + size.bottom) / 2;
          return { beside: mid > label.top && mid < label.bottom, rowHeight: el.getBoundingClientRect().height };
        }),
      );
      expect(rows.map((r) => r.beside), 'each size sits beside its name').toEqual([true, true]);
      await page.screenshot({ path: test.info().outputPath(`upload-${width}.png`) });

      await dialog.getByRole('button', { name: /^Upload \d/ }).click();
      const ask = page.getByRole('alertdialog');
      await expect(ask).toBeVisible();
      const lines = await ask.locator('.kit-dialog__buttons .kit-btn').evaluateAll((els) =>
        els.map((el) => {
          const range = document.createRange();
          range.selectNodeContents(el);
          return { text: el.textContent, lines: new Set([...range.getClientRects()].map((r) => Math.round(r.top))).size };
        }),
      );
      for (const l of lines) expect(l.lines, `“${l.text}” is on one line`).toBe(1);
      await page.screenshot({ path: test.info().outputPath(`question-${width}.png`) });
    });
  });
}
