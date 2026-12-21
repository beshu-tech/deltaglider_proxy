/**
 * R11-3: axe over every doc page in BOTH interfaces at 390 px (task-list checkboxes have a name, a diagram that
 * scrolls is a tab stop). A serious or critical violation fails the spec.
 *
 * Run with the other QA specs: `npm run e2e:qa` (scripts/qa-e2e.sh). Without QA_REGRESSION=1 it skips.
 */
import { test, expect } from './fixtures';
import { settle, violations, within } from './axeHelpers';

const PASSWORD = process.env.QA_PASSWORD ?? 'testpass';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with `npm run e2e:qa`');
test.describe.configure({ timeout: 600_000 });

for (const ui of ['classic', 'next'] as const) {
  test(`axe: every doc page has no serious or critical violation, ${ui} at 390 px`, async ({ page, baseURL }) => {
    const login = await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: baseURL ?? '' } });
    expect(login.ok()).toBe(true);
    const bundle = (await (await page.context().request.get('/_/api/docs')).json()) as { docs: { path: string }[] };
    const ids = bundle.docs.map((d) => d.path.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, ''));
    expect(ids.length).toBeGreaterThan(40);
    await page.addInitScript((v) => localStorage.setItem('dg-ui', v), ui);
    await page.setViewportSize({ width: 390, height: 844 });
    const found: string[] = [];
    for (const id of ids) {
      const where = `${ui} /_/docs/${id}`;
      await within(where, 60_000, async () => {
        await page.goto(`/_/docs/${id}?ui=${ui}`);
        await expect(page.getByRole('heading', { level: 1 }).first()).toBeVisible({ timeout: 30_000 });
        await settle(page, 1_500);
        // A diagram is drawn after the first paint.
        await page.waitForTimeout(400);
        found.push(...(await violations(page, where)));
      });
    }
    expect(found, found.join('\n')).toEqual([]);
  });
}
